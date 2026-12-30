//! Runs compiled scripts. A thread can stop in the middle, for example while
//! a player reads a dialogue, and carry on later.

use std::sync::{Arc, PoisonError};

use crate::builtins;
use crate::compile::{BinOp, Op, Program};
use crate::value::{NEXT_LINE, Scope, Symbol, Value, VarRef, Vars};

/// What a command does next.
#[derive(Debug, PartialEq)]
pub enum Flow {
    Value(Value),
    /// Pause. The command's result is given to [`Thread::resume`].
    Wait,
    End,
    /// A function was entered; its result arrives when it returns.
    Call,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    Waiting,
    Ended,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{program} line {line}: {message}")]
pub struct ScriptError {
    pub program: String,
    pub line: u32,
    pub message: String,
}

/// The game, as seen by scripts.
pub trait Host {
    /// Variables other than `.@` and `.`.
    fn get(&mut self, var: VarRef) -> Result<Value, String>;
    fn set(&mut self, var: VarRef, value: Value) -> Result<(), String>;
    /// Sets a variable of the player with this character instead of the
    /// attached one.
    fn set_of(&mut self, character: i64, var: VarRef, _value: Value) -> Result<(), String> {
        Err(format!("{}: there is no player {character}", var.name.name()))
    }
    /// Highest used index plus one.
    fn array_len(&mut self, var: VarRef) -> u32;
    /// A command the script crate does not know. References in `args` are
    /// already read, except where [`Thread::raw`] is used.
    fn command(&mut self, thread: &mut Thread, name: Symbol, args: Args) -> Result<Flow, String>;
    /// A `function script`.
    fn function(&self, name: Symbol) -> Option<Arc<Program>>;
}

/// Arguments of a command. Kept raw, so commands can write to variables.
#[derive(Debug, Clone)]
pub struct Args(pub Vec<Value>);

impl Args {
    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn raw(&self, n: usize) -> Option<&Value> {
        self.0.get(n)
    }

    pub fn var(&self, n: usize) -> Result<VarRef, String> {
        match self.0.get(n) {
            Some(Value::Ref(var)) => Ok(*var),
            _ => Err(format!("argument {} must be a variable", n + 1)),
        }
    }
}

struct Frame {
    program: Arc<Program>,
    return_to: u32,
    /// Stack height to go back to.
    base: usize,
    locals: Vars,
    args: Vec<Value>,
    /// A script of its own: its end is not that of the others.
    apart: bool,
}

pub struct Thread {
    pub program: Arc<Program>,
    pc: u32,
    stack: Vec<Value>,
    frames: Vec<Frame>,
    /// Programs that ended, but gave a reference to a `.name` of theirs back.
    ended: Vec<Arc<Program>>,
    /// Turned off by `freeloop` for scripts with long loops.
    pub limited: bool,
}

/// From here on, the frame of a `.name` variable is the id of the NPC it
/// belongs to, and the host looks after it.
pub const OTHER_NPC: u32 = 1_000_000;
/// From here on, it is the place in [`Thread::ended`]; below, the function
/// call whose program it belongs to.
const ENDED: u32 = 500_000;

const MAX_STEPS: u32 = 1_000_000;
/// Even `freeloop` scripts must not stall a map for ever.
const MAX_FREE_STEPS: u32 = 50_000_000;
const MAX_FRAMES: usize = 256;
const MAX_TEXT: usize = 64 * 1024;

impl Thread {
    pub fn new(program: Arc<Program>, pc: u32) -> Self {
        let main = Frame {
            program: program.clone(),
            return_to: 0,
            base: 0,
            locals: Vars::default(),
            args: vec![],
            apart: false,
        };
        Self { program, pc, stack: Vec::new(), frames: vec![main], ended: Vec::new(), limited: true }
    }

    pub fn line(&self) -> u32 {
        self.program.line(self.pc.saturating_sub(1))
    }

    /// Whether the script does nothing with the result of the running command.
    pub fn ignores_result(&self) -> bool {
        matches!(self.program.code.get(self.pc as usize), Some(Op::Pop))
    }

    /// Gives the waiting command its result. Call [`Thread::run`] next.
    pub fn resume(&mut self, value: Value) {
        self.stack.push(value);
    }

    /// Continues at a label instead of after the current command.
    pub fn jump(&mut self, label: u32) {
        if label != NEXT_LINE {
            self.pc = label;
            // Whatever expression was running is abandoned; the value the
            // command is about to return is dropped by the statement's `Pop`.
            self.stack.truncate(self.frame().base);
        }
    }

