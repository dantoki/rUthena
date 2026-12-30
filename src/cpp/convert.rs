//! The types of expressions, as far as they can be told, and what C++ does to
//! numbers of different types before it works with them. Values carry no type
//! when rules run, so whatever makes a difference is written into the
//! expression as a cast. Where a type is not known, nothing is added.

use crate::ast::{Expr, Op, Ty};
use crate::names::Sym;
use crate::parse::Parser;
use crate::store::{Kind, TypeId};

const INT: Ty = Ty::Int(32, true);
const UNSIGNED: Ty = Ty::Int(32, false);
const LONG: Ty = Ty::Int(64, true);
const SIZE: Ty = Ty::Int(64, false);

/// The type of an expression.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Known {
    #[default]
    Nothing,
    Num(Ty),
    /// A struct itself, or a pointer to one.
    Class(Sym, bool),
    /// A list, map or text.
    Held(TypeId),
    /// A pointer to a number or to a list.
    Pointer(TypeId),
}

impl Known {
    fn number(self) -> Option<Ty> {
        match self {
            Self::Num(ty) => Some(ty),
            _ => None,
        }
    }
}

/// Small numbers become an `int` before anything is done with them.
pub fn promoted(ty: Ty) -> Ty {
    match ty {
        Ty::Bool | Ty::Int(8 | 16, _) => INT,
        other => other,
    }
}

/// The type both sides are turned into.
fn common(a: Ty, b: Ty) -> Ty {
    match (promoted(a), promoted(b)) {
        (Ty::Float, _) | (_, Ty::Float) => Ty::Float,
        (Ty::Single, _) | (_, Ty::Single) => Ty::Single,
        (SIZE, _) | (_, SIZE) => SIZE,
        (LONG, _) | (_, LONG) => LONG,
        (UNSIGNED, _) | (_, UNSIGNED) => UNSIGNED,
        _ => INT,
    }
}

/// `value` as this type.
pub fn to(ty: Ty, value: Expr) -> Expr {
    match (ty, value) {
        (Ty::Any, value) => value,
        (Ty::Int(..), Expr::Int(value)) => match crate::program::fit(ty, crate::vm::Value::Int(value)) {
            crate::vm::Value::Int(value) => Expr::Int(value),
            _ => Expr::Int(value),
        },
        // Only the lowest bits count.
        (Ty::Int(bits, _), Expr::Cast(Ty::Int(before, _), inner)) if bits <= before => Expr::Cast(ty, inner),
        (ty, value) => Expr::Cast(ty, Box::new(value)),
    }
}

