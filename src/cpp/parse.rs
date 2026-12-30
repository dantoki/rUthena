//! Reads the part of C++ that rAthena's rules are written in. What it does
//! not understand is skipped, one function at a time, and reported.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use crate::Error;
use crate::ast::{Expr, Function, Lambda, Op, Param, Stmt, Switch, Ty};
use crate::convert::{Known, promoted, to};
use crate::lex::{Tok, Token};
use crate::names::{Names, Sym};
use crate::store::{ANY, Kind, Order, Plain, TypeId, Types};

pub struct Global {
    pub name: Sym,
    pub ty: TypeId,
    pub value: Option<Expr>,
}

/// What a set of files declares.
pub struct Parsed {
    pub functions: Vec<Function>,
    pub globals: Vec<Global>,
    /// Names in enums with their value, if one is written, in order.
    pub enums: Vec<Vec<(Sym, Option<Expr>)>>,
    pub enum_types: HashSet<Sym, Plain>,
    /// Classes and the class each one extends.
    pub classes: HashMap<Sym, Option<Sym>, Plain>,
    pub skipped: Vec<(Sym, Error)>,
    pub types: Types,
    /// The fields each class declares itself.
    pub fields: Vec<(Sym, Vec<(Sym, TypeId)>)>,
    /// `typedef` and `using`.
    pub aliases: HashMap<Sym, TypeId>,
    /// Lengths of lists, which use constants.
    pub lengths: Vec<Expr>,
    pub lambdas: Vec<Lambda>,
    /// The types of fields, of what functions return, and of variables and
    /// constants outside of functions. Pointers are left out of `types`.
    pub known_fields: HashMap<(Sym, Sym), Known, Plain>,
    pub known_results: HashMap<(Option<Sym>, Sym), Known>,
    pub known_names: HashMap<Sym, Known, Plain>,
    /// How enums with a type of their own count.
    enum_numbers: HashMap<Sym, Ty, Plain>,
}

impl Default for Parsed {
    fn default() -> Self {
        Self {
            functions: Vec::new(),
            globals: Vec::new(),
            enums: Vec::new(),
            enum_types: HashSet::default(),
            classes: HashMap::default(),
            skipped: Vec::new(),
            types: Types::new(),
            fields: Vec::new(),
            aliases: HashMap::new(),
            lengths: Vec::new(),
            lambdas: Vec::new(),
            known_fields: HashMap::default(),
            known_results: HashMap::default(),
            known_names: HashMap::default(),
            enum_numbers: HashMap::default(),
        }
    }
}

type Result<T> = std::result::Result<T, Error>;

struct Type {
    kind: TypeId,
    pointer: bool,
    reference: bool,
    list: bool,
    /// What only the type itself says: that of an enum or shared pointer.
    known: Known,
}

impl Type {
    fn of(kind: TypeId) -> Self {
        Self { kind, pointer: false, reference: false, list: false, known: Known::Nothing }
    }

    /// How a variable of this type is held.
    fn held(&self) -> TypeId {
        if self.pointer { ANY } else { self.kind }
    }
}

/// What a name inside a function stands for.
#[derive(Clone, Copy)]
enum Var {
    /// Its place, and whether it holds a struct or list itself.
    Slot(u16, bool, Ty),
    /// A `static` one, which keeps its value.
    Static(Sym),
    /// A part of a pair: `auto& [key, value]`.
    Part(u16, Sym),
}

pub struct Parser<'a> {
    tokens: &'a [Token],
    at: usize,
    file: u32,
    pub(crate) names: &'a mut Names,
    pub(crate) out: &'a mut Parsed,
    scopes: Vec<HashMap<Sym, Var>>,
    slots: u16,
    /// Half of a `>>` that closes two templates was used.
    half: bool,
    /// How many lists and maps the current type is inside of.
    nesting: u32,
    /// The types of the variables of the current function.
    held: HashMap<u16, TypeId>,
    /// The same for all, and what is known of pointers.
    pub(crate) known: HashMap<u16, Known>,
    /// The class whose method this is.
    pub(crate) within: Option<Sym>,
    /// The variables that point into a text.
    chars: HashSet<u16>,
    /// Where the arguments behind `...` are.
    rest: u16,
}

impl<'a> Parser<'a> {
    pub fn new(tokens: &'a [Token], file: u32, names: &'a mut Names, out: &'a mut Parsed) -> Self {
        Self {
            tokens,
            at: 0,
            file,
            names,
            out,
            scopes: Vec::new(),
            slots: 0,
            half: false,
            nesting: 0,
            held: HashMap::new(),
            known: HashMap::new(),
            within: None,
            chars: HashSet::new(),
            rest: 0,
        }
    }

    fn peek(&self) -> Option<Tok> {
        self.tokens.get(self.at).map(|t| t.tok)
    }

    fn ahead(&self, by: usize) -> Option<Tok> {
        self.tokens.get(self.at + by).map(|t| t.tok)
    }

    fn line(&self) -> u32 {
        self.tokens.get(self.at).or(self.tokens.last()).map_or(0, |t| t.line)
    }

    fn fail<T>(&self, text: impl std::fmt::Display) -> Result<T> {
        Err(Error::new(format!("line {}: {text}", self.line())))
    }

    fn is(&self, p: &str) -> bool {
        matches!(self.peek(), Some(Tok::P(t)) if t == p)
    }

    fn eat(&mut self, p: &str) -> bool {
        let found = self.is(p);
        self.at += found as usize;
        found
    }

    fn need(&mut self, p: &str) -> Result<()> {
        if self.eat(p) {
            return Ok(());
        }
        let found = match self.peek() {
            Some(Tok::Name(n)) => self.names.text(n).to_owned(),
            other => format!("{other:?}"),
        };
        self.fail(format!("expected {p}, found {found}"))
    }

    fn word(&self) -> &str {
        match self.peek() {
            Some(Tok::Name(n)) => self.names.text(n),
            _ => "",
        }
    }

    fn eat_word(&mut self, word: &str) -> bool {
        let found = self.word() == word;
        self.at += found as usize;
        found
    }

    fn name(&mut self) -> Result<Sym> {
        match self.peek() {
            Some(Tok::Name(n)) => {
                self.at += 1;
                Ok(n)
            }
            other => self.fail(format!("expected a name, found {other:?}")),
        }
    }

    /// Moves behind the bracket that closes the one at the current place.
    fn skip_pair(&mut self) {
        let mut depth = 0;
        while let Some(tok) = self.peek() {
            self.at += 1;
            match tok {
                Tok::P("(" | "{" | "[") => depth += 1,
                Tok::P(")" | "}" | "]") => depth -= 1,
                _ => {}
            }
            if depth <= 0 {
                return;
            }
        }
    }

    /// Moves behind the `>` of the `<` at the current place.
    fn skip_template(&mut self) -> bool {
        let start = self.at;
        let mut depth = 0;
        while let Some(tok) = self.peek() {
            match tok {
                Tok::P("<") => depth += 1,
                Tok::P(">") => depth -= 1,
                // The second half closes the list or map around this.
                Tok::P(">>") if depth == 1 && self.nesting > 0 => {
                    self.half = true;
                    return true;
                }
                Tok::P(">>") => depth -= 2,
                Tok::Name(n) if matches!(self.names.text(n), "decltype" | "function") => {
                    let function = self.names.text(n) == "function";
                    self.at += 1;
                    if self.is("(") {
                        self.skip_pair();
                    } else if function && self.is("<") {
                        self.skip_function_type();
                    }
                    continue;
                }
                Tok::P("(" | ")" | ";" | "{" | "}" | "[" | "." | "&&" | "||") | Tok::Str(_) => break,
                _ => {}
            }
            self.at += 1;
            if depth <= 0 {
                return true;
            }
        }
        self.at = start;
        false
    }

    /// `<bool (int, char)>` behind `std::function`.
    fn skip_function_type(&mut self) {
        while let Some(tok) = self.peek() {
            match tok {
                Tok::P("(") => self.skip_pair(),
                Tok::P(">") => {
                    self.at += 1;
                    return;
                }
                _ => self.at += 1,
            }
        }
    }

    /// Moves behind the current declaration, whatever it is.
    fn skip_declaration(&mut self) {
        while let Some(tok) = self.peek() {
            match tok {
                Tok::P(";") => {
                    self.at += 1;
                    return;
                }
                Tok::P("{") => {
                    self.skip_pair();
                    self.eat(";");
                    return;
                }
                Tok::P("(" | "[") => self.skip_pair(),
                Tok::P("}") => return,
                _ => self.at += 1,
            }
        }
    }

    // Top level.

