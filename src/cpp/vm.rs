//! Runs parsed rules.

use std::collections::HashMap;
use std::sync::Arc;

use arrayvec::ArrayVec;

use crate::ast::{Expr, Op, Stmt};
use crate::bytes::{cut, length};
use crate::names::Sym;
use crate::program::{Meaning, Program, fit};
use crate::store::{ANY, Kind, Map, Node, Obj, Place, Plain, Slot, Store, TypeId};
use crate::{Error, Host, Result};

/// Steps one action may take, with everything it sets off. The largest
/// rules need a few thousand per target.
const FUEL: u32 = 5_000_000;
const DEPTH: u32 = 60;
const MAX_LIST: usize = 1 << 17;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Value {
    Null,
    Int(i64),
    Float(f64),
    /// A text that stands in the source.
    Str(Sym),
    Obj(Obj),
    /// A place in a list or map: a pointer into it or an iterator.
    Iter(Obj, u32),
    /// A pointer to a field that is a number.
    Field(Obj, u16),
    /// A pointer to a local variable.
    Local(u32),
    Function(Sym),
    Lambda(u32),
}

/// What a field is looked for in.
enum Holder {
    Value(Value),
    /// An entry of a list that was never used, and what the field starts with.
    Untouched(Value),
}

/// Whether evaluating this again could do something again.
fn changes(expr: &Expr) -> bool {
    match expr {
        Expr::Int(_) | Expr::Local(_) | Expr::Name(_) => false,
        Expr::Field(on, _) => changes(on),
        _ => true,
    }
}

/// The iterator behind the last entry.
pub(crate) const END: u32 = u32::MAX;

impl Value {
    pub fn int(self) -> Result<i64> {
        match self {
            Self::Int(value) => Ok(value),
            Self::Float(value) => Ok(value as i64),
            Self::Null => Ok(0),
            other => Err(Error::new(format!("{other:?} is not a number"))),
        }
    }

    pub fn truth(self) -> bool {
        match self {
            Self::Null => false,
            Self::Int(value) => value != 0,
            Self::Float(value) => value != 0.0,
            _ => true,
        }
    }

    pub fn is_null(self) -> bool {
        matches!(self, Self::Null | Self::Int(0))
    }

    pub fn obj(self) -> Result<Obj> {
        match self {
            Self::Obj(obj) => Ok(obj),
            other => Err(Error::new(format!("{other:?} is not an object"))),
        }
    }
}

impl From<bool> for Value {
    fn from(value: bool) -> Self {
        Self::Int(value as i64)
    }
}

impl From<i64> for Value {
    fn from(value: i64) -> Self {
        Self::Int(value)
    }
}

impl From<Option<Obj>> for Value {
    fn from(value: Option<Obj>) -> Self {
        value.map_or(Self::Null, Self::Obj)
    }
}

/// What the rules of one map keep.
#[derive(Default)]
pub struct State {
    pub store: Store,
    stack: Vec<Value>,
    lambdas: Vec<(u32, Frame)>,
    pub(crate) globals: HashMap<u32, Value, Plain>,
    fuel: u32,
    depth: u32,
    pub(crate) views: Vec<View>,
    pub(crate) tails: Vec<Tail>,
}

/// A struct that was read from a buffer which goes on behind it.
pub(crate) struct View {
    pub first: Obj,
    pub class: Sym,
    pub list: Obj,
    pub start: u32,
    pub size: u32,
    /// Those that were read since, by their distance.
    pub others: Vec<(i64, Obj)>,
}

/// What a packet puts behind its struct, with `WBUFP(p, p->length)`.
pub(crate) struct Tail {
    pub record: Obj,
    pub buffer: Obj,
    /// The structs that were placed there.
    pub parts: Vec<(u32, Obj)>,
}

impl State {
    pub(crate) fn with_tables(tables: Arc<Vec<Slot>>) -> Self {
        Self { store: Store::with_tables(tables), ..Self::default() }
    }

    /// Makes it usable again after a crash in the middle of a call.
    pub fn recover(&mut self) {
        self.depth = 0;
        self.stack.truncate(1);
        self.store.clear_temp();
        self.views.clear();
        self.tails.clear();
        self.lambdas.clear();
    }

    pub fn running(&self) -> bool {
        self.depth > 0
    }

    /// Steps taken since the first call, for measuring.
    pub fn steps(&self) -> u32 {
        FUEL.saturating_sub(self.fuel)
    }

    /// Frees everything that neither `roots` nor the rules know any more.
    /// Does nothing while a rule runs.
    pub fn collect(&mut self, roots: impl Iterator<Item = Value>) {
        if self.depth == 0 {
            self.store.collect(roots.chain(self.globals.values().copied()));
        }
    }

    pub fn list(&self, obj: Obj) -> Option<&Vec<Value>> {
        match self.store.node(obj) {
            Some(Node::List { values, .. }) => Some(values),
            _ => None,
        }
    }
}

/// Where local variables start and the object whose method runs.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Frame {
    base: usize,
    this: Option<Obj>,
}

enum Flow {
    Next,
    Break,
    Continue,
    Return(Value),
}

pub(crate) fn binary(op: Op, a: Value, b: Value) -> Result<Value> {
    if let (Value::Int(a), Value::Int(b)) = (a, b) {
        return whole(op, a, b);
    }
    if matches!(op, Op::Eq | Op::Ne) {
        let same = match (a, b) {
            (Value::Float(_), _) | (_, Value::Float(_)) => number(a)? == number(b)?,
            (Value::Iter(..), Value::Iter(..)) => a == b,
            _ if a.is_null() || b.is_null() => a.is_null() && b.is_null(),
            _ => a == b,
        };
        return Ok((same == (op == Op::Eq)).into());
    }
    if !matches!(a, Value::Float(_)) && !matches!(b, Value::Float(_)) {
        return whole(op, a.int()?, b.int()?);
    }
    let (a, b) = (number(a)?, number(b)?);
    Ok(match op.plain() {
        Op::Add => Value::Float(a + b),
        Op::Sub => Value::Float(a - b),
        Op::Mul => Value::Float(a * b),
        Op::Div => Value::Float(a / b),
        Op::Rem => Value::Float(a % b),
        Op::Lt => (a < b).into(),
        Op::Gt => (a > b).into(),
        Op::Le => (a <= b).into(),
        Op::Ge => (a >= b).into(),
        _ => return Err(Error::new("bits of a fraction")),
    })
}

pub(crate) fn number(value: Value) -> Result<f64> {
    match value {
        Value::Float(value) => Ok(value),
        other => other.int().map(|v| v as f64),
    }
}

fn whole(op: Op, a: i64, b: i64) -> Result<Value> {
    Ok(Value::Int(match op {
        Op::Add => a.wrapping_add(b),
        Op::Sub => a.wrapping_sub(b),
        Op::Mul => a.wrapping_mul(b),
        Op::Div | Op::Rem if b == 0 => return Err(Error::new("division by zero")),
        Op::Div => a.wrapping_div(b),
        Op::Rem => a.wrapping_rem(b),
        Op::And => a & b,
        Op::Or => a | b,
        Op::Xor => a ^ b,
        Op::Shl => a.wrapping_shl(b as u32),
        Op::Shr => a.wrapping_shr(b as u32),
        Op::Eq => (a == b) as i64,
        Op::Ne => (a != b) as i64,
        Op::Lt => (a < b) as i64,
        Op::Gt => (a > b) as i64,
        Op::Le => (a <= b) as i64,
        Op::Ge => (a >= b) as i64,
        _ => return big(op, a as u64, b as u64),
    }))
}

/// Apart from the others, which are needed much more often.
#[inline(never)]
fn big(op: Op, a: u64, b: u64) -> Result<Value> {
    Ok(Value::Int(match op {
        Op::DivBig | Op::RemBig if b == 0 => return Err(Error::new("division by zero")),
        Op::DivBig => (a / b) as i64,
        Op::RemBig => (a % b) as i64,
        Op::ShrBig => a.wrapping_shr(b as u32) as i64,
        Op::LtBig => (a < b) as i64,
        Op::GtBig => (a > b) as i64,
        Op::LeBig => (a <= b) as i64,
        Op::GeBig => (a >= b) as i64,
        _ => return Err(Error::new("not possible with numbers")),
    }))
}

/// Arguments without an allocation; none of the rules pass more.
type Args = ArrayVec<Value, 24>;

fn push(args: &mut Args, value: Value) -> Result<()> {
    args.try_push(value).map_err(|_| Error::new("too many arguments"))
}

impl Program {
    /// Runs a function by its number, with its own variables.
    pub(crate) fn invoke<H: Host>(
        &self,
        host: &mut H,
        function: u32,
        this: Option<Obj>,
        args: &mut [Value],
    ) -> Result<Value> {
        let state = host.state();
        if state.depth == 0 {
            state.fuel = FUEL;
            // Place 0 stands for no function.
            if state.stack.is_empty() {
                state.stack.push(Value::Null);
            }
        }
        if state.depth >= DEPTH {
            return Err(Error::new("too many calls inside each other"));
        }
        state.depth += 1;
        let base = state.stack.len();
        let result = self.run(host, function, Frame { base, this }, args);
        let state = host.state();
        state.stack.truncate(base);
        state.depth -= 1;
        // Setting up skills reads the result afterwards.
        if state.depth == 0 && self.ready {
            state.store.clear_temp();
            state.views.clear();
            state.tails.clear();
            state.lambdas.clear();
        }
        result.map_err(|e| {
            let function = &self.functions[function as usize];
            let place = self.describe(function, e.0.line.unwrap_or(function.line));
            e.inside(&place)
        })
    }

