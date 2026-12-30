//! Script commands about other maps. Each map has its own thread, so a command
//! that is about another one, or about somebody there, goes there and runs.
//! It does so a moment later. If the script wants to know what came of it, it
//! waits for the answer, just as it does for the database.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use rusthena_script::{Flow, Host, Scope, Symbol, Thread, Value, VarRef};
use tracing::warn;

use crate::map::{Effect, Map};
use crate::npc::{NOWHERE, Npc};
use crate::pc::Saved;
use crate::rules::command::Goal;
use crate::script::ScriptHost;
use crate::talk::Wait;
use crate::waiting::{Address, Answer, Question, Reply};

/// Somebody may leave again before a command arrives.
pub(crate) const HOPS: u8 = 4;
/// So much of an array goes along.
const MOST: u32 = 256;
/// So much of one comes back.
const MOST_BACK: u32 = 1 << 14;
/// The longest a script waits for another map.
const PATIENCE: u64 = 5_000;

/// A script command on its way.
#[derive(Debug, Clone)]
pub struct Errand {
    pub goal: Goal,
    pub from: String,
    npc: Arc<Npc>,
    name: Symbol,
    args: Vec<Parcel>,
    hops: u8,
    /// Who waits for the answer.
    reply: Option<Address>,
    /// The player whom `clone` copies, who is not on that map.
    model: Option<Box<Saved>>,
}

#[derive(Debug, Clone, PartialEq)]
enum Parcel {
    Value(Value),
    /// What a variable holds from its first place on, and the place meant.
    List {
        var: VarRef,
        /// The place of the first value.
        from: u32,
        values: Vec<Value>,
    },
}

/// Commands about what every map has its own copy of.
static FOR_ALL: LazyLock<HashSet<Symbol>> = LazyLock::new(|| {
    ["setiteminfo", "setitemscript", "addmonsterdrop", "delmonsterdrop", "delwall"].map(Symbol::new).into()
});

/// Commands that the rules run, and which argument is the map.
static ABOUT_MAPS: LazyLock<HashMap<Symbol, usize>> = LazyLock::new(|| {
    let first = "guardian setcell setwall cleanmap cleanarea areapercentheal pvpon pvpoff gvgon gvgoff gvgon3 gvgoff3 \
        maprespawnguildid areamobuseskill bg_updatescore setmapflagnosave guardianinfo getareadropitem";
    let second = "playbgmall bg_monster getmapunits getareaunits";
    let third = "makeitem2 makeitem3 makeitem4";
    [first, second, third]
        .into_iter()
        .enumerate()
        .flat_map(|(at, names)| names.split_whitespace().map(move |name| (Symbol::new(name), at)))
        .collect()
});

/// Commands about the chat of an NPC, and which argument names it.
static ABOUT_CHATS: LazyLock<HashMap<Symbol, usize>> = LazyLock::new(|| {
    [
        ("delwaitingroom", 0),
        ("waitingroomkick", 0),
        ("waitingroomkickall", 0),
        ("kickwaitingroomall", 0),
        ("enablewaitingroomevent", 0),
        ("disablewaitingroomevent", 0),
        ("getwaitingroomusers", 0),
        ("getwaitingroomstate", 1),
        ("waitingroom2bg_single", 4),
        ("waitingroom2bg", 5),
    ]
    .map(|(name, at)| (Symbol::new(name), at))
    .into()
});

/// Commands about a unit, and which argument has its id. They find it on any
/// map, but nothing else.
static ABOUT_UNITS: LazyLock<HashMap<Symbol, usize>> = LazyLock::new(|| {
    let first = "unitexists getunittype getunitdata setunitdata getunitname setunitname getunittitle setunittitle \
        unitwalk unitwalkto unitwarp unitkill unitattack unitstopattack unitstopwalk unittalk unitskilluseid \
        unitskillusepos unitblockmove unitblockskill pcblockmove pcblockskill pcfollow pcstopfollow rid2name \
        bg_monster_set_team";
    let second = "emotion sc_end has_hateffect showscript";
    let third = "getscrate skilleffect hateffect";
    let others = [("sc_start", 5), ("sc_start2", 6), ("sc_start4", 8)];
    [first, second, third]
        .into_iter()
        .enumerate()
        .flat_map(|(at, names)| names.split_whitespace().map(move |name| (name, at)))
        .chain(others)
        .map(|(name, at)| (Symbol::new(name), at))
        .collect()
});

