//! All rules together, with every name looked up.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use crate::ast::{Expr, Function, Stmt, Ty};
use crate::lex::{Macros, Tok, Token};
use crate::library;
use crate::names::{Names, Sym};
use crate::parse::{Parsed, Parser};
use crate::store::{Kind, Layout, Node, Obj, Plain, Slot, TypeId, Types};
use crate::vm::{Frame, State, Value};
use crate::{Error, Host, Result};

/// What the host brings.
pub struct Options<'a> {
    /// Functions, called by their place here. `Class::name` is a method and
    /// gets its object as the first argument.
    pub natives: &'a [&'a str],
    /// `struct.field` that the host keeps itself, see [`Host::read`].
    pub hosted: &'a [&'a str],
    /// Set before the first file is read.
    pub defines: &'a [(&'a str, i64)],
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum Meaning {
    Unknown,
    Value(Value),
    Global(u32),
    Function,
}

/// What rules use that neither they nor the host define.
#[derive(Debug, Default)]
pub struct Gaps {
    pub functions: BTreeSet<String>,
    pub fields: BTreeSet<String>,
    pub names: BTreeSet<String>,
}

impl Gaps {
    pub fn is_empty(&self) -> bool {
        self.functions.is_empty() && self.fields.is_empty() && self.names.is_empty()
    }
}

/// A method of a class: one of the rules or one of the host.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Method {
    Rule(u32),
    Native(u32),
}

pub struct Program {
    names: Names,
    pub(crate) meanings: Vec<Meaning>,
    pub(crate) natives: Vec<Option<u32>>,
    pub(crate) library: Vec<Option<library::Function>>,
    pub(crate) named_methods: Vec<Option<library::Named>>,
    pub(crate) by_name: HashMap<Sym, Vec<u32>, Plain>,
    pub(crate) functions: Vec<Function>,
    methods: HashMap<(Sym, Sym), Vec<Method>, Plain>,
    /// Methods that are declared apart from their code: the first of each name.
    pub(crate) declared: HashMap<(Sym, Sym), u32, Plain>,
    pub(crate) constructors: HashMap<Sym, Vec<u32>, Plain>,
    pub(crate) destructors: HashMap<Sym, u32, Plain>,
    pub(crate) parsed: Parsed,
    pub(crate) types: Types,
    /// Fields of pairs and of tables.
    pub(crate) first: Sym,
    pub(crate) second: Sym,
    pub(crate) data: Sym,
    /// The buffer that packets are put together in.
    pub(crate) scratch: Option<Sym>,
    /// False while skills and tables are set up.
    pub(crate) ready: bool,
    /// The lengths of lists are known.
    pub(crate) sized: bool,
    skills: HashMap<u32, Obj, Plain>,
    /// Variables of the rules that no map changes.
    pub(crate) tables: HashMap<u32, Value, Plain>,
    objects: Arc<Vec<Slot>>,
    files: Vec<String>,
}

/// Gives what a file declares `static` a name of its own if another file has
/// something private of that name. `private` keeps where each name came first.
fn own_names(tokens: &mut [Token], file: &str, names: &mut Names, private: &mut HashMap<Sym, String>) {
    let mut depth = 0;
    let mut declares = false;
    let mut taken = HashMap::<Sym, Sym>::default();
    for (at, token) in tokens.iter().enumerate() {
        match &token.tok {
            Tok::P("{" | "(" | "[") => depth += 1,
            Tok::P("}" | ")" | "]") => depth -= 1,
            Tok::P(";") if depth == 0 => declares = false,
            Tok::Name(name) if depth == 0 => {
                if names.text(*name) == "static" {
                    declares = true;
                } else if declares && let Some(Tok::P("[" | "=" | ";" | "(")) = tokens.get(at + 1).map(|t| &t.tok) {
                    declares = false;
                    let first = private.entry(*name).or_insert_with(|| file.to_owned());
                    if first != file {
                        let own = format!("{} of {file}", names.text(*name));
                        taken.insert(*name, names.add(&own));
                    }
                }
            }
            _ => {}
        }
    }
    if taken.is_empty() {
        return;
    }
    for token in tokens {
        if let Tok::Name(name) = &mut token.tok
            && let Some(own) = taken.get(name)
        {
            *name = *own;
        }
    }
}

