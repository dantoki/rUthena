//! `@commands` and `#commands`. rAthena's own functions run them, with the
//! groups of `conf/groups.yml`. They only know the players of one map, so a
//! command about somebody elsewhere goes on to the map of that player, and one
//! about everyone runs on all maps, with one answer in the end.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use rusthena_cpp::{Obj, Value};
use rusthena_plugins::Who;
use rusthena_protocol::{Bytes, Pos};
use tracing::{info, warn};

use crate::clif::Outbox;
use crate::map::{Effect, Map, NpcChange, Order};
use crate::npc::{Kind, Npc};
use crate::pc::{Player, Saved};
use crate::worker::WorldEvent;

/// How a command was given (rAthena's `type` of `is_atcommand`).
pub(crate) const BY_SCRIPT: i64 = 0;
pub(crate) const BY_PLAYER: i64 = 1;
/// By a script, with the rights of the player.
pub(crate) const FOR_PLAYER: i64 = 3;

/// Commands about everyone on the server.
const EVERYONE: [&str; 20] = [
    "who",
    "who2",
    "who3",
    "whomap",
    "whomap2",
    "whomap3",
    "whogm",
    "doom",
    "raise",
    "kickall",
    "recallall",
    "guildrecall",
    "partyrecall",
    "disguiseall",
    "undisguiseall",
    "disguiseguild",
    "undisguiseguild",
    "refreshall",
    "sizeall",
    "sizeguild",
];
/// Those with a map as their last word, or none for the one of the player.
const ABOUT_MAPS: [&str; 4] = ["mapinfo", "killmonster", "killmonster2", "macrochecker"];
/// Both players have to stand on the same map for these.
const TOGETHER: [&str; 13] = [
    "trade",
    "marry",
    "adopt",
    "clone",
    "slaveclone",
    "evilclone",
    "cloneequip",
    "clonestat",
    "useskill",
    "invite",
    "duel",
    "divorce",
    "changeleader",
];
/// A command that finds its player gone again gives up after so many maps.
const HOPS: u8 = 4;
const NOT_FOUND: i64 = 3;

/// Somebody who gives a command, as other maps have to know them.
#[derive(Debug, Clone)]
pub struct Master {
    pub account: u32,
    character: u32,
    name: Vec<u8>,
    group: u32,
    map: u16,
    pos: Pos,
    party: u32,
    guild: u32,
    job: u16,
    male: bool,
    pub outbox: Outbox,
}

/// Where a command goes on.
#[derive(Debug, Clone)]
pub enum Goal {
    /// To the map of the player with this account.
    Player(u32),
    Map(String),
    /// All maps but the one it comes from.
    Everywhere,
}

/// A command on its way to another map.
#[derive(Debug, Clone)]
pub struct Visit {
    pub master: Master,
    pub goal: Goal,
    line: Vec<u8>,
    kind: i64,
    hops: u8,
}

impl Visit {
    /// The next map to try, unless there were too many.
    pub fn go_on(&mut self) -> bool {
        self.hops += 1;
        self.hops <= HOPS
    }
}

/// A command that runs on every map at once.
#[derive(Debug)]
pub struct Gather {
    master: Master,
    line: Vec<u8>,
    /// Workers that have not answered yet.
    left: AtomicUsize,
    replies: Mutex<Vec<Vec<Bytes>>>,
}

/// Whoever gives a command on this map right now without being here, or
/// without getting the answers at once.
pub(crate) struct Guest {
    id: u32,
    unit: Option<Obj>,
    outbox: Outbox,
    kept: Option<Vec<Bytes>>,
}

/// The command that runs right now.
pub(crate) struct Running {
    /// The account of the player it is about, who is on another map.
    wanted: Option<u32>,
    /// It may go on to another map.
    travels: bool,
}

/// The texts of a line in the chat window, without the colored ones.
const LINE: u16 = 0x008e;

/// The text of such a packet.
fn line_of(packet: &Bytes) -> Option<&[u8]> {
    let text = packet.strip_prefix(&LINE.to_le_bytes())?.get(2..)?;
    Some(text.split(|b| *b == 0).next().unwrap_or_default())
}