/// Whether a command is where it belongs, whoever else it names.
pub(crate) fn stays(name: Symbol) -> bool {
    ABOUT_UNITS.contains_key(&name) || name == Symbol::new("clone")
}

/// Commands that only want to know something, and change nothing.
pub(crate) fn asks(name: &str) -> bool {
    [
        "get",
        "is",
        "check",
        "count",
        "has_",
        "strcharinfo",
        "readparam",
        "vip_",
        "skillpointcount",
        "unitexists",
        "rid2name",
    ]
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
        self.send_on(thread, name, args, Goal::Everywhere, None)?;
        let values: Vec<Value> = args.iter().map(|arg| thread.value(self, arg)).collect::<Result<_, _>>()?;
        if self.map.game.note_change(&name.name(), &values, self.map.program().as_deref()) {
            self.map.effects.push(Effect::ChangeTables);
        }
        Ok(())
    }

    /// The other map this command is about, if it is.
    pub(crate) fn other_map(&mut self, thread: &Thread, name: Symbol, args: &[Value]) -> Option<Goal> {
        if let Some(at) = ABOUT_CHATS.get(&name) {
            let Value::Str(npc) = thread.value(self, args.get(*at)?).ok()? else { return None };
            let map = &self.map.game.npc_named(&npc)?.map;
            return (*map != self.map.name && self.map.game.has_map(map)).then(|| Goal::Map(map.clone()));
        }
        if let Some(at) = ABOUT_UNITS.get(&name) {
            let id = u32::try_from(thread.value(self, args.get(*at)?).ok()?.as_int()).ok()?;
            return self.unit_elsewhere(id);
        }
        if name == Symbol::new("clone") {
            return self.clone_elsewhere(thread, args);
        }
        let at = ABOUT_MAPS.get(&name)?;
        let map = thread.value(self, args.get(*at)?).ok()?;
        let Value::Str(map) = map else { return None };
        let map = map.trim_end_matches(".gat");
        (map != self.map.name && self.map.game.has_map(map)).then(|| Goal::Map(map.to_owned()))
    }

    /// Where a unit is that is not here.
    pub(crate) fn unit_elsewhere(&self, id: u32) -> Option<Goal> {
        let game = &self.map.game;
        if id == 0 || self.map.has_unit(id) {
            return None;
        }
        if game.online(id).is_some() {
            return Some(Goal::Player(id));
        }
        let map = match game.npc(id) {
            Some(npc) => npc.map.clone(),
            None => game.map_name(game.whereabouts.of(id)?)?,
        };
        (map != self.map.name && map != NOWHERE && game.has_map(&map)).then_some(Goal::Map(map))
    }

    /// The map `clone` has to go to: first that of the player, then that of
    /// the clone, along with what it copies.
    fn clone_elsewhere(&mut self, thread: &Thread, args: &[Value]) -> Option<Goal> {
        const PLAYER: usize = 4;
        let Value::Str(map) = thread.value(self, args.first()?).ok()? else { return None };
        let map = map.trim_end_matches(".gat");
        let character = u32::try_from(thread.value(self, args.get(PLAYER)?).ok()?.as_int()).ok()?;
        let here = self.map.players.values().find(|p| p.saved.character.id == character).map(|p| p.id());
        match here {
            _ if !self.map.game.has_map(map) => None,
            None => self.map.game.online_character(character).map(Goal::Player),
            Some(_) if map == self.map.name => None,
            Some(id) => {
                self.model = self.map.model(id).map(Box::new);
                self.model.is_some().then(|| Goal::Map(map.to_owned()))
            }
        }
    }

    /// Lets a command run where it belongs. The script waits if it wants an
    /// answer. Nothing comes back if it does and cannot wait.
    pub(crate) fn run_elsewhere(
        &mut self,
        thread: &Thread,
        name: Symbol,
        args: &[Value],
        goal: Goal,
    ) -> Result<Option<Flow>, String> {
        let asks = asks(&name.name());
        let gives = asks && args.iter().any(|arg| matches!(arg, Value::Ref(_)));
        let wanted = gives || !thread.ignores_result() || name == Symbol::new("donpcevent");
        if self.hops >= HOPS || (asks && self.reply.is_none() && !(self.waits && wanted)) {
            return Ok(None);
        }
        // An errand whose goal has moved on takes the address along.
        let (reply, flow) = match self.reply.take() {
            Some(reply) => (Some(reply), Flow::Value(Value::Int(0))),
            None if wanted && self.waits => {
                let ticket = self.map.game.new_id();
                let question = Question { ticket, vars: Vec::new(), said: None, otherwise: 0 };
                self.wait = Wait::Rows { due: self.now + PATIENCE, question };
                (Some(self.address(ticket)), Flow::Wait)
            }
            None => (None, Flow::Value(Value::Int(1))),
        };
        self.send_on(thread, name, args, goal, reply)?;
        Ok(Some(flow))
    }

    /// Where an answer finds this script.
    pub(crate) fn address(&self, ticket: u32) -> Address {
        Address { map: self.map.name.clone(), player: self.player, ticket, hops: 0 }
    }

    fn send_on(
        &mut self,
        thread: &Thread,
        name: Symbol,
        args: &[Value],
        goal: Goal,
        reply: Option<Address>,
    ) -> Result<(), String> {
        let mut parcels = Vec::with_capacity(args.len());
        for arg in args {
            parcels.push(match arg {
                Value::Ref(var)
                    if thread.array_len(self, *var) > 0 || (reply.is_some() && var.scope != Scope::Param) =>
                {
                    let length = thread.array_len(self, *var).clamp(var.index + 1, MOST.max(var.index + 1));
                    let from = length.saturating_sub(MOST);
                    let values = (from..length).map(|at| thread.read(self, var.at(at))).collect::<Result<_, _>>()?;
                    Parcel::List { var: *var, from, values }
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
            reply,
            model: self.model.take(),
        };
        self.map.effects.push(Effect::Errand(Box::new(errand)));
        Ok(())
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
            reply: None,
            model: None,
        }))
    })
}