impl Program {
    /// Reads files in this order; macros and types must come before their use.
    /// `load` then fills the tables that all maps share.
    pub fn build<H: Host>(
        files: &[(String, String)],
        options: &Options,
        mut host: H,
        load: impl FnOnce(&Program, &mut H) -> Result<()>,
    ) -> Result<Self> {
        let mut names = Names::default();
        let mut natives = Vec::new();
        for (number, native) in options.natives.iter().enumerate() {
            let name = names.add(native) as usize;
            natives.resize(natives.len().max(name + 1), None);
            natives[name] = Some(number as u32);
        }
        let (first, second, data) = (names.add("first"), names.add("second"), names.add("data"));
        let mut macros = Macros::default();
        for (name, value) in options.defines {
            macros.define(names.add(name), *value);
        }
        let mut parsed = Parsed::default();
        let mut private = HashMap::default();
        let prelude = ("prelude.hpp", include_str!("prelude.hpp"));
        let texts = files.iter().map(|(file, text)| (file.as_str(), text.as_str()));
        for (number, (file, text)) in std::iter::once(prelude).chain(texts).enumerate() {
            let keep = |name: Sym| natives.get(name as usize).is_some_and(Option::is_some);
            let mut tokens = macros.read(text, &mut names, &keep).map_err(|e| e.inside(file))?;
            if file.ends_with(".cpp") {
                own_names(&mut tokens, file, &mut names, &mut private);
            }
            Parser::new(&tokens, number as u32, &mut names, &mut parsed).file();
        }
        // Macros that stand for a value can be used by the host as well.
        let mut values = Vec::new();
        for (name, tokens) in macros.values() {
            let mut out = Vec::new();
            macros.expand_into(tokens, &mut out, &mut names, &|_| false);
            values.push((name, out));
        }
        let mut constants: Vec<(Sym, Expr)> = Vec::new();
        for (name, tokens) in &values {
            if let Some(value) = Parser::new(tokens, 0, &mut names, &mut parsed).value() {
                constants.push((*name, value));
            }
        }
        let functions = std::mem::take(&mut parsed.functions);
        let types = std::mem::take(&mut parsed.types);
        for (name, _) in library::Function::ALL {
            names.add(name);
        }
        for (name, _) in library::Named::ALL {
            names.add(name);
        }
        natives.resize(names.count(), None);
        let mut program = Self {
            meanings: vec![Meaning::Unknown; names.count()],
            library: vec![None; names.count()],
            named_methods: vec![None; names.count()],
            natives,
            by_name: HashMap::default(),
            methods: HashMap::default(),
            declared: HashMap::default(),
            constructors: HashMap::default(),
            destructors: HashMap::default(),
            functions,
            ready: false,
            sized: false,
            skills: HashMap::default(),
            tables: HashMap::default(),
            objects: Arc::default(),
            files: std::iter::once("prelude.hpp".to_owned()).chain(files.iter().map(|f| f.0.clone())).collect(),
            first,
            second,
            data,
            scratch: names.find("packet_buffer"),
            names,
            parsed,
            types,
        };
        program.link(options, constants, &mut host);
        program.make_skills(&mut host);
        load(&program, &mut host)?;
        let state = std::mem::take(host.state());
        let mut globals = state.globals;
        for (skill, obj) in &program.skills {
            globals.insert(u32::MAX - skill, Value::Obj(*obj));
        }
        program.objects = state.store.into_tables(&mut globals);
        for (skill, obj) in &mut program.skills {
            if let Some(Value::Obj(fixed)) = globals.remove(&(u32::MAX - *skill)) {
                *obj = fixed;
            }
        }
        // What was not used so far are counters and lists of each map.
        program.tables = globals;
        program.ready = true;
        Ok(program)
    }

    /// The state a map starts with.
    pub fn state(&self) -> State {
        State::with_tables(self.objects.clone())
    }

    fn is_table(&self, ty: TypeId) -> bool {
        let Kind::Record(class) = self.types.kind(ty) else { return false };
        self.text(class) == "Battle_Config" || self.extends(class, "YamlDatabase")
    }

