//! Turns C++ source into tokens: comments, conditional parts and macros are
//! dealt with here.

use std::collections::HashMap;

use crate::Error;
use crate::names::{Names, Sym};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Tok {
    Name(Sym),
    Int(i64),
    Float(f64),
    /// With an `f` behind it.
    Single(f64),
    Str(Sym),
    P(&'static str),
}

#[derive(Debug, Clone, Copy)]
pub struct Token {
    pub tok: Tok,
    pub line: u32,
}

#[derive(Debug, Clone)]
struct Macro {
    /// `None` for one without parentheses.
    params: Option<Vec<Sym>>,
    body: Vec<Token>,
}

#[derive(Default)]
pub struct Macros {
    all: HashMap<Sym, Macro>,
}

const PUNCTUATION: [&str; 46] = [
    "<<=", ">>=", "...", "->", "::", "<<", ">>", "<=", ">=", "==", "!=", "&&", "||", "+=", "-=", "*=", "/=", "%=",
    "&=", "|=", "^=", "++", "--", "{", "}", "(", ")", "[", "]", ";", ":", ",", ".", "?", "+", "-", "*", "/", "%", "&",
    "|", "^", "~", "!", "=", "<",
];

fn punctuation(rest: &str) -> Option<&'static str> {
    PUNCTUATION.iter().find(|p| rest.starts_with(**p)).copied().or(rest.starts_with('>').then_some(">"))
}

fn number(text: &str) -> (Tok, usize) {
    let bytes = text.as_bytes();
    let mut end = bytes.iter().take_while(|c| c.is_ascii_alphanumeric() || **c == b'.' || **c == b'\'').count();
    let word = text[..end].replace('\'', "").to_ascii_lowercase();
    if let Some(hex) = word.strip_prefix("0x") {
        let value = u64::from_str_radix(hex.trim_end_matches(['u', 'l']), 16).unwrap_or(0);
        return (Tok::Int(value as i64), end);
    }
    let plain = word.trim_end_matches(['u', 'l', 'f']);
    let single = word.ends_with('f');
    if word.contains('.') || word.contains('e') || word.ends_with('f') {
        // An exponent may have a sign, which the scan above stops at.
        if word.ends_with('e') && matches!(bytes.get(end), Some(b'-' | b'+')) {
            let digits = bytes[end + 1..].iter().take_while(|c| c.is_ascii_digit()).count();
            let full = format!("{plain}{}", &text[end..end + 1 + digits]);
            end += 1 + digits;
            if matches!(bytes.get(end), Some(b'f' | b'F')) {
                return (Tok::Single(full.parse::<f32>().unwrap_or(0.0).into()), end + 1);
            }
            return (Tok::Float(full.parse().unwrap_or(0.0)), end);
        }
        if single {
            return (Tok::Single(plain.parse::<f32>().unwrap_or(0.0).into()), end);
        }
        return (Tok::Float(plain.parse().unwrap_or(0.0)), end);
    }
    let octal = plain.len() > 1 && plain.starts_with('0');
    let value = if octal { i64::from_str_radix(plain, 8) } else { plain.parse::<u64>().map(|v| v as i64) };
    (Tok::Int(value.unwrap_or(0)), end)
}

/// Text between quotes, with escapes resolved, and the length with quotes.
fn quoted(text: &str) -> (String, usize) {
    let quote = text.as_bytes()[0] as char;
    let mut out = String::new();
    let mut chars = text.char_indices().skip(1).peekable();
    while let Some((at, c)) = chars.next() {
        match c {
            '\\' => match chars.next().map(|c| c.1) {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some('a') => out.push('\x07'),
                Some('b') => out.push('\x08'),
                Some('v') => out.push('\x0b'),
                Some('f') => out.push('\x0c'),
                Some('e') => out.push('\x1b'),
                // Up to three digits, or all that follow an `x`.
                Some(first @ ('0'..='7' | 'x')) => {
                    let (base, most, mut code) = match first.to_digit(8) {
                        Some(digit) => (8, 2, digit),
                        None => (16, usize::MAX, 0),
                    };
                    for _ in 0..most {
                        let Some(digit) = chars.peek().and_then(|c| c.1.to_digit(base)) else { break };
                        code = code.wrapping_mul(base) + digit;
                        chars.next();
                    }
                    out.push(char::from(code as u8));
                }
                Some(other) => out.push(other),
                None => break,
            },
            c if c == quote => return (out, at + 1),
            c => out.push(c),
        }
    }
    (out, text.len())
}