    pub fn file(&mut self) {
        while self.at < self.tokens.len() {
            let start = self.at;
            if self.eat("}") || self.eat(";") {
                continue;
            }
            match self.word().to_owned().as_str() {
                "using" | "typedef" | "extern" | "static_assert" | "friend" | "template" => {
                    if self.alias() || self.typedef() {
                        continue;
                    }
                    let template = self.word() == "template";
                    self.at += 1;
                    if template {
                        self.skip_template();
                    }
                    // `extern "C" {`
                    if matches!(self.peek(), Some(Tok::Str(_))) {
                        self.at += 1;
                        self.eat("{");
                        continue;
                    }
                    self.skip_declaration();
                    continue;
                }
                "namespace" => {
                    while self.peek().is_some() && !self.eat("{") {
                        self.at += 1;
                    }
                    continue;
                }
                "enum" if self.enumeration() => continue,
                "class" | "struct" | "union" if self.class(None) => continue,
                _ => {}
            }
            self.at = start;
            self.member(None, false);
        }
    }

    fn enumeration(&mut self) -> bool {
        self.at += 1;
        let _ = self.eat_word("class") || self.eat_word("struct");
        let name = self.name().ok();
        let mut number = Ty::Int(32, true);
        if self.eat(":")
            && let Ok(ty) = self.type_name()
            && let Kind::Num(ty) = self.out.types.kind(ty.kind)
        {
            number = promoted(ty);
        }
        if let Some(name) = name {
            self.out.enum_types.insert(name);
            self.out.enum_numbers.insert(name, number);
        }
        if self.eat(";") {
            return true;
        }
        if !self.eat("{") {
            return false;
        }
        let mut entries = Vec::new();
        while !self.eat("}") && self.peek().is_some() {
            let Ok(entry) = self.name() else {
                self.at += 1;
                continue;
            };
            let value = if self.eat("=") { self.ternary().ok() } else { None };
            self.out.known_names.insert(entry, Known::Num(number));
            entries.push((entry, value));
            while self.peek().is_some() && !self.is("}") && !self.eat(",") {
                self.at += 1;
            }
        }
        self.out.enums.push(entries);
        self.eat(";") || {
            self.skip_declaration();
            true
        }
    }

    /// `typedef type name;` and `using name = type;`.
    fn alias(&mut self) -> bool {
        let start = self.at;
        let using = self.word() == "using";
        if using || self.word() == "typedef" {
            self.at += 1;
            let mut name = None;
            if using {
                name = self.name().ok();
                if !self.eat("=") {
                    name = None;
                }
            }
            if (!using || name.is_some())
                && !matches!(self.word(), "struct" | "union" | "enum")
                && let Ok(ty) = self.parse_type()
                && let Some(name) = name.or_else(|| self.name().ok())
                && self.eat(";")
            {
                if Self::plain_type(self.names.text(name)).is_none() {
                    self.out.aliases.insert(name, ty.held());
                }
                return true;
            }
            // `typedef int32 (*name)(…);`
            self.at = start + 1;
            if !using
                && self.parse_type().is_ok()
                && self.eat("(")
                && self.eat("*")
                && let Ok(name) = self.name()
                && self.eat(")")
            {
                self.out.aliases.insert(name, ANY);
            }
        }
        self.at = start;
        false
    }

    /// `typedef struct {…} name;`, also with `enum` and `union`.
    fn typedef(&mut self) -> bool {
        let start = self.at;
        if self.eat_word("typedef") && matches!(self.word(), "struct" | "union" | "enum") {
            let (body, listed) = (self.at, self.word() == "enum");
            while self.peek().is_some() && !self.is("{") && !self.is(";") {
                self.at += 1;
            }
            if self.is("{") {
                self.skip_pair();
                if let Ok(name) = self.name()
                    && self.eat(";")
                {
                    let end = self.at;
                    self.at = body;
                    if listed {
                        self.enumeration();
                        self.out.enum_types.insert(name);
                    } else {
                        self.at += 1;
                        let own = self.name().unwrap_or(name);
                        while !self.eat("{") {
                            self.at += 1;
                        }
                        self.class_body(own, None);
                        if own != name {
                            let kind = self.out.types.add(Kind::Record(own));
                            self.out.aliases.insert(name, kind);
                        }
                    }
                    self.at = end;
                    return true;
                }
            }
        }
        self.at = start;
        false
    }

    /// A new name that the source cannot contain.
    fn hidden(&mut self, what: &str) -> Sym {
        let name = format!("{what} {}:{}", self.file, self.at);
        self.names.add(&name)
    }

    /// Reads the fields and methods of a class. `outer` is the class
    /// around it, which gets a field if one is declared right behind.
    fn class(&mut self, outer: Option<Sym>) -> bool {
        self.at += 1;
        let named = matches!(self.peek(), Some(Tok::Name(_)));
        let name = if named { self.name().unwrap_or(0) } else { self.hidden("struct") };
        self.eat_word("final");
        let mut base = None;
        if self.eat(":") {
            while !self.is("{") && self.peek().is_some() {
                if let Some(Tok::Name(n)) = self.peek()
                    && base.is_none()
                    && !matches!(self.names.text(n), "public" | "virtual" | "private" | "protected")
                {
                    base = Some(n);
                }
                self.at += 1;
            }
        }
        if self.eat(";") {
            return true;
        }
        if !self.eat("{") {
            return false;
        }
        let own = self.class_body(name, base);
        if self.eat(";") {
            // The fields of a struct without any name belong to the outer one.
            if let (false, Some(outer)) = (named, outer) {
                let fields = std::mem::take(&mut self.out.fields[own].1);
                for (field, ty) in fields {
                    let known = self.out.known_fields.get(&(name, field)).copied().unwrap_or_default();
                    self.add_field(outer, field, ty, known);
                }
            }
            return true;
        }
        let kind = self.out.types.add(Kind::Record(name));
        let ty = Type::of(kind);
        if self.variables(&ty, outer).is_err() {
            self.skip_declaration();
        }
        true
    }

    /// Everything between the brackets. Returns where its fields are.
    fn class_body(&mut self, name: Sym, base: Option<Sym>) -> usize {
        // It can stand inside a function.
        let around = (std::mem::take(&mut self.scopes), self.slots, self.within.take());
        let variables =
            (std::mem::take(&mut self.held), std::mem::take(&mut self.known), std::mem::take(&mut self.chars));
        self.out.classes.insert(name, base);
        self.out.fields.push((name, Vec::new()));
        let own = self.out.fields.len() - 1;
        while !self.eat("}") && self.peek().is_some() {
            if self.eat(";") {
                continue;
            }
            match self.word().to_owned().as_str() {
                "public" | "private" | "protected" => {
                    self.at += 1;
                    self.eat(":");
                    continue;
                }
                "using" | "typedef" | "template" | "friend" => {
                    if self.alias() || self.typedef() {
                        continue;
                    }
                    self.at += 1;
                    self.skip_template();
                    self.skip_declaration();
                    continue;
                }
                "enum" => {
                    let start = self.at;
                    if self.enumeration() {
                        continue;
                    }
                    self.at = start;
                }
                "class" | "struct" | "union" => {
                    let start = self.at;
                    if self.class(Some(name)) {
                        continue;
                    }
                    self.at = start;
                }
                _ => {}
            }
            self.member(Some(name), true);
        }
        (self.scopes, self.slots, self.within) = around;
        (self.held, self.known, self.chars) = variables;
        own
    }

    fn add_field(&mut self, class: Sym, name: Sym, ty: TypeId, known: Known) {
        self.out.known_fields.entry((class, name)).or_insert(known);
        if let Some((_, fields)) = self.out.fields.iter_mut().rev().find(|f| f.0 == class)
            && fields.iter().all(|f| f.0 != name)
        {
            fields.push((name, ty));
        }
    }

    /// The names behind a type: fields of `class`, or global variables.
    fn variables(&mut self, ty: &Type, class: Option<Sym>) -> Result<()> {
        let mut pointer = ty.pointer;
        loop {
            while self.eat("*") {
                pointer = true;
            }
            let name = self.name()?;
            let mut kind = if pointer { ANY } else { ty.kind };
            if self.eat(":") {
                let Some(Tok::Int(bits)) = self.peek() else { return self.fail("a bit field without a size") };
                self.at += 1;
                let signed = matches!(self.out.types.kind(kind), Kind::Num(Ty::Int(_, true)));
                kind = self.out.types.add(Kind::Bits(bits as u8, signed));
            }
            let (kind, value) = self.initial(kind)?;
            let known = self.known_variable(ty, kind, pointer);
            match class {
                Some(class) => self.add_field(class, name, kind, known),
                None => {
                    self.out.known_names.insert(name, known);
                    self.out.globals.push(Global { name, ty: kind, value });
                }
            }
            if !self.eat(",") {
                return self.need(";");
            }
            pointer = false;
        }
    }