    fn extends(&self, mut class: Sym, base: &str) -> bool {
        loop {
            if self.text(class) == base {
                return true;
            }
            match self.parsed.classes.get(&class) {
                Some(Some(next)) if *next != class => class = *next,
                _ => return false,
            }
        }
    }

    fn link<H: Host>(&mut self, options: &Options, macros: Vec<(Sym, Expr)>, host: &mut H) {
        for (name, function) in library::Function::ALL {
            self.library[self.names.find(name).expect("just added") as usize] = Some(*function);
        }
        for (name, method) in library::Named::ALL {
            self.named_methods[self.names.find(name).expect("just added") as usize] = Some(*method);
        }
        for (index, function) in self.functions.iter().enumerate() {
            if let Some(class) = function.class
                && function.body.is_none()
            {
                self.declared.entry((class, function.name)).or_insert(index as u32);
            }
            match function.class {
                None => {
                    self.by_name.entry(function.name).or_default().push(index as u32);
                    self.meanings[function.name as usize] = Meaning::Function;
                }
                Some(class) if function.name == class => {
                    self.constructors.entry(class).or_default().push(index as u32);
                }
                Some(class) if function.body.is_some() && self.names.text(function.name).starts_with('~') => {
                    self.destructors.insert(class, index as u32);
                }
                Some(class) if function.body.is_some() => {
                    self.methods.entry((class, function.name)).or_default().push(Method::Rule(index as u32));
                }
                Some(_) => {}
            }
        }
        // What could not be read is still a function, one that does nothing.
        for (name, _) in &self.parsed.skipped {
            if matches!(self.meanings[*name as usize], Meaning::Unknown) {
                self.meanings[*name as usize] = Meaning::Function;
            }
        }
        for (number, native) in options.natives.iter().enumerate() {
            if let Some((class, method)) = native.split_once("::") {
                let (class, method) = (self.names.add(class), self.names.add(method));
                self.methods.insert((class, method), vec![Method::Native(number as u32)]);
            } else if let Some(name) = self.names.find(native) {
                self.meanings[name as usize] = Meaning::Function;
            }
        }
        for index in 0..self.parsed.globals.len() {
            let name = self.parsed.globals[index].name as usize;
            // `extern` ones are not read, so the last one is the real one.
            if matches!(self.meanings[name], Meaning::Unknown | Meaning::Global(_)) {
                self.meanings[name] = Meaning::Global(index as u32);
            }
        }
        // An entry without a value is one more than the one before it.
        let enums = std::mem::take(&mut self.parsed.enums);
        for entries in &enums {
            let mut next = 0;
            for (name, value) in entries {
                if let Some(value) = value {
                    let value = self.evaluate(host, Frame::default(), value);
                    next = value.ok().and_then(|v| v.int().ok()).unwrap_or(next);
                }
                self.meanings[*name as usize] = Meaning::Value(Value::Int(next));
                next += 1;
            }
        }
        for (name, value) in macros {
            if matches!(self.meanings[name as usize], Meaning::Unknown)
                && let Ok(value @ (Value::Int(_) | Value::Float(_) | Value::Str(_))) =
                    self.evaluate(host, Frame::default(), &value)
            {
                self.meanings[name as usize] = Meaning::Value(value);
            }
        }
        // Macros can name variables, whose structs are only known now.
        *host.state() = State::default();
        self.lay_out(options, host);
        *host.state() = State::default();
    }

