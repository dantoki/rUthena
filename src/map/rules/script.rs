//! Script commands that rAthena brings and this server does not have itself:
//! its own `buildin_…` functions run, with the arguments and variables of the
//! script that calls them. New commands come with an import.

use std::collections::HashMap;
use std::sync::Arc;

use rusthena_cpp::Value as RuleValue;
use rusthena_data::items::LazyScript;
use rusthena_script::vm::Args;
use rusthena_script::{Flow, Host as _, Scope, Symbol, Thread, Value, VarRef};

use crate::map::Map;
use crate::npc::Npc;
use crate::script::ScriptHost;

/// The script that called a rule, as far as rules can see it.
pub(crate) struct Caller {
    npc: Arc<Npc>,
    player: Option<u32>,
    /// `.@` and `.` variables; the rules see copies and hand back changes.
    own: HashMap<(Symbol, u32), Value>,
    lengths: HashMap<Symbol, (VarRef, u32)>,
    written: Vec<(VarRef, Value)>,
    /// The command can go on to the map of a player who is not here.
    pub(super) travels: bool,
}

/// Entries of an array of the script that rules get to see.
const MOST: u32 = 1024;

fn uid(var: VarRef) -> i64 {
    i64::from(var.name.number()) | i64::from(var.index) << 32
}

fn to_text(value: &Value) -> String {
    rusthena_cpp::text_of(value.as_text().as_bytes())
}

impl Map {
    /// Whether the imported rules have this script command.
    pub(crate) fn has_rule_command(&self, name: Symbol) -> bool {
        self.engine.rules.as_ref().is_some_and(|r| r.commands.contains_key(&name))
    }

    pub(super) fn var_name(uid: i64) -> Option<VarRef> {
        let name = Symbol::from_number(uid as u32)?;
        Some(VarRef::named(&name.name(), (uid >> 32) as u32, 0))
    }

    /// What a variable holds, for rules that run on their own or for a script.
    pub(super) fn read_var(&mut self, uid: i64, player: Option<u32>) -> Value {
        let Some(var) = Self::var_name(uid) else { return Value::Int(0) };
        if matches!(var.scope, Scope::Local | Scope::Npc) {
            let known = self.engine.caller.as_ref().and_then(|c| c.own.get(&(var.name, var.index)).cloned());
            return known.unwrap_or(var.empty());
        }
        self.with_script_host(player, |host| host.get(var)).unwrap_or(var.empty())
    }

    pub(super) fn write_var(&mut self, uid: i64, player: Option<u32>, value: Value) {
        let Some(var) = Self::var_name(uid) else { return };
        let value = if var.text { Value::Str(value.as_text()) } else { Value::Int(value.as_int()) };
        if matches!(var.scope, Scope::Local | Scope::Npc) {
            if let Some(caller) = &mut self.engine.caller {
                let place = caller.lengths.entry(var.name).or_insert((var, 0));
                place.1 = place.1.max(var.index + 1);
                let var = place.0.at(var.index);
                caller.own.insert((var.name, var.index), value.clone());
                caller.written.push((var, value));
            }
            return;
        }
        if let Err(e) = self.with_script_host(player, |host| host.set(var, value)) {
            self.game.note_problem(&format!("rules: {}: {e}", var.name.name()));
        }
    }

    pub(super) fn var_length(&mut self, name: &str, player: Option<u32>) -> u32 {
        let var = VarRef::named(name, 0, 0);
        if matches!(var.scope, Scope::Local | Scope::Npc) {
            return self.engine.caller.as_ref().and_then(|c| c.lengths.get(&var.name)).map_or(0, |l| l.1);
        }
        self.with_script_host(player, |host| host.array_len(var))
    }

    fn with_script_host<T>(&mut self, player: Option<u32>, act: impl FnOnce(&mut ScriptHost) -> T) -> T {
        let caller = self.engine.caller.as_ref();
        let player = player.or(caller.and_then(|c| c.player)).filter(|id| self.players.contains_key(id));
        let npc = caller.map(|c| c.npc.clone()).unwrap_or_else(|| self.game.npcs.system());
        let now = self.clock;
        act(&mut ScriptHost::new(self, now, player, npc))
    }

