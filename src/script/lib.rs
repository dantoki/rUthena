//! The rAthena script language: reads unmodified NPC files and item scripts,
//! compiles them, and runs them. Knows nothing about the game itself; commands
//! that touch the world go through [`Host`].

pub mod builtins;
pub mod compile;
pub mod file;
pub mod lex;
pub mod value;
pub mod vm;

pub use compile::{Names, Program, compile};
pub use value::{Scope, Symbol, Value, VarRef, Vars};
pub use vm::{Args, Flow, Host, ScriptError, Stop, Thread};
