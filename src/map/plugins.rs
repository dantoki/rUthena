//! Runs plugins and gives them their view of the game.
//!
//! Every map worker has its own copy of each plugin, so plugins never wait for
//! each other. While a plugin runs, it holds the map it was called for; hooks
//! that it triggers itself run the other plugins, but never the same one again.

use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::{Arc, Mutex, TryLockError};

use anyhow::{Context, ensure};
use rand::RngExt;
use rusthena_plugins::{Hook, NAMESPACE, PluginSet};
use rusthena_protocol::{Pos, play};
use rusthena_script::{Value, VarRef};
use tracing::{error, info, warn};
use wasmtime::{Caller, Linker, Memory, Store, StoreLimits, StoreLimitsBuilder, Val};

use crate::cells::Cells;
use crate::game::Game;
use crate::map::{Effect, Floor, Map};
use crate::mob::Wave;
use crate::pc::Stack;
use crate::script::param_of;

/// Instructions one call may take; about ten milliseconds.
const FUEL: u64 = 10_000_000;
/// What calls into the server cost on top, by how much work they are.
const CHEAP: u64 = 200;
const NORMAL: u64 = 2_000;
const COSTLY: u64 = 50_000;
const MEMORY: usize = 64 << 20;
/// The longest text that is passed in either direction.
const TEXT: usize = 4096;
const LONGEST_KEY: usize = 32;
/// A plugin that keeps failing is switched off.
const MOST_FAILURES: u32 = 5;

/// How the server gets plugins when it starts, and again on `@reloadplugins`.
pub type Loader = Box<dyn Fn() -> anyhow::Result<PluginSet> + Send + Sync>;

/// The plugins of one map worker.
#[derive(Default)]
pub(crate) struct Instances {
    set: Option<Arc<PluginSet>>,
    slots: Vec<Mutex<Slot>>,
}

#[derive(Default)]
struct Slot {
    /// `None` for plugins without code and those that were switched off.
    instance: Option<Instance>,
    failures: u32,
}

struct Instance {
    store: Store<State>,
    inner: wasmtime::Instance,
}

/// What functions called by a plugin work with.
struct State {
    plugin: String,
    /// The map the call is about. A placeholder while the plugin is idle.
    map: Map,
    now: u64,
    text: Vec<u8>,
    text_set: bool,
    args: Vec<Value>,
    memory: Option<Memory>,
    limits: StoreLimits,
}

/// What a plugin call gives back.
struct Answer {
    number: i64,
    /// The text, if the plugin changed it.
    text: Option<Vec<u8>>,
}

/// Refuses plugins that want names which are taken.
pub(crate) fn check(set: &PluginSet, game: &Game) -> anyhow::Result<()> {
    for command in set.commands() {
        let name = &*command.name;
        let known = crate::atcommand::COMMANDS.contains(&name)
            || game.rules.as_ref().is_some_and(|rules| rules.at_commands.contains(name));
        ensure!(!known, "@{name} is a command of the server");
    }
    for name in set.script_commands() {
        let known = crate::script::is_known(rusthena_script::Symbol::new(name));
        ensure!(!known, "{name} is a script command of the server");
        ensure!(game.data.names.commands.contains(name), "the new script command {name} needs a restart");
    }
    Ok(())
}

impl Instances {
    pub fn new(set: Arc<PluginSet>, game: &Arc<Game>) -> Self {
        let slots = (0..set.plugins.len())
            .map(|index| {
                let instance = start(&set, index, game).unwrap_or_else(|e| {
                    error!("plugin {} does not start: {e:#}", set.plugins[index].manifest.name);
                    None
                });
                Mutex::new(Slot { instance, failures: 0 })
            })
            .collect();
        Self { set: Some(set), slots }
    }

    pub fn shared_set(&self) -> Option<Arc<PluginSet>> {
        self.set.clone()
    }

    pub fn set(&self) -> Option<&PluginSet> {
        self.set.as_deref()
    }

    pub fn has(&self, hook: Hook) -> bool {
        self.set().is_some_and(|s| s.has(hook))
    }
}