    fn run<H: Host>(&self, host: &mut H, function: u32, frame: Frame, args: &mut [Value]) -> Result<Value> {
        let function = &self.functions[function as usize];
        let state = host.state();
        state.stack.resize(frame.base + function.slots as usize, Value::Null);
        for (index, param) in function.params.iter().enumerate() {
            let value = if param.rest {
                let rest = args.get(index..).unwrap_or(&[]);
                // A function can hand on the list it got itself.
                match rest {
                    [Value::Obj(one)] if matches!(host.state().store.node(*one), Some(Node::Args(..))) => rest[0],
                    _ => Value::Obj(host.state().store.add(Place::Temp, 0, Node::Args(rest.to_vec(), 0))),
                }
            } else if let Some(arg) = args.get(index).copied() {
                if param.copy {
                    self.copy(host, arg, Place::Temp, 0)?
                } else if param.out && !param.pointer && !matches!(arg, Value::Iter(..)) {
                    fit(param.ty, self.load(host, arg)?)
                } else {
                    fit(param.ty, arg)
                }
            } else if let Some(default) = &param.default {
                self.evaluate(host, Frame { this: None, ..frame }, default)?
            } else if let Some(default) = self.declared_default(function.class, function.name, args.len(), index) {
                self.evaluate(host, Frame { this: None, ..frame }, default)?
            } else {
                return Err(Error::new("too few arguments"));
            };
            host.state().stack[frame.base + index] = value;
        }
        if let Some(this) = frame.this {
            for (name, values) in &function.inits {
                let mut args = Args::new();
                for value in values {
                    push(&mut args, self.evaluate(host, frame, value)?)?;
                }
                if self.parsed.classes.contains_key(name) {
                    self.construct(host, *name, this, &mut args)?;
                } else if values.len() == 1 {
                    self.set(host, Value::Obj(this), *name, args[0])?;
                }
            }
        }
        let body = function.body.as_deref().unwrap_or(&[]);
        let result = match self.block(host, frame, body)? {
            Flow::Return(value) => fit(function.result, value),
            _ => Value::Null,
        };
        for (index, param) in function.params.iter().enumerate() {
            if param.out && index < args.len() {
                let after = host.state().stack[frame.base + index];
                match args[index] {
                    // The function wrote through this pointer itself.
                    Value::Iter(..) => {}
                    Value::Obj(_) | Value::Str(_) | Value::Local(_) | Value::Field(..)
                        if param.pointer && !param.reference => {}
                    place @ (Value::Local(_) | Value::Field(..)) => {
                        if place != after {
                            self.save(host, place, after)?;
                        }
                    }
                    _ => args[index] = after,
                }
            }
        }
        Ok(result)
    }

    /// Defaults are often written only where the function is declared.
    fn declared_default(&self, class: Option<Sym>, name: Sym, args: usize, index: usize) -> Option<&Expr> {
        let declared = match class {
            None => &self.functions[self.overload(name, args, false)? as usize],
            Some(class) => &self.functions[*self.declared.get(&(class, name))? as usize],
        };
        declared.params.get(index)?.default.as_ref()
    }

    fn construct<H: Host>(&self, host: &mut H, class: Sym, this: Obj, args: &mut [Value]) -> Result<()> {
        let Some(list) = self.constructors.get(&class) else { return Ok(()) };
        let function = |f: &&u32| &self.functions[**f as usize];
        let fitting = list.iter().filter(|f| function(f).params.len() >= args.len() && function(f).body.is_some());
        let Some(chosen) = fitting.min_by_key(|f| function(f).params.len()) else { return Ok(()) };
        self.invoke(host, *chosen, Some(this), args).map(|_| ())
    }

    /// Calls a function by name: of the host or of the rules.
    pub fn call_name<H: Host>(&self, host: &mut H, name: Sym, args: &mut [Value]) -> Result<Value> {
        self.call_from(host, Frame::default(), name, args)
    }

    fn call_from<H: Host>(&self, host: &mut H, frame: Frame, name: Sym, args: &mut [Value]) -> Result<Value> {
        if let Some(this) = frame.this
            && let Some(class) = self.class_of(host, this)
            && let Some(method) = self.choose_method(host, class, name, args)
        {
            return self.call_method(host, this, method, args);
        }
        if let Some(native) = self.natives[name as usize] {
            let mut full = Args::new();
            let given = args.len();
            args.iter().try_for_each(|a| push(&mut full, *a))?;
            let mut fixed = given;
            if let Some(declared) = self.overload(name, given, false).or_else(|| self.overload(name, given, true)) {
                let params = &self.functions[declared as usize].params;
                fixed = params.iter().position(|p| p.rest).unwrap_or(given).min(given);
                for param in params.iter().skip(given) {
                    if let Some(default) = &param.default {
                        push(&mut full, self.evaluate(host, Frame::default(), default)?)?;
                    }
                }
            }
            return self
                .with_values(host, &mut full, fixed, |host, args| host.call(self, native as usize, args))
                .map_err(|e| e.inside(self.text(name)));
        }
        if let Some(function) = self.overload(name, args.len(), true) {
            return self.invoke(host, function, None, args);
        }
        // `e_mode(5)` turns a number into an enum.
        if args.len() == 1 && self.parsed.enum_types.contains(&name) {
            return Ok(args[0]);
        }
        if args.is_empty() && self.types.layout(name).is_some() {
            return self.make(host, name, Place::Temp, 0);
        }
        self.built_in(host, name, args)
    }

    /// Natives see numbers where the rules pass pointers to them. What a
    /// native changes is stored behind the pointer.
    fn with_values<H: Host>(
        &self,
        host: &mut H,
        args: &mut [Value],
        fixed: usize,
        run: impl FnOnce(&mut H, &mut [Value]) -> Result<Value>,
    ) -> Result<Value> {
        let mut places: Args = args.iter().take(24.min(fixed)).map(|_| Value::Null).collect();
        for (place, arg) in places.iter_mut().zip(args.iter_mut()).take(fixed) {
            if matches!(arg, Value::Local(_) | Value::Field(..)) {
                *place = *arg;
                *arg = self.load(host, *arg)?;
            }
        }
        let result = run(host, args)?;
        for (place, arg) in places.iter().zip(args.iter()).take(fixed) {
            if !matches!(place, Value::Null) {
                self.save(host, *place, *arg)?;
            }
        }
        Ok(result)
    }

    /// The value behind a pointer.
    pub fn load<H: Host>(&self, host: &mut H, value: Value) -> Result<Value> {
        match value {
            Value::Local(at) => host.state().stack.get(at as usize).copied().ok_or_else(|| Error::new("lost variable")),
            Value::Field(obj, at) => self.read_slot(host, obj, at as usize),
            Value::Iter(obj, at) => match host.state().store.node(obj) {
                Some(Node::List { .. } | Node::Text(_)) => self.at_index(host, Value::Obj(obj), Value::Int(at.into())),
                _ => Ok(value),
            },
            other => Ok(other),
        }
    }

    pub fn save<H: Host>(&self, host: &mut H, place: Value, value: Value) -> Result<()> {
        match place {
            Value::Local(at) => {
                if let Some(place) = host.state().stack.get_mut(at as usize) {
                    *place = keep_kind(*place, value);
                }
                Ok(())
            }
            Value::Field(obj, at) => self.write_slot(host, obj, at as usize, value),
            Value::Iter(obj, at) => self.put(host, obj, Value::Int(at.into()), value).map(|_| ()),
            Value::Obj(obj) => self.fill(host, obj, value),
            other => Err(Error::new(format!("{other:?} is not a pointer"))),
        }
    }

    /// Calls a function that was passed as a value.
    pub fn call_value<H: Host>(&self, host: &mut H, function: Value, args: &mut [Value]) -> Result<Value> {
        match function {
            Value::Function(name) => self.call_name(host, name, args),
            Value::Lambda(at) => {
                let (lambda, frame) = match at & ALONE {
                    0 => host.state().lambdas[at as usize],
                    _ => (at & !ALONE, Frame { base: host.state().stack.len(), this: None }),
                };
                let lambda = &self.parsed.lambdas[lambda as usize];
                if at & ALONE != 0 {
                    host.state().stack.resize(frame.base + lambda.slots as usize, Value::Null);
                }
                for ((slot, ty), value) in lambda.params.iter().zip(args.iter()) {
                    host.state().stack[frame.base + *slot as usize] = fit(*ty, *value);
                }
                let result = self.block(host, frame, &lambda.body)?;
                for ((slot, _), value) in lambda.params.iter().zip(args.iter_mut()) {
                    *value = host.state().stack[frame.base + *slot as usize];
                }
                Ok(if let Flow::Return(value) = result { value } else { Value::Null })
            }
            other => Err(Error::new(format!("{other:?} is not a function"))),
        }
    }

    fn block<H: Host>(&self, host: &mut H, frame: Frame, block: &[Stmt]) -> Result<Flow> {
        for stmt in block {
            match self.execute(host, frame, stmt)? {
                Flow::Next => {}
                other => return Ok(other),
            }
        }
        Ok(Flow::Next)
    }