    /// A function or variable. Inside a class, variables are of no interest.
    fn member(&mut self, class: Option<Sym>, inside: bool) {
        let start = self.at;
        self.scopes = vec![HashMap::new()];
        self.held.clear();
        self.known.clear();
        self.within = None;
        self.chars.clear();
        self.slots = 0;
        let functions = self.out.functions.len();
        if let Err(error) = self.try_member(class, inside) {
            self.out.functions.truncate(functions);
            // The name is what stands before the first bracket.
            let mut name = 0;
            for token in &self.tokens[start..] {
                match token.tok {
                    Tok::Name(n) => name = n,
                    Tok::P("*" | "&" | "::" | "<" | ">" | "~") => {}
                    _ => break,
                }
            }
            if !inside && !error.0.text.ends_with("destructor") {
                self.out.skipped.push((name, error));
            }
            self.at = start;
            self.skip_function();
        }
    }

    /// Like `skip_declaration`, but knows the list after a constructor.
    fn skip_function(&mut self) {
        while let Some(tok) = self.peek() {
            match tok {
                Tok::P(";") => {
                    self.at += 1;
                    return;
                }
                Tok::P("}") => return,
                Tok::P("(" | "[") => self.skip_pair(),
                Tok::P("{") => {
                    self.skip_pair();
                    if !self.is(",") && !self.is("{") {
                        self.eat(";");
                        return;
                    }
                }
                _ => self.at += 1,
            }
        }
    }

    fn try_member(&mut self, mut class: Option<Sym>, inside: bool) -> Result<()> {
        let line = self.line();
        let shared = inside && self.word() == "static";
        while matches!(self.word(), "virtual" | "explicit" | "inline" | "static" | "constexpr") {
            self.at += 1;
        }
        // `~Class() {…}` and `Class::~Class() {…}` become `~Class`.
        if self.is("~") || matches!((self.ahead(1), self.ahead(2)), (Some(Tok::P("::")), Some(Tok::P("~")))) {
            while !self.eat("~") {
                self.at += 1;
            }
            let name = self.name()?;
            let destructor = format!("~{}", self.names.text(name));
            let destructor = self.names.add(&destructor);
            self.need("(")?;
            self.need(")")?;
            let ty = Type::of(ANY);
            return self.function_body(destructor, Some(name), ty, line, Vec::new());
        }
        // `Outer::Inner::Inner(…)`
        if let (Some(Tok::P("::")), Some(Tok::Name(b)), Some(Tok::P("::")), Some(Tok::Name(c))) =
            (self.ahead(1), self.ahead(2), self.ahead(3), self.ahead(4))
            && b == c
        {
            self.at += 2;
        }
        let constructor = match (self.peek(), self.ahead(1), self.ahead(2)) {
            (Some(Tok::Name(a)), Some(Tok::P("::")), Some(Tok::Name(b))) => a == b,
            (Some(Tok::Name(a)), Some(Tok::P("(")), _) => class == Some(a),
            _ => false,
        };
        let ty = if constructor { Type::of(ANY) } else { self.parse_type()? };
        let first = self.at;
        // `void (*func)(int32, map_session_data*);`
        if let (Some(Tok::P("(")), Some(Tok::P("*")), Some(Tok::Name(name)), Some(Tok::P(")"))) =
            (self.peek(), self.ahead(1), self.ahead(2), self.ahead(3))
        {
            self.at += 4;
            self.skip_pair();
            match class.filter(|_| inside && !shared) {
                Some(class) => self.add_field(class, name, ANY, Known::Nothing),
                None => self.out.globals.push(Global { name, ty: ANY, value: None }),
            }
            return self.need(";");
        }
        // `int32 *a, b;` has the star with the name.
        if !self.is_function() {
            return self.variables(&ty, class.filter(|_| inside && !shared));
        }
        self.at = first;
        let mut name = self.name()?;
        while self.eat("::") {
            class = Some(name);
            if self.is("~") {
                return self.fail("destructor");
            }
            name = self.name()?;
        }
        self.need("(")?;
        let mut params = Vec::new();
        while !self.eat(")") {
            if !params.is_empty() {
                self.need(",")?;
            }
            if self.eat("...") {
                params.push(Param {
                    ty: Ty::Any,
                    copy: false,
                    out: false,
                    pointer: false,
                    reference: false,
                    class: None,
                    rest: true,
                    default: None,
                });
                self.rest = self.slots;
                self.slots += 1;
                continue;
            }
            if self.word() == "void" && self.ahead(1) == Some(Tok::P(")")) {
                self.at += 1;
                continue;
            }
            let ty = self.parse_type()?;
            let slot = self.slots;
            self.slots += 1;
            // `int32 (*func)(block_list*, va_list)`
            let function = self.eat("(");
            while function && self.eat("*") {}
            if let Some(Tok::Name(n)) = self.peek() {
                self.at += 1;
                let own = !ty.pointer && !ty.reference && self.out.types.inside(ty.kind);
                let number = if ty.pointer { Ty::Any } else { self.number(ty.kind) };
                if self.is_chars(&ty) {
                    self.chars.insert(slot);
                }
                self.scopes[0].insert(n, Var::Slot(slot, own, number));
            }
            let known = if function { Known::Nothing } else { self.known_of(&ty) };
            if function {
                self.need(")")?;
                self.skip_pair();
            }
            let mut array = false;
            while self.is("[") {
                self.skip_pair();
                array = true;
            }
            // `int32 list[]` is a pointer.
            self.known.insert(slot, if array { self.known_type(ty.kind, true) } else { known });
            let default = if self.eat("=") { Some(self.assignment()?) } else { None };
            let inside = self.out.types.inside(ty.kind);
            let out = !inside && !array && (ty.pointer || ty.reference) || ty.pointer && ty.reference;
            // A pointer to a number may be nothing, so it is only a number
            // when it is used.
            let number = if array || function || ty.pointer { Ty::Any } else { self.number(ty.kind) };
            let copy = inside && !ty.pointer && !ty.reference && !array;
            let (pointer, reference) = (ty.pointer, ty.reference);
            let class = match self.out.types.kind(ty.kind) {
                Kind::Record(class) if !array && !ty.list => Some(class),
                _ => None,
            };
            params.push(Param { ty: number, copy, out, pointer, reference, class, rest: ty.list, default });
        }
        self.function_body(name, class, ty, line, params)
    }

    /// Everything after the parameters.
    fn function_body(&mut self, name: Sym, class: Option<Sym>, ty: Type, line: u32, params: Vec<Param>) -> Result<()> {
        while matches!(self.word(), "const" | "override" | "noexcept" | "final") {
            self.at += 1;
        }
        self.within = class;
        let result = self.known_of(&ty);
        let seen = self.out.known_results.entry((class, name)).or_insert(result);
        if *seen != result {
            *seen = Known::Nothing;
        }
        let mut inits = Vec::new();
        if self.eat(":") {
            loop {
                let of = self.name()?;
                let close = if self.eat("(") { ")" } else { "}" };
                if close == "}" {
                    self.need("{")?;
                }
                inits.push((of, self.list_until(close)?));
                if !self.eat(",") {
                    break;
                }
            }
        }
        let body = if self.is("{") {
            self.at += 1;
            Some(self.block()?)
        } else {
            if self.eat("=") {
                self.at += 1;
            }
            self.need(";")?;
            None
        };
        self.out.functions.push(Function {
            name,
            class,
            file: self.file,
            line,
            params,
            slots: self.slots,
            result: if ty.pointer { Ty::Any } else { self.number(ty.kind) },
            inits,
            body,
        });
        Ok(())
    }

    // Types.

    fn plain_type(word: &str) -> Option<Ty> {
        Some(match word {
            "bool" => Ty::Bool,
            "char" | "int8" | "int8_t" => Ty::Int(8, true),
            "short" | "int16" | "int16_t" => Ty::Int(16, true),
            "int" | "int32" | "int32_t" => Ty::Int(32, true),
            "long" | "int64" | "int64_t" | "t_tick" | "intptr_t" | "time_t" | "ssize_t" => Ty::Int(64, true),
            "uint8" | "uint8_t" => Ty::Int(8, false),
            "uint16" | "uint16_t" => Ty::Int(16, false),
            "signed" => Ty::Int(32, true),
            "unsigned" | "uint32" | "uint32_t" | "t_itemid" => Ty::Int(32, false),
            "size_t" | "uint64" | "uint64_t" | "t_exp" | "uintptr_t" | "uintptr" => Ty::Int(64, false),
            "double" => Ty::Float,
            "float" => Ty::Single,
            "void" | "auto" | "FILE" => Ty::Any,
            _ => return None,
        })
    }

