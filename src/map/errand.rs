//! Script commands about other maps. Each map has its own thread, so a command
//! that is about another one, or about somebody there, goes there and runs.
//! It does so a moment later, which is why it has no answer for the script.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use rusthena_script::{Host, Symbol, Thread, Value, VarRef};
use tracing::warn;

use crate::map::{Effect, Map};
use crate::npc::Npc;
use crate::rules::command::Goal;
use crate::script::ScriptHost;
use crate::talk::Wait;

/// Somebody may leave again before a command arrives.
pub(crate) const HOPS: u8 = 4;
/// So much of an array goes along.
const MOST: u32 = 256;

/// A script command on its way.
#[derive(Debug, Clone)]
pub struct Errand {
    pub goal: Goal,
    pub from: String,
    npc: Arc<Npc>,
    name: Symbol,
    args: Vec<Parcel>,
    hops: u8,
}

#[derive(Debug, Clone, PartialEq)]
enum Parcel {
    Value(Value),
    /// What a variable holds from its first place on, and the place meant.
    List {
        text: bool,
        values: Vec<Value>,
        at: u32,
    },
}

/// Commands that the rules run, and which argument is the map.
/// Commands about what every map has its own copy of.
static FOR_ALL: LazyLock<HashSet<Symbol>> = LazyLock::new(|| {
    ["setiteminfo", "setitemscript", "addmonsterdrop", "delmonsterdrop", "delwall"].map(Symbol::new).into()
});

static ABOUT_MAPS: LazyLock<HashMap<Symbol, usize>> = LazyLock::new(|| {
    let first = "guardian setcell setwall cleanmap cleanarea areapercentheal pvpon pvpoff gvgon gvgoff gvgon3 gvgoff3 \
        maprespawnguildid areamobuseskill bg_updatescore setmapflagnosave";
    let second = "playbgmall bg_monster";
    let third = "makeitem2 makeitem3 makeitem4";
    [first, second, third]
        .into_iter()
        .enumerate()
        .flat_map(|(at, names)| names.split_whitespace().map(move |name| (Symbol::new(name), at)))
        .collect()
});

/// What a question about somebody on another map cannot wait for.
pub(crate) fn asks(name: &str) -> bool {
    ["get", "is", "check", "count", "has_", "strcharinfo", "readparam", "vip_", "skillpointcount"]
        .iter()
        .any(|start| name.starts_with(start) && !name.starts_with("getitem") && !name.starts_with("getexp"))
}

impl Errand {
    /// Whether it does the same.
    pub(crate) fn is_like(&self, other: &Self) -> bool {
        self.name == other.name && self.args == other.args
    }
}