fn start(set: &PluginSet, index: usize, game: &Arc<Game>) -> anyhow::Result<Option<Instance>> {
    let plugin = &set.plugins[index];
    let Some(module) = &plugin.module else {
        return Ok(None);
    };
    let nowhere = Arc::new(Cells::new(0, 0, vec![])?);
    let state = State {
        plugin: plugin.manifest.name.clone(),
        map: Map::new(String::new(), nowhere, game.clone(), Default::default()),
        now: 0,
        text: Vec::new(),
        text_set: false,
        args: Vec::new(),
        memory: None,
        limits: StoreLimitsBuilder::new().memory_size(MEMORY).table_elements(100_000).build(),
    };
    let mut store = Store::new(&set.engine, state);
    store.limiter(|state| &mut state.limits);
    store.set_fuel(FUEL)?;
    let inner = linker(&set.engine)?.instantiate(&mut store, module)?;
    let memory = inner.get_memory(&mut store, "memory").context("no memory")?;
    store.data_mut().memory = Some(memory);
    Ok(Some(Instance { store, inner }))
}

impl Map {
    /// Calls one plugin. `None` if it has no such hook, is already running or
    /// failed; the game then goes on as if it did not exist.
    fn plugin(&mut self, index: usize, hook: Hook, args: &[u32], text: &[u8], values: Vec<Value>) -> Option<Answer> {
        let plugins = self.plugins.clone();
        let set = plugins.set()?;
        let plugin = set.plugins.get(index).filter(|p| p.has(hook))?;
        let mut slot = match plugins.slots.get(index)?.try_lock() {
            Ok(slot) => slot,
            Err(TryLockError::Poisoned(slot)) => slot.into_inner(),
            Err(TryLockError::WouldBlock) => return None,
        };
        let Instance { store, inner } = slot.instance.as_mut()?;
        let function = inner.get_func(&mut *store, hook.name())?;
        let state = store.data_mut();
        state.now = self.clock;
        state.text.clear();
        state.text.extend_from_slice(text);
        state.text_set = false;
        state.args = values;
        let _ = store.set_fuel(FUEL);

        let args: Vec<Val> = args.iter().map(|a| Val::I32(*a as i32)).collect();
        let mut result = [Val::I32(0)];
        let results = if hook.signature().1.is_some() { &mut result[..] } else { &mut [] };
        std::mem::swap(self, &mut store.data_mut().map);
        // The map has to come back whatever happens.
        let outcome = catch_unwind(AssertUnwindSafe(|| function.call(&mut *store, &args, results)));
        std::mem::swap(self, &mut store.data_mut().map);
        match outcome {
            Err(panic) => {
                slot.instance = None;
                resume_unwind(panic)
            }
            Ok(Ok(())) => {
                let state = store.data_mut();
                let text = state.text_set.then(|| std::mem::take(&mut state.text));
                let number = match result {
                    [Val::I64(v)] => v,
                    [Val::I32(v)] => v.into(),
                    _ => 0,
                };
                Some(Answer { number, text })
            }
            Ok(Err(e)) => {
                slot.failures += 1;
                let name = &plugin.manifest.name;
                error!("plugin {name} failed in {}: {e:#}", hook.name());
                // Its memory may be half changed, so it starts afresh.
                slot.instance = if slot.failures < MOST_FAILURES {
                    start(set, index, &self.game).unwrap_or_default()
                } else {
                    error!("plugin {name} failed {MOST_FAILURES} times and is off until plugins are reloaded");
                    None
                };
                None
            }
        }
    }

    fn plugin_count(&self, hook: Hook) -> usize {
        if self.plugins.has(hook) { self.plugins.slots.len() } else { 0 }
    }

    /// Tells every plugin about something that has happened.
    pub(crate) fn after(&mut self, hook: Hook, args: &[u32], text: &str) {
        for index in 0..self.plugin_count(hook) {
            self.plugin(index, hook, args, text.as_bytes(), vec![]);
        }
    }

    /// Whether some plugin wants to stop this.
    pub(crate) fn is_stopped(&mut self, hook: Hook, args: &[u32], text: &str) -> bool {
        (0..self.plugin_count(hook))
            .any(|index| self.plugin(index, hook, args, text.as_bytes(), vec![]).is_some_and(|a| a.number != 0))
    }

    /// Lets every plugin change a number, one after another. It is the last
    /// argument of the hook.
    pub(crate) fn adjust(&mut self, hook: Hook, args: &[u32], value: u32) -> u32 {
        let mut value = value.min(i32::MAX as u32);
        for index in 0..self.plugin_count(hook) {
            let args: Vec<u32> = args.iter().copied().chain([value]).collect();
            if let Some(answer) = self.plugin(index, hook, &args, b"", vec![]) {
                value = answer.number.max(0) as u32;
            }
        }
        value
    }

