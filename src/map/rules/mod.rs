//! Runs rAthena's battle, skill and status rules on a map.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use rusthena_cpp::{Program, Value};
use rusthena_data::items::LazyScript;
use rusthena_script::Symbol;

mod battleground;
#[cfg(test)]
mod battles;
pub(crate) mod bindings;
mod bridge;
mod castles;
pub mod command;
mod engine;
mod host;
mod hub;
mod load;
mod looks;
mod names;
mod script;
mod shops;
mod stocks;
pub(crate) mod travel;
mod tree;
pub mod update;
mod vendors;

pub(crate) use battleground::Battlegrounds;
pub(crate) use castles::Castles;
pub(crate) use engine::Engine;
pub use host::Group;
pub use hub::Person;
pub(crate) use hub::{Hub, Message, Outside, Renewed, To};
pub(crate) use load::{barters, load_with, texts};
pub use load::{load, settings};
pub(crate) use sales::Sales;
pub(crate) use stocks::{AUTOTRADE, Stocks};
pub(crate) use vendors::Vendors;

/// The rules with their tables, shared by all maps.
#[derive(Clone)]
pub struct Rules {
    pub program: Arc<Program>,
    /// Those for what all maps share.
    pub hub: Arc<Program>,
    /// Scripts of items, combos and random options; the rules know them by
    /// their place here, counted from 1.
    pub scripts: Arc<Vec<LazyScript>>,
    /// The numbers rAthena gives to maps.
    pub maps: Arc<HashMap<String, u16>>,
    names: Arc<HashMap<u16, String>>,
    /// Script commands and the rule behind each.
    pub commands: Arc<HashMap<Symbol, Value>>,
    /// Names and aliases of all `@commands`.
    pub at_commands: Arc<HashSet<String>>,
    /// Names of the map flags, without `MF_`.
    pub flags: Arc<HashMap<i64, String>>,
    pub texts: Arc<Texts>,
    /// The shops that take items, as text, which are partly NPCs.
    pub(crate) barters: Arc<str>,
    /// The settings that the program was read with.
    pub settings: Arc<Settings>,
    trees: Arc<tree::Trees>,
}

/// The settings of `conf/battle` by name.
pub type Settings = HashMap<String, String>;

/// What can be read again without the rest.
pub struct Texts {
    /// Texts for players by number.
    pub messages: HashMap<i64, String>,
    /// Those of the part that all maps share.
    pub shared: HashMap<i64, String>,
    /// Texts the rules read, like the message of the day.
    pub files: HashMap<String, String>,
}

impl Rules {
    pub fn map_name(&self, number: u16) -> Option<&str> {
        self.names.get(&number).map(String::as_str)
    }

    pub fn message(&self, number: i64) -> &str {
        self.texts.messages.get(&number).map_or("", String::as_str)
    }
}

#[cfg(test)]
mod atcommands;
#[cfg(test)]
mod auctions;
#[cfg(test)]
mod changeover;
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
mod reload;
mod rustemu;
mod sales;
#[cfg(test)]
mod scripting;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod units;