    /// Gives every class its fields, those of what it extends first.
    fn lay_out<H: Host>(&mut self, options: &Options, host: &mut H) {
        let lengths = std::mem::take(&mut self.parsed.lengths);
        self.types.lengths = lengths
            .iter()
            .map(|l| {
                self.evaluate(host, Frame::default(), l).and_then(|v| v.int()).unwrap_or(0).clamp(0, 1 << 17) as u32
            })
            .collect();
        self.sized = true;
        let mut own: HashMap<Sym, Vec<(Sym, TypeId)>> = HashMap::new();
        for (class, fields) in std::mem::take(&mut self.parsed.fields) {
            let list = own.entry(class).or_default();
            // The same struct can be read twice; the first one counts.
            if list.is_empty() {
                *list = fields;
            }
        }
        let mut hosted = HashMap::new();
        for (number, field) in options.hosted.iter().enumerate() {
            if let Some((class, field)) = field.split_once('.')
                && let (Some(class), Some(field)) = (self.names.find(class), self.names.find(field))
            {
                hosted.insert((class, field), number as u16 + 1);
            }
        }
        let mut classes: Vec<Sym> = own.keys().copied().collect();
        classes.sort_unstable();
        for class in classes {
            let mut line = vec![class];
            while let Some(Some(base)) = self.parsed.classes.get(line.last().expect("not empty"))
                && !line.contains(base)
            {
                line.push(*base);
            }
            let mut layout = Layout { class, ..Layout::default() };
            for class in line.iter().rev() {
                for (name, ty) in own.get(class).into_iter().flatten() {
                    layout.index.insert(*name, layout.fields.len() as u16);
                    layout.fields.push((*name, *ty));
                    let number = line.iter().find_map(|c| hosted.get(&(*c, *name)));
                    layout.hosted.push(number.copied().unwrap_or(0));
                }
            }
            self.types.by_class.insert(class, self.types.layouts.len() as u32);
            self.types.layouts.push(layout);
        }
    }

    /// Asks each skill factory in the source for the skills it lists.
    fn make_skills<H: Host>(&mut self, host: &mut H) {
        let Some(create) = self.names.find("create") else { return };
        let factories: Vec<u32> = (self.methods.iter().filter(|(k, _)| k.1 == create))
            .flat_map(|(_, list)| list)
            .filter_map(|m| if let Method::Rule(function) = m { Some(*function) } else { None })
            .collect();
        for factory in factories {
            let function = &self.functions[factory as usize];
            let labels = function.body.iter().flatten().find_map(|s| match s {
                Stmt::Switch(switch) => Some(&switch.labels),
                _ => None,
            });
            let mut made = Vec::new();
            for (label, _) in labels.into_iter().flatten() {
                let Some(label) = label else { continue };
                let Ok(id) = self.evaluate(host, Frame::default(), label).and_then(|v| v.int()) else {
                    continue;
                };
                if let Ok(Value::Obj(skill)) = self.invoke(host, factory, None, &mut [Value::Int(id)]) {
                    made.push((id as u32, skill));
                }
            }
            self.skills.extend(made);
        }
    }

    /// The object behind a variable of the rules, like `battle_config`.
    pub fn global<H: Host>(&self, host: &mut H, name: &str) -> Result<Value> {
        let name = self.names.find(name).ok_or_else(|| Error::new(format!("there is no {name}")))?;
        self.named(host, Frame::default(), name)
    }

    pub fn has_global(&self, name: &str) -> bool {
        self.names.find(name).is_some_and(|n| matches!(self.meanings[n as usize], Meaning::Global(_)))
    }

    /// Tables whose entries the rules read from files themselves.
    pub fn databases(&self) -> impl Iterator<Item = &str> {
        self.parsed.globals.iter().filter(|g| self.is_table(g.ty)).map(|g| self.text(g.name))
    }

    pub fn name(&self, text: &str) -> Option<Sym> {
        self.names.find(text)
    }

    pub fn text(&self, name: Sym) -> &str {
        self.names.text(name)
    }

    /// The value of an enum entry or a macro.
    pub fn constant(&self, name: &str) -> Option<i64> {
        match self.meanings[self.names.find(name)? as usize] {
            Meaning::Value(value) => value.int().ok(),
            _ => None,
        }
    }

