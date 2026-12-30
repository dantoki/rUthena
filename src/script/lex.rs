//! Splits script text into tokens.

use std::sync::Arc;

#[derive(Debug, Clone, PartialEq)]
pub enum Token {
    Int(i64),
    Str(Arc<str>),
    /// Any name, including its variable prefix and `$` ending.
    Name(Arc<str>),
    /// Punctuation and operators.
    Sym(&'static str),
    End,
}

#[derive(Debug, Clone)]
pub struct Spanned {
    pub token: Token,
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("line {line}: {message}")]
pub struct SyntaxError {
    pub line: u32,
    pub message: String,
}

pub fn error<T>(line: u32, message: impl Into<String>) -> Result<T, SyntaxError> {
    Err(SyntaxError { line, message: message.into() })
}

// Longest first.
const SYMBOLS: [&str; 45] = [
    "<<=", ">>=", "&&", "||", "==", "!=", "<=", ">=", "<<", ">>", "++", "--", "+=", "-=", "*=", "/=", "%=", "&=", "|=",
    "^=", "::", "+", "-", "*", "/", "%", "&", "|", "^", "~", "!", "<", ">", "=", "?", ":", ";", ",", "(", ")", "[",
    "]", "{", "}", "\\",
];

pub struct Lexer<'a> {
    text: &'a str,
    at: usize,
    pub line: u32,
}

impl<'a> Lexer<'a> {
    pub fn new(text: &'a str, line: u32) -> Self {
        Self { text, at: 0, line }
    }

    /// Bytes read so far.
    pub fn position(&self) -> usize {
        self.at
    }

    fn rest(&self) -> &'a str {
        &self.text[self.at..]
    }

    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    /// Skips spaces and comments.
    pub fn skip_space(&mut self) -> Result<(), SyntaxError> {
        loop {
            match self.peek() {
                Some(b'\n') => {
                    self.line += 1;
                    self.at += 1;
                }
                Some(c) if c.is_ascii_whitespace() || c == 0x0b => self.at += 1,
                Some(b'/') if self.rest().starts_with("//") => {
                    self.at += self.rest().find('\n').unwrap_or(self.rest().len());
                }
                Some(b'/') if self.rest().starts_with("/*") => {
                    let Some(end) = self.rest().find("*/") else {
                        return error(self.line, "comment never ends");
                    };
                    self.line += self.rest()[..end].matches('\n').count() as u32;
                    self.at += end + 2;
                }
                _ => return Ok(()),
            }
        }
    }

    pub fn token(&mut self) -> Result<Spanned, SyntaxError> {
        self.skip_space()?;
        let line = self.line;
        let Some(c) = self.peek() else {
            return Ok(Spanned { token: Token::End, line });
        };
        let token = match c {
            b'"' => self.string()?,
            b'$' | b'@' | b'.' | b'#' | b'\'' | b'_' | b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' => self.word()?,
            _ => match SYMBOLS.iter().find(|s| self.rest().starts_with(**s)) {
                Some(symbol) => {
                    self.at += symbol.len();
                    Token::Sym(symbol)
                }
                None => {
                    let c = self.rest().chars().next().unwrap_or(' ');
                    return error(line, format!("unexpected character {c:?}"));
                }
            },
        };
        Ok(Spanned { token, line })
    }

    /// Neighbouring strings are joined.
    fn string(&mut self) -> Result<Token, SyntaxError> {
        let mut out = String::new();
        while self.peek() == Some(b'"') {
            self.at += 1;
            loop {
                let run = self.rest().find(['"', '\\', '\n']).unwrap_or(self.rest().len());
                out.push_str(&self.rest()[..run]);
                self.at += run;
                match self.peek() {
                    Some(b'"') => {
                        self.at += 1;
                        break;
                    }
                    Some(b'\\') => {
                        self.at += 1;
                        let Some(c) = self.rest().chars().next() else {
                            return error(self.line, "text never ends");
                        };
                        self.at += c.len_utf8();
                        out.push(match c {
                            'n' => '\n',
                            'r' => '\r',
                            't' => '\t',
                            other => other,
                        });
                    }
                    _ => return error(self.line, "text never ends"),
                }
            }
            self.skip_space()?;
        }
        Ok(Token::Str(out.into()))
    }

    fn word(&mut self) -> Result<Token, SyntaxError> {
        let rest = self.rest();
        let prefix = ["$@", ".@", "##", "$", "@", ".", "#", "'"].iter().find(|p| rest.starts_with(**p));
        let prefix = prefix.map_or(0, |p| p.len());
        let body = rest[prefix..].bytes().take_while(|c| c.is_ascii_alphanumeric() || *c == b'_').count();
        if body == 0 {
            return error(self.line, format!("a name is missing after {:?}", &rest[..prefix]));
        }
        let mut len = prefix + body;
        let word = &rest[..len];
        if prefix == 0 {
            let hex = word.strip_prefix("0x").or_else(|| word.strip_prefix("0X"));
            if let Some(v) = hex.and_then(|h| u64::from_str_radix(h, 16).ok()) {
                self.at += len;
                return Ok(Token::Int(v as i64));
            }
            if word.bytes().all(|c| c.is_ascii_digit()) {
                self.at += len;
                return Ok(Token::Int(word.parse().unwrap_or(i64::MAX)));
            }
        }
        if rest.as_bytes().get(len) == Some(&b'$') {
            len += 1;
        }
        self.at += len;
        Ok(Token::Name(rest[..len].into()))
    }
}