    /// A property of a player that only the rules know.
    pub(crate) fn rule_param(&mut self, id: u32, param: u32) -> Option<i64> {
        self.engine.rules.as_ref()?;
        self.with_rules(|map| {
            let sd = map.unit(id)?;
            map.rule("pc_readparam", &mut [RuleValue::Obj(sd), RuleValue::Int(param.into())]).int().ok()
        })
    }

    pub(crate) fn set_rule_param(&mut self, id: u32, param: u32, value: i64) -> bool {
        self.engine.rules.is_some()
            && self.with_rules(|map| {
                let Some(sd) = map.unit(id) else { return false };
                let args = [RuleValue::Obj(sd), RuleValue::Int(param.into()), RuleValue::Int(value)];
                map.rule("pc_setparam", &mut args.clone()).int().is_ok_and(|v| v != 0)
            })
    }

    /// The script with this number. Behind those from the tables are the
    /// ones that rules made while the server runs.
    pub(super) fn rule_script(&self, number: i64) -> Option<Arc<rusthena_script::Program>> {
        let rules = self.engine.rules.as_ref()?;
        let at = usize::try_from(number).ok()?.checked_sub(1)?;
        let names = &self.game.data.names;
        match at.checked_sub(rules.scripts.len()) {
            None => rules.scripts[at].program("item", names),
            Some(at) => self.engine.scripts.get(at)?.program("rule", names),
        }
    }

    /// The number of a script by its text. The same text is the same script.
    pub(super) fn add_script(&mut self, text: &str) -> i64 {
        const MOST_SCRIPTS: usize = 100_000;
        let first = self.engine.rules.as_ref().map_or(0, |r| r.scripts.len()) as i64 + 1;
        if let Some(at) = self.engine.script_numbers.get(text) {
            return first + *at as i64;
        }
        if text.trim().is_empty() || self.engine.scripts.len() >= MOST_SCRIPTS {
            return 0;
        }
        let at = self.engine.scripts.len();
        self.engine.scripts.push(LazyScript::new(Some(text)));
        self.engine.script_numbers.insert(text.to_owned(), at);
        first + at as i64
    }

    /// Runs one command for a script.
    fn run_rule_command(
        &mut self,
        name: Symbol,
        args: &[RuleArgument],
        caller: Caller,
    ) -> (Caller, Result<Flow, String>) {
        let player = caller.player;
        let before = self.engine.caller.replace(caller);
        let result = self.with_rules(|map| {
            let unit = player.and_then(|id| map.unit(id));
            let talks_to = unit.map(|unit| map.get(unit, "npc_id"));
            let result = map.call_rule_command(name, args);
            // The command may have sent the player away.
            if let (Some(unit), Some(npc)) = (player.and_then(|id| map.unit(id)), talks_to) {
                map.set(unit, "npc_id", npc);
            }
            result
        });
        let caller = std::mem::replace(&mut self.engine.caller, before);
        (caller.expect("just put there"), result)
    }

    fn call_rule_command(&mut self, name: Symbol, args: &[RuleArgument]) -> Result<Flow, String> {
        const FAILED: &str = "the rules have no scripts";
        let rules = self.engine.rules.clone().ok_or(FAILED)?;
        let function = *rules.commands.get(&name).ok_or(FAILED)?;
        let player = self.engine.caller.as_ref().and_then(|c| c.player);
        let npc = self.engine.caller.as_ref().map_or(0, |c| c.npc.id);
        if let Some(player) = player {
            // The rules look it up by its id.
            self.unit(player);
        }
        let count = args.len() as i64 + 2;
        let start = [player.unwrap_or(0).into(), npc.into(), count].map(RuleValue::Int);
        let state = self.rule("host_script", &mut start.clone()).obj().map_err(|_| FAILED)?;
        let result = self.call_with_state(state, function, name, args);
        self.rule("host_script_end", &mut [RuleValue::Obj(state)]);
        result
    }

