//! Turns script text into flat code with jumps, which can be paused anywhere.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use crate::lex::{Lexer, Spanned, SyntaxError, Token, error};
use crate::value::{NEXT_LINE, Scope, Symbol, VarRef, Vars};

/// Names with a fixed meaning. All in lower case.
#[derive(Debug, Default)]
pub struct Names {
    pub constants: HashMap<String, i64>,
    /// Character properties and their ids.
    pub params: HashMap<String, u32>,
    pub commands: HashSet<String>,
}

impl Names {
    /// Reads lines of `name value` or `name param id`.
    pub fn read_constants(&mut self, text: &str) {
        for line in text.lines() {
            let mut words = line.split_ascii_whitespace();
            let (Some(name), Some(value)) = (words.next(), words.next()) else {
                continue;
            };
            let name = name.to_ascii_lowercase();
            if value == "param" {
                self.params.extend(words.next().and_then(|id| id.parse().ok()).map(|id| (name, id)));
            } else if let Ok(value) = value.parse() {
                self.constants.insert(name, value);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    Int(i64),
    Str(Arc<str>),
    /// Pushes a reference; reading happens where the value is used.
    Var(VarRef),
    /// The same with the array index taken from the stack.
    Index(VarRef),
    Label(u32),
    Bin(BinOp),
    Not,
    BitNot,
    Neg,
    Pop,
    Jump(u32),
    JumpIfZero(u32),
    /// For `&&` and `||`: leaves 0 or 1 and jumps, or drops the value.
    ZeroAndJump(u32),
    OneAndJump(u32),
    /// Turns the value into 0 or 1.
    Truth,
    /// If the value on the stack equals this, drops it and jumps.
    Case(i64, u32),
    /// `variable = value`, optionally with an operator.
    Assign(Option<BinOp>),
    /// `++` and `--`; leaves the old value if `post`.
    Step {
        by: i64,
        post: bool,
    },
    Command {
        name: Symbol,
        args: u16,
    },
    CallLocal {
        to: u32,
        args: u16,
    },
    CallGlobal {
        name: Symbol,
        args: u16,
    },
    Return,
    End,
}

#[derive(Debug)]
pub struct Program {
    pub name: String,
    pub code: Vec<Op>,
    lines: Vec<u32>,
    pub labels: HashMap<Symbol, u32>,
    /// `.name` variables, shared by all duplicates.
    pub vars: Mutex<Vars>,
}

impl Program {
    /// Ends at once. For scripts that run without an NPC.
    pub fn default_empty(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            code: vec![Op::End],
            lines: vec![0],
            labels: HashMap::new(),
            vars: Mutex::default(),
        }
    }

    pub fn line(&self, pc: u32) -> u32 {
        self.lines.get(pc as usize).copied().unwrap_or(0)
    }

    pub fn label(&self, name: &str) -> Option<u32> {
        self.labels.get(&Symbol::new(name)).copied()
    }
}

pub fn compile(name: &str, text: &str, first_line: u32, names: &Names) -> Result<Program, SyntaxError> {
    let mut lexer = Lexer::new(text, first_line);
    let mut tokens = Vec::new();
    loop {
        let token = lexer.token()?;
        let end = token.token == Token::End;
        tokens.push(token);
        if end {
            break;
        }
    }
    let closing = match_parens(&tokens);
    let mut c = Compiler {
        names,
        tokens,
        closing,
        at: 0,
        depth: 0,
        code: Vec::new(),
        lines: Vec::new(),
        labels: HashMap::new(),
        functions: HashMap::new(),
        label_uses: Vec::new(),
        call_uses: Vec::new(),
        breaks: Vec::new(),
        continues: Vec::new(),
        cases: Vec::new(),
    };
    c.find_functions();
    while c.peek() != &Token::End {
        c.statement()?;
    }
    c.emit(Op::End);
    c.resolve()?;
    Ok(Program { name: name.into(), code: c.code, lines: c.lines, labels: c.labels, vars: Mutex::default() })
}

/// For each `(`, where its `)` is.
fn match_parens(tokens: &[Spanned]) -> HashMap<usize, usize> {
    let (mut open, mut pairs) = (Vec::new(), HashMap::new());
    for (i, t) in tokens.iter().enumerate() {
        match t.token {
            Token::Sym("(") => open.push(i),
            Token::Sym(")") => {
                pairs.extend(open.pop().map(|start| (start, i)));
            }
            _ => {}
        }
    }
    pairs
}

struct Switch {
    cases: Vec<(i64, u32)>,
    default: Option<u32>,
}

struct Compiler<'a> {
    names: &'a Names,
    tokens: Vec<Spanned>,
    closing: HashMap<usize, usize>,
    at: usize,
    depth: usize,
    code: Vec<Op>,
    lines: Vec<u32>,
    labels: HashMap<Symbol, u32>,
    /// Functions defined inside this script.
    functions: HashMap<Symbol, Option<u32>>,
    label_uses: Vec<(usize, Symbol)>,
    call_uses: Vec<(usize, Symbol)>,
    breaks: Vec<Vec<usize>>,
    continues: Vec<Vec<usize>>,
    cases: Vec<Switch>,
}

type Done = Result<(), SyntaxError>;

const MAX_DEPTH: usize = 200;

impl Compiler<'_> {
    fn peek(&self) -> &Token {
        self.ahead(0)
    }

