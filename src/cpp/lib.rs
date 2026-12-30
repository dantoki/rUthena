//! Runs rAthena's battle, skill and status rules straight from their C++
//! source, so a new version of the rules is an import and not a rewrite.
//!
//! Only plain code is understood: numbers, structs, `switch`, loops, calls.
//! Everything that touches the world, like finding monsters or sending a
//! packet, is a function or field of the [`Host`].

mod ast;
mod bytes;
mod convert;
mod digest;
mod freeze;
mod lex;
mod library;
mod names;
mod parse;
mod program;
mod scan;
mod store;
mod vm;

#[cfg(test)]
mod tests;

pub use bytes::{bytes_of, text_of};
pub use digest::digest;
pub use names::Sym;
pub use program::{Gaps, Options, Program};
pub use serde_json::Value as Json;
pub use store::{Map, Node, Obj, Place, Store};
pub use vm::{State, Value};

/// Boxed, as nearly every step returns either this or a small value.
#[derive(Debug, Clone)]
pub struct Error(Box<Failure>);

#[derive(Debug, Clone)]
struct Failure {
    text: String,
    /// The functions it happened in, innermost first.
    path: Vec<String>,
    /// In the function it is passing through.
    line: Option<u32>,
}

impl Error {
    pub fn new(text: impl Into<String>) -> Self {
        Self(Box::new(Failure { text: text.into(), path: Vec::new(), line: None }))
    }

    fn inside(mut self, function: &str) -> Self {
        if self.0.path.len() < 12 {
            self.0.path.push(function.to_owned());
        }
        self.0.line = None;
        self
    }

    /// The innermost line counts.
    fn at(mut self, line: u32) -> Self {
        self.0.line.get_or_insert(line);
        self
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0.text)?;
        for (at, function) in self.0.path.iter().enumerate() {
            write!(f, "{}{function}", if at == 0 { ", in " } else { " < " })?;
        }
        Ok(())
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// The world the rules act on.
pub trait Host: Sized {
    fn state(&mut self) -> &mut State;
    /// Runs the native function with this place in [`Options::natives`].
    fn call(&mut self, program: &Program, function: usize, args: &mut [Value]) -> Result<Value>;
    /// Called for a function that nobody has.
    fn missing(&mut self, name: &str) -> Result<Value> {
        Err(Error::new(format!("unknown function {name}")))
    }
    /// Reads the field with this place in [`Options::hosted`].
    fn read(&mut self, _: &Program, _: Obj, _: usize) -> Result<Value> {
        Err(Error::new("the host keeps no fields"))
    }
    fn write(&mut self, _: &Program, _: Obj, _: usize, _: Value) -> Result<()> {
        Err(Error::new("the host keeps no fields"))
    }
    /// Whether destructors run. Owners are not counted, so one also runs if
    /// something else still holds the object, as tables do that refer to the
    /// same entry by its number and by its name.
    fn destroys(&self) -> bool {
        true
    }
}