impl Map {
    fn master(&self, id: u32) -> Option<Master> {
        let player = self.players.get(&id)?;
        let c = &player.saved.character;
        Some(Master {
            account: id,
            character: c.id,
            name: c.name.clone(),
            group: player.saved.group,
            map: self.number().unwrap_or(0),
            pos: player.pos(),
            party: c.party,
            guild: c.guild,
            job: c.job,
            male: c.male,
            outbox: player.link.outbox.clone(),
        })
    }

    /// Runs a command with its `@` or `#`. False if it is none, or not one for
    /// this player, and should appear in the chat.
    pub(crate) fn command(&mut self, id: u32, line: &[u8], kind: i64) -> bool {
        let text = String::from_utf8_lossy(line).into_owned();
        let Some(player) = self.players.get(&id) else { return false };
        let master = player.saved.group >= crate::pc::ADMIN || kind == BY_SCRIPT;
        if let Some(own) = text.strip_prefix('@')
            && self.try_plugin_command(id, own, if master { Who::GameMaster } else { Who::Everyone })
        {
            return true;
        }
        if !self.has_rules() {
            if master && let Some(own) = text.strip_prefix(['@', '#']) {
                self.game_master(id, own, self.clock);
            }
            return master;
        }
        if kind == BY_PLAYER && self.is_silenced_by_npc(id) {
            return false;
        }
        let Some(master) = self.master(id) else { return false };
        self.give(master, line, kind)
    }

    /// Whether commands do not work, as the player talks to an NPC.
    fn is_silenced_by_npc(&mut self, id: u32) -> bool {
        let Some(player) = self.players.get(&id).filter(|p| p.script.is_some()) else { return false };
        match player.talks_commands {
            Some(works) => !works,
            None => self.with_rules(|map| {
                let Some(unit) = map.unit(id) else { return false };
                map.rule("host_npc_silences", &mut [Value::Obj(unit)]).truth()
            }),
        }
    }

    /// Runs a command for a script without a player.
    pub(crate) fn command_of_npc(&mut self, npc: &Npc, line: &[u8], kind: i64) -> bool {
        const NOBODY: u32 = i32::MAX as u32;
        if !self.has_rules() {
            return false;
        }
        let master = Master {
            account: NOBODY,
            character: 0,
            name: npc.visible_name().as_bytes().to_vec(),
            group: crate::pc::ADMIN,
            map: self.number().unwrap_or(0),
            pos: self.npcs.get(&npc.id).map_or(npc.pos, |s| s.pos),
            party: 0,
            guild: 0,
            job: 0,
            male: true,
            outbox: Outbox::new().0,
        };
        let unit = self.guest_unit(&master);
        let guest = Guest { id: NOBODY, unit, outbox: master.outbox.clone(), kept: None };
        let before = self.engine.guest.replace(guest);
        let done = self.give(master, line, kind);
        self.engine.guest = before;
        if let Some((unit, program)) = unit.zip(self.program()) {
            program.free(self, unit);
        }
        self.drop_timers(NOBODY);
        done
    }

