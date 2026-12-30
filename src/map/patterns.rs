//! NPCs that listen to what is said around them (`defpattern` and its like),
//! and regular expressions for scripts. The original has them from PCRE.

use fancy_regex::{Regex, RegexBuilder};
use rusthena_script::{Value, VarRef};

use crate::map::{Map, sees};
use crate::talk::{Event, Running};

/// An expression that needs more steps than this is a mistake.
const MOST_STEPS: usize = 100_000;

/// The patterns that a script turns on and off together.
pub(crate) struct Patterns {
    number: i64,
    active: bool,
    list: Vec<(Regex, String)>,
}

pub(crate) enum PatternChange {
    Add { pattern: String, label: String },
    Turn(bool),
    Delete,
}

pub(crate) fn expression(pattern: &str, any_case: bool) -> Result<Regex, String> {
    let mut builder = RegexBuilder::new(pattern);
    builder.backtrack_limit(MOST_STEPS).case_insensitive(any_case);
    builder.build().map_err(|e| format!("{pattern} is not a pattern: {e}"))
}

/// `preg_match`: how many groups there are up to the last one that matched.
pub(crate) fn count_groups(pattern: &str, text: &str, from: usize) -> Result<i64, String> {
    let found = expression(pattern, false)?.captures_from_pos(text, from.min(text.len()));
    let Some(found) = found.map_err(|e| e.to_string())? else { return Ok(0) };
    Ok((0..found.len()).rev().find(|n| found.get(*n).is_some()).map_or(0, |n| n as i64 + 1))
}

impl Map {
    pub(crate) fn change_patterns(&mut self, npc: u32, number: i64, change: PatternChange) -> Result<(), String> {
        /// The original turns all of them off with this number.
        const ALL: i64 = -1;
        let Some(standing) = self.npcs.get_mut(&npc) else { return Ok(()) };
        let sets = &mut standing.patterns;
        let at = sets.iter().position(|s| s.number == number);
        match change {
            PatternChange::Add { pattern, label } => {
                let entry = (expression(&pattern, true)?, label);
                match at {
                    Some(at) => sets[at].list.push(entry),
                    None => sets.push(Patterns { number, active: false, list: vec![entry] }),
                }
            }
            PatternChange::Turn(active) if number == ALL && !active => sets.iter_mut().for_each(|s| s.active = false),
            PatternChange::Turn(active) => {
                if let Some(at) = at.filter(|at| sets[*at].active != active) {
                    // The one turned on last is asked first.
                    let mut set = sets.remove(at);
                    set.active = active;
                    sets.insert(0, set);
                }
            }
            PatternChange::Delete => {
                at.map(|at| sets.remove(at));
            }
        }
        Ok(())
    }

    /// Lets NPCs hear what a player says. `line` is as the client shows it.
    pub(crate) fn listen(&mut self, player: u32, line: &[u8], now: u64) {
        let Some(pos) = self.players.get(&player).map(|p| p.pos()) else { return };
        let text = String::from_utf8_lossy(line);
        let mut heard = Vec::new();
        for standing in self.npcs.values().filter(|s| !s.patterns.is_empty() && sees(s.pos, pos)) {
            let entries = standing.patterns.iter().filter(|s| s.active).flat_map(|s| &s.list);
            for (pattern, label) in entries {
                let Ok(Some(found)) = pattern.captures(&text) else { continue };
                let parts: Vec<String> = found.iter().map(|m| m.map_or("", |m| m.as_str()).to_owned()).collect();
                heard.push((standing.npc.clone(), label.clone(), parts));
                break;
            }
        }
        for (npc, label, parts) in heard {
            let Some((label, program)) = npc.label(&label).zip(npc.program().cloned()) else {
                self.game.note_problem(&format!("{}: a pattern leads to {label}, which does not exist", npc.name));
                continue;
            };
            for (number, part) in parts.into_iter().enumerate() {
                let var = VarRef::named(&format!("$@p{number}$"), 0, 0);
                self.game.temp_vars().set(var, Value::text(part));
            }
            if self.players.get(&player).is_some_and(|p| p.script.is_none()) {
                self.run_script(Some(player), Running::new(program, label, npc), now);
            } else {
                self.player_event(player, Event { npc, label });
            }
        }
    }
}