    fn execute<H: Host>(&self, host: &mut H, frame: Frame, stmt: &Stmt) -> Result<Flow> {
        let state = host.state();
        match state.fuel.checked_sub(1) {
            Some(left) => state.fuel = left,
            None if state.depth > 0 && self.ready => return Err(Error::new("took too long")),
            None => {}
        }
        match stmt {
            Stmt::Expr(value, line) => {
                self.evaluate(host, frame, value).map_err(|e| e.at(*line))?;
            }
            Stmt::Declare { slot, ty, value, line } => {
                self.declare(host, frame, *slot, *ty, value.as_ref()).map_err(|e| e.at(*line))?;
            }
            Stmt::Block(block) => return self.block(host, frame, block),
            Stmt::If(test, yes, no, line) => {
                if self.evaluate(host, frame, test).map_err(|e| e.at(*line))?.truth() {
                    return self.execute(host, frame, yes);
                } else if let Some(no) = no {
                    return self.execute(host, frame, no);
                }
            }
            Stmt::While(test, body) => {
                while self.evaluate(host, frame, test)?.truth() {
                    match self.execute(host, frame, body)? {
                        Flow::Break => break,
                        Flow::Return(value) => return Ok(Flow::Return(value)),
                        _ => {}
                    }
                }
            }
            Stmt::DoWhile(body, test) => loop {
                match self.execute(host, frame, body)? {
                    Flow::Break => break,
                    Flow::Return(value) => return Ok(Flow::Return(value)),
                    _ => {}
                }
                if !self.evaluate(host, frame, test)?.truth() {
                    break;
                }
            },
            Stmt::For(start, test, step, body) => {
                self.execute(host, frame, start)?;
                loop {
                    if let Some(test) = test
                        && !self.evaluate(host, frame, test)?.truth()
                    {
                        break;
                    }
                    match self.execute(host, frame, body)? {
                        Flow::Break => break,
                        Flow::Return(value) => return Ok(Flow::Return(value)),
                        _ => {}
                    }
                    if let Some(step) = step {
                        self.evaluate(host, frame, step)?;
                    }
                }
            }
            Stmt::Each(slot, over, body) => {
                let over = self.evaluate(host, frame, over)?;
                for value in self.entries(host, over)? {
                    host.state().stack[frame.base + *slot as usize] = value;
                    match self.execute(host, frame, body)? {
                        Flow::Break => break,
                        Flow::Return(value) => return Ok(Flow::Return(value)),
                        _ => {}
                    }
                }
            }
            Stmt::Switch(switch) => {
                let value = self.evaluate(host, frame, &switch.value)?.int()?;
                let jumps = match switch.jumps.get() {
                    Some(jumps) => jumps,
                    None => {
                        let mut jumps = HashMap::default();
                        for (label, at) in &switch.labels {
                            if let Some(label) = label {
                                let label = self.evaluate(host, Frame::default(), label)?.int()?;
                                jumps.entry(label).or_insert(*at);
                            }
                        }
                        switch.jumps.get_or_init(|| jumps)
                    }
                };
                let default = || switch.labels.iter().find(|l| l.0.is_none()).map(|l| l.1);
                if let Some(start) = jumps.get(&value).copied().or_else(default) {
                    match self.block(host, frame, &switch.body[start..])? {
                        Flow::Break => {}
                        other => return Ok(other),
                    }
                }
            }
            Stmt::Return(value, line) => {
                return Ok(Flow::Return(match value {
                    Some(value) => self.evaluate(host, frame, value).map_err(|e| e.at(*line))?,
                    None => Value::Null,
                }));
            }
            Stmt::Break => return Ok(Flow::Break),
            Stmt::Continue => return Ok(Flow::Continue),
        }
        Ok(Flow::Next)
    }

    /// What `for (auto& x : list)` goes over.
    pub fn entries<H: Host>(&self, host: &mut H, over: Value) -> Result<Vec<Value>> {
        let fail = || Error::new(format!("cannot go over {over:?}"));
        let Value::Obj(mut obj) = over else { return Err(fail()) };
        if let Some(Node::Record { layout, .. }) = host.state().store.node(obj) {
            // Tables and statuses keep their entries in `data`.
            let at = self.types.layouts[*layout as usize].index.get(&self.data).ok_or_else(fail)?;
            obj = self.read_slot(host, obj, *at as usize)?.obj()?;
        }
        let count = match host.state().store.node(obj) {
            Some(Node::List { of, values }) if !self.types.inside(*of) => return Ok(values.clone()),
            Some(Node::List { values, .. }) => values.len(),
            Some(Node::Map(map)) => return Ok((0..map.entries.len() as u32).map(|i| Value::Iter(obj, i)).collect()),
            _ => return Err(fail()),
        };
        (0..count).map(|i| self.at_index(host, Value::Obj(obj), Value::Int(i as i64))).collect()
    }

    fn declare<H: Host>(&self, host: &mut H, frame: Frame, slot: u16, ty: TypeId, value: Option<&Expr>) -> Result<()> {
        let value = self.initial(host, frame, Place::Temp, ty, value)?;
        host.state().stack[frame.base + slot as usize] = value;
        Ok(())
    }

    pub(crate) fn initial<H: Host>(
        &self,
        host: &mut H,
        frame: Frame,
        place: Place,
        ty: TypeId,
        value: Option<&Expr>,
    ) -> Result<Value> {
        let start = match value {
            Some(value) => Some(self.evaluate(host, frame, value)?),
            None => None,
        };
        if !self.types.inside(ty) {
            let Some(mut start) = start else { return Ok(self.types.start(ty)) };
            // `int x{}` and `int x{5}`.
            if ty != ANY
                && let Value::Obj(obj) = start
                && let Some(list) = host.state().list(obj)
            {
                start = list.first().copied().unwrap_or(Value::Int(0));
            }
            return Ok(match self.types.kind(ty) {
                Kind::Num(ty) => {
                    let value = if matches!(start, Value::Field(..) | Value::Local(_)) {
                        self.load(host, start)?
                    } else {
                        start
                    };
                    fit(ty, value)
                }
                _ => start,
            });
        }
        let made = self.new_value(host, ty, place, 0)?;
        if let (Some(start), Value::Obj(obj)) = (start, made) {
            self.fill(host, obj, start)?;
        }
        Ok(made)
    }

    // Objects.

    /// A new struct of a class, set up by its constructor.
    pub fn make<H: Host>(&self, host: &mut H, class: Sym, place: Place, owner: u32) -> Result<Value> {
        let Some(layout) = self.types.layout(class) else {
            return Ok(Value::Obj(host.state().store.add(place, owner, Node::Loose(Vec::new()))));
        };
        let obj = host.state().store.add(place, owner, self.blank(layout));
        if self
            .constructors
            .get(&class)
            .is_some_and(|l| l.iter().any(|f| self.functions[*f as usize].params.is_empty()))
        {
            self.construct(host, class, obj, &mut [])?;
        }
        Ok(Value::Obj(obj))
    }

    fn blank(&self, layout: u32) -> Node {
        let fields = &self.types.layouts[layout as usize].fields;
        Node::Record { layout, values: fields.iter().map(|f| self.types.start(f.1)).collect() }
    }

    pub(crate) fn new_value<H: Host>(&self, host: &mut H, ty: TypeId, place: Place, owner: u32) -> Result<Value> {
        let node = match self.types.kind(ty) {
            Kind::Record(class) => return self.make(host, class, place, owner),
            Kind::Text | Kind::Chars(_) => Node::Text(String::new()),
            Kind::List(of) | Kind::Set(of) => Node::List { of, values: Vec::new() },
            Kind::Sized(of, length) => {
                Node::List { of, values: vec![self.types.start(of); self.types.lengths[length as usize] as usize] }
            }
            Kind::Map(of, order) => Node::Map(Box::new(Map::new(of, order))),
            _ => return Ok(self.types.start(ty)),
        };
        let open = matches!(self.types.kind(ty), Kind::Sized(_, length) if self.types.lengths[length as usize] == 0);
        let sorted = matches!(self.types.kind(ty), Kind::Set(_));
        let made = host.state().store.add(place, owner, node);
        if open || sorted {
            host.state().store.set_kind(made, open, sorted);
        }
        Ok(Value::Obj(made))
    }

    /// Where a new part of `obj` belongs.
    fn beside<H: Host>(&self, host: &mut H, obj: Obj) -> (Place, u32) {
        let owner = host.state().store.slot(obj).map_or(0, |s| s.owner);
        (if obj.place() == Place::Temp { Place::Temp } else { Place::Live }, owner)
    }

    pub fn class_of<H: Host>(&self, host: &mut H, obj: Obj) -> Option<Sym> {
        match host.state().store.node(obj) {
            Some(Node::Record { layout, .. }) => Some(self.types.layouts[*layout as usize].class),
            _ => None,
        }
    }

    fn lost(&self) -> Error {
        Error::new("this object does not exist any more")
    }

    fn read_slot<H: Host>(&self, host: &mut H, obj: Obj, at: usize) -> Result<Value> {
        let Some(Node::Record { layout, values }) = host.state().store.node(obj) else { return Err(self.lost()) };
        let layout = &self.types.layouts[*layout as usize];
        if layout.hosted[at] != 0 {
            return host.read(self, obj, layout.hosted[at] as usize - 1);
        }
        let value = values[at];
        if value == Value::Null && self.types.inside(layout.fields[at].1) {
            let (place, owner) = self.beside(host, obj);
            let made = self.new_value(host, layout.fields[at].1, place, owner)?;
            if let Some(Node::Record { values, .. }) = host.state().store.node_mut(obj) {
                values[at] = made;
            }
            return Ok(made);
        }
        Ok(value)
    }