    /// All names with a fixed whole value that start like this.
    pub fn constants<'a>(&'a self, start: &'a str) -> impl Iterator<Item = (&'a str, i64)> + 'a {
        self.meanings.iter().enumerate().filter_map(move |(name, meaning)| {
            let text = self.names.text(name as Sym);
            match meaning {
                Meaning::Value(Value::Int(value)) if text.starts_with(start) => Some((text, *value)),
                _ => None,
            }
        })
    }

    pub fn skills(&self) -> impl Iterator<Item = u32> {
        self.skills.keys().copied()
    }

    /// Functions that could not be read, with the reason.
    pub fn skipped(&self) -> impl Iterator<Item = (&str, &Error)> {
        self.parsed.skipped.iter().map(|(name, error)| (self.names.text(*name), error))
    }

    pub fn has(&self, function: &str) -> bool {
        self.names.find(function).is_some_and(|f| {
            self.by_name.get(&f).is_some_and(|l| l.iter().any(|f| self.functions[*f as usize].body.is_some()))
        })
    }

    /// The method of a class or of what it extends.
    pub(crate) fn find_method(&self, mut class: Sym, method: Sym, args: usize) -> Option<Method> {
        loop {
            if let Some(list) = self.methods.get(&(class, method)) {
                let fits = |m: &&Method| match m {
                    Method::Native(_) => true,
                    Method::Rule(f) => {
                        let params = &self.functions[*f as usize].params;
                        params.len() >= args || params.last().is_some_and(|p| p.rest)
                    }
                };
                return list.iter().find(fits).or(list.first()).copied();
            }
            class = (*self.parsed.classes.get(&class)?)?;
        }
    }

    /// The same for these arguments: of several functions with one name, the
    /// one whose parameters are of their classes.
    #[inline]
    pub(crate) fn choose_method<H: Host>(
        &self,
        host: &mut H,
        class: Sym,
        method: Sym,
        args: &[Value],
    ) -> Option<Method> {
        match self.methods.get(&(class, method)) {
            Some(list) if list.len() > 1 => Some(self.choose(host, list, args)),
            _ => self.find_method(class, method, args.len()),
        }
    }

    #[inline(never)]
    fn choose<H: Host>(&self, host: &mut H, list: &[Method], args: &[Value]) -> Method {
        let classes: Vec<_> = args.iter().map(|a| a.obj().ok().and_then(|o| self.class_of(host, o))).collect();
        let strange = |method: &&Method| {
            let Method::Rule(function) = method else { return (0, 0, 0) };
            let params = &self.functions[*function as usize].params;
            let fits = params.len() >= args.len() || params.last().is_some_and(|p| p.rest);
            let missing = params.iter().skip(args.len()).any(|p| p.default.is_none() && !p.rest);
            let differs = params.iter().zip(&classes).map(|(p, given)| match (p.class, *given) {
                (Some(wanted), Some(given)) if self.is_a(given, wanted) => 0,
                (Some(_), Some(_)) => 2,
                (None, Some(_)) => 1,
                _ => 0,
            });
            (u8::from(!fits) * 2 + u8::from(missing), differs.sum::<u32>(), params.len())
        };
        *list.iter().min_by_key(strange).expect("several methods")
    }

    fn is_a(&self, mut class: Sym, wanted: Sym) -> bool {
        while class != wanted {
            match self.parsed.classes.get(&class) {
                Some(Some(base)) => class = *base,
                _ => return false,
            }
        }
        true
    }

    /// The function with a body that takes this many arguments.
    pub(crate) fn overload(&self, name: Sym, args: usize, body: bool) -> Option<u32> {
        let fits = |f: &&u32| {
            let function = &self.functions[**f as usize];
            function.body.is_some() == body
                && (function.params.len() >= args || function.params.last().is_some_and(|p| p.rest))
        };
        let list = self.by_name.get(&name)?;
        list.iter().filter(fits).min_by_key(|f| self.functions[**f as usize].params.len()).copied()
    }

    pub(crate) fn describe(&self, function: &Function, line: u32) -> String {
        let file = self.files.get(function.file as usize).map_or("?", |f| f.rsplit('/').next().unwrap_or(f));
        format!("{} ({file}:{})", self.names.text(function.name), line)
    }

    /// Runs a function of the rules.
    pub fn call<H: Host>(&self, host: &mut H, name: &str, args: &mut [Value]) -> Result<Value> {
        let function = self.names.find(name).and_then(|n| self.overload(n, args.len(), true));
        let function = function.ok_or_else(|| Error::new(format!("there is no rule {name}")))?;
        self.invoke(host, function, None, args)
    }

    /// Runs a method of any object.
    pub fn method_by_name<H: Host>(&self, host: &mut H, on: Obj, name: Sym, args: &mut [Value]) -> Result<Value> {
        self.method(host, Value::Obj(on), name, args)
    }

    /// Which of the values of a struct this field is.
    pub fn place_of_field(&self, class: &str, field: Sym) -> Option<usize> {
        let layout = self.types.layout(self.names.find(class)?)?;
        self.types.layouts[layout as usize].index.get(&field).map(|i| *i as usize)
    }

    pub(crate) fn type_of_global(&self, name: Sym) -> Option<TypeId> {
        match self.meanings[name as usize] {
            Meaning::Global(index) => Some(self.parsed.globals[index as usize].ty),
            _ => None,
        }
    }

    /// The type of things without a type, for lists.
    pub fn any(&self) -> TypeId {
        crate::store::ANY
    }

    /// A temporary struct with these values for its first fields.
    pub fn record<H: Host>(&self, host: &mut H, class: Sym, values: Vec<Value>) -> Result<Value> {
        let obj = self.make(host, class, crate::Place::Temp, 0)?;
        if let Some(Node::Record { values: fields, .. }) = host.state().store.node_mut(obj.obj()?) {
            for (field, value) in fields.iter_mut().zip(values) {
                *field = value;
            }
        }
        Ok(obj)
    }

    /// Runs a method of a skill. `None` if the skill has no code at all.
    pub fn skill<H: Host>(&self, host: &mut H, skill: u32, method: &str, args: &mut [Value]) -> Option<Result<Value>> {
        let this = *self.skills.get(&skill)?;
        let class = self.class_of(host, this)?;
        let method = self.find_method(class, self.names.find(method)?, args.len())?;
        Some(self.call_method(host, this, method, args))
    }

    /// The object of a skill, for `skill_db.find(id)->impl`.
    pub fn skill_object(&self, skill: u32) -> Option<Obj> {
        self.skills.get(&skill).copied()
    }

    /// What a function needs and nobody has, including what it calls.
    pub fn gaps(&self, function: &str) -> Gaps {
        let mut walk = Walk::new(self);
        if let Some(name) = self.names.find(function) {
            walk.function(name);
        }
        walk.finish()
    }

    /// What each function itself needs and nobody has. Functions that the
    /// host or an earlier file replaces never run, so they need nothing.
    pub fn direct_gaps(&self) -> Vec<(String, Gaps)> {
        let mut run = Vec::new();
        for (name, list) in &self.by_name {
            if self.natives[*name as usize].is_some() || self.library[*name as usize].is_some() {
                continue;
            }
            let mut lengths = HashSet::new();
            for function in list {
                let of = &self.functions[*function as usize];
                if of.body.is_some() && lengths.insert(of.params.len()) {
                    run.push((self.text(*name).to_owned(), None, *function));
                }
            }
        }
        for ((class, name), list) in &self.methods {
            for method in list {
                if let Method::Rule(function) = method {
                    let name = format!("{}::{}", self.text(*class), self.text(*name));
                    run.push((name, Some(*class), *function));
                }
            }
        }
        // As if all functions were seen already, so none is followed.
        let mut seen: HashSet<u32> = (0..self.functions.len() as u32).collect();
        let mut out = Vec::new();
        for (name, class, function) in run {
            let mut walk = Walk { class, seen, ..Walk::new(self) };
            walk.block(self.functions[function as usize].body.as_deref().unwrap_or_default());
            seen = std::mem::take(&mut walk.seen);
            let gaps = walk.finish();
            if !gaps.is_empty() {
                out.push((name, gaps));
            }
        }
        out
    }

    /// The same for each skill.
    pub fn skill_gaps(&self) -> BTreeMap<u32, Gaps> {
        let mut by_class: HashMap<Sym, Vec<Sym>> = HashMap::new();
        for (class, name) in self.methods.keys() {
            by_class.entry(*class).or_default().push(*name);
        }
        let of = |skill: Obj| {
            let mut walk = Walk::new(self);
            let Some(Node::Record { layout, .. }) = self.objects.get(skill.at()).map(|s| &s.node) else {
                return Gaps::default();
            };
            let class = self.types.layouts[*layout as usize].class;
            walk.class = Some(class);
            let mut current = Some(class);
            while let Some(of) = current {
                for name in by_class.get(&of).into_iter().flatten() {
                    walk.function(*name);
                }
                current = self.parsed.classes.get(&of).copied().flatten();
            }
            walk.finish()
        };
        self.skills.iter().map(|(skill, object)| (*skill, of(*object))).collect()
    }
}