impl Parser<'_> {
    pub(crate) fn known_type(&self, kind: TypeId, pointer: bool) -> Known {
        match (self.out.types.kind(kind), pointer) {
            (Kind::Record(class), pointer) => Known::Class(class, pointer),
            (Kind::Any, _) => Known::Nothing,
            (_, true) => Known::Pointer(kind),
            (Kind::Num(ty), _) => Known::Num(ty),
            (Kind::Bits(32.., false), _) => Known::Nothing,
            (Kind::Bits(..), _) => Known::Num(INT),
            _ => Known::Held(kind),
        }
    }

    /// What a class or what it extends knows of this name.
    fn in_class(&self, mut class: Sym, name: Sym, results: bool) -> Known {
        // Broken input could make a circle of classes.
        for _ in 0..16 {
            let found = match results {
                true => self.out.known_results.get(&(Some(class), name)),
                false => self.out.known_fields.get(&(class, name)),
            };
            if let Some(found) = found {
                return *found;
            }
            match self.out.classes.get(&class) {
                Some(Some(base)) => class = *base,
                _ => break,
            }
        }
        Known::Nothing
    }

    /// An entry of a list.
    pub(crate) fn known_entry(&self, list: Known) -> Known {
        match list {
            Known::Class(class, true) => Known::Class(class, false),
            Known::Pointer(kind) => self.known_type(kind, false),
            Known::Held(kind) => match self.out.types.kind(kind) {
                Kind::List(of) | Kind::Set(of) | Kind::Sized(of, _) | Kind::Map(of, _) => self.known_type(of, false),
                _ => Known::Nothing,
            },
            _ => Known::Nothing,
        }
    }

    pub(crate) fn known(&self, value: &Expr) -> Known {
        match value {
            Expr::Int(value) => Known::Num(match value {
                -0x8000_0000..=0x7fff_ffff => INT,
                0x8000_0000..=0xffff_ffff => UNSIGNED,
                _ => LONG,
            }),
            Expr::Float(_) => Known::Num(Ty::Float),
            Expr::Single(_) => Known::Num(Ty::Single),
            Expr::This => self.within.map_or(Known::Nothing, |class| Known::Class(class, true)),
            Expr::Local(slot) => self.known.get(slot).copied().unwrap_or_default(),
            Expr::Name(name) => match self.within.map(|class| self.in_class(class, *name, false)) {
                None | Some(Known::Nothing) => self.out.known_names.get(name).copied().unwrap_or_default(),
                Some(field) => field,
            },
            Expr::Field(on, name) => match self.known(on) {
                Known::Class(class, _) => self.in_class(class, *name, false),
                _ => Known::Nothing,
            },
            Expr::Index(list, _) => self.known_entry(self.known(list)),
            Expr::Address(place) => match self.known(place) {
                Known::Class(class, false) => Known::Class(class, true),
                _ => Known::Nothing,
            },
            Expr::Deref(pointer) => match self.known(pointer) {
                pointer @ (Known::Class(_, true) | Known::Pointer(_)) => self.known_entry(pointer),
                _ => Known::Nothing,
            },
            Expr::Copy(value) => self.known(value),
            Expr::Neg(value) | Expr::Flip(value) => match self.known(value) {
                Known::Num(ty) => Known::Num(promoted(ty)),
                _ => Known::Nothing,
            },
            Expr::Not(_) | Expr::Both(_) | Expr::Either(_) => Known::Num(Ty::Bool),
            Expr::Binary(op, both) => match op.plain() {
                Op::Eq | Op::Ne | Op::Lt | Op::Gt | Op::Le | Op::Ge => Known::Num(Ty::Bool),
                op => match (self.known(&both.0), self.known(&both.1)) {
                    (Known::Num(a), Known::Num(_)) if matches!(op, Op::Shl | Op::Shr) => Known::Num(promoted(a)),
                    (Known::Num(a), Known::Num(b)) => Known::Num(common(a, b)),
                    _ => Known::Nothing,
                },
            },
            Expr::Pick(three) => match (self.known(&three.1), self.known(&three.2)) {
                (Known::Num(a), Known::Num(b)) => Known::Num(if a == b { a } else { common(a, b) }),
                (a, b) if a == b => a,
                _ => Known::Nothing,
            },
            Expr::Assign(_, both) => self.known(&both.0),
            Expr::Step { place, .. } => self.known(place),
            Expr::Then(both) => self.known(&both.1),
            Expr::Cast(ty, _) if *ty != Ty::Any => Known::Num(*ty),
            Expr::SizeOf(_) | Expr::SizeOfType(_) => Known::Num(SIZE),
            Expr::View(class, _) => Known::Class(*class, true),
            Expr::Make { class, stays, .. } => Known::Class(*class, *stays),
            Expr::Super(class, name, _) => self.in_class(*class, *name, true),
            Expr::Call(name, args, _) => self.known_result(*name, args),
            Expr::Method(on, name, ..) => match self.known(on) {
                Known::Class(class, _) => self.in_class(class, *name, true),
                Known::Held(_) if matches!(self.names.text(*name), "size" | "length" | "count") => Known::Num(SIZE),
                _ => Known::Nothing,
            },
            _ => Known::Nothing,
        }
    }

    fn known_result(&self, name: Sym, args: &[Expr]) -> Known {
        if let Some(class) = self.within
            && let found @ (Known::Num(_) | Known::Class(..)) = self.in_class(class, name, true)
        {
            return found;
        }
        if let Some(found) = self.out.known_results.get(&(None, name)) {
            return *found;
        }
        match (self.names.text(name), args) {
            ("strlen" | "strtoul" | "strtoull" | "stoul", _) => Known::Num(SIZE),
            ("strtol" | "strtoll" | "atol" | "atoll" | "stol" | "stoll", _) => Known::Num(LONG),
            ("atoi" | "stoi" | "strcmp" | "strncmp" | "memcmp" | "sscanf", _) => Known::Num(INT),
            ("floor" | "ceil" | "round" | "sqrt" | "pow" | "log" | "log10" | "atof" | "strtod", _) => {
                Known::Num(Ty::Float)
            }
            // The same type in as out.
            ("min" | "max", [a, b]) => match (self.known(a), self.known(b)) {
                (a, b) if a == b => a,
                _ => Known::Nothing,
            },
            ("abs", [value]) => match self.known(value) {
                Known::Num(ty) => Known::Num(promoted(ty)),
                _ => Known::Nothing,
            },
            _ => Known::Nothing,
        }
    }

    /// Whether this number may be below zero.
    fn negative(&self, value: &Expr) -> bool {
        match value {
            Expr::Int(value) => *value < 0,
            Expr::Binary(Op::And, both) => self.negative(&both.0) && self.negative(&both.1),
            value => !matches!(self.known(value), Known::Num(Ty::Bool | Ty::Int(_, false))),
        }
    }

    /// One side of an operation, whose other side has another type.
    fn side(&self, ty: Ty, value: Expr) -> Expr {
        let needed = match ty {
            UNSIGNED => self.negative(&value),
            // Larger whole numbers are rounded before they are used.
            Ty::Single => match (&value, self.known(&value)) {
                (Expr::Int(value), _) => value.unsigned_abs() > 1 << 24,
                (_, Known::Num(Ty::Int(32.., _))) => true,
                _ => false,
            },
            _ => false,
        };
        if needed { to(ty, value) } else { value }
    }

    /// `a op b` for whatever types they have.
    pub(crate) fn operation(&self, op: Op, both: Box<(Expr, Expr)>) -> Expr {
        let (Some(a), Some(b)) = (self.known(&both.0).number(), self.known(&both.1).number()) else {
            return Expr::Binary(op, both);
        };
        let shift = matches!(op, Op::Shl | Op::Shr);
        let ty = if shift { promoted(a) } else { common(a, b) };
        let (left, right) = *both;
        let plain = |op, left, right| Expr::Binary(op, Box::new((left, right)));
        match (op, ty) {
            (_, INT | LONG | Ty::Float) => plain(op, left, right),
            (_, SIZE) => plain(op.big(), left, right),
            // `flags & ~some` of numbers without a sign has none either.
            (Op::And, _) if !self.negative(&left) || !self.negative(&right) => plain(op, left, right),
            (Op::Shr, _) => plain(op, left, right),
            (Op::Add | Op::Sub | Op::Mul | Op::And | Op::Or | Op::Xor | Op::Shl, UNSIGNED) => {
                let certain = matches!(op, Op::Or | Op::Xor) && !self.negative(&left) && !self.negative(&right);
                let value = plain(op, left, right);
                if certain { value } else { to(ty, value) }
            }
            (Op::Add | Op::Sub | Op::Mul | Op::Div, Ty::Single) => {
                to(ty, plain(op, self.side(ty, left), self.side(ty, right)))
            }
            _ => plain(op, self.side(ty, left), self.side(ty, right)),
        }
    }

    /// `-x` and `~x`.
    pub(crate) fn turned(&self, value: Expr) -> Expr {
        let inner = match &value {
            Expr::Neg(inner) | Expr::Flip(inner) => &**inner,
            _ => return value,
        };
        if self.known(inner) == Known::Num(UNSIGNED) { to(UNSIGNED, value) } else { value }
    }

    /// `test ? yes : no`: both become the same type.
    pub(crate) fn picked(&self, test: Expr, mut yes: Expr, mut no: Expr) -> Expr {
        if let (Some(a), Some(b)) = (self.known(&yes).number(), self.known(&no).number())
            && a != b
        {
            let ty = common(a, b);
            for (value, own) in [(&mut yes, a), (&mut no, b)] {
                let whole = matches!(own, Ty::Bool | Ty::Int(..));
                let old = std::mem::replace(value, Expr::Null);
                *value = match ty {
                    Ty::Float | Ty::Single if whole => to(ty, old),
                    _ => self.side(ty, old),
                };
            }
        }
        Expr::Pick(Box::new((test, yes, no)))
    }

    /// The type a number is stored with, if that changes numbers.
    pub(crate) fn stored_type(&self, place: &Expr) -> Ty {
        let ty = match place {
            Expr::Local(slot) => self.held_number(*slot).map_or(Ty::Any, |held| held.1),
            place => self.known(place).number().unwrap_or(Ty::Any),
        };
        if let Ty::Int(64, _) | Ty::Float = ty { Ty::Any } else { ty }
    }

    /// `place op= right` for something that is no local variable.
    pub(crate) fn changed(&self, op: Option<Op>, place: Expr, right: Expr) -> Expr {
        let ty = self.stored_type(&place);
        let Some(op) = op else {
            // Nobody else knows what a pointer points to.
            let right = if let Expr::Deref(_) = place { to(ty, right) } else { right };
            // What the whole expression gives is what was stored.
            let fits = match (&right, self.known(&right)) {
                (Expr::Int(_), _) => matches!(to(ty, right.clone()), Expr::Int(value) if Expr::Int(value).is(&right)),
                (_, Known::Num(own)) => own == ty || own == Ty::Bool,
                _ => true,
            };
            let value = Expr::Assign(None, Box::new((place, right)));
            return if fits || ty == Ty::Any { value } else { to(ty, value) };
        };
        if let (Some(a), Some(b)) = (self.known(&place).number(), self.known(&right).number()) {
            let common = common(a, b);
            let divides = matches!(op, Op::Div | Op::Rem) && matches!(common, UNSIGNED | SIZE);
            if divides || common == Ty::Single || op == Op::Shr && a == SIZE || matches!(place, Expr::Deref(_)) {
                let value = to(ty, self.operation(op, Box::new((place.clone(), right))));
                return Expr::Assign(None, Box::new((place, value)));
            }
        }
        Expr::Assign(Some(op), Box::new((place, right)))
    }
}

impl Expr {
    fn is(&self, other: &Self) -> bool {
        matches!((self, other), (Self::Int(a), Self::Int(b)) if a == b)
    }

    /// An assignment whose result nobody looks at.
    pub(crate) fn dropped(self) -> Self {
        match self {
            Self::Cast(_, inner) if matches!(*inner, Self::Assign(..)) => *inner,
            other => other,
        }
    }
}
