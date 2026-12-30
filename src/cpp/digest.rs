//! Which functions a source has and a number for the code of each, to see
//! what changed between two versions of it.

use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use crate::lex::{Macros, Tok, Token};
use crate::names::{Names, Sym};

/// The code of each function by its name, then by its file. Comments, spaces
/// and what the defines switch off do not count.
pub fn digest(files: &[(String, String)], defines: &[(&str, i64)]) -> BTreeMap<String, BTreeMap<String, u64>> {
    let (mut names, mut macros) = (Names::default(), Macros::default());
    for (name, value) in defines {
        macros.define(names.add(name), *value);
    }
    let _ = macros.read(include_str!("prelude.hpp"), &mut names, &|_| false);
    let mut out = BTreeMap::new();
    for (file, text) in files {
        // A file that cannot be read has no functions for us either.
        if let Ok(tokens) = macros.read(text, &mut names, &|_| false) {
            Scan { names: &names, file, out: &mut out }.block(&tokens, None);
        }
    }
    out
}

struct Scan<'a> {
    names: &'a Names,
    file: &'a str,
    out: &'a mut BTreeMap<String, BTreeMap<String, u64>>,
}

impl Scan<'_> {
    /// The inside of a file, namespace or class.
    fn block(&mut self, tokens: &[Token], class: Option<Sym>) {
        let (mut start, mut at) = (0, 0);
        while let Some(token) = tokens.get(at) {
            at += 1;
            match token.tok {
                Tok::P(";" | "}") => start = at,
                Tok::P("(" | "[") => at = close(tokens, at),
                Tok::P("{") => {
                    let end = close(tokens, at);
                    self.item(&tokens[start..at - 1], &tokens[start..end], &tokens[at..end], class);
                    (start, at) = (end, end);
                }
                _ => {}
            }
        }
    }

    fn item(&mut self, head: &[Token], whole: &[Token], body: &[Token], class: Option<Sym>) {
        let word = |t: &Token| if let Tok::Name(name) = t.tok { Some(name) } else { None };
        let is = |t: &Token, text: &str| word(t).is_some_and(|n| self.names.text(n) == text);
        if let Some(paren) = head.iter().position(|t| t.tok == Tok::P("(")) {
            let Some(name) = paren.checked_sub(1).and_then(|at| word(&head[at])) else { return };
            let outer = match &head[..paren - 1] {
                [.., of, colons] if colons.tok == Tok::P("::") => word(of),
                _ => class,
            };
            let name = self.names.text(name);
            let name = outer.map_or(name.to_owned(), |c| format!("{}::{name}", self.names.text(c)));
            let mut hasher = DefaultHasher::new();
            for token in whole {
                match token.tok {
                    Tok::Name(name) | Tok::Str(name) => self.names.text(name).hash(&mut hasher),
                    Tok::Int(value) => value.hash(&mut hasher),
                    Tok::Float(value) | Tok::Single(value) => value.to_bits().hash(&mut hasher),
                    Tok::P(text) => text.hash(&mut hasher),
                }
            }
            // Functions that share a name count as one.
            let code = self.out.entry(name).or_default().entry(self.file.to_owned()).or_insert(0);
            *code = code.rotate_left(1) ^ hasher.finish();
        } else if head.iter().any(|t| is(t, "namespace") || is(t, "extern")) {
            self.block(body, class);
        } else if let Some(at) = head.iter().position(|t| is(t, "class") || is(t, "struct"))
            && !head.iter().any(|t| is(t, "enum") || t.tok == Tok::P("="))
        {
            self.block(body, head.get(at + 1).and_then(word));
        }
    }
}

/// The place behind the bracket that closes the one before `at`.
fn close(tokens: &[Token], at: usize) -> usize {
    let mut depth = 1;
    for (place, token) in tokens.iter().enumerate().skip(at) {
        match token.tok {
            Tok::P("(" | "[" | "{") => depth += 1,
            Tok::P(")" | "]" | "}") => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return place + 1;
        }
    }
    tokens.len()
}

#[test]
fn only_changed_code_counts() {
    let read = |text: &str| digest(&[("a.cpp".into(), text.into())], &[("NEW", 1)]);
    let old =
        read("namespace x {\nint32 A::f(int32 a) { return a + 1; }\n}\nstruct B { int32 g() { return 1; } int32 h; };");
    assert_eq!(old.keys().collect::<Vec<_>>(), ["A::f", "B::g"]);
    let same = "#ifndef NEW\nint32 z() {}\n#endif\nint32 A::f(int32 a) {\n\treturn a + 1; // one more\n}";
    assert_eq!(read(same)["A::f"], old["A::f"]);
    assert_eq!(read(same).len(), 1);
    assert_ne!(read("int32 A::f(int32 a) { return a + 2; }")["A::f"], old["A::f"]);
}