    fn give(&mut self, master: Master, line: &[u8], kind: i64) -> bool {
        let id = master.account;
        let text = String::from_utf8_lossy(line).into_owned();
        let name = self.command_name(id, line, kind);
        if line.starts_with(b"@") && EVERYONE.contains(&&*name) {
            let blocked = self.with_rules(|map| {
                let (Some(unit), Some(program)) = (map.unit(id), map.program()) else { return 0 };
                let word = program.new_text(map, rusthena_cpp::text_of(format!("@{name}").as_bytes()));
                map.rule("host_command_blocked", &mut [Value::Obj(unit), word, Value::Int(kind)]).int().unwrap_or(0)
            });
            if blocked != 0 {
                return blocked == 1;
            }
            info!(target: "audit", "{} uses {text}", String::from_utf8_lossy(&master.name));
            self.effects.push(Effect::Gather(master, line.to_vec()));
            return true;
        }
        if ABOUT_MAPS.contains(&&*name)
            && let Some(map) = text.split_whitespace().skip(1).last().map(|w| w.trim_end_matches(".gat"))
            && map != self.name
            && self.game.has_map(map)
        {
            let goal = Goal::Map(map.to_owned());
            self.effects.push(Effect::Visit(Visit { master, goal, line: line.to_vec(), kind, hops: 0 }));
            return true;
        }
        let (done, wanted) = self.run_command(id, line, kind, true);
        let Some(target) = wanted else { return done };
        let other = self.game.online(target);
        let Some(other) = other else {
            self.say(id, NOT_FOUND);
            return true;
        };
        if name == "follow" {
            self.go_after(id, target);
        } else if TOGETHER.contains(&&*name) {
            let who = String::from_utf8_lossy(&other.name);
            if let Some(player) = self.players.get(&id) {
                player.tell(format!("{who} is on {}. Go there first: @jumpto {who}", other.map));
            }
        } else {
            let goal = Goal::Player(target);
            self.effects.push(Effect::Visit(Visit { master, goal, line: line.to_vec(), kind, hops: 0 }));
        }
        true
    }

    /// The command behind an alias, or nothing if this player has none such.
    fn command_name(&mut self, id: u32, line: &[u8], kind: i64) -> String {
        let name = self.with_rules(|map| {
            map.look_at_bindings();
            let (Some(unit), Some(program)) = (map.unit(id), map.program()) else { return Vec::new() };
            let line = program.new_text(map, rusthena_cpp::text_of(line));
            let name = map.rule("host_command_name", &mut [Value::Obj(unit), line, Value::Int(kind)]);
            map.text(name)
        });
        String::from_utf8_lossy(&name).into_owned()
    }

    /// Whether it was a command, and the player on another map it is about.
    fn run_command(&mut self, id: u32, line: &[u8], kind: i64, travels: bool) -> (bool, Option<u32>) {
        let before = self.engine.command.replace(Running { wanted: None, travels });
        let result = self.with_rules(|map| {
            map.look_at_bindings();
            let (Some(unit), Some(program)) = (map.unit(id), map.program()) else { return Ok(Value::Null) };
            let line = program.new_text(map, rusthena_cpp::text_of(line));
            program.call(map, "is_atcommand", &mut [Value::Int(id.into()), Value::Obj(unit), line, Value::Int(kind)])
        });
        let ran = std::mem::replace(&mut self.engine.command, before);
        if let Some(wanted) = ran.and_then(|r| r.wanted) {
            return (true, Some(wanted));
        }
        match result {
            Ok(done) => (done.truth(), None),
            Err(e) => {
                warn!("{}: {e}", String::from_utf8_lossy(line));
                self.game.note_problem(&format!("rules: {e}"));
                self.send_to(id, &rusthena_protocol::server::chat_own(b"This went wrong; the log says why."));
                (true, None)
            }
        }
    }

    /// One of rAthena's texts for a player.
    fn say(&self, id: u32, number: i64) {
        let text = self.engine.rules.as_ref().and_then(|r| r.texts.messages.get(&number));
        if let (Some(text), Some(player)) = (text, self.players.get(&id)) {
            player.tell(text);
        }
    }

    /// Runs what somebody on another map has asked for.
    pub(crate) fn visited(&mut self, visit: &Visit, now: u64) {
        self.clock = now;
        let guest = Guest { id: visit.master.account, unit: None, outbox: visit.master.outbox.clone(), kept: None };
        self.host_guest(&visit.master, guest, &visit.line, visit.kind);
    }

    /// The part of this map in a command about everyone.
    pub(crate) fn gathered(&mut self, gather: &Gather, now: u64) -> Vec<Bytes> {
        self.clock = now;
        let master = &gather.master;
        let guest = Guest { id: master.account, unit: None, outbox: master.outbox.clone(), kept: Some(Vec::new()) };
        // Whether the player may use it is settled already.
        self.host_guest(master, guest, &gather.line, BY_SCRIPT)
    }