    /// The name of a type with its template arguments, without `*` and `&`.
    fn type_name(&mut self) -> Result<Type> {
        let mut result = Type::of(ANY);
        let mut enumeration = false;
        let mut keyword = false;
        loop {
            match self.word().to_owned().as_str() {
                "struct" | "class" | "union" => {
                    keyword = true;
                    self.at += 1;
                }
                "const" | "static" | "volatile" | "constexpr" | "extern" | "inline" | "register" | "typename" => {
                    self.at += 1
                }
                "enum" => {
                    self.at += 1;
                    enumeration = true;
                }
                _ => break,
            }
        }
        // `struct { … } name;`
        if keyword {
            let named = matches!((self.peek(), self.ahead(1)), (Some(Tok::Name(_)), Some(Tok::P("{"))));
            if named || self.is("{") {
                let name = if named { self.name()? } else { self.hidden("struct") };
                self.need("{")?;
                self.class_body(name, None);
                result.kind = self.out.types.add(Kind::Record(name));
                return Ok(result);
            }
        }
        // `std::size_t`
        if self.word() == "std"
            && let Some(Tok::Name(name)) = self.ahead(2)
            && Self::plain_type(self.names.text(name)).is_some()
        {
            self.at += 2;
        }
        let first = self.name()?;
        let word = self.names.text(first).to_owned();
        let mut plain = None;
        if word == "decltype" {
            self.skip_pair();
        } else if word == "unsigned" || word == "signed" {
            let next = if self.word() == "long" { Some(Ty::Int(64, true)) } else { Self::plain_type(self.word()) };
            self.at += next.is_some() as usize;
            while self.word() == "long" {
                self.at += 1;
            }
            let bits = match next {
                Some(Ty::Int(bits, _)) => bits,
                _ => 32,
            };
            plain = Some(Ty::Int(bits, word == "signed"));
        } else if word == "long" {
            while matches!(self.word(), "long" | "int") {
                self.at += 1;
            }
            plain = Some(Ty::Int(64, true));
        } else if let Some(ty) = Self::plain_type(&word) {
            plain = Some(ty);
        } else if word == "va_list" {
            result.list = true;
        } else {
            let mut last = first;
            while self.eat("::") {
                if self.is("~") {
                    return self.fail("destructor");
                }
                last = self.name()?;
            }
            let name = self.names.text(last).to_owned();
            let template = self.is("<");
            if name == "function" && template {
                self.skip_function_type();
            }
            // `shared_ptr<item_data>` and the like.
            if let ("shared_ptr" | "unique_ptr", true) = (name.as_str(), template) {
                result.known = self.pointed();
            } else if let Some(number) = self.out.enum_numbers.get(&last) {
                result.known = Known::Num(*number);
            }
            result.kind = match name.as_str() {
                "vector" | "deque" | "list" | "set" | "initializer_list" | "array" | "bitset" | "map"
                | "unordered_map"
                    if template =>
                {
                    self.nesting += 1;
                    let kind = self.container(&name);
                    self.nesting -= 1;
                    if kind.is_err() {
                        self.half = false;
                    }
                    kind?
                }
                "shared_ptr" | "unique_ptr" | "function" | "pair" | "numeric_limits" => ANY,
                "string" | "csubstr" => self.out.types.add(Kind::Text),
                _ if enumeration || self.out.enum_types.contains(&last) => ANY,
                _ => match self.out.aliases.get(&last) {
                    Some(kind) => *kind,
                    None => self.out.types.add(Kind::Record(last)),
                },
            };
            if self.is("<") && !self.skip_template() {
                return self.fail("not a type");
            }
            // `std::vector<int32>::iterator`
            while self.eat("::") {
                self.name()?;
                result.kind = ANY;
                result.known = Known::Nothing;
            }
        }
        if let Some(ty) = plain
            && ty != Ty::Any
        {
            result.kind = self.out.types.add(Kind::Num(ty));
        }
        Ok(result)
    }

    /// The arguments of a list or map type.
    fn container(&mut self, name: &str) -> Result<TypeId> {
        self.need("<")?;
        if name == "bitset" {
            let length = self.length()?;
            let of = self.out.types.add(Kind::Num(Ty::Bool));
            self.close_template()?;
            return Ok(self.out.types.add(Kind::Sized(of, length)));
        }
        let first = self.parse_type()?;
        let mut of = first.held();
        let mut kind = if name == "set" { Kind::Set(of) } else { Kind::List(of) };
        if self.eat(",") {
            if name == "array" {
                kind = Kind::Sized(of, self.length()?);
            } else {
                let order = match self.out.types.kind(of) {
                    _ if name != "map" => Order::None,
                    Kind::Text => Order::Text,
                    Kind::Num(Ty::Int(64, false)) => Order::Unsigned,
                    _ if first.known == Known::Num(Ty::Int(64, false)) => Order::Unsigned,
                    _ => Order::Number,
                };
                of = self.parse_type()?.held();
                kind = Kind::Map(of, order);
            }
        }
        self.close_template()?;
        Ok(self.out.types.add(kind))
    }

    fn length(&mut self) -> Result<u32> {
        // Above the level of `>` and `>>`.
        let length = self.binary(8)?;
        self.out.lengths.push(length);
        Ok(self.out.lengths.len() as u32 - 1)
    }

    fn close_template(&mut self) -> Result<()> {
        if self.is(">>") {
            self.half = !self.half;
            self.at += !self.half as usize;
            return Ok(());
        }
        self.need(">")
    }

    /// What the pointer whose `<` is next points to, if that is a struct.
    fn pointed(&self) -> Known {
        let mut at = 1;
        while matches!(self.ahead(at), Some(Tok::Name(n)) if matches!(self.names.text(n), "const" | "struct" | "class"))
        {
            at += 1;
        }
        match (self.ahead(at), self.ahead(at + 1)) {
            (Some(Tok::Name(class)), Some(Tok::P(">" | ">>"))) if self.out.classes.contains_key(&class) => {
                Known::Class(class, true)
            }
            _ => Known::Nothing,
        }
    }

    fn known_of(&self, ty: &Type) -> Known {
        self.known_variable(ty, ty.kind, ty.pointer)
    }

    /// The same for a variable, whose `[3]` made another `kind` of the type.
    fn known_variable(&self, ty: &Type, kind: TypeId, pointer: bool) -> Known {
        match ty.known {
            Known::Nothing => self.known_type(if kind == ANY { ty.kind } else { kind }, pointer),
            known if !pointer && kind == ty.kind => known,
            _ => Known::Nothing,
        }
    }

    /// Whether a variable is a struct or list itself, and its number.
    pub(crate) fn held_number(&self, slot: u16) -> Option<(bool, Ty)> {
        self.scopes.iter().flat_map(|s| s.values()).find_map(|v| match v {
            Var::Slot(s, own, number) if *s == slot => Some((*own, *number)),
            _ => None,
        })
    }

    /// How a number of this type is stored; anything else stays as it is.
    fn number(&self, ty: TypeId) -> Ty {
        match self.out.types.kind(ty) {
            Kind::Num(ty) => ty,
            _ => Ty::Any,
        }
    }

    /// Whether the name here is that of a function and not of a variable.
    fn is_function(&mut self) -> bool {
        while matches!(self.peek(), Some(Tok::P("::"))) {
            self.at += 1;
        }
        while let (Some(Tok::Name(_)), Some(Tok::P("::"))) = (self.peek(), self.ahead(1)) {
            self.at += 2;
        }
        self.is("~") || self.word() == "operator" || self.ahead(1) == Some(Tok::P("("))
    }

    fn parse_type(&mut self) -> Result<Type> {
        let mut ty = self.type_name()?;
        loop {
            if self.eat("*") {
                ty.pointer = true;
            } else if self.eat("&") {
                ty.reference = true;
            } else if !self.eat_word("const") && !self.eat_word("inline") {
                return Ok(ty);
            }
        }
    }

    fn is_type(&self, name: Sym) -> bool {
        let text = self.names.text(name);
        Self::plain_type(text).is_some()
            || self.out.enum_types.contains(&name)
            || self.out.classes.contains_key(&name)
            || self.out.aliases.contains_key(&name)
            || text.starts_with("TBL_")
            || matches!(text, "const" | "struct" | "enum" | "std" | "void")
    }

    /// Whether a statement that starts here declares a variable.
    fn at_declaration(&mut self) -> bool {
        let Some(Tok::Name(first)) = self.peek() else { return false };
        if self.scopes.iter().any(|s| s.contains_key(&first)) {
            return false;
        }
        if matches!(self.word(), "const" | "static" | "struct" | "enum" | "constexpr") {
            return true;
        }
        let start = self.at;
        let found = self.parse_type().is_ok()
            && (matches!(self.peek(), Some(Tok::Name(_)))
                && matches!(self.ahead(1), Some(Tok::P("=" | ";" | "," | "[" | "{" | "(" | ":")))
                || self.names.text(first) == "auto" && self.is("["));
        self.at = start;
        found
    }

    // Statements.

    fn block(&mut self) -> Result<Vec<Stmt>> {
        self.scopes.push(HashMap::new());
        let mut out = Vec::new();
        while !self.eat("}") {
            if self.peek().is_none() {
                return self.fail("the file ends inside a function");
            }
            self.statement(&mut out)?;
        }
        self.scopes.pop();
        Ok(out)
    }