    /// What is left of a chat line after every plugin saw it.
    pub(crate) fn plugins_hear(&mut self, id: u32, message: &[u8]) -> Option<Vec<u8>> {
        let mut message = message.to_vec();
        for index in 0..self.plugin_count(Hook::BeforeChat) {
            let Some(answer) = self.plugin(index, Hook::BeforeChat, &[id], &message, vec![]) else {
                continue;
            };
            if answer.number != 0 {
                return None;
            }
            if let Some(text) = answer.text {
                message = text;
                message.retain(|b| *b >= b' ');
            }
        }
        Some(message)
    }

    pub(crate) fn plugin_command(&mut self, id: u32, plugin: usize, command: usize, rest: &str) {
        self.plugin(plugin, Hook::Command, &[id, command as u32], rest.as_bytes(), vec![]);
    }

    /// `None` when no plugin has this command.
    pub(crate) fn plugin_script_command(
        &mut self,
        name: &str,
        player: Option<u32>,
        args: Vec<Value>,
    ) -> Option<Result<Value, String>> {
        let (plugin, command) = self.plugins.set()?.script_command(name)?;
        let answer = self.plugin(plugin, Hook::ScriptCommand, &[player.unwrap_or(0), command as u32], b"", args);
        Some(match answer {
            Some(Answer { text: Some(text), .. }) => Ok(Value::text(String::from_utf8_lossy(&text))),
            Some(answer) => Ok(Value::Int(answer.number)),
            None => Err("the plugin with this command failed".into()),
        })
    }

    /// Calls the timer of one plugin.
    pub(crate) fn plugin_timer(&mut self, plugin: usize, now: u64) {
        self.clock = now;
        self.plugin(plugin, Hook::Timer, &[], b"", vec![]);
    }
}

// What plugins can call. See `rules.rs` of the plugins crate for permissions.

type Call<'a> = Caller<'a, State>;
type Outcome<T> = wasmtime::Result<T>;

fn problem(text: &'static str) -> wasmtime::Error {
    wasmtime::Error::msg(text)
}

fn pay(c: &mut Call, cost: u64) -> Outcome<()> {
    let left = c.get_fuel()?;
    // At zero the next instruction ends the call.
    c.set_fuel(left.saturating_sub(cost))
}

fn read(c: &Call, at: u32, len: u32) -> Outcome<Vec<u8>> {
    let memory = c.data().memory.ok_or_else(|| problem("called before the plugin had started"))?;
    let (at, len) = (at as usize, len as usize);
    let bytes = memory.data(c).get(at..).and_then(|m| m.get(..len));
    let bytes = bytes.filter(|_| len <= TEXT).ok_or_else(|| problem("a text is too long or outside of the memory"))?;
    Ok(bytes.to_vec())
}

fn read_text(c: &Call, at: u32, len: u32) -> Outcome<String> {
    Ok(String::from_utf8_lossy(&read(c, at, len)?).into_owned())
}

/// Copies as much as fits and returns the full length.
fn write(c: &mut Call, bytes: &[u8], at: u32, room: u32) -> Outcome<i32> {
    let memory = c.data().memory.ok_or_else(|| problem("called before the plugin had started"))?;
    let part = &bytes[..bytes.len().min(room as usize)];
    memory.write(c, at as usize, part)?;
    Ok(bytes.len() as i32)
}

fn yes(ok: bool) -> i32 {
    ok.into()
}

/// The variable behind a key of a plugin. Scripts cannot spell such names.
fn stored(c: &Call, player: u32, at: u32, len: u32) -> Outcome<Option<VarRef>> {
    let key = read_text(c, at, len)?;
    let fits = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_';
    if key.is_empty() || key.len() > LONGEST_KEY || !key.bytes().all(fits) {
        return Ok(None);
    }
    let state = c.data();
    let name = format!("plugin.{}.{key}$", state.plugin);
    // Names are never forgotten, so their number has to be limited.
    if !state.map.game.may_name(&state.plugin, &key) {
        return Ok(None);
    }
    Ok(Some(VarRef::named(&if player == 0 { format!("${name}") } else { name }, 0, 0)))
}