/// Replaces comments by spaces and joins lines that end in a backslash. Line
/// numbers stay right, since the joined line breaks are added afterwards.
fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut owed = 0;
    while let Some(c) = rest.chars().next() {
        if rest.starts_with("//") {
            rest = &rest[rest.find('\n').unwrap_or(rest.len())..];
        } else if rest.starts_with("/*") {
            let end = rest[2..].find("*/").map_or(rest.len(), |e| e + 4);
            owed += rest[..end].matches('\n').count();
            out.push(' ');
            rest = &rest[end..];
        } else if c == '"' || c == '\'' && !out.ends_with(|c: char| c.is_ascii_digit()) {
            let (_, len) = quoted(rest);
            out.push_str(&rest[..len]);
            rest = &rest[len..];
        } else if rest.starts_with("\\\n") || rest.starts_with("\\\r\n") {
            owed += 1;
            rest = &rest[rest.find('\n').unwrap_or(0) + 1..];
        } else {
            out.push(c);
            if c == '\n' {
                out.extend(std::iter::repeat_n('\n', owed));
                owed = 0;
            }
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

fn line_tokens(line: &str, number_of: u32, names: &mut Names, out: &mut Vec<Token>) -> Result<(), Error> {
    let mut rest = line;
    loop {
        rest = rest.trim_start();
        let Some(c) = rest.chars().next() else { return Ok(()) };
        let next = rest.as_bytes().get(1).copied().unwrap_or(b' ');
        let (tok, len) = if c.is_ascii_alphabetic() || c == '_' {
            let len = rest.bytes().take_while(|c| c.is_ascii_alphanumeric() || *c == b'_').count();
            (Tok::Name(names.add(&rest[..len])), len)
        } else if c.is_ascii_digit() || c == '.' && next.is_ascii_digit() {
            number(rest)
        } else if c == '"' {
            let (text, len) = quoted(rest);
            (Tok::Str(names.add(&text)), len)
        } else if c == '\'' {
            let (text, len) = quoted(rest);
            // A `char` has a sign.
            (Tok::Int(text.chars().next().map_or(0, |c| c as u8 as i8 as i64)), len)
        } else if c == '#' || c == '\\' || c == '@' {
            // Only in macros that are never used here.
            (Tok::P("#"), 1)
        } else {
            let p = punctuation(rest).ok_or_else(|| Error::new(format!("line {number_of}: unexpected {c:?}")))?;
            (Tok::P(p), p.len())
        };
        out.push(Token { tok, line: number_of });
        rest = &rest[len..];
    }
}

impl Macros {
    pub fn define(&mut self, name: Sym, value: i64) {
        self.all.insert(name, Macro { params: None, body: vec![Token { tok: Tok::Int(value), line: 0 }] });
    }

    /// Reads one file. Macros it defines stay for the next one. Names for
    /// which `keep` is true are never replaced.
    pub fn read(&mut self, text: &str, names: &mut Names, keep: &dyn Fn(Sym) -> bool) -> Result<Vec<Token>, Error> {
        let text = clean(text);
        let mut out = Vec::new();
        // For each open condition: active now, and was any part of it active.
        let mut conditions: Vec<(bool, bool)> = Vec::new();
        let mut pending = Vec::new();
        for (index, line) in text.lines().enumerate() {
            let number = index as u32 + 1;
            let active = conditions.iter().all(|c| c.0);
            let Some(directive) = line.trim_start().strip_prefix('#') else {
                if active {
                    line_tokens(line, number, names, &mut pending)?;
                }
                continue;
            };
            self.expand_into(&pending, &mut out, names, keep);
            pending.clear();
            let directive = directive.trim_start();
            let word = directive.split(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or("");
            let body = &directive[word.len()..];
            let outer = conditions.iter().rev().skip(1).all(|c| c.0);
            match word {
                "ifdef" | "ifndef" => {
                    let name = names.add(body.trim());
                    let on = active && self.all.contains_key(&name) == (word == "ifdef");
                    conditions.push((on, on));
                }
                "if" => {
                    let on = active && self.condition(body, names)?;
                    conditions.push((on, on));
                }
                "elif" => {
                    let done = conditions.last().is_none_or(|c| c.1);
                    let on = outer && !done && self.condition(body, names)?;
                    if let Some(last) = conditions.last_mut() {
                        *last = (on, done || on);
                    }
                }
                "else" => {
                    if let Some(last) = conditions.last_mut() {
                        *last = (outer && !last.1, true);
                    }
                }
                "endif" => {
                    conditions.pop();
                }
                "define" if active => self.definition(body, number, names)?,
                "undef" if active => {
                    self.all.remove(&names.add(body.trim()));
                }
                _ => {}
            }
        }
        self.expand_into(&pending, &mut out, names, keep);
        Ok(out)
    }

    fn definition(&mut self, body: &str, line: u32, names: &mut Names) -> Result<(), Error> {
        let body = body.trim();
        let len = body.bytes().take_while(|c| c.is_ascii_alphanumeric() || *c == b'_').count();
        let name = names.add(&body[..len]);
        let mut rest = &body[len..];
        let mut params = None;
        if rest.starts_with('(') {
            let end = rest.find(')').ok_or_else(|| Error::new(format!("line {line}: macro without )")))?;
            let list = rest[1..end].split(',').map(str::trim).filter(|p| !p.is_empty());
            params = Some(list.map(|p| names.add(if p == "..." { "__VA_ARGS__" } else { p })).collect());
            rest = &rest[end + 1..];
        }
        let mut tokens = Vec::new();
        line_tokens(rest, line, names, &mut tokens)?;
        self.all.insert(name, Macro { params, body: tokens });
        Ok(())
    }

    fn condition(&self, text: &str, names: &mut Names) -> Result<bool, Error> {
        let mut raw = Vec::new();
        line_tokens(text, 0, names, &mut raw)?;
        let defined = names.add("defined");
        let mut tokens = Vec::new();
        let mut at = 0;
        while at < raw.len() {
            if raw[at].tok == Tok::Name(defined) {
                at += 1;
                let wrapped = raw.get(at).is_some_and(|t| t.tok == Tok::P("("));
                at += wrapped as usize;
                let on = matches!(raw.get(at), Some(Token { tok: Tok::Name(n), .. }) if self.all.contains_key(n));
                tokens.push(Token { tok: Tok::Int(on as i64), line: 0 });
                at += 1 + wrapped as usize;
            } else {
                tokens.push(raw[at]);
                at += 1;
            }
        }
        let mut out = Vec::new();
        self.expand_into(&tokens, &mut out, names, &|_| false);
        let mut at = 0;
        Ok(simple(&out, &mut at, 0) != 0)
    }

    pub fn expand_into(&self, tokens: &[Token], out: &mut Vec<Token>, names: &mut Names, keep: &dyn Fn(Sym) -> bool) {
        self.expand(tokens, out, &mut Vec::new(), names, keep);
    }

    fn expand(
        &self,
        tokens: &[Token],
        out: &mut Vec<Token>,
        busy: &mut Vec<Sym>,
        names: &mut Names,
        keep: &dyn Fn(Sym) -> bool,
    ) {
        let mut at = 0;
        while at < tokens.len() {
            let token = tokens[at];
            at += 1;
            let Tok::Name(name) = token.tok else {
                out.push(token);
                continue;
            };
            let found = self.all.get(&name).filter(|_| !busy.contains(&name) && !keep(name));
            let Some(found) = found else {
                out.push(token);
                continue;
            };
            let moved = |t: &Token| Token { line: token.line, ..*t };
            let Some(params) = &found.params else {
                busy.push(name);
                self.expand(&found.body.iter().map(moved).collect::<Vec<_>>(), out, busy, names, keep);
                busy.pop();
                continue;
            };
            if tokens.get(at).is_none_or(|t| t.tok != Tok::P("(")) {
                out.push(token);
                continue;
            }
            let (mut depth, mut args) = (0, vec![Vec::new()]);
            while let Some(t) = tokens.get(at) {
                at += 1;
                match t.tok {
                    Tok::P("(" | "{" | "[") => depth += 1,
                    Tok::P(")" | "}" | "]") => depth -= 1,
                    _ => {}
                }
                match t.tok {
                    _ if depth == 0 => break,
                    Tok::P("(") if depth == 1 => {}
                    Tok::P(",") if depth == 1 => args.push(Vec::new()),
                    _ => args.last_mut().expect("never empty").push(*t),
                }
            }
            // What is left goes to `...`.
            if args.len() > params.len() && params.last().is_some_and(|p| names.text(*p) == "__VA_ARGS__") {
                let comma = Token { tok: Tok::P(","), line: token.line };
                let rest = args.split_off(params.len() - 1);
                args.push(rest.join(&comma));
            }
            let mut body = Vec::new();
            let argument = |t: Option<&Token>| match t?.tok {
                Tok::Name(n) => args.get(params.iter().position(|p| *p == n)?),
                _ => None,
            };
            let hash = |at: usize| found.body.get(at).is_some_and(|t| t.tok == Tok::P("#"));
            let mut place = 0;
            while let Some(t) = found.body.get(place) {
                place += 1;
                if hash(place - 1) && hash(place) {
                    // `a ## b` makes one name of two.
                    let right = argument(found.body.get(place + 1)).map_or(found.body.get(place + 1), |a| a.first());
                    if let (Some(Token { tok: Tok::Name(a), .. }), Some(Token { tok: Tok::Name(b), .. })) =
                        (body.last(), right)
                    {
                        let joined = names.text(*a).to_owned() + names.text(*b);
                        let tok = Tok::Name(names.add(&joined));
                        *body.last_mut().expect("just looked at") = Token { tok, line: token.line };
                    }
                    place += 2;
                } else if let (true, Some(arg)) = (hash(place - 1), argument(found.body.get(place))) {
                    // `#a` is the text of an argument.
                    let name = arg.iter().find_map(|t| if let Tok::Name(n) = t.tok { Some(n) } else { None });
                    let text = name.unwrap_or_else(|| names.add(""));
                    body.push(Token { tok: Tok::Str(text), line: token.line });
                    place += 1;
                } else if let Some(arg) = argument(Some(t)) {
                    self.expand(arg, &mut body, busy, names, keep);
                } else {
                    body.push(moved(t));
                }
            }
            busy.push(name);
            self.expand(&body, out, busy, names, keep);
            busy.pop();
        }
    }

    /// Macros that stand for a value, like `#define MAX_PARTY 12`.
    pub fn values(&self) -> impl Iterator<Item = (Sym, &[Token])> {
        self.all.iter().filter(|(_, m)| m.params.is_none() && !m.body.is_empty()).map(|(n, m)| (*n, &m.body[..]))
    }
}

/// Evaluates the condition of an `#if`. Unknown names count as 0.
fn simple(tokens: &[Token], at: &mut usize, least: u8) -> i64 {
    let mut left = match tokens.get(*at).map(|t| t.tok) {
        Some(Tok::P("(")) => {
            *at += 1;
            let value = simple(tokens, at, 0);
            *at += 1;
            value
        }
        Some(Tok::P("!")) => {
            *at += 1;
            (simple(tokens, at, 10) == 0) as i64
        }
        Some(Tok::P("-")) => {
            *at += 1;
            -simple(tokens, at, 10)
        }
        Some(Tok::Int(value)) => {
            *at += 1;
            value
        }
        _ => {
            *at += 1;
            0
        }
    };
    while let Some(Tok::P(op)) = tokens.get(*at).map(|t| t.tok) {
        let level = match op {
            "||" => 1,
            "&&" => 2,
            "==" | "!=" => 3,
            "<" | ">" | "<=" | ">=" => 4,
            "+" | "-" => 5,
            "*" => 6,
            _ => break,
        };
        if level <= least {
            break;
        }
        *at += 1;
        let right = simple(tokens, at, level);
        left = match op {
            "||" => (left != 0 || right != 0) as i64,
            "&&" => (left != 0 && right != 0) as i64,
            "==" => (left == right) as i64,
            "!=" => (left != right) as i64,
            "<" => (left < right) as i64,
            ">" => (left > right) as i64,
            "<=" => (left <= right) as i64,
            ">=" => (left >= right) as i64,
            "+" => left + right,
            "-" => left - right,
            _ => left * right,
        };
    }
    left
}
