//! Commands that scripts bring with `bindatcmd`. All maps know them.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

use rusthena_cpp::Value;
use rusthena_script::VarRef;
use tracing::warn;

use crate::map::Map;
use crate::script::ScriptHost;
use crate::talk::{Event, Running, Wait};

#[derive(Debug, Clone)]
struct Binding {
    name: String,
    event: String,
    /// Group levels that may use it as `@name`, and as `#name`.
    levels: (i64, i64),
}

#[derive(Default)]
pub(crate) struct Bindings {
    all: RwLock<Arc<[Binding]>>,
    version: AtomicU64,
}

impl Bindings {
    fn change(&self, act: impl FnOnce(&mut Vec<Binding>)) {
        let mut all = self.all.write().unwrap_or_else(PoisonError::into_inner);
        let mut new = all.to_vec();
        act(&mut new);
        *all = new.into();
        self.version.fetch_add(1, Ordering::Release);
    }

    pub fn clear(&self) {
        self.change(Vec::clear);
    }
}

impl Map {
    pub(super) fn bind(&mut self, name: &str, event: &str, levels: (i64, i64)) {
        let new = Binding { name: name.to_owned(), event: event.to_owned(), levels };
        self.game.bindings.change(|all| match all.iter_mut().find(|b| b.name == name) {
            Some(old) => *old = new,
            None => all.push(new),
        });
    }

    pub(super) fn unbind(&mut self, name: &str) -> bool {
        let mut found = false;
        self.game.bindings.change(|all| {
            let before = all.len();
            all.retain(|b| b.name != name);
            found = all.len() < before;
        });
        found
    }

    /// Tells the rules of this map what any map has bound since.
    pub(super) fn look_at_bindings(&mut self) {
        let version = self.game.bindings.version.load(Ordering::Acquire);
        if version == self.engine.bindings {
            return;
        }
        self.engine.bindings = version;
        let all = self.game.bindings.all.read().unwrap_or_else(PoisonError::into_inner).clone();
        self.rule("host_forget_bindings", &mut []);
        for binding in all.iter() {
            let Some(program) = self.program() else { return };
            let [name, event] = [&binding.name, &binding.event].map(|t| program.new_text(self, t.clone()));
            let levels = binding.levels;
            self.rule("host_bind", &mut [name, event, Value::Int(levels.0), Value::Int(levels.1)]);
        }
    }

    /// Runs the event of a command, which finds the words in its variables.
    pub(super) fn bound_event(&mut self, id: u32, event: &str, command: &str, words: &str) -> i64 {
        const HIDDEN: i64 = 2;
        let game = self.game.clone();
        let Some((npc, label)) = game.npc_event(event) else {
            warn!("{command}: event {event} does not exist");
            return 0;
        };
        let Some(player) = self.players.get(&id) else { return 0 };
        if player.script.is_some() {
            self.player_event(id, Event { npc, label });
            return 0;
        }
        if self.npcs.get(&npc.id).is_some_and(|s| s.is_hidden()) {
            return HIDDEN;
        }
        let Some(program) = npc.program().cloned() else { return 0 };
        let mut running = Running::new(program, label, npc.clone());
        let words: Vec<_> = words.split(' ').filter(|w| !w.is_empty()).collect();
        let now = self.clock;
        let mut host =
            ScriptHost { map: self, now, player: Some(id), npc, wait: Wait::Nothing, dialogue: false, hops: 0 };
        let text = |t: &str| rusthena_script::Value::text(t);
        let count = rusthena_script::Value::Int(words.len() as i64);
        let mut all = vec![(".@atcmd_command$", 0, text(command)), (".@atcmd_numparameters", 0, count)];
        all.extend((0..).zip(&words).map(|(at, word)| (".@atcmd_parameters$", at, text(word))));
        for (name, at, value) in all {
            if let Err(e) = running.thread.write(&mut host, VarRef::named(name, at, 0), value) {
                warn!("{command}: {name}: {e}");
            }
        }
        self.run_script(Some(id), running, now);
        0
    }
}
