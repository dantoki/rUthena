//! Values and variables.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, LazyLock, PoisonError, RwLock};

/// A name, stored once. Script names ignore case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Symbol(u32);

#[derive(Default)]
struct Interner {
    ids: HashMap<Arc<str>, u32>,
    names: Vec<Arc<str>>,
}

static NAMES: LazyLock<RwLock<Interner>> = LazyLock::new(RwLock::default);

impl Symbol {
    pub fn new(name: &str) -> Self {
        let name = name.to_ascii_lowercase();
        if let Some(id) = NAMES.read().unwrap_or_else(PoisonError::into_inner).ids.get(name.as_str()) {
            return Self(*id);
        }
        let mut names = NAMES.write().unwrap_or_else(PoisonError::into_inner);
        if let Some(id) = names.ids.get(name.as_str()) {
            return Self(*id);
        }
        let (id, name) = (names.names.len() as u32, Arc::<str>::from(name));
        names.names.push(name.clone());
        names.ids.insert(name, id);
        Self(id)
    }

    pub fn number(self) -> u32 {
        self.0
    }

    /// The name with this number, if there is one.
    pub fn from_number(number: u32) -> Option<Self> {
        let names = NAMES.read().unwrap_or_else(PoisonError::into_inner);
        ((number as usize) < names.names.len()).then_some(Self(number))
    }

    /// In lower case.
    pub fn name(self) -> Arc<str> {
        NAMES.read().unwrap_or_else(PoisonError::into_inner).names[self.0 as usize].clone()
    }
}

/// Where a variable lives, given by its prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Scope {
    /// `name`: saved with the character.
    Character,
    /// `@name`: until the character logs out.
    CharacterTemp,
    /// `$name`: saved with the server.
    Server,
    /// `$@name`: until the server stops.
    ServerTemp,
    /// `.name`: shared by an NPC and its duplicates.
    Npc,
    /// `.@name`: one function call.
    Local,
    /// `'name`: one instance.
    Instance,
    /// `#name` and `##name`: saved with the account.
    Account,
    /// Built-in character properties such as `Zeny`.
    Param,
}

impl Scope {
    pub fn of(name: &str) -> Self {
        let mut chars = name.chars();
        match (chars.next(), chars.next()) {
            (Some('$'), Some('@')) => Self::ServerTemp,
            (Some('$'), _) => Self::Server,
            (Some('.'), Some('@')) => Self::Local,
            (Some('.'), _) => Self::Npc,
            (Some('@'), _) => Self::CharacterTemp,
            (Some('#'), _) => Self::Account,
            (Some('\''), _) => Self::Instance,
            _ => Self::Character,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VarRef {
    pub name: Symbol,
    pub scope: Scope,
    /// The name ends in `$`.
    pub text: bool,
    pub index: u32,
    /// The function call a `.@` or `.` variable belongs to, or the id of a
    /// parameter.
    pub frame: u32,
}

impl VarRef {
    pub fn named(name: &str, index: u32, frame: u32) -> Self {
        Self { name: Symbol::new(name), scope: Scope::of(name), text: name.ends_with('$'), index, frame }
    }

    pub fn at(self, index: u32) -> Self {
        Self { index, ..self }
    }

    pub fn empty(self) -> Value {
        if self.text { Value::text("") } else { Value::Int(0) }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Int(i64),
    Str(Arc<str>),
    /// Not read yet, so that commands can write to it.
    Ref(VarRef),
    /// A position in the program.
    Label(u32),
}

/// The `-` label of `menu`: carry on with the next line.
pub const NEXT_LINE: u32 = u32::MAX;

impl Value {
    pub fn text(s: impl AsRef<str>) -> Self {
        Self::Str(Arc::from(s.as_ref()))
    }

    /// Like C's `atoi` for text.
    pub fn as_int(&self) -> i64 {
        match self {
            Self::Int(v) => *v,
            Self::Str(s) => parse_int(s),
            Self::Ref(_) => 0,
            Self::Label(pc) => (*pc).into(),
        }
    }

    pub fn as_text(&self) -> Arc<str> {
        match self {
            Self::Str(s) => s.clone(),
            Self::Int(v) => v.to_string().into(),
            Self::Ref(r) => r.name.name(),
            Self::Label(_) => "".into(),
        }
    }

    pub fn is_true(&self) -> bool {
        match self {
            // As in rAthena, a text counts as the number it begins with.
            Self::Str(s) => parse_int(s) != 0,
            other => other.as_int() != 0,
        }
    }

    /// Such a value is not kept.
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Str(s) => s.is_empty(),
            other => other.as_int() == 0,
        }
    }
}

impl From<i64> for Value {
    fn from(v: i64) -> Self {
        Self::Int(v)
    }
}

impl From<bool> for Value {
    fn from(v: bool) -> Self {
        Self::Int(v.into())
    }
}

/// Reads a number like C's `strtol`: base 0 stands for the one its start
/// shows, `0x` or `0`.
pub fn parse_based(text: &str, base: u32) -> i64 {
    let text = text.trim_start();
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let hex = digits.strip_prefix("0x").or_else(|| digits.strip_prefix("0X"));
    let (base, digits) = match (base, hex) {
        (0 | 16, Some(rest)) => (16, rest),
        (0, None) if digits.starts_with('0') => (8, digits),
        (0, None) => (10, digits),
        (base, _) => (base.clamp(2, 36), digits),
    };
    let end = digits.find(|c: char| !c.is_digit(base)).unwrap_or(digits.len());
    let value = if end == 0 { 0 } else { i64::from_str_radix(&digits[..end], base).unwrap_or(i64::MAX) };
    if negative { -value } else { value }
}

pub fn parse_int(s: &str) -> i64 {
    let s = s.trim_start();
    let (negative, digits) = match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    let value = digits
        .bytes()
        .take_while(u8::is_ascii_digit)
        .fold(0i64, |v, d| v.saturating_mul(10).saturating_add(i64::from(d - b'0')));
    if negative { -value } else { value }
}

/// A set of variables. Zero and empty text are not stored, as in rAthena.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Vars(HashMap<Symbol, BTreeMap<u32, Value>>);

impl Vars {
    pub fn get(&self, var: VarRef) -> Value {
        self.0.get(&var.name).and_then(|a| a.get(&var.index)).cloned().unwrap_or_else(|| var.empty())
    }

    pub fn set(&mut self, var: VarRef, value: Value) {
        if value.is_empty() {
            if let Some(array) = self.0.get_mut(&var.name) {
                array.remove(&var.index);
                if array.is_empty() {
                    self.0.remove(&var.name);
                }
            }
        } else {
            self.0.entry(var.name).or_default().insert(var.index, value);
        }
    }

    /// The highest used index plus one.
    pub fn len(&self, name: Symbol) -> u32 {
        self.0.get(&name).and_then(|a| a.last_key_value()).map_or(0, |(i, _)| i + 1)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (Symbol, u32, &Value)> {
        self.0.iter().flat_map(|(name, array)| array.iter().map(|(index, value)| (*name, *index, value)))
    }
}