    fn host_guest(&mut self, master: &Master, mut guest: Guest, line: &[u8], kind: i64) -> Vec<Bytes> {
        if !self.has_rules() {
            return Vec::new();
        }
        if !self.players.contains_key(&master.account) {
            guest.unit = self.guest_unit(master);
        }
        let before = self.engine.guest.replace(guest);
        let (done, _) = self.run_command(master.account, line, kind, false);
        let guest = std::mem::replace(&mut self.engine.guest, before);
        if !done {
            warn!("{} did not work elsewhere", String::from_utf8_lossy(line));
        }
        if let Some((unit, program)) = guest.as_ref().and_then(|g| g.unit).zip(self.program()) {
            program.free(self, unit);
        }
        self.drop_timers(if self.players.contains_key(&master.account) { 0 } else { master.account });
        guest.and_then(|g| g.kept).unwrap_or_default()
    }

    fn guest_unit(&mut self, master: &Master) -> Option<Obj> {
        self.with_rules(|map| {
            let unit = map.make("map_session_data")?;
            let status = map.part(unit, "status")?;
            map.set_text(status, "name", &master.name);
            let numbers = [
                i64::from(master.account),
                master.character.into(),
                master.group.into(),
                master.map.into(),
                master.pos.x.into(),
                master.pos.y.into(),
                master.party.into(),
                master.guild.into(),
                master.job.into(),
                master.male.into(),
            ];
            let mut args = vec![Value::Obj(unit)];
            args.extend(numbers.map(Value::Int));
            map.rule("host_guest", &mut args);
            Some(unit)
        })
    }

    /// The record of whoever visits this map with a command.
    pub(super) fn guest(&self, id: u32) -> Option<Obj> {
        self.engine.guest.as_ref().filter(|g| g.id == id)?.unit
    }

    /// Whether packets reach this player from here.
    pub(super) fn reaches(&self, id: u32) -> bool {
        self.players.contains_key(&id) || self.guest(id).is_some()
    }

    /// Sends to a player here, or to one who gives a command from elsewhere.
    pub(super) fn send_to(&mut self, id: u32, packet: &Bytes) {
        if let Some(guest) = self.engine.guest.as_mut().filter(|g| g.id == id) {
            match &mut guest.kept {
                Some(kept) if line_of(packet).is_some() => kept.push(packet.clone()),
                _ => guest.outbox.send(packet),
            }
        } else if let Some(player) = self.players.get(&id) {
            player.send(packet.clone());
        }
    }

    /// Whether the command that runs can go on to another map.
    fn travels(&self) -> bool {
        self.engine.command.as_ref().map_or(self.engine.caller.as_ref().is_some_and(|c| c.travels), |c| c.travels)
    }

    /// Notes that the command is about somebody on another map.
    pub(super) fn wants(&mut self, account: Option<u32>) -> bool {
        if self.engine.command.is_none() && self.travels() {
            self.elsewhere = account;
            return account.is_some();
        }
        let Some(running) = self.engine.command.as_mut().filter(|c| c.travels) else { return false };
        running.wanted = account;
        account.is_some()
    }

    /// Follows a player to another map.
    pub(crate) fn go_after(&mut self, id: u32, target: u32) {
        let (Some(master), Some(other)) = (self.master(id), self.game.online(target)) else { return };
        if let Some(player) = self.players.get_mut(&id) {
            player.follows = Some(target);
        }
        let line = [b"@jumpto ", &other.name[..]].concat();
        self.effects.push(Effect::Visit(Visit { master, goal: Goal::Player(target), line, kind: BY_SCRIPT, hops: 0 }));
    }

    /// Goes on with following after a change of the map.
    pub(crate) fn follow_on(&mut self, id: u32) {
        let target = self.players.get_mut(&id).and_then(|p| p.follows.take());
        if let Some(target) = target {
            self.unit_rule("pc_follow", id, &[Value::Int(target.into())]);
        }
    }