    fn call_with_state(
        &mut self,
        state: rusthena_cpp::Obj,
        function: RuleValue,
        name: Symbol,
        args: &[RuleArgument],
    ) -> Result<Flow, String> {
        const FAILED: &str = "the rules have no scripts";
        let rules = self.engine.rules.clone().ok_or(FAILED)?;
        let kind = |name: &str| RuleValue::Int(rules.program.constant(name).unwrap_or(0));
        let count = args.len() as i64 + 2;
        let name = rules.program.new_text(self, name.name().to_string());
        self.set(state, "funcname", name);
        let stack = self.part(state, "stack").ok_or(FAILED)?;
        let data = self.part(stack, "stack_data").ok_or(FAILED)?;
        for (at, arg) in args.iter().enumerate() {
            let entry = self.entry(data, at + 2).obj().map_err(|_| FAILED)?;
            let place = self.part(entry, "u").ok_or(FAILED)?;
            let (what, number) = match arg {
                RuleArgument::Int(value) => ("C_INT", *value),
                RuleArgument::Var(uid) => ("C_NAME", *uid),
                RuleArgument::Label(at) => ("C_POS", (*at).into()),
                RuleArgument::Text(text) => {
                    let text = rules.program.new_text(self, text.clone());
                    self.set(place, "str", text);
                    ("C_STR", 0)
                }
            };
            self.set(entry, "type", kind(what));
            if number != 0 {
                self.set(place, "num", RuleValue::Int(number));
            }
        }
        self.rule_value(function, &mut [RuleValue::Obj(state)]);
        if self.get(state, "state") == kind("END") {
            return Ok(Flow::End);
        }
        // A condition has its value and is asked again another time.
        let again = self.get(state, "state") == kind("RERUNLINE") && self.int(stack, "sp") > count;
        if !again && self.get(state, "state") != kind("RUN") {
            return Err("this command cannot wait yet".into());
        }
        let top = self.int(stack, "sp");
        if top <= count {
            return Ok(Flow::Value(Value::Int(0)));
        }
        let entry = self.entry(data, top as usize - 1);
        self.rule("host_value", &mut [RuleValue::Obj(state), entry]);
        let entry = entry.obj().map_err(|_| FAILED)?;
        let place = self.part(entry, "u").ok_or(FAILED)?;
        let what = self.get(entry, "type");
        Ok(Flow::Value(if what == kind("C_STR") || what == kind("C_CONSTSTR") {
            let text = self.get(place, "str");
            Value::text(String::from_utf8_lossy(&self.text(text)))
        } else {
            Value::Int(self.int(place, "num"))
        }))
    }
}

enum RuleArgument {
    Int(i64),
    Text(String),
    Var(i64),
    Label(u32),
}

impl ScriptHost<'_> {
    /// Runs a command of the rules.
    pub(crate) fn rule_command(&mut self, thread: &mut Thread, name: Symbol, args: &Args) -> Result<Flow, String> {
        let mut caller = Caller {
            npc: self.npc.clone(),
            player: self.player,
            own: HashMap::new(),
            lengths: HashMap::new(),
            written: Vec::new(),
            travels: self.hops < crate::errand::HOPS
                && !crate::errand::stays(name)
                && (self.waits || self.reply.is_some() || !crate::errand::asks(&name.name())),
        };
        let mut list = Vec::with_capacity(args.len());
        for arg in &args.0 {
            list.push(match arg {
                Value::Int(value) => RuleArgument::Int(*value),
                Value::Str(_) => RuleArgument::Text(to_text(arg)),
                Value::Label(at) => RuleArgument::Label(*at),
                // Cash points are such a property as well, but the rules keep them as a variable.
                Value::Ref(var) if var.scope == Scope::Param && !var.name.name().starts_with('#') => {
                    RuleArgument::Int(thread.value(self, arg)?.as_int())
                }
                Value::Ref(var) => {
                    if matches!(var.scope, Scope::Local | Scope::Npc) && !caller.lengths.contains_key(&var.name) {
                        let length = thread.array_len(self, *var);
                        caller.lengths.insert(var.name, (*var, length));
                        for index in (0..length.min(MOST)).chain([var.index]) {
                            let value = thread.read(self, var.at(index))?;
                            caller.own.insert((var.name, index), value);
                        }
                    }
                    RuleArgument::Var(uid(*var))
                }
            });
        }
        let (caller, result) = self.map.run_rule_command(name, &list, caller);
        if name.name().starts_with("npcshop")
            && let Some(RuleArgument::Text(shop)) = list.first()
        {
            self.map.shop_changed(shop);
        }
        for (var, value) in caller.written {
            thread.write(self, var, value)?;
        }
        result
    }
}
