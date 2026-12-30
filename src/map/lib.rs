//! The game world. Every map is owned by exactly one worker thread, so almost
//! nothing in here needs a lock; workers and the network talk through messages.

mod atcommand;
pub mod battle;
pub mod cells;
mod changes;
pub mod clif;
mod copies;
mod dungeon;
mod errand;
mod fight;
pub mod game;
mod grid;
mod ids;
mod item;
pub mod map;
pub mod metrics;
pub mod mob;
pub mod npc;
pub mod path;
mod patterns;
pub mod pc;
mod plugins;
mod quest;
mod reload;
pub mod rules;
pub mod script;
pub mod status;
mod talk;
mod waiting;
mod whereabouts;
pub mod worker;

pub use clif::{ClientLink, Outbox, Packets};
pub use game::Rates;
pub use pc::{ADMIN, Quest, QuestState, Saved, Skill, Stack};
pub use plugins::Loader;
pub use reload::Origin;
pub use rules::Person;
pub use worker::{
    AccountOrder, Changes, Departure, LeaveReason, Record, Stored, World, WorldEvent, WorldHandle, autotraders,
};

#[cfg(test)]
mod tests;
