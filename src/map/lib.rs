//! The game world. Every map is owned by exactly one worker thread, so almost
//! nothing in here needs a lock; workers and the network talk through messages.

mod atcommand;
pub mod battle;
pub mod cells;
pub mod clif;
mod dungeon;
mod fight;
pub mod game;
mod grid;
mod ids;
mod item;
pub mod map;
pub mod mob;
pub mod npc;
pub mod path;
pub mod pc;
mod plugins;
mod quest;
pub mod rules;
pub mod script;
pub mod status;
mod talk;
pub mod worker;

pub use clif::{ClientLink, Outbox, Packets};
pub use game::Rates;
pub use pc::{Quest, QuestState, Saved, Skill, Stack};
pub use plugins::Loader;
pub use rules::Person;
pub use worker::{Changes, Departure, LeaveReason, Record, Stored, World, WorldEvent, WorldHandle, autotraders};

#[cfg(test)]
mod tests;