    /// Answers `host_ask`.
    pub(super) fn ask(&mut self, what: &str, a: i64, b: i64, text: Vec<u8>) -> i64 {
        let id = u32::try_from(a).unwrap_or(0);
        let words = String::from_utf8_lossy(&text).into_owned();
        match what {
            "uptime" => self.game.started.elapsed().as_secs() as i64,
            "time" => time_text(a, &words).trim().parse().unwrap_or(0),
            "file" => self.engine.rules.as_ref().is_some_and(|r| r.texts.files.contains_key(&words)).into(),
            "quiet" => self.engine.guest.as_ref().is_some_and(|g| g.kept.is_some()).into(),
            "here" => self.players.len() as i64,
            "npcs" => self.npcs.len() as i64,
            "npc_at" => {
                let mut ids: Vec<_> = self.npcs.keys().copied().collect();
                ids.sort_unstable();
                usize::try_from(a).ok().and_then(|a| ids.get(a)).map_or(0, |id| i64::from(*id))
            }
            "npc" => {
                self.change_npc_by_rules(id, b, &words);
                0
            }
            "flag" => {
                self.flag_by_rules(a, b != 0, &words);
                0
            }
            "send monster" => {
                let mut words = words.split(' ').filter_map(|w| w.parse().ok());
                let pos = Pos::new(words.next().unwrap_or(0), words.next().unwrap_or(0));
                u16::try_from(b).is_ok_and(|map| self.send_monster(id, map, pos)).into()
            }
            "refresh" => {
                self.show_all_again(id);
                0
            }
            "own" => {
                self.game_master(id, words.trim(), self.clock);
                0
            }
            "autotrade" => self.autotrade(id, b).into(),
            "files" => {
                let (command, about) = words.split_once(' ').unwrap_or((&words, ""));
                let answer = self.players.get(&id).map(|p| p.link.outbox.clone());
                self.effects.push(Effect::Reload {
                    answer: answer.unwrap_or_else(|| crate::clif::Outbox::new().0),
                    command: command.to_owned(),
                    about: about.trim().to_owned(),
                });
                0
            }
            "bind" => {
                if let Some((name, event)) = words.split_once('\n') {
                    self.bind(name, event, (a, b));
                }
                0
            }
            "unbind" => self.unbind(&words).into(),
            "event" => {
                let mut parts = words.splitn(3, '\n').map(str::to_owned);
                let [event, command, rest] = [(); 3].map(|()| parts.next().unwrap_or_default());
                self.bound_event(id, &event, &command, &rest)
            }
            "unloadnpc" => self.unload_npc(words.trim()).into(),
            "addwarp" => self.add_portal(a, b, words.trim()).into(),
            "setting" => {
                if let Some((name, value)) = words.split_once('\n') {
                    self.game.change_setting(name, value);
                }
                self.read_settings();
                0
            }
            "shutdown" => {
                info!("{words} ends the server");
                self.tell_outside(WorldEvent::Shutdown);
                0
            }
            "users" => {
                self.tell_users(id);
                0
            }
            "night" => {
                self.game.night.store(a != 0, Ordering::Relaxed);
                0
            }
            "wall" => {
                let mut walls = self.game.walls.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                match a {
                    1 => drop(walls.insert(words, self.name.clone())),
                    2 => drop(walls.remove(&words)),
                    _ => return walls.contains_key(&words).into(),
                }
                0
            }
            // The number of the map a character is on.
            "where" => {
                let online = self.game.online(id).filter(|o| i64::from(o.character) == b);
                online.and_then(|o| self.game.map_number(&o.map)).unwrap_or(0).into()
            }
            "elsewhere" => self.game.online(id).is_some_and(|o| o.map != self.name).into(),
            "follow" => {
                self.go_after(id, b as u32);
                0
            }
            "spawns" => self.game.spawns_of(a).len() as i64,
            "spawn" => {
                let spawn = usize::try_from(b).ok().and_then(|b| self.game.spawns_of(a).get(b).copied());
                spawn.map_or(0, |(map, count)| i64::from(map) << 32 | i64::from(count))
            }
            _ => {
                warn!("the rules ask for {what}, which nobody knows");
                0
            }
        }
    }