    fn single(&mut self) -> Result<Stmt> {
        let mut out = Vec::new();
        self.scopes.push(HashMap::new());
        self.statement(&mut out)?;
        self.scopes.pop();
        Ok(if out.len() == 1 { out.remove(0) } else { Stmt::Block(out) })
    }

    /// `= "text"`, `= {}`, `= {0}` or `= {"text"` is next.
    fn starts_with_text(&self) -> bool {
        let next = |n: usize| self.tokens.get(self.at + n).map(|t| &t.tok);
        let is = |n: usize, sign: &str| matches!(next(n), Some(Tok::P(s)) if *s == sign);
        self.is("=")
            && (matches!(next(1), Some(Tok::Str(_)))
                || is(1, "{")
                    && (is(2, "}")
                        || matches!(next(2), Some(Tok::Str(_)))
                        || matches!(next(2), Some(Tok::Int(0))) && is(3, "}")))
    }

    /// `= {` with a number or nothing in it is next.
    fn starts_empty(&self) -> bool {
        let next = |n: usize| self.tokens.get(self.at + n).map(|t| &t.tok);
        !matches!(next(1), Some(Tok::Str(_))) && !matches!(next(2), Some(Tok::Str(_)))
    }

    /// What follows the name in a declaration.
    fn initial(&mut self, mut ty: TypeId) -> Result<(TypeId, Option<Expr>)> {
        let mut sizes = Vec::new();
        while self.eat("[") {
            sizes.push(if self.is("]") { Expr::Int(0) } else { self.expression()? });
            self.need("]")?;
        }
        let kind = self.out.types.kind(ty);
        let bytes = kind == Kind::Num(Ty::Int(8, false)) && self.starts_with_text() && !self.starts_empty();
        if (kind == Kind::Num(Ty::Int(8, true)) || bytes)
            && (!self.is("=") || (self.starts_with_text() && !matches!(sizes[..], [Expr::Int(0)])))
            && let Some(size) = sizes.pop()
        {
            self.out.lengths.push(size);
            ty = self.out.types.add(Kind::Chars(self.out.lengths.len() as u32 - 1));
        }
        for size in sizes.into_iter().rev() {
            self.out.lengths.push(size);
            ty = self.out.types.add(Kind::Sized(ty, self.out.lengths.len() as u32 - 1));
        }
        let value = if self.eat("=") {
            let value = self.assignment()?;
            // Such a text starts empty anyway.
            let empty = matches!(self.out.types.kind(ty), Kind::Chars(_)) && matches!(value, Expr::List(_));
            (!empty).then_some(value)
        } else if self.is("{") {
            Some(self.primary()?)
        } else if self.eat("(") {
            let line = self.line();
            let mut list = self.list_until(")")?;
            // `std::vector<int32> list(5)`
            if let Kind::List(_) | Kind::Map(..) = self.out.types.kind(ty)
                && !list.is_empty()
            {
                let made = self.names.add("list from");
                return Ok((ty, Some(Expr::Call(made, list, line))));
            }
            Some(if list.len() == 1 { list.remove(0) } else { Expr::List(list) })
        } else {
            None
        };
        Ok((ty, value))
    }

    fn declaration(&mut self, out: &mut Vec<Stmt>) -> Result<u16> {
        let line = self.line();
        let mut keeps = false;
        while matches!(self.word(), "static" | "const") {
            keeps |= self.word() == "static";
            self.at += 1;
        }
        let automatic = self.word() == "auto";
        let ty = self.parse_type()?;
        // Only a type.
        if self.is(";") {
            return Ok(0);
        }
        // A reference to a struct is the struct itself, not a copy, and one
        // to a number is a pointer that is never written as one.
        let mut held = if ty.reference { ANY } else { ty.held() };
        let mut start_of_list = true;
        loop {
            let name = self.name()?;
            let start = self.at;
            let slot = self.slots;
            self.slots += 1;
            let pointer = if start_of_list { ty.pointer } else { held == ANY };
            let (kind, value) = self.initial(held)?;
            let own = self.out.types.inside(kind);
            let known = match &value {
                Some(value) if automatic => self.known(value),
                _ => self.known_variable(&ty, kind, pointer),
            };
            if keeps {
                self.at -= 1;
                let global = self.hidden("static");
                self.at += 1;
                debug_assert!(start <= self.at);
                self.out.known_names.insert(global, known);
                self.out.globals.push(Global { name: global, ty: kind, value });
                self.scopes.last_mut().expect("in a function").insert(name, Var::Static(global));
            } else {
                self.known.insert(slot, known);
                let number = self.number(kind);
                if self.is_chars(&ty) || matches!(self.out.types.kind(kind), Kind::Chars(_)) {
                    self.chars.insert(slot);
                }
                self.scopes.last_mut().expect("in a function").insert(name, Var::Slot(slot, own, number));
                // The length of a list can come from what it starts with.
                if !matches!(self.out.types.kind(kind), Kind::Any | Kind::Sized(..)) {
                    self.held.insert(slot, kind);
                }
                out.push(Stmt::Declare { slot, ty: kind, value, line });
            }
            if !self.eat(",") {
                return Ok(slot);
            }
            start_of_list = false;
            held = ty.kind;
            while self.eat("*") || self.eat("&") {
                held = ANY;
            }
        }
    }

    fn statement(&mut self, out: &mut Vec<Stmt>) -> Result<()> {
        if self.eat(";") {
            return Ok(());
        }
        // `[[fallthrough]];`
        if self.is("[") {
            self.skip_pair();
            return Ok(());
        }
        if self.eat("{") {
            let block = self.block()?;
            out.push(Stmt::Block(block));
            return Ok(());
        }
        let line = self.line();
        match self.word().to_owned().as_str() {
            "if" => {
                self.at += 1;
                self.eat_word("constexpr");
                self.need("(")?;
                self.scopes.push(HashMap::new());
                let mut before = Vec::new();
                let mut test = None;
                if self.at_declaration() {
                    let slot = self.declaration(&mut before)?;
                    if !self.eat(";") {
                        test = Some(Expr::Local(slot));
                    }
                }
                let test = match test {
                    Some(test) => test,
                    None => {
                        let first = self.expression()?;
                        if self.eat(";") {
                            before.push(Stmt::Expr(first, line));
                            self.expression()?
                        } else {
                            first
                        }
                    }
                };
                self.need(")")?;
                let yes = self.single()?;
                let no = if self.eat_word("else") { Some(Box::new(self.single()?)) } else { None };
                self.scopes.pop();
                let stmt = Stmt::If(test, Box::new(yes), no, line);
                if before.is_empty() {
                    out.push(stmt);
                } else {
                    before.push(stmt);
                    out.push(Stmt::Block(before));
                }
            }
            "while" => {
                self.at += 1;
                self.need("(")?;
                let test = self.expression()?;
                self.need(")")?;
                let body = self.single()?;
                out.push(Stmt::While(test, Box::new(body)));
            }
            "do" => {
                self.at += 1;
                let body = self.single()?;
                if !self.eat_word("while") {
                    return self.fail("expected while");
                }
                self.need("(")?;
                let test = self.expression()?;
                self.need(")")?;
                self.eat(";");
                out.push(Stmt::DoWhile(Box::new(body), test));
            }
            "for" => {
                self.at += 1;
                self.need("(")?;
                self.scopes.push(HashMap::new());
                let mut start = Vec::new();
                if self.at_declaration() {
                    let back = self.at;
                    let ty = self.parse_type()?;
                    // `auto& [key, value]`
                    let mut parts = Vec::new();
                    if self.eat("[") {
                        while !self.eat("]") {
                            parts.push(self.name()?);
                            self.eat(",");
                        }
                    }
                    let name = if parts.is_empty() { self.name()? } else { 0 };
                    if self.eat(":") {
                        let over = self.expression()?;
                        self.need(")")?;
                        let slot = self.slots;
                        self.slots += 1;
                        let known = match (self.known_of(&ty), self.known(&over)) {
                            (Known::Nothing, Known::Held(kind))
                                if matches!(self.out.types.kind(kind), Kind::Map(..)) =>
                            {
                                Known::Nothing
                            }
                            (Known::Nothing, over) if parts.is_empty() => self.known_entry(over),
                            (known, _) => known,
                        };
                        self.known.insert(slot, known);
                        let own = !ty.reference && !ty.pointer && self.out.types.inside(ty.kind);
                        let first = [self.names.add("first"), self.names.add("second")];
                        let scope = self.scopes.last_mut().expect("just added");
                        if parts.is_empty() {
                            scope.insert(name, Var::Slot(slot, own, Ty::Any));
                        }
                        for (part, field) in parts.into_iter().zip(first) {
                            scope.insert(part, Var::Part(slot, field));
                        }
                        let body = self.single()?;
                        self.scopes.pop();
                        out.push(Stmt::Each(slot, over, Box::new(body)));
                        return Ok(());
                    }
                    self.at = back;
                    self.declaration(&mut start)?;
                } else if !self.is(";") {
                    start.push(Stmt::Expr(self.expression()?.dropped(), line));
                }
                self.need(";")?;
                let test = if self.is(";") { None } else { Some(self.expression()?) };
                self.need(";")?;
                let step = if self.is(")") { None } else { Some(self.expression()?.dropped()) };
                self.need(")")?;
                let body = self.single()?;
                self.scopes.pop();
                let start = if start.len() == 1 { start.remove(0) } else { Stmt::Block(start) };
                out.push(Stmt::For(Box::new(start), test, step, Box::new(body)));
            }
            "switch" => {
                self.at += 1;
                self.need("(")?;
                let value = self.expression()?;
                self.need(")")?;
                self.need("{")?;
                self.scopes.push(HashMap::new());
                let (mut labels, mut body) = (Vec::new(), Vec::new());
                while !self.eat("}") {
                    if self.eat_word("case") {
                        let label = self.ternary()?;
                        self.need(":")?;
                        labels.push((Some(label), body.len()));
                    } else if self.word() == "default" && self.ahead(1) == Some(Tok::P(":")) {
                        self.at += 2;
                        labels.push((None, body.len()));
                    } else if self.peek().is_none() {
                        return self.fail("the file ends inside a switch");
                    } else {
                        self.statement(&mut body)?;
                    }
                }
                self.scopes.pop();
                out.push(Stmt::Switch(Box::new(Switch { value, labels, body, jumps: OnceLock::new() })));
            }
            "return" => {
                self.at += 1;
                let value = if self.is(";") { None } else { Some(self.expression()?) };
                self.need(";")?;
                out.push(Stmt::Return(value, line));
            }
            "break" => {
                self.at += 1;
                self.need(";")?;
                out.push(Stmt::Break);
            }
            "continue" => {
                self.at += 1;
                self.need(";")?;
                out.push(Stmt::Continue);
            }
            // Nothing here throws anything that rules could catch.
            "try" => {
                self.at += 1;
                self.need("{")?;
                let block = self.block()?;
                out.push(Stmt::Block(block));
                while self.eat_word("catch") {
                    self.skip_pair();
                    self.skip_pair();
                }
            }
            "goto" | "throw" | "using" | "delete" | "case" | "default" | "asm" => {
                let word = self.word().to_owned();
                return self.fail(format!("{word} is not supported here"));
            }
            _ if self.at_declaration() => {
                self.declaration(out)?;
                self.need(";")?;
            }
            _ => {
                let mut value = self.expression()?.dropped();
                self.need(";")?;
                // `node >> number;` reads the value of a table entry.
                if let Expr::Binary(Op::Shr, both) = value {
                    let (node, place) = *both;
                    let [read, text] = ["from_chars", "val"].map(|n| self.names.add(n));
                    let text = Expr::Method(Box::new(node), text, Vec::new(), line);
                    value = Expr::Call(read, vec![text, Expr::Address(Box::new(place))], line);
                }
                out.push(Stmt::Expr(value, line));
            }
        }
        Ok(())
    }