    fn frame(&self) -> &Frame {
        self.frames.last().expect("the main frame is never removed")
    }

    /// Where it goes on, for others who are to run the rest as well.
    pub fn place(&self) -> (Arc<Program>, u32) {
        (self.program.clone(), self.pc)
    }

    pub fn call_args(&self) -> &[Value] {
        &self.frame().args
    }

    /// A `.@` or other variable by name, in the current call.
    pub fn var(&self, name: &str, index: u32) -> VarRef {
        VarRef::named(name, index, self.frames.len() as u32 - 1)
    }

    /// The program whose `.name` variable this is.
    fn owner(&self, var: VarRef) -> &Arc<Program> {
        let known = match var.frame.checked_sub(ENDED) {
            Some(at) => self.ended.get(at as usize),
            // Each call remembers the program it came from.
            None => self.frames.get(var.frame as usize + 1).map(|f| &f.program),
        };
        known.unwrap_or(&self.program)
    }

    pub fn read(&self, host: &mut impl Host, var: VarRef) -> Result<Value, String> {
        match var.scope {
            Scope::Local => Ok(self.frames.get(var.frame as usize).map_or_else(|| var.empty(), |f| f.locals.get(var))),
            Scope::Npc if var.frame < OTHER_NPC => {
                Ok(self.owner(var).vars.lock().unwrap_or_else(PoisonError::into_inner).get(var))
            }
            _ => host.get(var),
        }
    }

    pub fn write(&mut self, host: &mut impl Host, var: VarRef, value: Value) -> Result<(), String> {
        let value = self.value(host, &value)?;
        let value = if var.text { Value::Str(value.as_text()) } else { Value::Int(value.as_int()) };
        if var.index > i32::MAX as u32 {
            return Err(format!("index of {} is out of range", var.name.name()));
        }
        match var.scope {
            Scope::Local => {
                if let Some(frame) = self.frames.get_mut(var.frame as usize) {
                    frame.locals.set(var, value);
                }
                Ok(())
            }
            Scope::Npc if var.frame < OTHER_NPC => {
                self.owner(var).vars.lock().unwrap_or_else(PoisonError::into_inner).set(var, value);
                Ok(())
            }
            _ => host.set(var, value),
        }
    }

    pub fn array_len(&self, host: &mut impl Host, var: VarRef) -> u32 {
        match var.scope {
            Scope::Local => self.frames.get(var.frame as usize).map_or(0, |f| f.locals.len(var.name)),
            Scope::Npc if var.frame < OTHER_NPC => {
                self.owner(var).vars.lock().unwrap_or_else(PoisonError::into_inner).len(var.name)
            }
            _ => host.array_len(var),
        }
    }

    /// The value itself, or what a reference points to.
    pub fn value(&self, host: &mut impl Host, value: &Value) -> Result<Value, String> {
        match value {
            Value::Ref(var) => self.read(host, *var),
            other => Ok(other.clone()),
        }
    }

    pub fn int(&self, host: &mut impl Host, args: &Args, n: usize) -> Result<i64, String> {
        let raw = args.raw(n).ok_or_else(|| format!("argument {} is missing", n + 1))?;
        Ok(self.value(host, raw)?.as_int())
    }

    pub fn int_or(&self, host: &mut impl Host, args: &Args, n: usize, default: i64) -> Result<i64, String> {
        if n < args.len() { self.int(host, args, n) } else { Ok(default) }
    }

    pub fn text(&self, host: &mut impl Host, args: &Args, n: usize) -> Result<Arc<str>, String> {
        let raw = args.raw(n).ok_or_else(|| format!("argument {} is missing", n + 1))?;
        Ok(self.value(host, raw)?.as_text())
    }

    fn pop(&mut self) -> Result<Value, String> {
        self.stack.pop().ok_or_else(|| "a value is missing".into())
    }

    fn pop_value(&mut self, host: &mut impl Host) -> Result<Value, String> {
        let value = self.pop()?;
        self.value(host, &value)
    }

    fn take_args(&mut self, count: u16) -> Result<Vec<Value>, String> {
        let start = self.stack.len().checked_sub(count.into()).ok_or("arguments are missing")?;
        Ok(self.stack.split_off(start))
    }

    /// Runs until the script ends or waits. An error ends the script.
    pub fn run(&mut self, host: &mut impl Host) -> Result<Stop, ScriptError> {
        self.run_inner(host).map_err(|message| ScriptError {
            program: self.program.name.clone(),
            line: self.line(),
            message,
        })
    }