    fn ahead(&self, n: usize) -> &Token {
        &self.tokens[(self.at + n).min(self.tokens.len() - 1)].token
    }

    fn line(&self) -> u32 {
        self.tokens[self.at.min(self.tokens.len() - 1)].line
    }

    fn advance(&mut self) -> Token {
        let token = self.peek().clone();
        self.at += 1;
        token
    }

    fn accept(&mut self, symbol: &str) -> bool {
        let found = matches!(self.peek(), Token::Sym(s) if *s == symbol);
        self.at += usize::from(found);
        found
    }

    fn expect(&mut self, symbol: &str) -> Done {
        if self.accept(symbol) {
            return Ok(());
        }
        let found = match self.peek() {
            Token::End => "the end".into(),
            Token::Sym(s) => format!("{s:?}"),
            Token::Name(n) => format!("{n:?}"),
            Token::Int(v) => v.to_string(),
            Token::Str(s) => format!("text {s:?}"),
        };
        error(self.line(), format!("expected {symbol:?}, found {found}"))
    }

    fn emit(&mut self, op: Op) -> usize {
        self.lines.push(self.line());
        self.code.push(op);
        self.code.len() - 1
    }

    fn here(&self) -> u32 {
        self.code.len() as u32
    }

    /// Points a jump made earlier to the current position.
    fn land(&mut self, jump: usize) {
        self.aim(jump, self.here());
    }

    fn aim(&mut self, jump: usize, target: u32) {
        match &mut self.code[jump] {
            Op::Jump(to) | Op::JumpIfZero(to) | Op::ZeroAndJump(to) | Op::OneAndJump(to) => *to = target,
            other => unreachable!("not a jump: {other:?}"),
        }
    }

    /// `function name;` and `function name {`, which may follow their first use.
    fn find_functions(&mut self) {
        for pair in self.tokens.windows(2) {
            if let [Spanned { token: Token::Name(word), .. }, Spanned { token: Token::Name(name), .. }] = pair
                && word.eq_ignore_ascii_case("function")
            {
                self.functions.insert(Symbol::new(name), None);
            }
        }
    }

    fn resolve(&mut self) -> Done {
        for (at, name) in std::mem::take(&mut self.label_uses) {
            if let Some(pc) = self.labels.get(&name) {
                self.code[at] = Op::Label(*pc);
            }
        }
        for (at, name) in std::mem::take(&mut self.call_uses) {
            let Some(pc) = self.functions.get(&name).copied().flatten() else {
                return error(self.lines[at], format!("function {} has no body", name.name()));
            };
            if let Op::CallLocal { to, .. } = &mut self.code[at] {
                *to = pc;
            }
        }
        Ok(())
    }