    // Expressions.

    fn list_until(&mut self, close: &str) -> Result<Vec<Expr>> {
        let mut out = Vec::new();
        while !self.eat(close) {
            if !out.is_empty() {
                self.need(",")?;
                if self.eat(close) {
                    break;
                }
            }
            out.push(self.assignment()?);
        }
        Ok(out)
    }

    fn expression(&mut self) -> Result<Expr> {
        let mut left = self.assignment()?;
        while self.eat(",") {
            left = Expr::Then(Box::new((left, self.assignment()?)));
        }
        Ok(left)
    }

    fn is_chars(&self, ty: &Type) -> bool {
        ty.pointer && matches!(self.number(ty.kind), Ty::Int(8, _))
    }

    /// `text + 3` is a place in a text if it is a pointer, and a longer text
    /// if it is a `std::string`.
    fn computed(&self, op: Op, both: Box<(Expr, Expr)>) -> Expr {
        match (op, &both.0) {
            (Op::Add, Expr::Local(slot)) if self.chars.contains(slot) => {
                Expr::Address(Box::new(Expr::Index(Box::new(both.0), Box::new(both.1))))
            }
            _ => self.operation(op, both),
        }
    }

    fn assignment(&mut self) -> Result<Expr> {
        let left = self.ternary()?;
        let Some(Tok::P(p)) = self.peek() else { return Ok(left) };
        let op = match p {
            "=" => None,
            "+=" => Some(Op::Add),
            "-=" => Some(Op::Sub),
            "*=" => Some(Op::Mul),
            "/=" => Some(Op::Div),
            "%=" => Some(Op::Rem),
            "&=" => Some(Op::And),
            "|=" => Some(Op::Or),
            "^=" => Some(Op::Xor),
            "<<=" => Some(Op::Shl),
            ">>=" => Some(Op::Shr),
            _ => return Ok(left),
        };
        self.at += 1;
        let mut right = self.assignment()?;
        if let Expr::Local(slot) = left {
            let held = self.held_number(slot);
            let empty = matches!(&right, Expr::List(list) if list.is_empty());
            match held {
                // `x = {}` clears a struct.
                Some((true, _)) if op.is_none() && empty => {
                    let place = Expr::Deref(Box::new(left));
                    return Ok(Expr::Assign(None, Box::new((place, Expr::Null))));
                }
                Some((true, _)) if op.is_none() => right = Expr::Copy(Box::new(right)),
                Some((_, ty @ (Ty::Int(..) | Ty::Bool | Ty::Single))) => {
                    let value = match op {
                        Some(op) => self.operation(op, Box::new((Expr::Local(slot), right))),
                        None => right,
                    };
                    return Ok(Expr::Assign(None, Box::new((left, to(ty, value)))));
                }
                _ if op == Some(Op::Add) && self.chars.contains(&slot) => {
                    let place = self.computed(Op::Add, Box::new((Expr::Local(slot), right)));
                    return Ok(Expr::Assign(None, Box::new((left, place))));
                }
                _ => {}
            }
        }
        // `x = {}` clears a struct and sets a number to 0.
        if matches!(&right, Expr::List(list) if list.is_empty()) {
            right = Expr::Null;
        }
        if let Expr::Local(_) = left {
            return Ok(Expr::Assign(op, Box::new((left, right))));
        }
        Ok(self.changed(op, left, right))
    }

    fn ternary(&mut self) -> Result<Expr> {
        let test = self.binary(0)?;
        if !self.eat("?") {
            return Ok(test);
        }
        let yes = self.assignment()?;
        self.need(":")?;
        let no = self.assignment()?;
        Ok(self.picked(test, yes, no))
    }

    fn binary(&mut self, least: u8) -> Result<Expr> {
        let mut left = self.unary()?;
        while let Some(Tok::P(p)) = self.peek() {
            let (level, op) = match p {
                "||" => (1, None),
                "&&" => (2, None),
                "|" => (3, Some(Op::Or)),
                "^" => (4, Some(Op::Xor)),
                "&" => (5, Some(Op::And)),
                "==" => (6, Some(Op::Eq)),
                "!=" => (6, Some(Op::Ne)),
                "<" => (7, Some(Op::Lt)),
                ">" => (7, Some(Op::Gt)),
                "<=" => (7, Some(Op::Le)),
                ">=" => (7, Some(Op::Ge)),
                "<<" => (8, Some(Op::Shl)),
                ">>" => (8, Some(Op::Shr)),
                "+" => (9, Some(Op::Add)),
                "-" => (9, Some(Op::Sub)),
                "*" => (10, Some(Op::Mul)),
                "/" => (10, Some(Op::Div)),
                "%" => (10, Some(Op::Rem)),
                _ => break,
            };
            if level <= least {
                break;
            }
            self.at += 1;
            let both = Box::new((left, self.binary(level)?));
            left = match op {
                Some(op) => self.computed(op, both),
                None if p == "||" => Expr::Either(both),
                None => Expr::Both(both),
            };
        }
        Ok(left)
    }

    /// `(type)` at the current place, if that is what stands there.
    fn cast(&mut self) -> Option<Type> {
        let start = self.at;
        if let (Some(Tok::P("(")), Some(Tok::Name(name))) = (self.peek(), self.ahead(1))
            && !self.scopes.iter().any(|s| s.contains_key(&name))
        {
            self.at += 1;
            let known = self.is_type(name);
            if let Ok(ty) = self.parse_type()
                && (known || ty.pointer)
                && self.eat(")")
                && !matches!(self.peek(), Some(Tok::P(")" | ";" | "," | "?" | ":" | "=" | "." | "->")) | None)
            {
                return Some(ty);
            }
        }
        self.at = start;
        None
    }

