//! Runs rAthena's battle, skill and status rules on a map.

use std::collections::HashMap;
use std::sync::Arc;

use rusthena_cpp::{Program, Value};
use rusthena_data::items::LazyScript;
use rusthena_script::Symbol;

mod bridge;
mod castles;
mod engine;
mod host;
mod hub;
mod load;
mod names;
mod script;
mod shops;
mod stocks;
mod tree;
pub mod update;

pub(crate) use castles::Castles;
pub(crate) use engine::Engine;
pub use host::Group;
pub use hub::Person;
pub(crate) use hub::{Hub, Message, Outside, To};
pub use load::load;
pub(crate) use stocks::{AUTOTRADE, Stocks};

/// The rules with their tables, shared by all maps.
pub struct Rules {
    pub program: Arc<Program>,
    /// Those for what all maps share.
    pub hub: Arc<Program>,
    /// Scripts of items, combos and random options; the rules know them by
    /// their place here, counted from 1.
    pub scripts: Vec<LazyScript>,
    /// The numbers rAthena gives to maps.
    pub maps: HashMap<String, u16>,
    names: HashMap<u16, String>,
    /// Texts for players by number.
    pub messages: HashMap<i64, String>,
    /// Script commands and the rule behind each.
    pub commands: HashMap<Symbol, Value>,
    trees: tree::Trees,
}

impl Rules {
    pub fn map_name(&self, number: u16) -> Option<&str> {
        self.names.get(&number).map(String::as_str)
    }
}

#[cfg(test)]
mod combat;
#[cfg(test)]
mod companions;
#[cfg(test)]
mod guard;
#[cfg(test)]
mod instances;
#[cfg(test)]
mod market;
#[cfg(test)]
mod realm;
#[cfg(test)]
mod tests;