    fn statement(&mut self) -> Done {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return error(self.line(), "nested too deeply");
        }
        let done = self.statement_inner();
        self.depth -= 1;
        done
    }

    fn statement_inner(&mut self) -> Done {
        if self.accept(";") {
            return Ok(());
        }
        if self.accept("{") {
            while !self.accept("}") {
                if self.peek() == &Token::End {
                    return error(self.line(), "a block is not closed");
                }
                self.statement()?;
            }
            return Ok(());
        }
        let Token::Name(word) = self.peek().clone() else {
            self.simple()?;
            return self.expect(";");
        };
        let lower = word.to_ascii_lowercase();
        match lower.as_str() {
            "if" => {
                self.at += 1;
                let skip = self.condition()?;
                self.statement()?;
                if matches!(self.peek(), Token::Name(n) if n.eq_ignore_ascii_case("else")) {
                    self.at += 1;
                    let end = self.emit(Op::Jump(0));
                    self.land(skip);
                    self.statement()?;
                    self.land(end);
                } else {
                    self.land(skip);
                }
                return Ok(());
            }
            "while" => {
                self.at += 1;
                let start = self.here();
                let out = self.condition()?;
                self.loop_body()?;
                let back = self.emit(Op::Jump(start));
                self.land(out);
                self.close_loop(start);
                debug_assert!(matches!(self.code[back], Op::Jump(_)));
                return Ok(());
            }
            "do" => {
                self.at += 1;
                let start = self.here();
                self.loop_body()?;
                let test = self.here();
                if !matches!(self.advance(), Token::Name(n) if n.eq_ignore_ascii_case("while")) {
                    return error(self.line(), "do without while");
                }
                let out = self.condition()?;
                self.emit(Op::Jump(start));
                self.land(out);
                self.close_loop(test);
                return self.expect(";");
            }
            "for" => return self.for_loop(),
            "switch" => return self.switch(),
            "case" => {
                self.at += 1;
                let value = self.constant()?;
                self.expect(":")?;
                let here = self.here();
                let line = self.line();
                let Some(switch) = self.cases.last_mut() else {
                    return error(line, "case outside switch");
                };
                switch.cases.push((value, here));
                return Ok(());
            }
            "default" if self.ahead(1) == &Token::Sym(":") => {
                self.at += 2;
                let here = self.here();
                let line = self.line();
                let Some(switch) = self.cases.last_mut() else {
                    return error(line, "default outside switch");
                };
                switch.default = Some(here);
                return Ok(());
            }
            "break" | "continue" => {
                self.at += 1;
                let jump = self.emit(Op::Jump(0));
                let line = self.line();
                let list = if lower == "break" { &mut self.breaks } else { &mut self.continues };
                let Some(list) = list.last_mut() else {
                    return error(line, format!("{lower} outside a loop"));
                };
                list.push(jump);
                return self.expect(";");
            }
            "function" => {
                self.at += 1;
                let Token::Name(name) = self.advance() else {
                    return error(self.line(), "a function needs a name");
                };
                if self.accept(";") {
                    return Ok(());
                }
                if self.peek() != &Token::Sym("{") {
                    return self.expect("{");
                }
                let skip = self.emit(Op::Jump(0));
                let here = self.here();
                self.functions.insert(Symbol::new(&name), Some(here));
                self.statement()?;
                self.emit(Op::Int(0));
                self.emit(Op::Return);
                self.land(skip);
                return Ok(());
            }
            _ => {}
        }
        if self.ahead(1) == &Token::Sym(":") {
            self.at += 2;
            let here = self.here();
            self.labels.insert(Symbol::new(&word), here);
            return Ok(());
        }
        self.simple()?;
        self.expect(";")
    }

    /// Scripts also write `if (a) && (b)`, without outer parentheses.
    fn condition(&mut self) -> Result<usize, SyntaxError> {
        if self.peek() != &Token::Sym("(") {
            self.expect("(")?;
        }
        self.expression()?;
        Ok(self.emit(Op::JumpIfZero(0)))
    }

    fn loop_body(&mut self) -> Done {
        self.breaks.push(Vec::new());
        self.continues.push(Vec::new());
        self.statement()
    }

    fn close_loop(&mut self, next: u32) {
        for jump in self.breaks.pop().unwrap_or_default() {
            self.land(jump);
        }
        for jump in self.continues.pop().unwrap_or_default() {
            self.aim(jump, next);
        }
    }

    fn for_loop(&mut self) -> Done {
        self.at += 1;
        self.expect("(")?;
        self.simple_list(";")?;
        let test = self.here();
        let out = if self.accept(";") {
            None
        } else {
            self.expression()?;
            self.expect(";")?;
            Some(self.emit(Op::JumpIfZero(0)))
        };
        let into_body = self.emit(Op::Jump(0));
        let step = self.here();
        self.simple_list(")")?;
        self.emit(Op::Jump(test));
        self.land(into_body);
        self.loop_body()?;
        self.emit(Op::Jump(step));
        if let Some(out) = out {
            self.land(out);
        }
        self.close_loop(step);
        Ok(())
    }

    fn simple_list(&mut self, end: &str) -> Done {
        while !self.accept(end) {
            self.simple()?;
            if !self.accept(",") {
                return self.expect(end);
            }
        }
        Ok(())
    }

    fn switch(&mut self) -> Done {
        self.at += 1;
        self.expect("(")?;
        self.expression()?;
        self.expect(")")?;
        let choose = self.emit(Op::Jump(0));
        self.breaks.push(Vec::new());
        self.cases.push(Switch { cases: Vec::new(), default: None });
        self.statement()?;
        let end = self.emit(Op::Jump(0));
        self.land(choose);
        let switch = self.cases.pop().expect("pushed above");
        for (value, target) in switch.cases {
            self.emit(Op::Case(value, target));
        }
        self.emit(Op::Pop);
        if let Some(default) = switch.default {
            self.emit(Op::Jump(default));
        }
        self.land(end);
        for jump in self.breaks.pop().unwrap_or_default() {
            self.land(jump);
        }
        Ok(())
    }

    /// A number known while compiling, as `case` needs.
    fn constant(&mut self) -> Result<i64, SyntaxError> {
        let line = self.line();
        let start = self.code.len();
        self.binary(0)?;
        let mut stack: Vec<i64> = Vec::new();
        for op in self.code.drain(start..) {
            let value = match op {
                Op::Int(v) => Some(v),
                Op::Neg => stack.pop().map(|v| -v),
                Op::BitNot => stack.pop().map(|v| !v),
                Op::Bin(op) => stack.pop().zip(stack.pop()).map(|(b, a)| crate::vm::arithmetic(op, a, b)),
                _ => None,
            };
            let Some(value) = value else {
                return error(line, "case needs a constant");
            };
            stack.push(value);
        }
        self.lines.truncate(start);
        stack.pop().ok_or(SyntaxError { line, message: "case needs a constant".into() })
    }

    /// A command, call or assignment, without its `;`.
    fn simple(&mut self) -> Done {
        if let Token::Name(word) = self.peek().clone() {
            let lower = word.to_ascii_lowercase();
            match lower.as_str() {
                "end" if !matches!(self.ahead(1), Token::Sym("=" | "[")) => {
                    self.at += 1;
                    self.emit(Op::End);
                    return Ok(());
                }
                "return" => {
                    self.at += 1;
                    if matches!(self.peek(), Token::Sym(";")) {
                        self.emit(Op::Int(0));
                    } else {
                        self.expression()?;
                    }
                    self.emit(Op::Return);
                    return Ok(());
                }
                "goto" => {
                    self.at += 1;
                    let Token::Name(label) = self.advance() else {
                        return error(self.line(), "goto needs a label");
                    };
                    // Resolved like any label argument, so it works in both directions.
                    let at = self.emit(Op::Label(NEXT_LINE));
                    self.label_uses.push((at, Symbol::new(&label)));
                    self.emit(Op::Command { name: Symbol::new("goto"), args: 1 });
                    self.emit(Op::Pop);
                    return Ok(());
                }
                _ => {}
            }
            let called = self.names.commands.contains(&lower) || self.functions.contains_key(&Symbol::new(&word));
            let assigned = matches!(
                self.ahead(1),
                Token::Sym("=" | "+=" | "-=" | "*=" | "/=" | "%=" | "&=" | "|=" | "^=" | "<<=" | ">>=" | "++" | "--")
            );
            if called && !assigned {
                self.at += 1;
                let args = self.arguments()?;
                self.call(&word, args)?;
                self.emit(Op::Pop);
                return Ok(());
            }
        }
        self.expression()?;
        self.emit(Op::Pop);
        Ok(())
    }

    /// Arguments of a command in statement position, where the parentheses
    /// are optional: `mes (a) + b` has one argument, `mes(a)` as well.
    fn arguments(&mut self) -> Result<u16, SyntaxError> {
        let whole = self.closing.get(&self.at).is_some_and(|close| {
            matches!(self.tokens[close + 1].token, Token::Sym(";" | ")") | Token::End)
                && self.peek() == &Token::Sym("(")
        });
        if whole {
            self.at += 1;
            return self.list_until(")");
        }
        let mut count = 0;
        if matches!(self.peek(), Token::Sym(";" | ")") | Token::End) {
            return Ok(0);
        }
        loop {
            self.argument()?;
            count += 1;
            if !self.accept(",") {
                return Ok(count);
            }
        }
    }

    fn list_until(&mut self, end: &str) -> Result<u16, SyntaxError> {
        let mut count = 0;
        if self.accept(end) {
            return Ok(0);
        }
        loop {
            self.argument()?;
            count += 1;
            if !self.accept(",") {
                self.expect(end)?;
                return Ok(count);
            }
        }
    }

    fn argument(&mut self) -> Done {
        if self.peek() == &Token::Sym("-") && matches!(self.ahead(1), Token::Sym("," | ";" | ")")) {
            self.at += 1;
            self.emit(Op::Label(NEXT_LINE));
            return Ok(());
        }
        self.expression()
    }

    fn call(&mut self, word: &str, args: u16) -> Done {
        let name = Symbol::new(word);
        if self.functions.contains_key(&name) {
            let at = self.emit(Op::CallLocal { to: 0, args });
            self.call_uses.push((at, name));
        } else if self.names.commands.contains(&word.to_ascii_lowercase()) {
            self.emit(Op::Command { name, args });
        } else {
            self.emit(Op::CallGlobal { name, args });
        }
        Ok(())
    }

    fn expression(&mut self) -> Done {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return error(self.line(), "nested too deeply");
        }
        self.binary(0)?;
        if self.accept("?") {
            let other = self.emit(Op::JumpIfZero(0));
            self.expression()?;
            self.expect(":")?;
            let end = self.emit(Op::Jump(0));
            self.land(other);
            self.expression()?;
            self.land(end);
        } else {
            let op = match self.peek() {
                Token::Sym("=") => Some(None),
                Token::Sym("+=") => Some(Some(BinOp::Add)),
                Token::Sym("-=") => Some(Some(BinOp::Sub)),
                Token::Sym("*=") => Some(Some(BinOp::Mul)),
                Token::Sym("/=") => Some(Some(BinOp::Div)),
                Token::Sym("%=") => Some(Some(BinOp::Rem)),
                Token::Sym("&=") => Some(Some(BinOp::BitAnd)),
                Token::Sym("|=") => Some(Some(BinOp::BitOr)),
                Token::Sym("^=") => Some(Some(BinOp::BitXor)),
                Token::Sym("<<=") => Some(Some(BinOp::Shl)),
                Token::Sym(">>=") => Some(Some(BinOp::Shr)),
                _ => None,
            };
            if let Some(op) = op {
                self.at += 1;
                self.expression()?;
                self.emit(Op::Assign(op));
            }
        }
        self.depth -= 1;
        Ok(())
    }

    fn binary(&mut self, level: u8) -> Done {
        self.unary()?;
        loop {
            let Token::Sym(symbol) = *self.peek() else {
                return Ok(());
            };
            let (strength, op) = match symbol {
                "||" => (1, None),
                "&&" => (2, None),
                "|" => (3, Some(BinOp::BitOr)),
                "^" => (4, Some(BinOp::BitXor)),
                "&" => (5, Some(BinOp::BitAnd)),
                "==" => (6, Some(BinOp::Eq)),
                "!=" => (6, Some(BinOp::Ne)),
                "<" => (7, Some(BinOp::Lt)),
                "<=" => (7, Some(BinOp::Le)),
                ">" => (7, Some(BinOp::Gt)),
                ">=" => (7, Some(BinOp::Ge)),
                "<<" => (8, Some(BinOp::Shl)),
                ">>" => (8, Some(BinOp::Shr)),
                "+" => (9, Some(BinOp::Add)),
                "-" => (9, Some(BinOp::Sub)),
                "*" => (10, Some(BinOp::Mul)),
                "/" => (10, Some(BinOp::Div)),
                "%" => (10, Some(BinOp::Rem)),
                _ => return Ok(()),
            };
            if strength <= level {
                return Ok(());
            }
            self.at += 1;
            if let Some(op) = op {
                self.binary(strength)?;
                self.emit(Op::Bin(op));
            } else {
                let skip = self.emit(if symbol == "&&" { Op::ZeroAndJump(0) } else { Op::OneAndJump(0) });
                self.binary(strength)?;
                self.emit(Op::Truth);
                self.land(skip);
            }
        }
    }

    fn unary(&mut self) -> Done {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return error(self.line(), "nested too deeply");
        }
        if self.accept("-") {
            self.unary()?;
            self.emit(Op::Neg);
        } else if self.accept("!") {
            self.unary()?;
            self.emit(Op::Not);
        } else if self.accept("~") {
            self.unary()?;
            self.emit(Op::BitNot);
        } else if self.accept("+") {
            self.unary()?;
        } else if self.accept("++") {
            self.unary()?;
            self.emit(Op::Step { by: 1, post: false });
        } else if self.accept("--") {
            self.unary()?;
            self.emit(Op::Step { by: -1, post: false });
        } else {
            let variable = matches!(self.peek(), Token::Name(_));
            self.primary()?;
            if !variable {
                // `if (a) ++b;`: the `++` belongs to what follows.
            } else if self.accept("++") {
                self.emit(Op::Step { by: 1, post: true });
            } else if self.accept("--") {
                self.emit(Op::Step { by: -1, post: true });
            }
        }
        self.depth -= 1;
        Ok(())
    }

    fn primary(&mut self) -> Done {
        let line = self.line();
        match self.advance() {
            Token::Int(v) => {
                self.emit(Op::Int(v));
            }
            Token::Str(s) => {
                self.emit(Op::Str(s));
            }
            Token::Sym("(") => {
                self.expression()?;
                self.expect(")")?;
            }
            Token::Name(word) => return self.name(&word),
            other => {
                self.at -= 1;
                let what = if other == Token::End { "the end".into() } else { format!("{other:?}") };
                return error(line, format!("a value is missing before {what}"));
            }
        }
        Ok(())
    }

    fn name(&mut self, word: &str) -> Done {
        let lower = word.to_ascii_lowercase();
        if self.accept("(") {
            let args = self.list_until(")")?;
            return self.call(word, args);
        }
        // A function or command before the end of a statement needs none.
        let called = self.names.commands.contains(&lower) || self.functions.contains_key(&Symbol::new(word));
        if called && self.peek() == &Token::Sym(";") {
            return self.call(word, 0);
        }
        if let Some(value) = self.names.constants.get(&lower) {
            self.emit(Op::Int(*value));
            return Ok(());
        }
        let mut var = VarRef::named(word, 0, 0);
        if let Some(id) = self.names.params.get(&lower) {
            var.scope = Scope::Param;
            var.frame = *id;
        }
        if self.accept("[") {
            self.expression()?;
            self.expect("]")?;
            self.emit(Op::Index(var));
        } else {
            let at = self.emit(Op::Var(var));
            if var.scope == Scope::Character {
                self.label_uses.push((at, var.name));
            }
        }
        Ok(())
    }
}