impl Map {
    /// Runs what a script on another map wants from this one.
    pub(crate) fn run_errand(&mut self, mut errand: Errand, now: u64) {
        self.clock = now;
        match errand.model.take() {
            Some(model) => self.with_model(*model, |map| map.do_errand(errand, now)),
            None => self.do_errand(errand, now),
        }
    }

    fn do_errand(&mut self, errand: Errand, now: u64) {
        let Errand { npc, name, args, hops, reply, .. } = errand;
        let Some(program) = npc.program().cloned().or_else(|| self.game.npcs.system().program().cloned()) else {
            return;
        };
        self.clock = now;
        let mut thread = Thread::new(program, 0);
        let line = format!("{} for {}", name.name(), npc.name);
        let mut host = ScriptHost { hops, reply, ..ScriptHost::new(self, now, None, npc) };
        let mut list = Vec::with_capacity(args.len());
        let mut lists = Vec::new();
        for (number, arg) in args.into_iter().enumerate() {
            list.push(match arg {
                Parcel::Value(value) => value,
                Parcel::List { var, from, values } => {
                    let own = thread.var(&format!(".@errand{number}{}", if var.text { "$" } else { "" }), 0);
                    for (at, value) in values.iter().enumerate() {
                        let _ = thread.write(&mut host, own.at(at as u32), value.clone());
                    }
                    lists.push((var, from, own, values));
                    Value::Ref(own.at(var.index - from))
                }
            });
        }
        let result = match &list[..] {
            [Value::Ref(var), value, account] if name == Symbol::new(SET) => {
                host.set_of(account.as_int(), *var, value.clone()).map(|()| Value::Int(0))
            }
            _ => host.command(&mut thread, name, rusthena_script::Args(list)).map(|flow| match flow {
                Flow::Value(value) => thread.value(&mut host, &value).unwrap_or(Value::Int(0)),
                _ => Value::Int(0),
            }),
        };
        let reply = host.reply.take().map(|to| {
            // What the command wrote into the variables of the script.
            let mut changed = Vec::new();
            for (var, from, own, before) in lists {
                let length = thread.array_len(&mut host, own).min(MOST_BACK).max(before.len() as u32);
                let after = (0..length).map(|at| thread.read(&mut host, own.at(at)));
                let after: Vec<Value> = after.map(|value| value.unwrap_or(var.empty())).collect();
                if after != before {
                    changed.push((var.at(from), after));
                }
            }
            (to, changed)
        });
        let problem = result.as_ref().err().filter(|e| self.game.note_problem(&format!("{line}: {e}")));
        if let Some(e) = problem {
            warn!("{line}: {e}");
        }
        if let Some((to, vars)) = reply {
            let answer = Answer { value: result.unwrap_or(Value::Int(0)), vars };
            self.effects.push(Effect::Answer(to, Reply::Map(answer)));
        }
    }
}