    fn write_slot<H: Host>(&self, host: &mut H, obj: Obj, at: usize, value: Value) -> Result<()> {
        let Some(Node::Record { layout, values }) = host.state().store.node(obj) else { return Err(self.lost()) };
        let layout = &self.types.layouts[*layout as usize];
        let ty = layout.fields[at].1;
        if layout.hosted[at] != 0 {
            let value = if let Kind::Num(ty) = self.types.kind(ty) { fit(ty, value) } else { value };
            return host.write(self, obj, layout.hosted[at] as usize - 1, value);
        }
        let old = values[at];
        let value = self.stored(host, obj, ty, old, value)?;
        if obj.place() == Place::Fixed
            && let (Value::Int(_), Value::Int(new)) = (old, value)
            && host.state().store.set_in_table(obj, at, new)
        {
            return Ok(());
        }
        match host.state().store.node_mut(obj) {
            Some(Node::Record { values, .. }) => values[at] = value,
            _ => return Err(Error::new("a table cannot be changed")),
        }
        Ok(())
    }

    /// Turns `value` into what is kept inside `holder`. `old` is what is
    /// there now; structs and lists are changed in place.
    fn stored<H: Host>(&self, host: &mut H, holder: Obj, ty: TypeId, old: Value, value: Value) -> Result<Value> {
        Ok(match self.types.kind(ty) {
            Kind::Num(ty) => {
                let value =
                    if let Value::Field(..) | Value::Local(_) = value { self.load(host, value)? } else { value };
                fit(ty, value)
            }
            Kind::Bits(bits, signed) => {
                let shift = 64 - u32::from(bits.clamp(1, 64));
                let value = value.int()? << shift;
                Value::Int(if signed { value >> shift } else { (value as u64 >> shift) as i64 })
            }
            Kind::Any => match value {
                // Whatever outlives this rule must not point to what does not.
                Value::Obj(from) if from.place() == Place::Temp && holder.place() != Place::Temp => {
                    let owner = self.beside(host, holder).1;
                    self.copy(host, value, Place::Live, owner)?
                }
                Value::Local(_) | Value::Lambda(_) if holder.place() != Place::Temp => {
                    return Err(Error::new("a pointer to a local variable cannot be kept"));
                }
                _ => value,
            },
            _ => {
                let target = match old {
                    Value::Obj(old) => old,
                    _ => {
                        let (place, owner) = self.beside(host, holder);
                        self.new_value(host, ty, place, owner)?.obj()?
                    }
                };
                self.fill(host, target, value)?;
                Value::Obj(target)
            }
        })
    }

    /// `target = value` for structs, lists, maps and texts.
    pub fn fill<H: Host>(&self, host: &mut H, target: Obj, value: Value) -> Result<()> {
        if value == Value::Obj(target) {
            return Ok(());
        }
        if matches!(host.state().store.node(target), Some(Node::Text(_))) {
            let text = self.string(host, value)?;
            if let Some(Node::Text(old)) = host.state().store.node_mut(target) {
                *old = text;
            }
            return Ok(());
        }
        let value = if let Value::Iter(..) = value { self.load(host, value)? } else { value };
        let Value::Obj(source) = value else { return self.clear(host, target, 0) };
        let from = host.state().store.node(source).cloned().ok_or_else(|| self.lost())?;
        let to = host.state().store.node(target).cloned().ok_or_else(|| self.lost())?;
        match (to, from) {
            (Node::Record { layout: a, .. }, Node::Record { layout: b, values }) => {
                let (a, b) = (&self.types.layouts[a as usize], &self.types.layouts[b as usize]);
                for (at, value) in values.iter().enumerate() {
                    let to = if a.class == b.class { Some(at as u16) } else { a.index.get(&b.fields[at].0).copied() };
                    let Some(to) = to else { continue };
                    let value = if b.hosted[at] != 0 { self.read_slot(host, source, at)? } else { *value };
                    self.write_slot(host, target, to as usize, value)?;
                }
            }
            (Node::Record { layout, .. }, Node::List { values, .. }) => {
                self.clear(host, target, 0)?;
                let count = self.types.layouts[layout as usize].fields.len();
                for (at, value) in values.into_iter().take(count).enumerate() {
                    self.write_slot(host, target, at, value)?;
                }
            }
            (Node::List { of, values: old }, Node::List { values, .. }) => {
                // `= {0}` clears a fixed list, all others get this length.
                let sized = !old.is_empty() && old.len() > values.len();
                let mut new = Vec::with_capacity(values.len().max(old.len()));
                for (at, value) in values.into_iter().enumerate() {
                    let old = old.get(at).copied().unwrap_or(self.types.start(of));
                    // Neither was ever used.
                    let unused = old == Value::Null && value == Value::Null;
                    new.push(if unused { value } else { self.stored(host, target, of, old, value)? });
                }
                if sized {
                    new.resize(old.len(), self.types.start(of));
                }
                if let Some(Node::List { values, .. }) = host.state().store.node_mut(target) {
                    *values = new;
                }
            }
            (Node::Map(to), Node::Map(from)) => {
                let mut map = Map::like(&to);
                map.texts = from.texts;
                for (key, value) in from.entries {
                    let value = self.stored(host, target, to.of, Value::Null, value)?;
                    map.insert(key, value);
                }
                if let Some(Node::Map(place)) = host.state().store.node_mut(target) {
                    **place = map;
                }
            }
            (Node::Map(_), Node::List { values, .. }) => {
                self.clear(host, target, 0)?;
                for pair in values {
                    let key = self.at_index(host, pair, Value::Int(0))?;
                    let value = self.at_index(host, pair, Value::Int(1))?;
                    self.put(host, target, key, value)?;
                }
            }
            (Node::Loose(_), from @ (Node::Loose(_) | Node::List { .. })) => {
                if let Some(node) = host.state().store.node_mut(target) {
                    *node = from;
                }
            }
            (Node::Loose(_), Node::Record { layout, values }) => {
                let names = &self.types.layouts[layout as usize].fields;
                let fields = names.iter().map(|f| f.0).zip(values.iter().copied()).collect();
                if let Some(node) = host.state().store.node_mut(target) {
                    *node = Node::Loose(fields);
                }
            }
            _ => return Err(Error::new("these two do not fit together")),
        }
        Ok(())
    }

    /// Frees an object and all that is part of it; what it only points to
    /// stays. Whoever still points to it finds nothing there.
    pub fn free<H: Host>(&self, host: &mut H, object: Obj) {
        let store = &mut host.state().store;
        let mut open = vec![object];
        while let Some(object) = open.pop() {
            let parts = |ty: TypeId, value: &Value| value.obj().ok().filter(|_| self.types.inside(ty));
            match store.node(object) {
                Some(Node::Record { layout, values }) => {
                    let fields = &self.types.layouts[*layout as usize].fields;
                    open.extend(fields.iter().zip(values).filter_map(|((_, ty), value)| parts(*ty, value)));
                }
                Some(Node::List { of, values }) => open.extend(values.iter().filter_map(|v| parts(*of, v))),
                Some(Node::Map(map)) => open.extend(map.entries.iter().filter_map(|e| parts(map.of, &e.1))),
                _ => {}
            }
            store.remove(object);
        }
    }

