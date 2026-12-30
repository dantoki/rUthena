//! Scripts that wait for something besides the player: for another script that
//! wakes them (`awake`), for the database (`query_sql`), or for players who
//! are to run them as well (`addrid`).

use std::sync::Arc;

use rusthena_protocol::Pos;
use rusthena_script::{Program, Thread, Value, VarRef};

use crate::map::Map;
use crate::npc::Npc;
use crate::talk::{Running, Wait};

/// Rows of the database, or nothing if it did not work.
pub type Rows = Option<Vec<Vec<Option<String>>>>;

/// Where a script waits for an answer: on this map, or wherever its player
/// went since.
#[derive(Debug, Clone)]
pub struct Address {
    pub map: String,
    pub player: Option<u32>,
    pub ticket: u32,
    pub(crate) hops: u8,
}

impl Address {
    /// Whether the answer may still go on to another map.
    pub(crate) fn go_on(&mut self) -> bool {
        self.hops += 1;
        self.hops <= crate::errand::HOPS
    }
}

/// What a command on another map gave, and the variables it filled.
#[derive(Debug, Clone)]
pub struct Answer {
    pub value: Value,
    pub vars: Vec<(VarRef, Vec<Value>)>,
}

#[derive(Debug, Clone)]
pub enum Reply {
    Database(Rows),
    Map(Answer),
}

/// A script that asked the database or another map.
pub(crate) struct Question {
    pub ticket: u32,
    /// Where the columns of the database go.
    pub vars: Vec<VarRef>,
    /// The answer, until the script goes on.
    pub said: Option<Reply>,
    /// What the command gives if none comes.
    pub otherwise: i64,
}

/// The longest a script waits for the database.
pub(crate) const PATIENCE: u64 = 30_000;

/// Whom `addrid` adds.
#[derive(Debug, Clone)]
pub enum Who {
    All,
    Party(u32),
    Guild(u32),
    Clan(u32),
    Side(u32),
    Area(Pos, Pos),
    Player(u32),
}

/// Players who are to go on with a script from some place in it.
#[derive(Debug, Clone)]
pub struct Joining {
    pub npc: Arc<Npc>,
    pub program: Arc<Program>,
    pub place: u32,
    pub who: Who,
    /// The one who runs it already.
    pub except: Option<u32>,
    /// Leaves out those who are in a script.
    pub idle: bool,
}

impl Map {
    /// `awake`.
    pub(crate) fn wake(&mut self, npc: u32) {
        for (due, _) in self.sleeping.iter_mut().filter(|(_, running)| running.npc.id == npc) {
            *due = 0;
        }
        for running in self.players.values_mut().filter_map(|p| p.script.as_mut()).filter(|r| r.npc.id == npc) {
            if let Wait::Until { due, bar: false } = &mut running.wait {
                *due = 0;
            }
        }
    }

    /// `addrid`. They start on the next tick, or when they are free.
    pub(crate) fn join(&mut self, joining: &Joining) {
        let ids: Vec<u32> = self.players.keys().copied().filter(|id| Some(*id) != joining.except).collect();
        for id in ids {
            let busy = self.players.get(&id).is_some_and(|p| p.script.is_some());
            if joining.idle && busy || !self.is_among(id, &joining.who) {
                continue;
            }
            let mut running = Running::new(joining.program.clone(), joining.place, joining.npc.clone());
            running.thread.resume(Value::Int(1));
            self.joining.push((id, running));
        }
    }

    fn is_among(&mut self, id: u32, who: &Who) -> bool {
        let Some(player) = self.players.get(&id) else { return false };
        match who {
            Who::All => true,
            Who::Player(wanted) => id == *wanted,
            Who::Party(party) => player.saved.character.party == *party,
            Who::Guild(guild) => player.saved.character.guild == *guild,
            Who::Area(from, to) => {
                let pos = player.pos();
                (from.x..=to.x).contains(&pos.x) && (from.y..=to.y).contains(&pos.y)
            }
            Who::Clan(wanted) | Who::Side(wanted) => {
                let clan = matches!(who, Who::Clan(_));
                self.with_rules(|map| {
                    let Some(unit) = map.unit(id) else { return false };
                    let of = if clan { map.part(unit, "status") } else { Some(unit) };
                    let field = if clan { "clan_id" } else { "bg_id" };
                    of.is_some_and(|of| map.int(of, field) == i64::from(*wanted))
                })
            }
        }
    }

    /// Starts those who joined and are free, and forgets who left.
    pub(crate) fn run_joining(&mut self, now: u64) {
        for (id, running) in std::mem::take(&mut self.joining) {
            let Some(player) = self.players.get(&id) else { continue };
            if player.loaded && player.script.is_none() {
                self.run_script(Some(id), running, now);
            } else {
                self.joining.push((id, running));
            }
        }
    }

    /// The database or another map has answered. Gives the answer back if
    /// nobody here waits for it.
    pub(crate) fn answered(&mut self, ticket: u32, reply: Reply) -> Option<Reply> {
        let asleep = self.sleeping.iter_mut().map(|(due, running)| (Some(due), running));
        let attached = self.players.values_mut().filter_map(|p| p.script.as_mut()).map(|running| (None, running));
        for (due, running) in asleep.chain(attached) {
            let Wait::Rows { due: own, question } = &mut running.wait else { continue };
            if question.ticket == ticket {
                question.said = Some(reply);
                *own = 0;
                if let Some(due) = due {
                    *due = 0;
                }
                return None;
            }
        }
        Some(reply)
    }
}

/// Writes what the database said into the variables, column by column, and
/// gives the script the number of rows.
pub(crate) fn hand_over(host: &mut crate::script::ScriptHost, thread: &mut Thread, question: Question) {
    let rows = match question.said {
        Some(Reply::Database(Some(rows))) => rows,
        Some(Reply::Map(answer)) => {
            for (var, values) in answer.vars {
                for (at, value) in values.into_iter().enumerate() {
                    let _ = thread.write(host, var.at(var.index + at as u32), value);
                }
            }
            return thread.resume(answer.value);
        }
        _ => return thread.resume(Value::Int(question.otherwise)),
    };
    for (at, row) in rows.iter().enumerate() {
        for (var, value) in question.vars.iter().zip(row) {
            let value = value.as_deref().unwrap_or_default();
            let value =
                if var.text { Value::text(value) } else { Value::Int(rusthena_script::value::parse_int(value)) };
            let _ = thread.write(host, var.at(var.index + at as u32), value);
        }
    }
    thread.resume(Value::Int(rows.len() as i64));
}