struct Walk<'a> {
    program: &'a Program,
    class: Option<Sym>,
    seen: HashSet<u32>,
    gaps: Gaps,
}

impl<'a> Walk<'a> {
    fn new(program: &'a Program) -> Self {
        Self { program, class: None, seen: HashSet::new(), gaps: Gaps::default() }
    }

    fn finish(self) -> Gaps {
        self.gaps
    }

    fn body(&mut self, function: u32) {
        if self.seen.insert(function) {
            self.block(self.program.functions[function as usize].body.as_deref().unwrap_or(&[]));
        }
    }

    fn function(&mut self, name: Sym) {
        let program = self.program;
        if let Some(method) = self.class.and_then(|c| program.find_method(c, name, 0)) {
            if let Method::Rule(function) = method {
                self.body(function);
            }
            return;
        }
        if program.natives[name as usize].is_some()
            || program.library[name as usize].is_some()
            || program.types.layout(name).is_some()
            || program.parsed.enum_types.contains(&name)
        {
            return;
        }
        let list = program.by_name.get(&name).into_iter().flatten().copied();
        let bodies: Vec<u32> = list.filter(|f| program.functions[*f as usize].body.is_some()).collect();
        if bodies.is_empty() {
            self.gaps.functions.insert(program.text(name).to_owned());
        }
        for body in bodies {
            self.body(body);
        }
    }