    /// `@unloadnpc`. Its duplicates go with it.
    pub(crate) fn unload_npc(&mut self, name: &str) -> bool {
        let gone = crate::reload::forget_npcs(&self.game, |npc| npc.name == name);
        self.effects.extend(gone.iter().map(|n| Effect::Order { map: n.map.clone(), order: Order::RemoveNpc(n.id) }));
        !gone.is_empty()
    }

    /// `@addwarp`: the place on this map, and where the portal leads.
    fn add_portal(&mut self, from: i64, to: i64, name: &str) -> bool {
        let pos = |at: i64| Pos::new((at >> 16) as u16, at as u16);
        let Some(map) = self.game.map_name((to >> 32) as u16).filter(|m| self.game.has_map(m)) else { return false };
        let kind = Kind::Portal { map, to: pos(to) };
        let mut npc = Npc::made(self.game.new_id(), name, kind, &self.name, pos(from), Some((2, 2)), None, 0);
        npc.instance = self.dungeon.as_ref().map_or(0, |d| d.id);
        let npc = self.game.npcs.add(npc);
        self.add_npc(npc);
        true
    }

    /// Answers `host_text`: a time in this form, or a text file.
    pub(super) fn ask_text(&self, what: &str, a: i64) -> String {
        match (what, what.strip_prefix("time ")) {
            ("version", _) => env!("CARGO_PKG_VERSION").to_owned(),
            (_, Some(form)) => time_text(a, form),
            _ => {
                let Some(rules) = &self.engine.rules else { return String::new() };
                let text = if what == "flag" { rules.flags.get(&a) } else { rules.texts.files.get(what) };
                text.cloned().unwrap_or_default()
            }
        }
    }

    /// One of the settings in `conf/battle`.
    pub(crate) fn setting(&mut self, name: &str) -> i64 {
        let config = self.program().and_then(|p| p.global(self, "battle_config").ok()).and_then(|c| c.obj().ok());
        config.map_or(0, |config| self.int(config, name))
    }

    /// `npc_enable_target` and `npc_movenpc`.
    fn change_npc_by_rules(&mut self, id: u32, what: i64, place: &str) {
        let Some(program) = self.program() else { return };
        let is = |name: &str| program.constant(name).is_some_and(|flag| what & flag != 0);
        let changes = if let Some((x, y)) = place.split_once(' ') {
            vec![NpcChange::Move(Pos::new(x.parse().unwrap_or(0), y.parse().unwrap_or(0)), None)]
        } else if is("NPCVIEW_ENABLE") {
            vec![NpcChange::Enable(true)]
        } else if is("NPCVIEW_HIDEOFF") {
            vec![NpcChange::Hide(false)]
        } else if is("NPCVIEW_HIDEON") {
            vec![NpcChange::Hide(true)]
        } else if is("NPCVIEW_CLOAKOFF") {
            vec![NpcChange::Cloak(false)]
        } else if is("NPCVIEW_CLOAKON") {
            vec![NpcChange::Cloak(true)]
        } else {
            vec![NpcChange::Enable(false)]
        };
        let Some(npc) = self.game.npc(id) else { return };
        for change in changes {
            if self.npcs.contains_key(&id) {
                self.change_npc(id, change, self.clock);
            } else {
                self.effects.push(Effect::Order { map: npc.map.clone(), order: Order::Npc { id, change } });
            }
        }
    }

    /// Takes over a map flag from the rules: its name, and a value.
    fn flag_by_rules(&mut self, map: i64, on: bool, text: &str) {
        let (name, value) = text.split_once(' ').unwrap_or((text, ""));
        let value = on.then(|| value.to_owned());
        if u16::try_from(map).ok() == self.number() {
            self.game.flags.change(&self.name, name, value.as_deref());
            match value {
                Some(value) => drop(self.flags.insert(name.to_owned(), value)),
                None => drop(self.flags.remove(name)),
            }
        } else if let Some(map) = u16::try_from(map).ok().and_then(|n| self.game.map_name(n)) {
            self.effects.push(Effect::Order { map, order: Order::Flag { name: name.to_owned(), value } });
        }
    }