impl ScriptHost<'_> {
    /// Repeats a command on all other maps after it ran here.
    pub(crate) fn repeat(&mut self, thread: &Thread, name: Symbol, args: &[Value]) -> Result<(), String> {
        if self.hops > 0 || !FOR_ALL.contains(&name) {
            return Ok(());
        }
        self.send_on(thread, name, args, Goal::Everywhere)?;
        let values: Vec<Value> = args.iter().map(|arg| thread.value(self, arg)).collect::<Result<_, _>>()?;
        if self.map.game.note_change(&name.name(), &values, self.map.program().as_deref()) {
            self.map.effects.push(Effect::ChangeTables);
        }
        Ok(())
    }

    /// The other map this command is about, if it is.
    pub(crate) fn other_map(&mut self, thread: &Thread, name: Symbol, args: &[Value]) -> Option<Goal> {
        let Some(at) = ABOUT_MAPS.get(&name) else {
            let text = name.name();
            let at = match &*text {
                "sc_start" => 5,
                "sc_start2" => 6,
                "sc_start4" => 8,
                "sc_end" => 1,
                _ if ["unit", "setunit", "pcblock", "pcfollow"].iter().any(|start| text.starts_with(start)) => 0,
                _ => return None,
            };
            let id = u32::try_from(thread.value(self, args.get(at)?).ok()?.as_int()).ok()?;
            let gone = !self.map.players.contains_key(&id) && self.map.game.online(id).is_some();
            return gone.then_some(Goal::Player(id));
        };
        let map = thread.value(self, args.get(*at)?).ok()?;
        let Value::Str(map) = map else { return None };
        let map = map.trim_end_matches(".gat");
        (map != self.map.name && self.map.game.has_map(map)).then(|| Goal::Map(map.to_owned()))
    }

    /// Sends a command on. False if it wanted to know something.
    pub(crate) fn send_on(
        &mut self,
        thread: &Thread,
        name: Symbol,
        args: &[Value],
        goal: Goal,
    ) -> Result<bool, String> {
        if asks(&name.name()) || self.hops >= HOPS {
            return Ok(false);
        }
        let mut parcels = Vec::with_capacity(args.len());
        for arg in args {
            parcels.push(match arg {
                Value::Ref(var) if thread.array_len(self, *var) > 0 => {
                    let length = thread.array_len(self, *var).clamp(var.index + 1, MOST.max(var.index + 1));
                    let from = length.saturating_sub(MOST);
                    let values = (from..length).map(|at| thread.read(self, var.at(at))).collect::<Result<_, _>>()?;
                    Parcel::List { text: var.text, values, at: var.index - from }
                }
                other => Parcel::Value(thread.value(self, other)?),
            });
        }
        let errand = Errand {
            goal,
            from: self.map.name.clone(),
            npc: self.npc.clone(),
            name,
            args: parcels,
            hops: self.hops + 1,
        };
        self.map.effects.push(Effect::Errand(Box::new(errand)));
        Ok(true)
    }
}

const SET: &str = "set";

/// Sets a variable of a player on another map.
pub(crate) fn set_elsewhere(host: &ScriptHost, account: u32, var: VarRef, value: Value) -> Option<Effect> {
    (host.hops < HOPS).then(|| {
        Effect::Errand(Box::new(Errand {
            goal: Goal::Player(account),
            from: host.map.name.clone(),
            npc: host.npc.clone(),
            name: Symbol::new(SET),
            args: vec![Parcel::Value(Value::Ref(var)), Parcel::Value(value), Parcel::Value(Value::Int(account.into()))],
            hops: host.hops + 1,
        }))
    })
}

impl Map {
    /// Runs what a script on another map wants from this one.
    pub(crate) fn run_errand(&mut self, errand: Errand, now: u64) {
        let Errand { npc, name, args, hops, .. } = errand;
        let Some(program) = npc.program().cloned().or_else(|| self.game.npcs.system().program().cloned()) else {
            return;
        };
        self.clock = now;
        let mut thread = Thread::new(program, 0);
        let line = format!("{} for {}", name.name(), npc.name);
        let mut host = ScriptHost { map: self, now, player: None, npc, wait: Wait::Nothing, dialogue: false, hops };
        let mut list = Vec::with_capacity(args.len());
        for (number, arg) in args.into_iter().enumerate() {
            list.push(match arg {
                Parcel::Value(value) => value,
                Parcel::List { text, values, at } => {
                    let own = format!(".@errand{number}{}", if text { "$" } else { "" });
                    for (at, value) in values.into_iter().enumerate() {
                        let var = thread.var(&own, at as u32);
                        let _ = thread.write(&mut host, var, value);
                    }
                    Value::Ref(thread.var(&own, at))
                }
            });
        }
        let result = match &list[..] {
            [Value::Ref(var), value, account] if name == Symbol::new(SET) => {
                host.set_of(account.as_int(), *var, value.clone())
            }
            _ => host.command(&mut thread, name, rusthena_script::Args(list)).map(drop),
        };
        if let Err(e) = result
            && self.game.note_problem(&format!("{line}: {e}"))
        {
            warn!("{line}: {e}");
        }
    }
}