    fn run_inner(&mut self, host: &mut impl Host) -> Result<Stop, String> {
        let mut steps = 0;
        loop {
            steps += 1;
            if steps > if self.limited { MAX_STEPS } else { MAX_FREE_STEPS } {
                return Err("runs too long; is this an endless loop?".into());
            }
            let Some(op) = self.program.code.get(self.pc as usize).cloned() else {
                return Ok(Stop::Ended);
            };
            self.pc += 1;
            match op {
                Op::Int(v) => self.stack.push(Value::Int(v)),
                Op::Str(s) => self.stack.push(Value::Str(s)),
                Op::Label(pc) => self.stack.push(Value::Label(pc)),
                Op::Var(var) => {
                    let var = self.local(var);
                    self.stack.push(Value::Ref(var));
                }
                Op::Index(var) => {
                    let index = self.pop_value(host)?.as_int();
                    let index = u32::try_from(index)
                        .map_err(|_| format!("index {index} of {} is out of range", var.name.name()))?;
                    let var = self.local(var).at(index);
                    self.stack.push(Value::Ref(var));
                }
                Op::Bin(op) => {
                    let b = self.pop_value(host)?;
                    let a = self.pop_value(host)?;
                    self.stack.push(combine(op, &a, &b)?);
                }
                Op::Not => {
                    let v = self.pop_value(host)?;
                    self.stack.push((!v.is_true()).into());
                }
                Op::BitNot => {
                    let v = self.pop_value(host)?;
                    self.stack.push(Value::Int(!v.as_int()));
                }
                Op::Neg => {
                    let v = self.pop_value(host)?;
                    self.stack.push(Value::Int(v.as_int().saturating_neg()));
                }
                Op::Truth => {
                    let v = self.pop_value(host)?;
                    self.stack.push(v.is_true().into());
                }
                Op::Pop => {
                    self.stack.pop();
                }
                Op::Jump(to) => self.pc = to,
                Op::JumpIfZero(to) => {
                    if !self.pop_value(host)?.is_true() {
                        self.pc = to;
                    }
                }
                Op::ZeroAndJump(to) => {
                    if !self.pop_value(host)?.is_true() {
                        self.stack.push(Value::Int(0));
                        self.pc = to;
                    }
                }
                Op::OneAndJump(to) => {
                    if self.pop_value(host)?.is_true() {
                        self.stack.push(Value::Int(1));
                        self.pc = to;
                    }
                }
                Op::Case(value, to) => {
                    let v = self.pop_value(host)?;
                    if v.as_int() == value {
                        self.pc = to;
                    } else {
                        self.stack.push(v);
                    }
                }
                Op::Assign(op) => {
                    let mut value = self.pop_value(host)?;
                    let Value::Ref(var) = self.pop()? else {
                        return Err("only variables can be assigned".into());
                    };
                    if let Some(op) = op {
                        let old = self.read(host, var)?;
                        value = combine(op, &old, &value)?;
                    }
                    self.write(host, var, value)?;
                    self.stack.push(Value::Ref(var));
                }
                Op::Step { by, post } => {
                    let Value::Ref(var) = self.pop()? else {
                        return Err("only variables can be changed".into());
                    };
                    let old = self.read(host, var)?.as_int();
                    let new = old.saturating_add(by);
                    self.write(host, var, Value::Int(new))?;
                    self.stack.push(Value::Int(if post { old } else { new }));
                }
                Op::Command { name, args } => {
                    let args = Args(self.take_args(args)?);
                    let flow = match builtins::find(name) {
                        Some(builtin) => builtin(self, host, args),
                        None => host.command(self, name, args),
                    };
                    match flow.map_err(|e| format!("{}: {e}", name.name()))? {
                        Flow::Value(value) => self.stack.push(value),
                        Flow::Wait => return Ok(Stop::Waiting),
                        Flow::End if self.end() => {}
                        Flow::End => return Ok(Stop::Ended),
                        Flow::Call => {}
                    }
                }
                Op::CallLocal { to, args } => {
                    let args = self.take_args(args)?;
                    let program = self.program.clone();
                    self.enter(program, to, args)?;
                }
                Op::CallGlobal { name, args } => {
                    let args = self.take_args(args)?;
                    let program = host.function(name).ok_or_else(|| format!("{} does not exist", name.name()))?;
                    self.enter(program, 0, args)?;
                }
                Op::Return => {
                    // A reference to a variable of this call would dangle.
                    let value = match self.pop()? {
                        Value::Ref(var) if var.scope == Scope::Npc => Value::Ref(self.outlive(var)),
                        Value::Ref(var) if var.scope != Scope::Local || var.frame as usize + 1 < self.frames.len() => {
                            Value::Ref(var)
                        }
                        other => self.value(host, &other)?,
                    };
                    if self.frames.len() == 1 {
                        return Ok(Stop::Ended);
                    }
                    self.leave(value);
                }
                Op::End => {
                    if !self.end() {
                        return Ok(Stop::Ended);
                    }
                }
            }
        }
    }