    /// `@refresh`: the client forgot everything around the player.
    fn show_all_again(&mut self, id: u32) {
        let now = self.clock;
        let Some(player) = self.players.get(&id) else { return };
        let pos = player.pos();
        self.near(pos).filter(|p| p.id() != id).for_each(|p| player.send(p.look(now)));
        self.show_surroundings(id, None, pos, now);
        self.show_things(id, None, pos);
    }

    pub(super) fn tell_outside(&self, event: WorldEvent) {
        if let Some(exits) = &self.exits {
            let _ = exits.events.send(event);
        }
    }

    fn tell_users(&mut self, id: u32) {
        let mut maps: Vec<(String, u32)> = self.game.crowded();
        maps.sort_by_key(|(map, _)| self.game.map_number(map));
        let all: u32 = maps.iter().map(|(_, n)| n).sum();
        let share = |n: u32| f64::from(n) * 100.0 / f64::from(all.max(1));
        let mut lines: Vec<String> = maps.iter().map(|(map, n)| format!("{map}: {n} ({:.2}%)", share(*n))).collect();
        lines.push(format!("all: {all}"));
        for line in lines {
            self.send_to(id, &rusthena_protocol::server::chat_own(line.as_bytes()));
        }
    }
}

impl Gather {
    pub fn new(master: Master, line: Vec<u8>, workers: usize) -> Self {
        Self { master, line, left: AtomicUsize::new(workers), replies: Mutex::default() }
    }

    /// Takes what the maps of a worker answered. The last one tells the player.
    pub fn answer(&self, new: Vec<Vec<Bytes>>, rules: &super::Rules) {
        let mut replies = self.replies.lock().unwrap_or_else(PoisonError::into_inner);
        replies.extend(new.into_iter().filter(|r| !r.is_empty()));
        if self.left.fetch_sub(1, Ordering::AcqRel) != 1 {
            return;
        }
        let texts = replies.iter().map(|r| r.iter().filter_map(line_of).map(<[u8]>::to_vec).collect()).collect();
        for line in merge(texts, rules) {
            self.master.outbox.send(&rusthena_protocol::server::chat_own(&line));
        }
    }
}

/// `strftime`, in the server's time zone.
fn time_text(seconds: i64, form: &str) -> String {
    use chrono::format::{Item, StrftimeItems};
    let Some(time) = chrono::DateTime::from_timestamp(seconds, 0) else { return String::new() };
    if StrftimeItems::new(form).any(|item| item == Item::Error) {
        return form.to_owned();
    }
    time.with_timezone(&chrono::Local).format(form).to_string()
}

type Lines = Vec<Vec<u8>>;

/// One answer from those of all maps: the counts at their ends are added, and
/// failures only matter if it failed everywhere.
fn merge(mut replies: Vec<Lines>, rules: &super::Rules) -> Lines {
    let message = |n: i64| rules.message(n);
    /// None, one, and several players: found, on a map, and game masters.
    const COUNTS: [[i64; 3]; 3] = [[28, 29, 30], [54, 55, 56], [150, 151, 152]];
    for [none, one, several] in COUNTS {
        // What such a message says besides the number and the map.
        let (before, after) = message(several).split_once("%d").unwrap_or(("", message(several)));
        let shape = |text: &str| -> (String, String) {
            let (a, b) = text.split_once("%s").unwrap_or((text, ""));
            (a.to_owned(), b.to_owned())
        };
        let place = |line: &str, text: &str| -> Option<String> {
            let (a, b) = shape(text);
            let rest = line.strip_prefix(&a)?;
            let inside = if text.contains("%s") { rest.strip_suffix(&b)? } else { rest };
            (text.contains("%s") || rest.is_empty()).then(|| inside.to_owned())
        };
        let read = |line: &[u8]| -> Option<(u32, String)> {
            let line = String::from_utf8_lossy(line);
            for (count, number) in [(0, none), (1, one)] {
                if let Some(map) = place(&line, message(number)) {
                    return Some((count, map));
                }
            }
            let rest = line.strip_prefix(before)?;
            let digits = rest.chars().take_while(char::is_ascii_digit).count();
            Some((rest[..digits].parse().ok()?, place(&rest[digits..], after)?))
        };
        if message(several).is_empty()
            || replies.is_empty()
            || !replies.iter().all(|r| r.last().is_some_and(|l| read(l).is_some()))
        {
            continue;
        }
        let counts: Vec<_> = replies.iter_mut().filter_map(|r| r.pop()).filter_map(|l| read(&l)).collect();
        let sum: u32 = counts.iter().map(|(n, _)| n).sum();
        let map = counts.into_iter().next().map(|(_, map)| map).unwrap_or_default();
        let number = match sum {
            0 => none,
            1 => one,
            _ => several,
        };
        let mut all: Lines = replies.into_iter().flatten().collect();
        all.push(message(number).replace("%d", &sum.to_string()).replace("%s", &map).into_bytes());
        return all;
    }
    const FAILED: i64 = 154;
    let (_, end) = message(FAILED).split_once("%s").unwrap_or(("", ""));
    let failed = |r: &Lines| !end.is_empty() && r.last().is_some_and(|l| l.ends_with(end.as_bytes()));
    if !replies.iter().all(failed) {
        replies.retain(|r| !failed(r));
    }
    let mut all = Lines::new();
    for line in replies.into_iter().flatten() {
        if !all.contains(&line) {
            all.push(line);
        }
    }
    all
}