    /// A value after a cast.
    fn converted(&self, ty: &Type, value: Expr) -> Expr {
        match self.out.types.kind(ty.kind) {
            Kind::Record(class) if ty.pointer => Expr::View(class, Box::new(value)),
            _ if ty.pointer => Expr::Cast(Ty::Any, Box::new(value)),
            _ => Expr::Cast(self.number(ty.kind), Box::new(value)),
        }
    }

    fn unary(&mut self) -> Result<Expr> {
        if let Some(ty) = self.cast() {
            let value = self.unary()?;
            return Ok(self.converted(&ty, value));
        }
        let Some(Tok::P(p)) = self.peek() else { return self.postfix() };
        self.at += 1;
        Ok(match p {
            "-" => match self.unary()? {
                Expr::Int(value) => Expr::Int(-value),
                value => self.turned(Expr::Neg(Box::new(value))),
            },
            "+" => self.unary()?,
            "*" => self.dereferenced()?,
            "!" => Expr::Not(Box::new(self.unary()?)),
            "~" => {
                let value = Expr::Flip(Box::new(self.unary()?));
                self.turned(value)
            }
            "&" => Expr::Address(Box::new(self.unary()?)),
            "++" | "--" => {
                let place = self.unary()?;
                self.step(if p == "++" { 1 } else { -1 }, true, place)
            }
            _ => {
                self.at -= 1;
                return self.postfix();
            }
        })
    }

    /// What stands behind a `*`. `*(uint16*)(data + 2)` takes two bytes.
    fn dereferenced(&mut self) -> Result<Expr> {
        let line = self.line();
        let Some(ty) = self.cast() else { return Ok(Expr::Deref(Box::new(self.unary()?))) };
        let value = self.unary()?;
        let Kind::Num(Ty::Int(bits @ 16.., signed)) = self.out.types.kind(ty.kind) else {
            return Ok(Expr::Deref(Box::new(self.converted(&ty, value))));
        };
        let wide = Expr::Call(self.names.add("wire"), vec![value, Expr::Int(i64::from(bits / 8))], line);
        let number = Expr::Index(Box::new(wide), Box::new(Expr::Int(0)));
        Ok(if signed { Expr::Cast(Ty::Int(bits, true), Box::new(number)) } else { number })
    }

    fn step(&self, by: i64, before: bool, place: Expr) -> Expr {
        Expr::Step { by, before, ty: self.stored_type(&place), place: Box::new(place) }
    }

    fn postfix(&mut self) -> Result<Expr> {
        let mut left = self.primary()?;
        loop {
            let line = self.line();
            if self.eat(".") || self.eat("->") {
                // Whatever a destructor frees is freed anyway.
                if self.eat("~") {
                    self.name()?;
                    self.skip_pair();
                    continue;
                }
                let name = self.name()?;
                if self.is("<") {
                    let back = self.at;
                    if !self.skip_template() || !self.is("(") {
                        self.at = back;
                    }
                }
                left = if self.eat("(") {
                    Expr::Method(Box::new(left), name, self.list_until(")")?, line)
                } else {
                    Expr::Field(Box::new(left), name)
                };
            } else if self.eat("[") {
                let index = self.expression()?;
                self.need("]")?;
                left = Expr::Index(Box::new(left), Box::new(index));
            } else if self.eat("(") {
                left = Expr::CallValue(Box::new(left), self.list_until(")")?);
            } else if self.eat("++") {
                left = self.step(1, false, left);
            } else if self.eat("--") {
                left = self.step(-1, false, left);
            } else {
                return Ok(left);
            }
        }
    }

    fn primary(&mut self) -> Result<Expr> {
        let line = self.line();
        let Some(tok) = self.peek() else { return self.fail("the file ends inside an expression") };
        self.at += 1;
        let first = match tok {
            Tok::Int(value) => return Ok(Expr::Int(value)),
            Tok::Float(value) => return Ok(Expr::Float(value)),
            Tok::Single(value) => return Ok(Expr::Single(value)),
            Tok::Str(text) => {
                // Neighbouring strings are one, also those that stand for a
                // format.
                let mut whole = self.names.text(text).to_owned();
                loop {
                    match (self.peek(), self.ahead(1)) {
                        (Some(Tok::Str(next)), _) => {
                            whole.push_str(self.names.text(next));
                            self.at += 1;
                        }
                        // Those are macros of the prelude. All others only
                        // give the console a colour.
                        (Some(Tok::Name(_)), Some(Tok::Str(_) | Tok::P("," | ")"))) => {
                            self.at += 1;
                        }
                        _ => return Ok(Expr::Str(self.names.add(&whole))),
                    }
                }
            }
            Tok::P("(") => {
                let inner = self.expression()?;
                self.need(")")?;
                return Ok(inner);
            }
            Tok::P("{") => return Ok(Expr::List(self.list_until("}")?)),
            Tok::P("::") => self.name()?,
            Tok::P("[") => {
                self.at -= 1;
                return self.lambda();
            }
            Tok::P(p) => {
                self.at -= 1;
                return self.fail(format!("unexpected {p}"));
            }
            Tok::Name(name) => name,
        };
        match self.names.text(first).to_owned().as_str() {
            "nullptr" | "NULL" => return Ok(Expr::Null),
            "true" => return Ok(Expr::Int(1)),
            // `std::string::npos` is what `find` gives for nothing.
            "std" | "string"
                if let Some(ahead) = (1..4)
                    .step_by(2)
                    .find(|n| matches!(self.ahead(*n), Some(Tok::Name(name)) if self.names.text(name) == "npos")) =>
            {
                self.at += ahead + 1;
                return Ok(Expr::Int(-1));
            }
            // Only used to copy everything from a field on.
            "offsetof" => {
                self.skip_pair();
                return Ok(Expr::Int(0));
            }
            "false" => return Ok(Expr::Int(0)),
            "this" => return Ok(Expr::This),
            "delete" | "throw" | "operator" => return self.fail("not supported"),
            // Sets up something in a place that is there already.
            "new" if self.is("(") => {
                self.at += 1;
                let place = self.expression()?;
                self.need(")")?;
                self.type_name()?;
                if self.is("(") {
                    self.skip_pair();
                }
                return Ok(place);
            }
            "new" => {
                let ty = self.type_name()?;
                if self.eat("[") {
                    let count = self.expression()?;
                    self.need("]")?;
                    return Ok(Expr::New(ty.kind, Some(Box::new(count))));
                }
                let args = if self.eat("(") { self.list_until(")")? } else { Vec::new() };
                return Ok(match self.out.types.kind(ty.kind) {
                    Kind::Record(class) => Expr::Make { class, args, stays: true },
                    _ => Expr::New(ty.kind, None),
                });
            }
            "aCalloc" | "aMalloc" | "ers_alloc" | "CREATE" | "RECREATE" if self.is("(") => {
                let back = self.at;
                if let Ok(value) = self.allocation(first) {
                    return Ok(value);
                }
                self.at = back;
            }
            "static_cast" | "reinterpret_cast" | "const_cast" | "dynamic_cast" => {
                self.need("<")?;
                let ty = self.parse_type()?;
                self.need(">")?;
                self.need("(")?;
                let value = self.expression()?;
                self.need(")")?;
                return Ok(self.converted(&ty, value));
            }
            "va_start" => {
                self.need("(")?;
                let list = self.assignment()?;
                self.need(",")?;
                self.name()?;
                self.need(")")?;
                return Ok(Expr::Assign(None, Box::new((list, Expr::Arguments(self.rest)))));
            }
            "va_arg" => {
                self.need("(")?;
                let list = self.assignment()?;
                self.need(",")?;
                self.parse_type()?;
                self.need(")")?;
                return Ok(Expr::NextArgument(Box::new(list)));
            }
            "sizeof" => {
                if matches!(self.ahead(1), Some(Tok::Name(n)) if self.is_type(n)) {
                    let back = self.at;
                    self.at += 1;
                    if let Ok(ty) = self.parse_type()
                        && self.eat(")")
                    {
                        return Ok(if ty.pointer { Expr::Int(8) } else { Expr::SizeOfType(ty.kind) });
                    }
                    self.at = back;
                }
                let value = if self.eat("(") {
                    let value = self.expression()?;
                    self.need(")")?;
                    value
                } else {
                    self.unary()?
                };
                if let Expr::Local(slot) = value
                    && let Some(ty) = self.held.get(&slot)
                {
                    return Ok(Expr::SizeOfType(*ty));
                }
                return Ok(Expr::SizeOf(Box::new(value)));
            }
            _ => {}
        }
        let mut path = vec![first];
        let mut made = None;
        loop {
            if self.is("::") {
                self.at += 1;
                path.push(self.name()?);
            } else if self.is("<") {
                let back = self.at;
                // The type may be written `<struct clan>`.
                let named =
                    matches!(self.ahead(1), Some(Tok::Name(n)) if matches!(self.names.text(n), "struct" | "class"));
                let inner = self.ahead(1 + usize::from(named));
                if self.skip_template() && (self.is("(") || self.is("::") || self.is("{")) {
                    made = match inner {
                        Some(Tok::Name(n)) => Some(n),
                        _ => None,
                    };
                    continue;
                }
                self.at = back;
                break;
            } else {
                break;
            }
        }
        let name = *path.last().expect("at least one name");
        let text = self.names.text(name).to_owned();
        // `std::bitset<SCB_MAX> {}`
        if matches!(text.as_str(), "vector" | "bitset") && self.is("(") {
            self.skip_pair();
            return Ok(Expr::List(Vec::new()));
        }
        if matches!(text.as_str(), "bitset" | "vector" | "array") && self.eat("{") {
            return Ok(Expr::List(self.list_until("}")?));
        }
        if let (Some(ty), true) = (Self::plain_type(&text), self.is("(")) {
            self.at += 1;
            let value = self.expression()?;
            self.need(")")?;
            return Ok(Expr::Cast(ty, Box::new(value)));
        }
        if matches!(text.as_str(), "make_unique" | "make_shared")
            && let Some(class) = made
        {
            self.need("(")?;
            return Ok(Expr::Make { class, args: self.list_until(")")?, stays: true });
        }
        if self.is("{") && self.out.classes.contains_key(&name) {
            self.at += 1;
            return Ok(Expr::Make { class: name, args: self.list_until("}")?, stays: false });
        }
        let local = self.scopes.iter().rev().find_map(|s| s.get(&name)).copied().filter(|_| path.len() == 1);
        match local {
            Some(Var::Slot(slot, ..)) => return Ok(Expr::Local(slot)),
            Some(Var::Static(name)) => return Ok(Expr::Name(name)),
            Some(Var::Part(slot, field)) => return Ok(Expr::Field(Box::new(Expr::Local(slot)), field)),
            None => {}
        }
        // `std::numeric_limits<uint32>::max()`
        if let ([.., limits, end], Some(of)) = (&path[..], made)
            && self.names.text(*limits) == "numeric_limits"
            && self.eat("(")
        {
            self.need(")")?;
            let highest = self.names.text(*end) == "max";
            return match Self::plain_type(self.names.text(of)) {
                // Only used for the damage in packets.
                None if self.names.text(of) == "decltype" => Ok(Expr::Int(limit(32, true, highest))),
                Some(Ty::Int(bits, signed)) => Ok(Expr::Int(limit(bits, signed, highest))),
                _ => self.fail("limits of this type"),
            };
        }
        if self.eat("(") {
            let mut args = self.list_until(")")?;
            // `fill_n(&table[0][0], all, value)`
            if text == "fill_n"
                && let Some(Expr::Address(first)) = args.first_mut()
            {
                let mut whole = std::mem::replace(&mut **first, Expr::Null);
                while let Expr::Index(inner, _) = whole {
                    whole = *inner;
                }
                args[0] = whole;
            }
            // `memmove(&list[a], &list[b], count * size)`
            if text == "memmove"
                && let [Expr::Address(to), Expr::Address(from), _] = &mut args[..]
                && let (Expr::Index(..), Expr::Index(..)) = (&**to, &**from)
            {
                let (to, from) = (std::mem::replace(&mut **to, Expr::Null), std::mem::replace(&mut **from, Expr::Null));
                let count = args.pop().expect("three");
                args.clear();
                for part in [to, from] {
                    if let Expr::Index(list, at) = part {
                        args.push(*list);
                        args.push(*at);
                    }
                }
                args.push(count);
                let name = self.names.add("memmove list");
                return Ok(Expr::Call(name, args, line));
            }
            // `sizeof(a) - sizeof(b)`: everything from the given field on.
            if let ("memset" | "memcpy", Some(count @ Expr::Binary(..))) = (text.as_str(), args.last())
                && has_size(count)
                && (text == "memcpy" || matches!(count, Expr::Binary(Op::Sub, _)))
            {
                let tail = self.names.add(if text == "memset" { "memset from" } else { "memcpy from" });
                return Ok(Expr::Call(tail, args, line));
            }
            return Ok(match path[..] {
                [.., class, method] if self.out.classes.contains_key(&class) => Expr::Super(class, method, args),
                _ => Expr::Call(name, args, line),
            });
        }
        Ok(Expr::Name(name))
    }
}

