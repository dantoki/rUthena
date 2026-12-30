//! Parsed rule functions.

use std::collections::HashMap;
use std::sync::OnceLock;

use crate::names::Sym;
use crate::store::{Plain, TypeId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Ty {
    Bool,
    /// Bits and whether it has a sign.
    Int(u8, bool),
    /// `double`.
    Float,
    /// `float`: kept as a `double` that was rounded.
    Single,
    /// Everything that needs no conversion.
    Any,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    And,
    Or,
    Xor,
    Shl,
    Shr,
    Eq,
    Ne,
    Lt,
    Gt,
    Le,
    Ge,
    // Numbers of 64 bits without a sign, where that makes a difference.
    DivBig,
    RemBig,
    ShrBig,
    LtBig,
    GtBig,
    LeBig,
    GeBig,
}

impl Op {
    /// The same for numbers without a sign.
    pub fn big(self) -> Self {
        match self {
            Self::Div => Self::DivBig,
            Self::Rem => Self::RemBig,
            Self::Shr => Self::ShrBig,
            Self::Lt => Self::LtBig,
            Self::Gt => Self::GtBig,
            Self::Le => Self::LeBig,
            Self::Ge => Self::GeBig,
            other => other,
        }
    }

    pub fn plain(self) -> Self {
        match self {
            Self::DivBig => Self::Div,
            Self::RemBig => Self::Rem,
            Self::ShrBig => Self::Shr,
            Self::LtBig => Self::Lt,
            Self::GtBig => Self::Gt,
            Self::LeBig => Self::Le,
            Self::GeBig => Self::Ge,
            other => other,
        }
    }
}

#[derive(Debug, Clone)]
pub enum Expr {
    Int(i64),
    Float(f64),
    /// `1.5f`.
    Single(f64),
    Str(Sym),
    Null,
    This,
    Local(u16),
    Name(Sym),
    Field(Box<Expr>, Sym),
    Index(Box<Expr>, Box<Expr>),
    Neg(Box<Expr>),
    Not(Box<Expr>),
    Flip(Box<Expr>),
    /// `&x`: a reference if `x` is a number, else `x` itself.
    Address(Box<Expr>),
    /// `*x`.
    Deref(Box<Expr>),
    /// A struct or list that is assigned by value.
    Copy(Box<Expr>),
    /// A function written in place, by its number.
    Lambda(u32),
    Binary(Op, Box<(Expr, Expr)>),
    Both(Box<(Expr, Expr)>),
    Either(Box<(Expr, Expr)>),
    Pick(Box<(Expr, Expr, Expr)>),
    Assign(Option<Op>, Box<(Expr, Expr)>),
    /// `++` and `--`.
    Step {
        by: i64,
        before: bool,
        /// What the result has to fit into.
        ty: Ty,
        place: Box<Expr>,
    },
    Call(Sym, Vec<Expr>, u32),
    /// `Base::method(…)`.
    Super(Sym, Sym, Vec<Expr>),
    CallValue(Box<Expr>, Vec<Expr>),
    Method(Box<Expr>, Sym, Vec<Expr>, u32),
    Cast(Ty, Box<Expr>),
    List(Vec<Expr>),
    /// `make_unique<Class>(…)` and `Class{}`; the first kind stays.
    Make {
        class: Sym,
        args: Vec<Expr>,
        stays: bool,
    },
    /// `aCalloc(count, sizeof(type))` and the like.
    New(TypeId, Option<Box<Expr>>),
    /// The arguments behind `...`, from the first one.
    Arguments(u16),
    NextArgument(Box<Expr>),
    SizeOf(Box<Expr>),
    SizeOfType(TypeId),
    /// A pointer to bytes turned into one to a struct.
    View(Sym, Box<Expr>),
    Then(Box<(Expr, Expr)>),
}

#[derive(Debug)]
pub enum Stmt {
    /// With its line, like all others that can fail.
    Expr(Expr, u32),
    Declare {
        slot: u16,
        ty: TypeId,
        value: Option<Expr>,
        line: u32,
    },
    Block(Vec<Stmt>),
    If(Expr, Box<Stmt>, Option<Box<Stmt>>, u32),
    While(Expr, Box<Stmt>),
    DoWhile(Box<Stmt>, Expr),
    For(Box<Stmt>, Option<Expr>, Option<Expr>, Box<Stmt>),
    Each(u16, Expr, Box<Stmt>),
    Switch(Box<Switch>),
    Return(Option<Expr>, u32),
    Break,
    Continue,
}

#[derive(Debug)]
pub struct Switch {
    pub value: Expr,
    /// Where in `body` each label is; `None` is `default`.
    pub labels: Vec<(Option<Expr>, usize)>,
    pub body: Vec<Stmt>,
    /// Filled when the statement first runs, since labels use constants.
    pub jumps: OnceLock<HashMap<i64, usize, Plain>>,
}

#[derive(Debug)]
pub struct Param {
    pub ty: Ty,
    /// A struct that is handed over by value.
    pub copy: bool,
    /// The function can change the caller's number.
    pub out: bool,
    pub pointer: bool,
    pub reference: bool,
    /// The struct it is about, to tell functions of one name apart.
    pub class: Option<Sym>,
    /// The rest of the arguments, `va_list`.
    pub rest: bool,
    pub default: Option<Expr>,
}

#[derive(Debug)]
pub struct Function {
    pub name: Sym,
    pub class: Option<Sym>,
    pub file: u32,
    pub line: u32,
    pub params: Vec<Param>,
    pub slots: u16,
    pub result: Ty,
    /// What a constructor sets: its base class or fields.
    pub inits: Vec<(Sym, Vec<Expr>)>,
    /// `None` when it is only declared here.
    pub body: Option<Vec<Stmt>>,
}

/// A function inside a function. It shares the variables around it.
#[derive(Debug)]
pub struct Lambda {
    pub params: Vec<(u16, Ty)>,
    pub slots: u16,
    pub body: Vec<Stmt>,
}