    fn field(&mut self, name: Sym) {
        let program = self.program;
        let known = program.types.layouts.iter().any(|l| l.index.contains_key(&name))
            || name == program.first
            || name == program.second
            || program.named_methods[name as usize].is_some()
            || program.methods.keys().any(|k| k.1 == name);
        if !known {
            self.gaps.fields.insert(program.text(name).to_owned());
        }
    }

    fn block(&mut self, block: &[Stmt]) {
        for stmt in block {
            self.stmt(stmt);
        }
    }

    fn stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Expr(e, _) => self.expr(e),
            Stmt::Declare { value, .. } => value.iter().for_each(|e| self.expr(e)),
            Stmt::Block(block) => self.block(block),
            Stmt::If(test, yes, no, _) => {
                self.expr(test);
                self.stmt(yes);
                no.iter().for_each(|s| self.stmt(s));
            }
            Stmt::While(test, body) | Stmt::DoWhile(body, test) | Stmt::Each(_, test, body) => {
                self.expr(test);
                self.stmt(body);
            }
            Stmt::For(start, test, step, body) => {
                self.stmt(start);
                test.iter().chain(step).for_each(|e| self.expr(e));
                self.stmt(body);
            }
            Stmt::Switch(switch) => {
                self.expr(&switch.value);
                self.block(&switch.body);
            }
            Stmt::Return(value, _) => value.iter().for_each(|e| self.expr(e)),
            Stmt::Break | Stmt::Continue => {}
        }
    }

    fn expr(&mut self, expr: &Expr) {
        match expr {
            Expr::SizeOfType(_) => {}
            Expr::Name(name) => match self.program.meanings[*name as usize] {
                Meaning::Unknown => {
                    let program = self.program;
                    if !program.types.layouts.iter().any(|l| l.index.contains_key(name)) {
                        self.gaps.names.insert(program.text(*name).to_owned());
                    }
                }
                Meaning::Function => self.function(*name),
                _ => {}
            },
            Expr::Field(on, name) => {
                self.expr(on);
                if !matches!(**on, Expr::This) {
                    self.field(*name);
                }
            }
            Expr::Method(on, name, args, _) => {
                self.expr(on);
                if matches!(**on, Expr::This) {
                    self.function(*name)
                } else {
                    self.field(*name)
                }
                args.iter().for_each(|e| self.expr(e));
            }
            Expr::Call(name, args, _) => {
                self.function(*name);
                args.iter().for_each(|e| self.expr(e));
            }
            Expr::Super(class, name, args) => {
                if let Some(Method::Rule(function)) = self.program.find_method(*class, *name, args.len()) {
                    self.body(function);
                }
                args.iter().for_each(|e| self.expr(e));
            }
            Expr::CallValue(on, args) => {
                self.expr(on);
                args.iter().for_each(|e| self.expr(e));
            }
            Expr::List(args) | Expr::Make { args, .. } => args.iter().for_each(|e| self.expr(e)),
            Expr::New(_, count) => count.iter().for_each(|e| self.expr(e)),
            Expr::Lambda(lambda) => self.block(&self.program.parsed.lambdas[*lambda as usize].body),
            Expr::Neg(e)
            | Expr::Not(e)
            | Expr::Flip(e)
            | Expr::Address(e)
            | Expr::Deref(e)
            | Expr::Copy(e)
            | Expr::Cast(_, e)
            | Expr::NextArgument(e)
            | Expr::SizeOf(e)
            | Expr::View(_, e)
            | Expr::Step { place: e, .. } => self.expr(e),
            Expr::Index(a, b) => {
                self.expr(a);
                self.expr(b);
            }
            Expr::Binary(_, both)
            | Expr::Both(both)
            | Expr::Either(both)
            | Expr::Assign(_, both)
            | Expr::Then(both) => {
                self.expr(&both.0);
                self.expr(&both.1);
            }
            Expr::Pick(three) => {
                self.expr(&three.0);
                self.expr(&three.1);
                self.expr(&three.2);
            }
            Expr::Int(_)
            | Expr::Float(_)
            | Expr::Single(_)
            | Expr::Str(_)
            | Expr::Null
            | Expr::This
            | Expr::Local(_)
            | Expr::Arguments(_) => {}
        }
    }
}