    /// Whether two lists or structs surely have the same contents, found
    /// without looking at their bytes.
    pub(crate) fn same(&self, store: &Store, a: Value, b: Value, depth: u32) -> bool {
        let (a, b) = match (a, b) {
            (Value::Int(a), Value::Int(b)) => return a == b,
            (Value::Null, Value::Null) => return true,
            (Value::Obj(a), Value::Obj(b)) if depth < 8 => (a, b),
            _ => return false,
        };
        let all = |a: &[Value], b: &[Value]| {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| self.same(store, *a, *b, depth + 1))
        };
        match (store.node(a), store.node(b)) {
            (Some(Node::List { of: x, values: a }), Some(Node::List { of: y, values: b })) => x == y && all(a, b),
            (Some(Node::Record { layout: x, values: a }), Some(Node::Record { layout: y, values: b })) => {
                x == y && self.types.layouts[*x as usize].hosted.iter().all(|h| *h == 0) && all(a, b)
            }
            _ => false,
        }
    }

    /// Copies every field from `start` on.
    pub(crate) fn fill_from<H: Host>(&self, host: &mut H, to: Obj, from: Obj, start: usize) -> Result<()> {
        let Some(Node::Record { values, .. }) = host.state().store.node(from) else { return Err(self.lost()) };
        for at in start..values.len() {
            let value = self.read_slot(host, from, at)?;
            self.write_slot(host, to, at, value)?;
        }
        Ok(())
    }

    /// Sets everything from field `start` on to nothing.
    pub(crate) fn clear<H: Host>(&self, host: &mut H, target: Obj, start: usize) -> Result<()> {
        let mut inner = Vec::new();
        match host.state().store.node(target) {
            Some(Node::Record { values, .. }) => {
                for at in start..values.len() {
                    self.clear_slot(host, target, at)?;
                }
                return Ok(());
            }
            Some(Node::List { values, .. }) => inner.extend(values.iter().filter_map(|v| v.obj().ok())),
            _ => {}
        }
        match host.state().store.node_mut(target) {
            Some(Node::List { of, values }) => {
                let start = self.types.start(*of);
                let inside = self.types.inside(*of);
                values.iter_mut().for_each(|v| *v = start);
                if inside {
                    inner.into_iter().for_each(|o| host.state().store.remove(o));
                }
            }
            Some(Node::Map(map)) => map.clear(),
            Some(Node::Text(text)) => text.clear(),
            Some(Node::Loose(fields)) => fields.clear(),
            Some(_) => {}
            None => return Err(self.lost()),
        }
        Ok(())
    }

    fn clear_slot<H: Host>(&self, host: &mut H, target: Obj, at: usize) -> Result<()> {
        let Some(Node::Record { layout, values }) = host.state().store.node(target) else { return Err(self.lost()) };
        let layout = &self.types.layouts[*layout as usize];
        match values[at] {
            Value::Obj(inner) if self.types.inside(layout.fields[at].1) => self.clear(host, inner, 0),
            Value::Null if self.types.inside(layout.fields[at].1) && layout.hosted[at] == 0 => Ok(()),
            _ => self.write_slot(host, target, at, self.types.start(layout.fields[at].1)),
        }
    }

    /// A copy with everything inside it. Pointers still point to the same.
    pub fn copy<H: Host>(&self, host: &mut H, value: Value, place: Place, owner: u32) -> Result<Value> {
        let Value::Obj(from) = value else { return Ok(value) };
        let mut node = host.state().store.node(from).cloned().ok_or_else(|| self.lost())?;
        let child = |host: &mut H, ty: Option<TypeId>, value: &mut Value| -> Result<()> {
            if let Value::Obj(inner) = *value
                && (ty.is_some_and(|t| self.types.inside(t))
                    || inner.place() == Place::Temp && place == Place::Live && inner != from)
            {
                *value = self.copy(host, *value, place, owner)?;
            }
            Ok(())
        };
        match &mut node {
            Node::Record { layout, values } => {
                let layout = &self.types.layouts[*layout as usize];
                for (at, value) in values.iter_mut().enumerate() {
                    if layout.hosted[at] != 0 {
                        *value = self.read_slot(host, from, at)?;
                    } else {
                        child(host, Some(layout.fields[at].1), value)?;
                    }
                }
            }
            Node::List { of, values } => values.iter_mut().try_for_each(|v| child(host, Some(*of), v))?,
            Node::Map(map) => {
                let of = map.of;
                map.entries.iter_mut().try_for_each(|e| child(host, Some(of), &mut e.1))?;
            }
            Node::Loose(fields) => fields.iter_mut().try_for_each(|f| child(host, None, &mut f.1))?,
            _ => {}
        }
        Ok(Value::Obj(host.state().store.add(place, owner, node)))
    }

    /// Reads `on.name`.
    pub fn get<H: Host>(&self, host: &mut H, on: Value, name: Sym) -> Result<Value> {
        match on {
            Value::Obj(obj) => match host.state().store.node(obj) {
                Some(Node::Record { layout, .. }) => {
                    let layout = &self.types.layouts[*layout as usize];
                    match layout.index.get(&name) {
                        Some(at) => self.read_slot(host, obj, *at as usize),
                        // The original reads whatever lies there, like the
                        // `state.warping` of a monster.
                        None => host.missing(&format!("{} of a {}", self.text(name), self.text(layout.class))),
                    }
                }
                Some(Node::Loose(fields)) => Ok(fields.iter().find(|f| f.0 == name).map_or(Value::Null, |f| f.1)),
                // A pointer to several is a pointer to the first.
                Some(Node::List { .. }) => {
                    let second = name == self.second;
                    let inner = self.at_index(host, on, Value::Int(second.into()))?;
                    if second || name == self.first { Ok(inner) } else { self.get(host, inner, name) }
                }
                Some(_) => Err(Error::new(format!("{} of a map or text", self.text(name)))),
                None => Err(self.lost()),
            },
            Value::Iter(obj, at) => match host.state().store.node(obj) {
                Some(Node::Map(map)) if name == self.first || name == self.second => {
                    let entry = *map.entries.get(at as usize).ok_or_else(|| self.lost())?;
                    if name == self.first {
                        return Ok(match map.texts.get(&entry.0) {
                            Some(text) => {
                                let text = text.to_string();
                                self.new_text(host, text)
                            }
                            None => Value::Int(entry.0),
                        });
                    }
                    let of = map.of;
                    if entry.1 == Value::Null && self.types.inside(of) {
                        return self.at_index(host, Value::Obj(obj), Value::Int(entry.0));
                    }
                    Ok(entry.1)
                }
                _ => {
                    let inner = self.load(host, on)?;
                    if inner == on {
                        return Err(Error::new(format!("{} of a place", self.text(name))));
                    }
                    self.get(host, inner, name)
                }
            },
            _ => Err(Error::new(format!("{} of nothing", self.text(name)))),
        }
    }

    /// `on.name = value`.
    pub fn set<H: Host>(&self, host: &mut H, on: Value, name: Sym, value: Value) -> Result<()> {
        match on {
            Value::Obj(obj) => match host.state().store.node(obj) {
                Some(Node::Record { layout, .. }) => {
                    let layout = &self.types.layouts[*layout as usize];
                    let Some(at) = layout.index.get(&name) else {
                        return Err(Error::new(format!("{} has no {}", self.text(layout.class), self.text(name))));
                    };
                    self.write_slot(host, obj, *at as usize, value)
                }
                Some(Node::Loose(_)) => {
                    let value = self.stored(host, obj, ANY, Value::Null, value)?;
                    if obj.place() == Place::Fixed {
                        return match value {
                            Value::Int(value) if host.state().store.set_loose_in_table(obj, name, value) => Ok(()),
                            _ => Err(Error::new("a table cannot be changed")),
                        };
                    }
                    if let Some(Node::Loose(fields)) = host.state().store.node_mut(obj) {
                        match fields.iter_mut().find(|f| f.0 == name) {
                            Some(field) => field.1 = value,
                            None => fields.push((name, value)),
                        }
                    }
                    Ok(())
                }
                Some(Node::List { .. }) if name == self.first || name == self.second => {
                    self.put(host, obj, Value::Int((name == self.second).into()), value).map(|_| ())
                }
                Some(Node::List { .. }) => {
                    let inner = self.at_index(host, on, Value::Int(0))?;
                    self.set(host, inner, name, value)
                }
                Some(_) => Err(Error::new(format!("{} of a map or text", self.text(name)))),
                None => Err(self.lost()),
            },
            Value::Iter(obj, at) => match host.state().store.node(obj) {
                Some(Node::Map(map)) => {
                    let key = map.entries.get(at as usize).ok_or_else(|| self.lost())?.0;
                    self.put(host, obj, Value::Int(key), value).map(|_| ())
                }
                _ => {
                    let inner = self.load(host, on)?;
                    self.set(host, inner, name, value)
                }
            },
            _ => Err(Error::new(format!("{} of nothing", self.text(name)))),
        }
    }

    /// What `on` of `on.name` is.
    fn holder<H: Host>(&self, host: &mut H, frame: Frame, on: &Expr, name: Sym) -> Result<Holder> {
        let Expr::Index(list, index) = on else { return Ok(Holder::Value(self.evaluate(host, frame, on)?)) };
        let entries = self.evaluate(host, frame, list)?;
        let at = self.evaluate(host, frame, index)?;
        Ok(match self.untouched(host, entries, at, name) {
            // Finding it again must not count twice.
            Some(start) if !(changes(list) || changes(index)) => Holder::Untouched(start),
            _ => Holder::Value(self.at_index(host, entries, at)?),
        })
    }

    /// Reads the number `list[index].name` where that entry was never used, and
    /// leaves it so: rules search through hundreds of empty places, like those
    /// of a storage, for every player.
    fn untouched<H: Host>(&self, host: &mut H, list: Value, index: Value, name: Sym) -> Option<Value> {
        let (Value::Obj(list), Value::Int(at)) = (list, index) else { return None };
        let Some(Node::List { of, values }) = host.state().store.node(list) else { return None };
        if *values.get(usize::try_from(at).ok()?)? != Value::Null {
            return None;
        }
        let Kind::Record(class) = self.types.kind(*of) else { return None };
        if self.constructors.contains_key(&class) {
            return None;
        }
        let layout = &self.types.layouts[self.types.layout(class)? as usize];
        let field = *layout.index.get(&name)? as usize;
        let ty = layout.fields[field].1;
        (layout.hosted[field] == 0 && !self.types.inside(ty)).then(|| self.types.start(ty))
    }

    /// Reads `on[index]`.
    pub fn at_index<H: Host>(&self, host: &mut H, on: Value, index: Value) -> Result<Value> {
        // `p[3]` where `p` points into a list.
        if let Value::Iter(list, start) = on
            && let Value::Int(by) = index
            && let Some(node) = host.state().store.node(list)
            && (start != END || matches!(node, Node::Text(_)))
            && matches!(node, Node::List { .. } | Node::Text(_))
        {
            if start == END {
                return Ok(Value::Int(0));
            }
            return self.at_index(host, Value::Obj(list), Value::Int(i64::from(start) + by));
        }
        let on = if let Value::Iter(..) | Value::Field(..) | Value::Local(_) = on { self.load(host, on)? } else { on };
        let Value::Obj(obj) = on else {
            return match on {
                Value::Str(text) => Ok(Value::Int(byte(self.text(text), index.int()?))),
                // `p[0]` where `p` points to one number.
                _ if index.is_null() => Ok(on),
                _ => Err(Error::new("this is not a list")),
            };
        };
        if let Value::Str(_) | Value::Obj(_) = index {
            if self.class_of(host, obj).is_some() {
                let name = self.string(host, index)?;
                return self.child(host, obj, &name);
            }
            let key = Value::Int(self.key(host, index)?);
            return self.at_index(host, on, key);
        }
        let key = index.int()?;
        let open = host.state().store.slot(obj).is_some_and(|s| s.open);
        let (of, value) = match host.state().store.node(obj) {
            // rAthena looks one too low for skills at level zero.
            Some(Node::List { of, .. }) if key == -1 && matches!(self.types.kind(*of), Kind::Num(_)) => {
                return Ok(self.types.start(*of));
            }
            Some(Node::List { of, values }) => {
                let at = usize::try_from(key).map_err(|_| Error::new("a negative place in a list"))?;
                match values.get(at) {
                    Some(value) => (*of, *value),
                    // The list at the end of a packet has no length.
                    None if at == values.len() && open => {
                        let of = *of;
                        let made = self.new_value(host, of, Place::Temp, 0)?;
                        if let Some(Node::List { values, .. }) = host.state().store.node_mut(obj) {
                            values.push(made);
                        }
                        return Ok(made);
                    }
                    None => return Err(Error::new(format!("place {at} in a list of {}", values.len()))),
                }
            }
            Some(Node::Map(map)) => match map.find(key) {
                Some(at) => (map.of, map.entries[at].1),
                None if !self.types.inside(map.of) => return Ok(self.types.start(map.of)),
                None => (map.of, Value::Null),
            },
            Some(Node::Text(text)) => return Ok(Value::Int(byte(text, key))),
            Some(Node::Wide { list, start, width }) => {
                let (list, at, width) = (*list, i64::from(*start) + key, *width);
                return Ok(Value::Int(self.read_wide(host, list, at.max(0) as usize, width)));
            }
            // `unit[0]` where `unit` is only one.
            Some(_) if key == 0 => return Ok(on),
            Some(_) => return self.view_beside(host, obj, key),
            None => return Err(self.lost()),
        };
        if value == Value::Null && self.types.inside(of) {
            let (place, owner) = self.beside(host, obj);
            let made = self.new_value(host, of, place, owner)?;
            match host.state().store.node_mut(obj) {
                Some(Node::List { values, .. }) => values[key as usize] = made,
                Some(Node::Map(map)) => {
                    map.insert(key, made);
                }
                _ => {}
            }
            return Ok(made);
        }
        Ok(value)
    }

    /// `node["Name"]`: the entry of `data` with this name, or nothing.
    pub fn child<H: Host>(&self, host: &mut H, obj: Obj, name: &str) -> Result<Value> {
        let list = self.get(host, Value::Obj(obj), self.data)?.obj()?;
        let store = &host.state().store;
        let Some(Node::List { values, .. }) = store.node(list) else {
            return Err(Error::new("nothing has a name here"));
        };
        let named = |entry: &Value| {
            let Value::Obj(entry) = entry else { return false };
            let Some(Node::Record { values, .. }) = store.node(*entry) else { return false };
            let Some(Value::Obj(text)) = values.first() else { return false };
            matches!(store.node(*text), Some(Node::Text(text)) if text == name)
        };
        Ok(values.iter().copied().find(named).unwrap_or(Value::Null))
    }

    /// `obj[index] = value`; lists and maps grow if needed.
    pub fn put<H: Host>(&self, host: &mut H, obj: Obj, index: Value, value: Value) -> Result<Value> {
        let key = self.key(host, index)?;
        let outside = || Error::new(format!("place {key} is outside of the list"));
        let (of, old) = match host.state().store.node(obj) {
            Some(Node::List { of, values }) => {
                let at = usize::try_from(key).ok().filter(|a| *a < MAX_LIST).ok_or_else(outside)?;
                (*of, values.get(at).copied().unwrap_or(Value::Null))
            }
            Some(Node::Map(map)) => (map.of, map.find(key).map_or(Value::Null, |at| map.entries[at].1)),
            Some(Node::Text(_)) => {
                let letter = value.int()? as u8 as char;
                if let Some(Node::Text(text)) = host.state().store.node_mut(obj) {
                    let at = usize::try_from(key).ok().filter(|a| *a < MAX_LIST).ok_or_else(outside)?;
                    if letter == '\0' {
                        cut(text, at);
                    } else if at >= length(text) {
                        text.push(letter);
                    } else {
                        *text = text.chars().enumerate().map(|(i, c)| if i == at { letter } else { c }).collect();
                    }
                }
                return Ok(value);
            }
            Some(Node::Wide { list, start, width }) => {
                let (list, at, width) = (*list, i64::from(*start) + key, usize::from(*width).min(8));
                let at = usize::try_from(at).map_err(|_| outside())?;
                self.write_buffer(host, list, at, &value.int()?.to_le_bytes()[..width])?;
                return Ok(value);
            }
            Some(_) if key == 0 => {
                self.fill(host, obj, value)?;
                return Ok(value);
            }
            Some(_) => return Err(Error::new("this is not a list")),
            None => return Err(self.lost()),
        };
        let value = self.stored(host, obj, of, old, value)?;
        if obj.place() == Place::Fixed
            && let (Value::Int(_), Value::Int(new)) = (old, value)
            && host.state().store.set_in_table(obj, key as usize, new)
        {
            return Ok(value);
        }
        let start = self.types.start(of);
        let text = if key == index.int().unwrap_or(!key) { None } else { self.string(host, index).ok() };
        if let Some(map) = host.state().store.own_map(obj) {
            if let Some(text) = text {
                map.texts.insert(key, text.into());
            }
            map.insert(key, value);
            return Ok(value);
        }
        match host.state().store.node_mut(obj) {
            Some(Node::List { values, .. }) => {
                let at = key as usize;
                if at >= values.len() {
                    values.resize(at + 1, start);
                }
                values[at] = value;
            }
            Some(Node::Map(map)) => {
                if let Some(text) = text {
                    map.texts.insert(key, text.into());
                }
                map.insert(key, value);
            }
            _ => return Err(Error::new("a table cannot be changed")),
        }
        Ok(value)
    }

    fn assign<H: Host>(&self, host: &mut H, frame: Frame, place: &Expr, value: Value) -> Result<Value> {
        match place {
            Expr::Local(slot) => {
                let place = &mut host.state().stack[frame.base + *slot as usize];
                *place = keep_kind(*place, value);
                return Ok(*place);
            }
            Expr::Field(on, name) => match self.holder(host, frame, on, *name)? {
                Holder::Untouched(start) if start == value => {}
                Holder::Untouched(_) => {
                    let on = self.evaluate(host, frame, on)?;
                    self.set(host, on, *name, value)?;
                }
                Holder::Value(on) => self.set(host, on, *name, value)?,
            },
            Expr::Index(on, index) => {
                let mut on = self.evaluate(host, frame, on)?;
                let index = self.evaluate(host, frame, index)?;
                let mut index = index;
                if let Value::Iter(list, start) = on {
                    if start != END
                        && let Value::Int(by) = index
                        && matches!(host.state().store.node(list), Some(Node::List { .. }))
                    {
                        (on, index) = (Value::Obj(list), Value::Int(i64::from(start) + by));
                    } else {
                        on = self.load(host, on)?;
                    }
                }
                match on {
                    Value::Obj(obj) => self.put(host, obj, index, value)?,
                    place if index.is_null() => {
                        self.save(host, place, value)?;
                        value
                    }
                    _ => return Err(Error::new("this is not a list")),
                };
            }
            Expr::Name(name) => {
                if let Some(this) = frame.this
                    && self.has_field(host, this, *name)
                {
                    self.set(host, Value::Obj(this), *name, value)?;
                } else if let Meaning::Global(index) = self.meanings[*name as usize] {
                    let old = self.named(host, frame, *name)?;
                    match old {
                        Value::Obj(obj) if self.types.inside(self.parsed.globals[index as usize].ty) => {
                            self.fill(host, obj, value)?;
                        }
                        _ => {
                            let value = match (self.types.kind(self.parsed.globals[index as usize].ty), value) {
                                (Kind::Num(ty), value) => fit(ty, value),
                                (_, Value::Obj(obj)) if obj.place() == Place::Temp => {
                                    self.copy(host, value, Place::Live, 0)?
                                }
                                (_, value) => value,
                            };
                            host.state().globals.insert(index, value);
                        }
                    }
                } else {
                    return Err(Error::new(format!("cannot change {}", self.text(*name))));
                }
            }
            Expr::Deref(on) => match self.evaluate(host, frame, on)? {
                // The caller gave the number itself and takes it back.
                Value::Int(_) | Value::Float(_) if matches!(**on, Expr::Local(_)) => {
                    return self.assign(host, frame, on, value);
                }
                on => self.save(host, on, value)?,
            },
            Expr::Cast(_, place) | Expr::View(_, place) | Expr::Address(place) | Expr::Copy(place) => {
                return self.assign(host, frame, place, value);
            }
            Expr::Pick(three) => {
                let yes = self.evaluate(host, frame, &three.0)?.truth();
                return self.assign(host, frame, if yes { &three.1 } else { &three.2 }, value);
            }
            // `getSCE(x)->y = …` is a field; this is a call that returns a reference.
            Expr::Call(..) | Expr::Method(..) => {
                let on = self.evaluate(host, frame, place)?;
                self.save(host, on, value)?;
            }
            _ => return Err(Error::new("cannot assign to this")),
        }
        Ok(value)
    }

    fn has_field<H: Host>(&self, host: &mut H, obj: Obj, name: Sym) -> bool {
        match host.state().store.node(obj) {
            Some(Node::Record { layout, .. }) => self.types.layouts[*layout as usize].index.contains_key(&name),
            _ => false,
        }
    }

    /// The simplest kinds are done where they are needed.
    #[inline(always)]
    pub(crate) fn evaluate<H: Host>(&self, host: &mut H, frame: Frame, expr: &Expr) -> Result<Value> {
        match expr {
            Expr::Int(value) => Ok(Value::Int(*value)),
            Expr::Local(slot) => local(host.state(), frame, *slot),
            _ => self.compute(host, frame, expr),
        }
    }

    /// Everything here is called very often and inside itself, so what needs
    /// much room on the stack is apart from it.
    fn compute<H: Host>(&self, host: &mut H, frame: Frame, expr: &Expr) -> Result<Value> {
        Ok(match expr {
            Expr::Int(value) => Value::Int(*value),
            Expr::Float(value) | Expr::Single(value) => Value::Float(*value),
            Expr::Str(text) => Value::Str(*text),
            Expr::Null => Value::Null,
            Expr::Local(slot) => local(host.state(), frame, *slot)?,
            Expr::This => frame.this.into(),
            Expr::Name(name) => self.named(host, frame, *name)?,
            Expr::Field(on, name) => match self.holder(host, frame, on, *name)? {
                Holder::Untouched(start) => start,
                Holder::Value(on) => self.get(host, on, *name)?,
            },
            Expr::Index(on, index) => {
                let on = self.evaluate(host, frame, on)?;
                let index = self.evaluate(host, frame, index)?;
                self.at_index(host, on, index)?
            }
            Expr::Neg(value) => match self.evaluate(host, frame, value)? {
                Value::Float(value) => Value::Float(-value),
                value => Value::Int(value.int()?.wrapping_neg()),
            },
            Expr::Not(value) => (!self.evaluate(host, frame, value)?.truth()).into(),
            Expr::Flip(value) => Value::Int(!self.evaluate(host, frame, value)?.int()?),
            Expr::Address(place) => self.address(host, frame, place)?,
            Expr::Deref(value) => {
                let value = self.evaluate(host, frame, value)?;
                match value {
                    // The first letter of a text.
                    Value::Obj(text) if matches!(host.state().store.node(text), Some(Node::Text(_))) => {
                        self.at_index(host, value, Value::Int(0))?
                    }
                    Value::Str(text) => Value::Int(byte(self.text(text), 0)),
                    _ => self.load(host, value)?,
                }
            }
            Expr::Binary(op, both) => {
                let a = self.evaluate(host, frame, &both.0)?;
                let b = self.evaluate(host, frame, &both.1)?;
                self.combine(host, *op, a, b)?
            }
            Expr::Both(both) => {
                (self.evaluate(host, frame, &both.0)?.truth() && self.evaluate(host, frame, &both.1)?.truth()).into()
            }
            Expr::Either(both) => {
                (self.evaluate(host, frame, &both.0)?.truth() || self.evaluate(host, frame, &both.1)?.truth()).into()
            }
            Expr::Pick(three) => {
                let yes = self.evaluate(host, frame, &three.0)?.truth();
                self.evaluate(host, frame, if yes { &three.1 } else { &three.2 })?
            }
            Expr::Assign(op, both) => {
                let value = self.evaluate(host, frame, &both.1)?;
                let value = match op {
                    None => value,
                    Some(op) => {
                        let before = self.evaluate(host, frame, &both.0)?;
                        self.combine(host, *op, before, value)?
                    }
                };
                self.assign(host, frame, &both.0, value)?
            }
            Expr::Cast(ty, value) => {
                let value = self.evaluate(host, frame, value)?;
                fit(*ty, value)
            }
            Expr::Call(..) | Expr::Super(..) | Expr::CallValue(..) | Expr::Method(..) => {
                self.do_call(host, frame, expr)?
            }
            _ => self.rare(host, frame, expr)?,
        })
    }

    #[inline(never)]
    fn do_call<H: Host>(&self, host: &mut H, frame: Frame, expr: &Expr) -> Result<Value> {
        let on = match expr {
            Expr::Method(on, ..) | Expr::CallValue(on, _) => self.evaluate(host, frame, on)?,
            _ => Value::Null,
        };
        let (Expr::Call(_, list, _) | Expr::Super(_, _, list) | Expr::CallValue(_, list) | Expr::Method(_, _, list, _)) =
            expr
        else {
            return Err(Error::new("not a call"));
        };
        let mut args = self.arguments(host, frame, list)?;
        let given = args.clone();
        let result = match expr {
            Expr::Call(name, _, line) => self.call_from(host, frame, *name, &mut args).map_err(|e| e.at(*line))?,
            Expr::Super(class, name, _) => match (self.find_method(*class, *name, list.len()), frame.this) {
                (Some(method), Some(this)) => self.call_method(host, this, method, &mut args)?,
                // Everything with a single instance has no fields.
                _ if self.text(*name) == "getInstance" => self.make(host, *class, Place::Temp, 0)?,
                // A base class that is part of the prelude.
                (None, Some(this)) if self.parsed.classes.contains_key(class) => {
                    self.table_method(host, this, *class, *name, &mut args)?
                }
                _ => self.call_from(host, frame, *name, &mut args)?,
            },
            Expr::Method(_, name, _, line) => {
                let result = self.method(host, on, *name, &mut args);
                result.map_err(|e| e.inside(self.text(*name)).at(*line))?
            }
            _ => self.call_value(host, on, &mut args)?,
        };
        self.write_back(host, frame, list, &given, &args)?;
        Ok(result)
    }

    #[inline(never)]
    fn rare<H: Host>(&self, host: &mut H, frame: Frame, expr: &Expr) -> Result<Value> {
        Ok(match expr {
            Expr::Copy(value) => {
                let value = self.evaluate(host, frame, value)?;
                self.copy(host, value, Place::Temp, 0)?
            }
            Expr::Lambda(lambda) => {
                // One in a `static` variable can outlive the function.
                if frame.base == 0 {
                    return Ok(Value::Lambda(*lambda | ALONE));
                }
                let state = host.state();
                state.lambdas.push((*lambda, frame));
                Value::Lambda(state.lambdas.len() as u32 - 1)
            }
            Expr::Step { by, before, ty, place } => {
                let old = self.evaluate(host, frame, place)?;
                let new = match old {
                    Value::Iter(obj, at) => self.moved(host, obj, at, *by)?,
                    Value::Obj(obj) => self.moved(host, obj, 0, *by)?,
                    _ => fit(*ty, binary(Op::Add, old, Value::Int(*by))?),
                };
                let new = self.assign(host, frame, place, new)?;
                if *before { new } else { old }
            }
            Expr::List(list) => {
                let mut values = Vec::with_capacity(list.len());
                for value in list {
                    values.push(self.evaluate(host, frame, value)?);
                }
                Value::Obj(host.state().store.add(Place::Temp, 0, Node::List { of: ANY, values }))
            }
            Expr::Make { class, args: list, stays } => {
                let mut args = self.arguments(host, frame, list)?;
                let place = if *stays { Place::Live } else { Place::Temp };
                if args.is_empty() {
                    return self.make(host, *class, place, 0);
                }
                let node = self.types.layout(*class).map_or_else(|| Node::Loose(Vec::new()), |l| self.blank(l));
                let obj = host.state().store.add(place, 0, node);
                if self.constructors.contains_key(class) {
                    self.construct(host, *class, obj, &mut args)?;
                } else {
                    let list = Node::List { of: ANY, values: args.to_vec() };
                    let list = host.state().store.add(Place::Temp, 0, list);
                    self.fill(host, obj, Value::Obj(list))?;
                }
                Value::Obj(obj)
            }
            Expr::New(ty, count) => {
                let Some(count) = count else { return self.new_value(host, *ty, Place::Live, 0) };
                let count = self.evaluate(host, frame, count)?.int()?.clamp(0, MAX_LIST as i64) as usize;
                let values = vec![self.types.start(*ty); count];
                Value::Obj(host.state().store.add(Place::Live, 0, Node::List { of: *ty, values }))
            }
            Expr::Arguments(slot) => {
                let list = host.state().stack[frame.base + usize::from(*slot)].obj()?;
                let Some(Node::Args(args, _)) = host.state().store.node(list) else {
                    return Err(Error::new("not a list of arguments"));
                };
                let args = args.clone();
                Value::Obj(host.state().store.add(Place::Temp, 0, Node::Args(args, 0)))
            }
            Expr::NextArgument(list) => {
                let list = self.evaluate(host, frame, list)?.obj()?;
                match host.state().store.node_mut(list) {
                    Some(Node::Args(args, at)) => {
                        *at += 1;
                        // Some rules ask for one more than they get.
                        args.get(*at as usize - 1).copied().unwrap_or(Value::Null)
                    }
                    _ => return Err(Error::new("not a list of arguments")),
                }
            }
            // The lengths of lists are not known while constants are read.
            Expr::SizeOf(_) | Expr::SizeOfType(_) if !self.sized => {
                return Err(Error::new("too early for sizes"));
            }
            Expr::SizeOf(value) => Value::Int(self.size_of(host, frame, value)?.max(1).into()),
            Expr::SizeOfType(ty) => Value::Int(self.size(*ty).max(1).into()),
            Expr::View(class, value) => {
                // The scratch buffer all packets are put together in; a new
                // struct is as good.
                if let Expr::Name(name) = &**value
                    && Some(*name) == self.scratch
                {
                    return self.make(host, *class, Place::Temp, 0);
                }
                let value = self.evaluate(host, frame, value)?;
                self.view(host, *class, value)?
            }
            Expr::Then(both) => {
                self.evaluate(host, frame, &both.0)?;
                self.evaluate(host, frame, &both.1)?
            }
            _ => return Err(Error::new("this has no value")),
        })
    }

    /// `a op b`, also for places in lists and for texts.
    fn combine<H: Host>(&self, host: &mut H, op: Op, a: Value, b: Value) -> Result<Value> {
        Ok(match (a, b) {
            (Value::Int(a), Value::Int(b)) => whole(op, a, b)?,
            (Value::Iter(list, at), Value::Int(by)) if matches!(op, Op::Add | Op::Sub) => {
                self.moved(host, list, at, if op == Op::Add { by } else { -by })?
            }
            // `list + 3`
            (Value::Obj(list), Value::Int(by))
                if op == Op::Add && matches!(host.state().store.node(list), Some(Node::List { .. })) =>
            {
                self.moved(host, list, 0, by)?
            }
            (Value::Obj(_), Value::Int(_)) if op == Op::Add => self.compare(host, op, a, b)?,
            // `"text" + 3`
            (Value::Str(text), Value::Int(by)) if op == Op::Add => {
                let text = self.new_text(host, self.text(text).to_owned()).obj()?;
                self.moved(host, text, 0, by)?
            }
            (Value::Iter(list, a), Value::Iter(other, b)) if op == Op::Sub && list == other => {
                let end = self.count(host, list)?;
                Value::Int(i64::from(a.min(end)) - i64::from(b.min(end)))
            }
            (Value::Iter(list, at), Value::Obj(start)) if op == Op::Sub && list == start => {
                Value::Int(i64::from(at.min(self.count(host, list)?)))
            }
            (Value::Str(_) | Value::Obj(_), Value::Str(_) | Value::Obj(_)) => self.compare(host, op, a, b)?,
            _ => binary(op, a, b)?,
        })
    }

    /// An iterator some places further on.
    pub(crate) fn moved<H: Host>(&self, host: &mut H, list: Obj, at: u32, by: i64) -> Result<Value> {
        let end = i64::from(self.count(host, list)?);
        let to = i64::from(at).min(end) + by;
        Ok(Value::Iter(list, if to >= end { END } else { to.max(0) as u32 }))
    }

    /// `&place`. Structs and lists stand for themselves.
    fn address<H: Host>(&self, host: &mut H, frame: Frame, place: &Expr) -> Result<Value> {
        match place {
            Expr::Local(slot) => {
                let at = frame.base + *slot as usize;
                Ok(match local(host.state(), frame, *slot)? {
                    value @ (Value::Obj(_) | Value::Iter(..)) => value,
                    _ => Value::Local(at as u32),
                })
            }
            Expr::Field(on, name) => {
                let on = self.evaluate(host, frame, on)?;
                if let Value::Obj(obj) = on
                    && let Some(Node::Record { layout, .. }) = host.state().store.node(obj)
                    && let Some(at) = self.types.layouts[*layout as usize].index.get(name)
                    && !self.types.inside(self.types.layouts[*layout as usize].fields[*at as usize].1)
                {
                    return Ok(Value::Field(obj, *at));
                }
                self.get(host, on, *name)
            }
            Expr::Index(on, index) => {
                let on = self.evaluate(host, frame, on)?;
                let index = self.evaluate(host, frame, index)?;
                // `prefix + name`
                if self.is_text(host, on) && self.is_text(host, index) {
                    return self.compare(host, Op::Add, on, index);
                }
                let (list, start) = match on {
                    Value::Iter(list, start) if start != END => (list, i64::from(start)),
                    Value::Str(text) => {
                        let text = self.text(text).to_owned();
                        (self.new_text(host, text).obj()?, 0)
                    }
                    on => (on.obj()?, 0),
                };
                // The place behind the last entry has an address as well.
                let at = start + index.int()?;
                if let Some(Node::List { of, values }) = host.state().store.node(list)
                    && !self.types.inside(*of)
                    && at >= values.len() as i64
                {
                    return Ok(Value::Iter(list, END));
                }
                if let Some(Node::Text(_)) = host.state().store.node(list) {
                    return self.moved(host, list, 0, at);
                }
                match self.at_index(host, Value::Obj(list), Value::Int(at))? {
                    value @ Value::Obj(_) => Ok(value),
                    _ => Ok(Value::Iter(list, at as u32)),
                }
            }
            _ => self.evaluate(host, frame, place),
        }
    }

    /// Texts are compared by what they say, objects by which they are.
    fn compare<H: Host>(&self, host: &mut H, op: Op, a: Value, b: Value) -> Result<Value> {
        if !self.is_text(host, a) && !self.is_text(host, b) {
            // `flags | other` of two bit sets.
            let state = host.state();
            if let (Value::Obj(left), Value::Obj(right)) = (a, b)
                && let (Some(left), Some(right)) = (state.list(left), state.list(right))
            {
                if matches!(op, Op::Eq | Op::Ne) {
                    return Ok(((left == right) == (op == Op::Eq)).into());
                }
                let both = left.iter().zip(right);
                let values = both.map(|(a, b)| whole(op, a.truth().into(), b.truth().into())).collect::<Result<_>>()?;
                return Ok(Value::Obj(host.state().store.add(Place::Temp, 0, Node::List { of: ANY, values })));
            }
            return match op {
                Op::Eq => Ok((a == b).into()),
                Op::Ne => Ok((a != b).into()),
                _ => Err(Error::new("objects have no order")),
            };
        }
        if op == Op::Add {
            let mut left = self.string(host, a)?;
            match b {
                Value::Int(char) => left.push(char as u8 as char),
                _ => left.push_str(&self.string(host, b)?),
            }
            return Ok(self.new_text(host, left));
        }
        let (a, b) = (self.string(host, a)?, self.string(host, b)?);
        Ok(match op {
            Op::Eq => (a == b).into(),
            Op::Ne => (a != b).into(),
            Op::Lt => (a < b).into(),
            Op::Gt => (a > b).into(),
            Op::Le => (a <= b).into(),
            Op::Ge => (a >= b).into(),
            _ => return Err(Error::new("not possible with texts")),
        })
    }

    pub fn new_text<H: Host>(&self, host: &mut H, text: String) -> Value {
        Value::Obj(host.state().store.add(Place::Temp, 0, Node::Text(text)))
    }

    /// The text behind a value.
    pub fn string<H: Host>(&self, host: &mut H, value: Value) -> Result<String> {
        match value {
            Value::Str(text) => Ok(self.text(text).to_owned()),
            Value::Obj(obj) => match host.state().store.node(obj) {
                Some(Node::Text(text)) => Ok(text.clone()),
                Some(Node::List { values, .. }) => {
                    let bytes = values.iter().map_while(|v| v.int().ok().filter(|b| *b != 0));
                    Ok(bytes.map(|b| b as u8 as char).collect())
                }
                _ => Err(Error::new("not a text")),
            },
            // From some place of a buffer on.
            Value::Iter(obj, at) => match host.state().store.node(obj) {
                Some(Node::Text(text)) => Ok(text.chars().skip(at as usize).collect()),
                Some(Node::List { of, values }) if !self.types.inside(*of) => {
                    let bytes = values.iter().skip(at as usize).map_while(|v| v.int().ok().filter(|b| *b != 0));
                    Ok(bytes.map(|b| b as u8 as char).collect())
                }
                _ => {
                    let inner = self.load(host, value)?;
                    if inner == value { Err(Error::new("not a text")) } else { self.string(host, inner) }
                }
            },
            Value::Null | Value::Int(0) => Ok(String::new()),
            Value::Int(value) => Ok(value.to_string()),
            _ => Err(Error::new("not a text")),
        }
    }

    fn arguments<H: Host>(&self, host: &mut H, frame: Frame, list: &[Expr]) -> Result<Args> {
        let mut args = Args::new();
        for value in list {
            push(&mut args, self.evaluate(host, frame, value)?)?;
        }
        Ok(args)
    }

    /// Stores what a function changed through references.
    fn write_back<H: Host>(
        &self,
        host: &mut H,
        frame: Frame,
        list: &[Expr],
        before: &[Value],
        after: &[Value],
    ) -> Result<()> {
        for (place, (before, after)) in list.iter().zip(before.iter().zip(after)) {
            if before != after
                && matches!(place, Expr::Local(_) | Expr::Field(..) | Expr::Index(..) | Expr::Name(_) | Expr::Deref(_))
            {
                self.assign(host, frame, place, *after)?;
            }
        }
        Ok(())
    }

    pub(crate) fn named<H: Host>(&self, host: &mut H, frame: Frame, name: Sym) -> Result<Value> {
        if let Some(this) = frame.this
            && self.has_field(host, this, name)
        {
            return self.get(host, Value::Obj(this), name);
        }
        match self.meanings[name as usize] {
            Meaning::Value(value) => Ok(value),
            Meaning::Function => Ok(Value::Function(name)),
            Meaning::Global(index) => {
                if let Some(value) = host.state().globals.get(&index).or_else(|| self.tables.get(&index)) {
                    return Ok(*value);
                }
                let global = &self.parsed.globals[index as usize];
                let value = self.initial(host, Frame::default(), Place::Live, global.ty, global.value.as_ref())?;
                host.state().globals.insert(index, value);
                Ok(value)
            }
            Meaning::Unknown => Err(Error::new(format!("unknown name {}", self.text(name)))),
        }
    }
}

fn local(state: &State, frame: Frame, slot: u16) -> Result<Value> {
    state.stack.get(frame.base + slot as usize).copied().ok_or_else(|| Error::new("a variable outside of its function"))
}

/// Marks lambdas that use no variables around them.
const ALONE: u32 = 1 << 31;

/// A whole number stays one, a fraction stays a fraction.
fn keep_kind(old: Value, new: Value) -> Value {
    match (old, new) {
        (Value::Float(_), Value::Int(value)) => Value::Float(value as f64),
        (Value::Int(_), Value::Float(value)) => Value::Int(value as i64),
        (_, value) => value,
    }
}

fn byte(text: &str, at: i64) -> i64 {
    let at = usize::try_from(at).ok();
    if text.is_ascii() {
        return at.and_then(|a| text.as_bytes().get(a)).map_or(0, |b| i64::from(*b));
    }
    at.and_then(|a| text.chars().nth(a)).map_or(0, |c| c as u8 as i8 as i64)
}