/// What only the online list knows of somebody.
#[derive(Debug, Clone)]
pub struct Online {
    pub character: u32,
    pub name: Vec<u8>,
    pub map: String,
}

impl Online {
    pub fn of(saved: &Saved, map: &str) -> Self {
        Self { character: saved.character.id, name: saved.character.name.clone(), map: map.to_owned() }
    }
}

/// Who a name stands for: a whole one, or the start of exactly one.
pub(crate) fn find_name<'a, K: Copy>(
    all: impl Iterator<Item = (K, &'a [u8])>,
    wanted: &[u8],
    partial: bool,
) -> Option<K> {
    let (mut found, mut count) = (None, 0);
    for (key, name) in all {
        if name.eq_ignore_ascii_case(wanted) {
            return Some(key);
        }
        if partial
            && !wanted.is_empty()
            && name.len() > wanted.len()
            && name[..wanted.len()].eq_ignore_ascii_case(wanted)
        {
            (found, count) = (Some(key), count + 1);
        }
    }
    found.filter(|_| count == 1)
}

impl Map {
    /// `map_nick2sd`: on this map, or on another one if a command may go there.
    pub(super) fn player_named(&mut self, name: &[u8], partial: bool) -> std::result::Result<Option<Obj>, ()> {
        if !self.travels() {
            let all = self.players.values().map(|p| (p.id(), &p.saved.character.name[..]));
            let found = find_name(all, name, partial);
            return Ok(found.and_then(|id| self.unit(id)));
        }
        let found = self.game.online_named(name, partial);
        self.here_or_there(found)
    }

    /// Of a script command, which can go on to another map.
    pub(super) fn player_with_account(&mut self, account: u32) -> std::result::Result<Option<Obj>, ()> {
        let known = self.reaches(account) || (self.travels() && self.game.online(account).is_some());
        match known {
            true if self.guest(account).is_some() => Ok(self.guest(account)),
            true => self.here_or_there(Some(account)),
            false => Ok(None),
        }
    }

    /// `map_charid2sd`.
    pub(super) fn player_with_character(&mut self, character: u32) -> std::result::Result<Option<Obj>, ()> {
        let here = self.players.values().find(|p| p.saved.character.id == character).map(Player::id);
        let found = match here {
            None if self.travels() => self.game.online_character(character),
            here => here,
        };
        self.here_or_there(found)
    }

    fn here_or_there(&mut self, found: Option<u32>) -> std::result::Result<Option<Obj>, ()> {
        match found {
            Some(id) if self.players.contains_key(&id) => Ok(self.unit(id)),
            Some(id) if self.wants(Some(id)) => Err(()),
            _ => Ok(None),
        }
    }
}