impl Parser<'_> {
    /// A whole macro body as one value.
    fn value(&mut self) -> Option<Expr> {
        self.whole_value().filter(|e| !matches!(e, Expr::Call(..)))
    }
}

/// A fraction as a whole number. C++ leaves open what becomes of one that does
/// not fit; processors that rAthena runs on make the lowest number of it.
#[inline(never)]
fn truncated(value: f64, bits: u8, signed: bool) -> i64 {
    // Those without a sign go through a larger type first.
    if bits < 32 || (bits == 32 && signed) {
        let fits = value > f64::from(i32::MIN) - 1.0 && value < f64::from(i32::MAX) + 1.0;
        return if fits { value as i64 } else { i32::MIN.into() };
    }
    if bits == 64 && !signed && value >= i64::MAX as f64 {
        return value as u64 as i64;
    }
    if value >= i64::MIN as f64 && value < i64::MAX as f64 { value as i64 } else { i64::MIN }
}

/// Fits a number into the type of a variable.
pub(crate) fn fit(ty: Ty, value: Value) -> Value {
    match (ty, value) {
        (Ty::Any, value) => value,
        (Ty::Bool, value) => Value::Int(value.truth() as i64),
        (Ty::Float, Value::Int(value)) => Value::Float(value as f64),
        (Ty::Single, Value::Int(value)) => Value::Float((value as f32).into()),
        (Ty::Single, Value::Float(value)) => Value::Float((value as f32).into()),
        (Ty::Float | Ty::Single, Value::Null) => Value::Float(0.0),
        (Ty::Int(bits, signed), Value::Int(_) | Value::Float(_) | Value::Null) => {
            let value = match value {
                Value::Float(value) => truncated(value, bits, signed),
                Value::Int(value) => value,
                _ => 0,
            };
            Value::Int(match (bits, signed) {
                (8, true) => value as i8 as i64,
                (16, true) => value as i16 as i64,
                (32, true) => value as i32 as i64,
                (8, false) => value as u8 as i64,
                (16, false) => value as u16 as i64,
                (32, false) => value as u32 as i64,
                _ => value,
            })
        }
        (_, value) => value,
    }
}