fn linker(engine: &wasmtime::Engine) -> anyhow::Result<Linker<State>> {
    let mut l = Linker::new(engine);
    let m = NAMESPACE;
    l.func_wrap(m, "log", |mut c: Call, at: u32, len: u32| -> Outcome<()> {
        pay(&mut c, COSTLY)?;
        info!("[{}] {}", c.data().plugin, read_text(&c, at, len)?.escape_debug());
        Ok(())
    })?;
    l.func_wrap(m, "random", |mut c: Call, low: i32, high: i32| -> Outcome<i32> {
        pay(&mut c, CHEAP)?;
        Ok(if low < high { rand::rng().random_range(low..=high) } else { low })
    })?;
    l.func_wrap(m, "text", |mut c: Call, at: u32, room: u32| -> Outcome<i32> {
        pay(&mut c, CHEAP)?;
        let text = c.data().text.clone();
        write(&mut c, &text, at, room)
    })?;
    l.func_wrap(m, "set_text", |mut c: Call, at: u32, len: u32| -> Outcome<()> {
        pay(&mut c, CHEAP)?;
        let text = read(&c, at, len)?;
        let state = c.data_mut();
        (state.text, state.text_set) = (text, true);
        Ok(())
    })?;
    l.func_wrap(m, "arg_count", |c: Call| c.data().args.len() as i32)?;
    l.func_wrap(m, "arg_int", |c: Call, n: u32| c.data().args.get(n as usize).map_or(0, Value::as_int))?;
    l.func_wrap(m, "arg_text", |mut c: Call, n: u32, at: u32, room: u32| -> Outcome<i32> {
        pay(&mut c, CHEAP)?;
        let text = c.data().args.get(n as usize).map(Value::as_text).unwrap_or_default();
        write(&mut c, text.as_bytes(), at, room)
    })?;
    l.func_wrap(m, "map_name", |mut c: Call, at: u32, room: u32| -> Outcome<i32> {
        pay(&mut c, CHEAP)?;
        let name = c.data().map.name.clone();
        write(&mut c, name.as_bytes(), at, room)
    })?;
    l.func_wrap(m, "monster_kind", |mut c: Call, unit: u32| -> Outcome<i32> {
        pay(&mut c, CHEAP)?;
        Ok(c.data().map.monsters.get(&unit).map_or(0, |m| m.mob.id as i32))
    })?;

    l.func_wrap(m, "store_get", |mut c: Call, player: u32, key: u32, len: u32, at: u32, room: u32| -> Outcome<i32> {
        pay(&mut c, NORMAL)?;
        let Some(var) = stored(&c, player, key, len)? else {
            return Ok(-1);
        };
        let map = &c.data().map;
        let value = match player {
            0 => Some(map.game.server_vars().get(var)),
            id => map.players.get(&id).map(|p| p.saved.vars.get(var)),
        };
        match value.filter(|v| !v.is_empty()) {
            Some(value) => write(&mut c, value.as_text().as_bytes(), at, room),
            None => Ok(-1),
        }
    })?;
    l.func_wrap(m, "store_set", |mut c: Call, player: u32, key: u32, len: u32, at: u32, size: u32| -> Outcome<i32> {
        pay(&mut c, NORMAL)?;
        let value = Value::text(read_text(&c, at, size)?);
        let Some(var) = stored(&c, player, key, len)? else {
            return Ok(0);
        };
        let map = &mut c.data_mut().map;
        if player == 0 {
            map.game.server_vars().set(var, value);
            map.game.mark_changed();
        } else {
            let Some(player) = map.players.get_mut(&player) else {
                return Ok(0);
            };
            player.saved.vars.set(var, value);
        }
        Ok(1)
    })?;

    l.func_wrap(m, "player_name", |mut c: Call, id: u32, at: u32, room: u32| -> Outcome<i32> {
        pay(&mut c, CHEAP)?;
        let Some(name) = c.data().map.players.get(&id).map(|p| p.saved.character.name.clone()) else {
            return Ok(-1);
        };
        write(&mut c, &name, at, room)
    })?;
    l.func_wrap(m, "player_get", |mut c: Call, id: u32, what: u32| -> Outcome<i64> {
        pay(&mut c, CHEAP)?;
        let map = &c.data().map;
        Ok(map.players.get(&id).and_then(|p| param_of(&map.game.data, p, what)).unwrap_or(0))
    })?;
    l.func_wrap(m, "count_item", |mut c: Call, id: u32, item: u32| -> Outcome<i32> {
        pay(&mut c, NORMAL)?;
        Ok(c.data().map.players.get(&id).map_or(0, |p| p.count(item) as i32))
    })?;
    l.func_wrap(m, "tell", |mut c: Call, id: u32, at: u32, len: u32| -> Outcome<()> {
        pay(&mut c, NORMAL)?;
        let text = read_text(&c, at, len)?;
        if let Some(player) = c.data().map.players.get(&id) {
            player.tell(text);
        }
        Ok(())
    })?;
    l.func_wrap(m, "player_set", |mut c: Call, id: u32, what: u32, value: i64| -> Outcome<i32> {
        pay(&mut c, NORMAL)?;
        Ok(yes(c.data_mut().map.set_param(id, what, value).is_ok()))
    })?;
    l.func_wrap(m, "heal", |mut c: Call, id: u32, hp: i32, sp: i32| -> Outcome<()> {
        pay(&mut c, NORMAL)?;
        c.data_mut().map.heal(id, hp.into(), sp.into());
        Ok(())
    })?;
    l.func_wrap(m, "give_item", |mut c: Call, id: u32, item: u32, amount: u32| -> Outcome<i32> {
        pay(&mut c, NORMAL)?;
        let map = &mut c.data_mut().map;
        let (game, Some(player)) = (map.game.clone(), map.players.get_mut(&id)) else {
            return Ok(0);
        };
        let Some(kind) =
            game.data.items.get(item).map(|i| i.kind).filter(|_| player.has_room(&game.data, &[(item, amount)]))
        else {
            return Ok(0);
        };
        // Things that do not stack come one by one; `has_room` limits them.
        let (times, each) = if kind.stacks() { (1, amount) } else { (amount, 1) };
        let ok = amount > 0
            && u16::try_from(each)
                .is_ok_and(|n| (0..times).all(|_| player.give(&game.data, Stack::new(item, n)).is_ok()));
        player.sync(&game.data);
        Ok(yes(ok))
    })?;
    l.func_wrap(m, "take_item", |mut c: Call, id: u32, item: u32, amount: u32| -> Outcome<i32> {
        pay(&mut c, NORMAL)?;
        let map = &mut c.data_mut().map;
        let game = map.game.clone();
        let Some(player) = map.players.get_mut(&id) else {
            return Ok(0);
        };
        let ok = player.take_kind(&game.data, item, amount);
        // Something worn may be gone.
        map.dress(id);
        Ok(yes(ok))
    })?;
    l.func_wrap(m, "warp", |mut c: Call, id: u32, at: u32, len: u32, x: u32, y: u32| -> Outcome<i32> {
        pay(&mut c, COSTLY)?;
        let to = read_text(&c, at, len)?;
        let map = &mut c.data_mut().map;
        let (Ok(x), Ok(y)) = (x.try_into(), y.try_into()) else {
            return Ok(0);
        };
        let ok = map.players.contains_key(&id) && map.game.has_map(&to);
        if ok {
            return Ok(yes(map.warp(id, to, Pos::new(x, y)) == 0));
        }
        Ok(yes(ok))
    })?;
    l.func_wrap(m, "announce", |mut c: Call, at: u32, len: u32| -> Outcome<()> {
        pay(&mut c, COSTLY)?;
        let text = read(&c, at, len)?;
        c.data_mut().map.effects.push(Effect::Everyone(play::announce(&text, false)));
        Ok(())
    })?;
    l.func_wrap(m, "drop_item", |mut c: Call, near: u32, item: u32, amount: u32| -> Outcome<i32> {
        pay(&mut c, COSTLY)?;
        let state = c.data_mut();
        let (Some(pos), Ok(amount @ 1..)) = (position(&state.map, near), u16::try_from(amount)) else {
            return Ok(0);
        };
        if state.map.game.data.items.get(item).is_none() {
            return Ok(0);
        }
        state.map.drop_item(Floor { stack: Stack::new(item, amount), pos, owners: vec![] }, state.now);
        Ok(1)
    })?;
    l.func_wrap(m, "spawn_monster", |mut c: Call, near: u32, kind: u32, count: u32| -> Outcome<i32> {
        const MOST: u32 = 100;
        let count = count.min(MOST);
        pay(&mut c, COSTLY * u64::from(count.max(1)))?;
        let state = c.data_mut();
        let mob = state.map.game.data.mobs.get(kind).cloned();
        let (Some(pos), Some(mob)) = (position(&state.map, near), mob) else {
            return Ok(0);
        };
        let area = (Pos::new(pos.x.saturating_sub(3), pos.y.saturating_sub(3)), Pos::new(pos.x + 3, pos.y + 3));
        let wave = Wave { name: mob.name.clone(), mob, count, area, event: None, first_id: None };
        Ok(state.map.add_wave(&wave, state.now).len() as i32)
    })?;
    Ok(l)
}

/// Where a player or monster is.
fn position(map: &Map, unit: u32) -> Option<Pos> {
    map.players.get(&unit).map(|p| p.pos()).or_else(|| map.monsters.get(&unit).map(|m| m.pos))
}

/// Loads plugins again while the server runs.
pub(crate) fn reload(loader: &Loader, game: &Game) -> anyhow::Result<PluginSet> {
    let set = loader()?;
    check(&set, game)?;
    warn!("plugins were reloaded");
    Ok(set)
}