/// Whether a count is worked out from the size of something.
fn has_size(count: &Expr) -> bool {
    match count {
        Expr::SizeOf(_) | Expr::SizeOfType(_) => true,
        Expr::Binary(_, sides) => has_size(&sides.0) || has_size(&sides.1),
        _ => false,
    }
}

fn limit(bits: u8, signed: bool, highest: bool) -> i64 {
    match (signed, highest) {
        (false, false) => 0,
        (false, true) => i64::MAX >> (63 - i64::from(bits.min(63))),
        (true, true) => i64::MAX >> (64 - bits),
        (true, false) => i64::MIN >> (64 - bits),
    }
}

impl Parser<'_> {
    /// `[…](type name, …) { … }` at the current place. It uses the
    /// variables around it directly, whatever it says it captures.
    fn lambda(&mut self) -> Result<Expr> {
        self.skip_pair();
        self.scopes.push(HashMap::new());
        let mut params = Vec::new();
        if self.eat("(") {
            while !self.eat(")") {
                if !params.is_empty() {
                    self.need(",")?;
                }
                let ty = self.parse_type()?;
                let number = if ty.pointer || ty.reference { Ty::Any } else { self.number(ty.kind) };
                params.push((self.slots, number));
                self.known.insert(self.slots, self.known_of(&ty));
                if let Some(Tok::Name(name)) = self.peek() {
                    self.at += 1;
                    let own = !ty.pointer && !ty.reference && self.out.types.inside(ty.kind);
                    self.scopes.last_mut().expect("just added").insert(name, Var::Slot(self.slots, own, number));
                }
                self.slots += 1;
            }
        }
        if self.eat("->") {
            self.parse_type()?;
        }
        self.need("{")?;
        let body = self.block()?;
        self.scopes.pop();
        self.out.lambdas.push(Lambda { params, slots: self.slots, body });
        Ok(Expr::Lambda(self.out.lambdas.len() as u32 - 1))
    }

    fn sized_type(&mut self) -> Result<TypeId> {
        if !self.eat_word("sizeof") {
            return self.fail("no type");
        }
        self.need("(")?;
        let ty = self.parse_type()?;
        self.need(")")?;
        Ok(ty.held())
    }

    /// `aCalloc(count, sizeof(type))`, `ers_alloc(pool, type)` and
    /// `CREATE(variable, type, count)`.
    fn allocation(&mut self, name: Sym) -> Result<Expr> {
        self.need("(")?;
        let mut place = None;
        let (ty, count) = match self.names.text(name) {
            "ers_alloc" => {
                self.assignment()?;
                self.need(",")?;
                (self.parse_type()?.held(), None)
            }
            "CREATE" | "RECREATE" => {
                place = Some(self.assignment()?);
                self.need(",")?;
                let ty = self.parse_type()?.held();
                self.need(",")?;
                (ty, Some(self.assignment()?))
            }
            "aCalloc" => {
                // Some places have the two the other way round.
                let start = self.at;
                if let Ok(ty) = self.sized_type()
                    && self.eat(",")
                {
                    (ty, Some(self.assignment()?))
                } else {
                    self.at = start;
                    let count = self.assignment()?;
                    self.need(",")?;
                    (self.sized_type()?, Some(count))
                }
            }
            _ => match self.sized_type() {
                Ok(ty) => (ty, None),
                // Room for a text.
                Err(_) => {
                    self.assignment()?;
                    (self.out.types.add(Kind::Text), None)
                }
            },
        };
        self.need(")")?;
        let count = count.filter(|c| !matches!(c, Expr::Int(1)) || self.names.text(name) == "RECREATE");
        if let (Some(place), Some(count), "RECREATE") = (&place, &count, self.names.text(name)) {
            let resize = self.names.add("resize");
            let grown = Expr::Method(Box::new(place.clone()), resize, vec![count.clone()], self.line());
            let grown = Expr::Then(Box::new((grown, place.clone())));
            let made = Expr::New(ty, Some(Box::new(count.clone())));
            let value = Expr::Pick(Box::new((place.clone(), grown, made)));
            return Ok(Expr::Assign(None, Box::new((place.clone(), value))));
        }
        let made = Expr::New(ty, count.map(Box::new));
        Ok(match place {
            Some(place) => Expr::Assign(None, Box::new((place, made))),
            None => made,
        })
    }

    /// All tokens as one value, or nothing if they are something else.
    pub fn whole_value(&mut self) -> Option<Expr> {
        self.scopes = vec![HashMap::new()];
        let value = self.ternary().ok()?;
        (self.at == self.tokens.len()).then_some(value)
    }
}