    fn local(&self, var: VarRef) -> VarRef {
        match var.scope {
            Scope::Local | Scope::Npc => VarRef { frame: self.frames.len() as u32 - 1, ..var },
            _ => var,
        }
    }

    /// The same `.name` variable for the time after the current call.
    fn outlive(&mut self, var: VarRef) -> VarRef {
        let last = self.frames.len() - 1;
        if var.frame as usize != last || last == 0 {
            return var;
        }
        if Arc::ptr_eq(&self.program, &self.frames[last].program) {
            return VarRef { frame: last as u32 - 1, ..var };
        }
        let at = self.ended.iter().position(|p| Arc::ptr_eq(p, &self.program)).unwrap_or_else(|| {
            self.ended.push(self.program.clone());
            self.ended.len() - 1
        });
        VarRef { frame: ENDED + at as u32, ..var }
    }

    /// Calls a function. Its result ends up on the stack.
    pub fn enter(&mut self, program: Arc<Program>, to: u32, args: Vec<Value>) -> Result<(), String> {
        if self.frames.len() >= MAX_FRAMES {
            return Err("too many nested calls".into());
        }
        let caller = std::mem::replace(&mut self.program, program);
        let base = self.stack.len();
        self.frames.push(Frame {
            program: caller,
            return_to: self.pc,
            base,
            locals: Vars::default(),
            args,
            apart: false,
        });
        self.pc = to;
        Ok(())
    }

    /// Runs another script, like that of an item, and goes on after it.
    pub fn enter_apart(&mut self, program: Arc<Program>) -> Result<(), String> {
        self.enter(program, 0, vec![])?;
        self.frames.last_mut().expect("just put there").apart = true;
        Ok(())
    }

    /// Whether there is a script that goes on when this one ends.
    fn end(&mut self) -> bool {
        let Some(at) = self.frames.iter().rposition(|f| f.apart) else { return false };
        self.frames.truncate(at + 1);
        self.leave(Value::Int(0));
        true
    }

    fn leave(&mut self, value: Value) {
        let frame = self.frames.pop().expect("only called for what was entered");
        self.stack.truncate(frame.base);
        self.program = frame.program;
        self.pc = frame.return_to;
        self.stack.push(value);
    }
}

pub fn arithmetic(op: BinOp, a: i64, b: i64) -> i64 {
    match op {
        BinOp::Add => a.saturating_add(b),
        BinOp::Sub => a.saturating_sub(b),
        BinOp::Mul => a.saturating_mul(b),
        BinOp::Div => a.checked_div(b).unwrap_or(0),
        BinOp::Rem => a.checked_rem(b).unwrap_or(0),
        BinOp::BitAnd => a & b,
        BinOp::BitOr => a | b,
        BinOp::BitXor => a ^ b,
        BinOp::Shl => a.wrapping_shl(b as u32),
        BinOp::Shr => a.wrapping_shr(b as u32),
        BinOp::Eq => (a == b).into(),
        BinOp::Ne => (a != b).into(),
        BinOp::Lt => (a < b).into(),
        BinOp::Le => (a <= b).into(),
        BinOp::Gt => (a > b).into(),
        BinOp::Ge => (a >= b).into(),
    }
}

fn combine(op: BinOp, a: &Value, b: &Value) -> Result<Value, String> {
    if matches!(a, Value::Str(_)) || matches!(b, Value::Str(_)) {
        let (x, y) = (a.as_text(), b.as_text());
        let result = match op {
            BinOp::Add if x.len() + y.len() > MAX_TEXT => return Err("text grows too long".into()),
            BinOp::Add => return Ok(Value::Str(format!("{x}{y}").into())),
            BinOp::Eq => x == y,
            BinOp::Ne => x != y,
            BinOp::Lt => x < y,
            BinOp::Le => x <= y,
            BinOp::Gt => x > y,
            BinOp::Ge => x >= y,
            _ => return Ok(Value::Int(arithmetic(op, a.as_int(), b.as_int()))),
        };
        return Ok(result.into());
    }
    let (a, b) = (a.as_int(), b.as_int());
    if b == 0 && matches!(op, BinOp::Div | BinOp::Rem) {
        return Err("division by zero".into());
    }
    Ok(Value::Int(arithmetic(op, a, b)))
}
