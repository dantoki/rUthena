//! Reads files again while the server runs. Reading and checking happens
//! beside the game; then all workers change over at the same moment.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Barrier, Mutex, PoisonError};
use std::time::Duration;

use anyhow::ensure;
use rusthena_cpp::Value;
use rusthena_data::{GameData, Source, npcs};
use rusthena_protocol::play;
use rusthena_protocol::server::Vanish;
use tracing::error;

use crate::dungeon::Template;
use crate::game::{Game, Rates};
use crate::map::{Map, Order};
use crate::metrics::caught;
use crate::npc::{Npc, Npcs, Setup};
use crate::pc::Player;
use crate::plugins::Instances;
use crate::rules::{self, Message, Renewed, Rules};
use crate::talk::Standing;
use crate::worker::Exits;

/// Where the files are, and the rates of the config.
pub type Origin = Box<dyn Fn() -> anyhow::Result<(Source, Rates)> + Send + Sync>;

/// What to read again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum What {
    /// Messages and the message of the day.
    Texts,
    /// `conf/battle` and the rates.
    Settings,
    Scripts,
    /// All of `db`, and the groups and commands.
    Tables,
}

impl What {
    /// What a command stands for, and the message that it is done.
    pub fn of(command: &str) -> Option<(Self, i64)> {
        Some(match command {
            "reloadmotd" => (Self::Texts, 268),
            "reloadmsgconf" => (Self::Texts, 463),
            "reloadbattleconf" => (Self::Settings, 255),
            "reloadscript" => (Self::Scripts, 100),
            "reloaditemdb" => (Self::Tables, 97),
            "reloadmobdb" => (Self::Tables, 98),
            "reloadskilldb" => (Self::Tables, 99),
            "reloadatcommand" => (Self::Tables, 254),
            "reloadstatusdb" => (Self::Tables, 256),
            "reloadpcdb" => (Self::Tables, 257),
            "reloadinstancedb" => (Self::Tables, 516),
            "reloadachievementdb" => (Self::Tables, 771),
            "reloadattendancedb" => (Self::Tables, 795),
            "reloadbarterdb" => (Self::Tables, 830),
            "reloadcashdb" => (Self::Tables, 832),
            "reloadquestdb" => (Self::Tables, 1377),
            _ => return None,
        })
    }
}

/// Everything the workers need to change over.
pub(crate) struct Renewal {
    pub game: Arc<Game>,
    /// NPCs, monsters and map flags begin anew.
    pub scripts: bool,
    /// The rules begin anew, so players have to load their map again.
    pub tables: bool,
    /// Settings that changed.
    settings: Vec<(String, String)>,
    setups: Mutex<HashMap<String, Setup>>,
    /// What the hub says about the new rules.
    hub: Mutex<Option<Receiver<Renewed>>>,
    /// All workers, before and after the change.
    pub workers: Barrier,
    /// All workers and whoever asked for this.
    pub done: Barrier,
}

/// Settings that are worked into the tables, for the most part of monsters.
fn is_in_tables(name: &str) -> bool {
    const PARTS: [&str; 3] = ["item_rate_", "item_drop_", "item_group_"];
    const OTHERS: [&str; 13] = [
        "base_exp_rate",
        "job_exp_rate",
        "mvp_exp_rate",
        "item_logarithmic_drops",
        "drop_rateincrease",
        "monster_hp_rate",
        "mvp_hp_rate",
        "monster_damage_delay_rate",
        "view_range_rate",
        "chase_range_rate",
        "mob_skill_rate",
        "mob_skill_delay",
        "mob_max_skilllvl",
    ];
    PARTS.iter().any(|part| name.starts_with(part)) || OTHERS.contains(&name)
}

/// Reads all tables with the settings as they are now.
fn read_tables(source: &Source, old: &Game) -> anyhow::Result<(GameData, Option<Rules>)> {
    let settings = old.rules.as_ref().map(|rules| old.current_settings(&rules.settings));
    std::thread::scope(|threads| {
        let rules = threads.spawn(|| {
            let read = |(files, others): (_, _)| rules::load_with(source, &source.names()?, files, &others);
            settings.map(read).transpose()
        });
        let data = GameData::load(source)?;
        Ok((data, rules.join().map_err(|_| anyhow::anyhow!("reading the rules failed"))??))
    })
}

/// Reads the files. Nothing changes yet, and nothing does if this fails.
pub(crate) fn read(origin: &Origin, old: &Game, what: What, workers: usize) -> anyhow::Result<Renewal> {
    let (source, rates) = origin()?;
    let mut data = old.data.clone();
    let mut rules = old.rules.clone();
    let mut tables = what == What::Tables;
    let mut settings = Vec::new();
    let before = old.changed_settings();
    if let Some(now) = &old.rules {
        match what {
            What::Texts => {
                let mut new = (**now).clone();
                new.texts = rules::texts(&source)?.into();
                rules = Some(Arc::new(new));
            }
            What::Settings => {
                let new = rules::settings(&source, rates)?.into_iter().collect();
                settings = old.renew_settings(&now.settings, &new);
                tables = settings.iter().any(|(name, _)| is_in_tables(name));
            }
            // What barters sell is with the rules.
            What::Scripts => tables = rules::barters(&source)? != *now.barters,
            What::Tables => {}
        }
    }
    if tables {
        // Otherwise the next try would find that no setting changed.
        let (new, new_rules) = read_tables(&source, old).inspect_err(|_| old.keep_settings(before))?;
        // Scripts keep running as they are.
        data = GameData { npcs: old.data.npcs.clone(), ..new };
        // The new rules begin with them.
        settings.clear();
        rules = new_rules.map(Arc::new);
    }
    let mut npcs = old.npcs.clone();
    let mut setups = HashMap::new();
    if what == What::Scripts {
        data.names = Arc::new(source.names()?);
        let read = npcs::Npcs::load(&source, &data.names)?;
        let new: Vec<_> = read.problems.iter().filter(|p| !old.data.npcs.problems.contains(p)).cloned().collect();
        ensure!(new.is_empty(), "{}", new.join("\n"));
        data.npcs = Arc::new(read);
        let first = old.new_ids(data.npcs.entries.len() as u32 + 1);
        let all;
        (all, setups) = Npcs::build(&data, first, |map| old.maps.contains_key(map));
        npcs = Arc::new(all);
    }
    let game = Arc::new(old.renewed(data, rules, rates, npcs));
    if what == What::Scripts {
        game.note_spawns(&setups);
    }
    Ok(Renewal {
        game,
        scripts: what == What::Scripts,
        tables,
        settings,
        setups: Mutex::new(setups),
        hub: Mutex::default(),
        workers: Barrier::new(workers),
        done: Barrier::new(workers + 1),
    })
}

impl Renewal {
    /// Takes over what scripts changed about items and monsters.
    pub fn of_changes(old: &Game, workers: usize) -> Option<Self> {
        let data = old.changed_data()?;
        let game = Arc::new(old.renewed(data, old.rules.clone(), old.rates, old.npcs.clone()));
        Some(Self {
            game,
            scripts: false,
            tables: false,
            settings: Vec::new(),
            setups: Mutex::default(),
            hub: Mutex::default(),
            workers: Barrier::new(workers),
            done: Barrier::new(workers + 1),
        })
    }

    /// The same tables once more.
    #[cfg(test)]
    pub fn of_tables(old: &Game) -> Self {
        let game = Arc::new(old.renewed(old.data.clone(), old.rules.clone(), old.rates, old.npcs.clone()));
        Self {
            game,
            scripts: false,
            tables: true,
            settings: Vec::new(),
            setups: Mutex::default(),
            hub: Mutex::default(),
            workers: Barrier::new(1),
            done: Barrier::new(1),
        }
    }

    /// Has the hub change over too, while all maps wait: what they sent before
    /// comes from the old rules, and what they send later from the new ones.
    pub fn tell_hub(&self, exits: &Exits, old: &Game) {
        let (Some(rules), Some(before)) = (&self.game.rules, &old.rules) else { return };
        if !Arc::ptr_eq(rules, before) {
            let (to, answer) = channel();
            exits.hub(Message::Renew(rules.clone(), to));
            *self.hub.lock().unwrap_or_else(PoisonError::into_inner) = Some(answer);
        }
    }

    /// What there is to say if the hub has not changed over.
    pub fn hub_problem(&self) -> Option<String> {
        /// It may have to handle much that came first.
        const LONG: Duration = Duration::from_secs(20);
        let answer = self.hub.lock().unwrap_or_else(PoisonError::into_inner).take()?;
        Some(match answer.recv_timeout(LONG) {
            Ok(Ok(())) => return None,
            Ok(Err(problem)) => format!(
                "Parties, guilds, letters and auctions keep their old rules until the server starts again: {problem}"
            ),
            Err(_) => "Parties, guilds, letters and auctions have not taken the new rules yet; see the log.".to_owned(),
        })
    }

    /// Changes what all maps have in common, while they all wait.
    pub fn change_common(&self) {
        if self.tables {
            self.game.forget_changes();
        }
        if !self.scripts {
            return;
        }
        let setups = self.setups.lock().unwrap_or_else(PoisonError::into_inner);
        self.game.bindings.clear();
        self.game.flags.begin(setups.iter().map(|(map, setup)| (map.clone(), setup.flags.clone())));
        self.game.dungeons.change_templates(|all| {
            for (map, template) in all {
                let Setup { npcs, flags, .. } = setups.get(map).cloned().unwrap_or_default();
                *template = Template { cells: template.cells.clone(), npcs, flags };
            }
        });
    }
}

impl Map {
    /// Takes over what was read. Returns the players who have to load the map
    /// again, taken off it.
    pub(crate) fn renew(&mut self, renewal: &Renewal, plugins: Arc<Instances>, now: u64, players: &mut Vec<Player>) {
        self.clock = now;
        let mut posts = Vec::new();
        if renewal.scripts {
            self.end_scripts();
        }
        if renewal.tables {
            posts = self.end_rules(players);
        }
        let setup = renewal.scripts.then(|| {
            self.clear_scripts(now);
            renewal.setups.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.name).unwrap_or_default()
        });
        self.game = renewal.game.clone();
        self.plugins = plugins;
        for monster in self.monsters.values_mut() {
            if let Some(mob) = self.game.data.mobs.get(monster.mob.id).filter(|mob| !Arc::ptr_eq(mob, &monster.mob)) {
                monster.mob = mob.clone();
            }
        }
        let old = match &setup {
            Some(setup) => std::mem::replace(&mut self.flags, setup.flags.clone()),
            None => HashMap::new(),
        };
        if let Some(setup) = setup {
            self.add_setup(setup, now, false);
        }
        let rules = self.game.rules.clone();
        if let Some(rules) = rules.clone().filter(|_| renewal.tables) {
            self.start_rules(rules);
            self.return_guards(posts);
        } else if self.has_rules() {
            self.engine.rules = rules;
            if renewal.scripts {
                let new = self.flags.clone();
                old.keys().filter(|name| !new.contains_key(*name)).for_each(|name| self.tell_flag(name, None));
                new.iter().filter(|(name, value)| old.get(*name) != Some(value)).for_each(|(name, value)| {
                    self.tell_flag(name, Some(value));
                });
                self.mind_castles();
            }
            for (name, value) in &renewal.settings {
                self.rule_about("host_setting_all", [1, 0, 0, 0], &format!("{name}\n{value}"));
            }
            if !renewal.settings.is_empty() {
                self.read_settings();
            }
        }
    }

    /// Ends all conversations and what waits to run.
    fn end_scripts(&mut self) {
        let ids: Vec<u32> = self.players.keys().copied().collect();
        for id in ids {
            self.close_script(id);
            let Some(player) = self.players.get_mut(&id) else { continue };
            player.asleep.clear();
            player.beneath = None;
            player.send(play::cutin(b"", u8::MAX));
            player.events.clear();
            player.cloaks.clear();
            (player.blocked, player.touching, player.shop) = (0, None, None);
        }
        self.guides.clear();
        self.sleeping.clear();
        self.joining.clear();
        self.events.clear();
        self.timers.clear();
    }

    /// Takes away all NPCs and monsters, with the lines that bring them back.
    fn clear_scripts(&mut self, now: u64) {
        let npcs: Vec<u32> = self.npcs.keys().copied().collect();
        npcs.into_iter().for_each(|id| self.remove_npc(id));
        let monsters: Vec<u32> = self.monsters.keys().copied().collect();
        for id in monsters {
            self.remove_monster(id, Vanish::OutOfSight, now);
        }
        self.spawns.clear();
        self.respawns.clear();
        self.steps.clear();
    }

    /// Takes everyone off the map and ends what only the rules know. Returns
    /// which monsters guard a castle.
    fn end_rules(&mut self, players: &mut Vec<Player>) -> Vec<(u32, i64)> {
        // Shops stay noted, and open again on the way back.
        self.engine.stopping = true;
        let ids: Vec<u32> = self.players.keys().copied().collect();
        for id in ids {
            self.keep_shop(id);
            if let Some(mut player) = self.leave(id, Vanish::OutOfSight) {
                player.reopens = true;
                players.push(player);
            }
        }
        let known: Vec<u32> = self.monsters.keys().copied().filter(|id| self.engine.units.contains_key(id)).collect();
        let mut posts = Vec::new();
        for id in known {
            /// The numbers of `host_role`.
            const SERVANT: i64 = -2;
            const NOTHING: i64 = -3;
            match self.unit_rule("host_role", id, &[]).int().unwrap_or(NOTHING) {
                // They would never leave without their master or their time.
                SERVANT => drop(self.remove_monster(id, Vanish::OutOfSight, self.clock)),
                NOTHING => {}
                post => posts.push((id, post)),
            }
        }
        self.fighters.clear();
        posts
    }

    /// Puts guardians back in their place.
    fn return_guards(&mut self, posts: Vec<(u32, i64)>) {
        for (id, post) in posts {
            let Some(hp) = self.monsters.get(&id).map(|m| m.hp) else { continue };
            self.unit_rule("host_post", id, &[Value::Int(post), Value::Int(hp.into())]);
        }
    }

    /// Adds NPCs and monsters, and shows them to those who are there.
    pub(crate) fn add_setup(&mut self, setup: Setup, now: u64, flags: bool) {
        for npc in setup.npcs {
            self.add_npc(npc);
        }
        for spawn in setup.spawns {
            let index = self.spawns.len();
            self.respawns.extend((0..spawn.count).map(|_| std::cmp::Reverse((now, index))));
            self.spawns.push(spawn);
        }
        for (name, value) in setup.flags.into_iter().filter(|_| flags) {
            self.order(Order::Flag { name, value: Some(value) }, now);
        }
    }

    pub(crate) fn add_npc(&mut self, npc: Arc<Npc>) {
        let id = npc.id;
        self.place_npc(npc);
        let Some(standing) = self.npcs.get(&id) else { return };
        if let Some(look) = standing.look(self.clock) {
            self.near(standing.pos).filter(|p| standing.visible_to(p)).for_each(|p| p.send(look.clone()));
        }
    }

    pub(crate) fn remove_npc(&mut self, id: u32) {
        let Some(Standing { npc, pos, .. }) = self.npcs.remove(&id) else { return };
        self.npc_grid.remove(id, pos);
        self.touchable.retain(|t| *t != id);
        self.timers.remove(&id);
        self.sleeping.retain(|(_, running)| running.npc.id != id);
        self.joining.retain(|(_, running)| running.npc.id != id);
        self.events.retain(|event| event.npc.id != id);
        self.forget_shop(id);
        self.show(pos, 0, &rusthena_protocol::server::vanish(id, Vanish::OutOfSight));
        let talking = |p: &&Player| p.script.as_ref().is_some_and(|s| s.npc.id == npc.id);
        let talking: Vec<u32> = self.players.values().filter(talking).map(Player::id).collect();
        talking.into_iter().for_each(|id| self.close_script(id));
        for player in self.players.values_mut() {
            player.asleep.retain(|running| running.npc.id != id);
            player.beneath.take_if(|running| running.npc.id == id);
            player.events.retain(|event| event.npc.id != id);
            player.touching = player.touching.filter(|t| *t != id);
            player.shop = player.shop.filter(|s| *s != id);
        }
    }

    /// Takes away the monsters whose lines are in this file.
    pub(crate) fn remove_spawns(&mut self, file: &str, now: u64) {
        let is_from = |spawn: &crate::npc::Spawn| spawn.file.as_deref() == Some(file);
        let gone: Vec<bool> = self.spawns.iter().map(is_from).collect();
        if !gone.contains(&true) {
            return;
        }
        let theirs = |m: &&crate::mob::Monster| m.spawn.is_some_and(|index| gone[index]);
        let ids: Vec<u32> = self.monsters.values().filter(theirs).map(|m| m.id).collect();
        for id in ids {
            self.remove_monster(id, Vanish::OutOfSight, now);
        }
        self.respawns.retain(|std::cmp::Reverse((_, index))| !gone[*index]);
        for (spawn, _) in self.spawns.iter_mut().zip(gone).filter(|(_, gone)| *gone) {
            self.game.change_spawns(&self.name, spawn.mob.id.into(), -i64::from(spawn.count));
            // The line keeps its place, as others are known by theirs.
            spawn.file = None;
        }
    }
}

/// Reads a script file, which must have no mistakes.
pub(crate) fn check_file(origin: &Origin, game: &Game, file: &str) -> anyhow::Result<npcs::Npcs> {
    ensure!(!file.contains("..") && file.starts_with("npc/"), "{file} is not in the folder npc");
    let (source, _) = origin()?;
    let read = npcs::Npcs::read_one(&source, file, &game.data.names)?;
    ensure!(read.problems.is_empty(), "{}", read.problems.join("\n"));
    Ok(read)
}

/// Adds one more script file.
pub(crate) fn read_file(origin: &Origin, game: &Game, file: &str) -> anyhow::Result<HashMap<String, Setup>> {
    let read = check_file(origin, game, file)?;
    let first = game.new_ids(read.entries.len() as u32 + 1);
    let setups = game.npcs.extend(&game.data, &read, first, |map| game.maps.contains_key(map));
    game.dungeons.change_templates(|all| {
        for (map, setup) in &setups {
            if let Some(template) = all.get_mut(map) {
                template.npcs.extend(setup.npcs.iter().cloned());
                template.flags.extend(setup.flags.clone());
            }
        }
    });
    for (map, setup) in &setups {
        for spawn in &setup.spawns {
            game.change_spawns(map, spawn.mob.id.into(), spawn.count.into());
        }
    }
    Ok(setups)
}

/// An NPC and all its duplicates leave the list. Returns them, for their maps.
pub(crate) fn forget_npcs(game: &Game, wanted: impl Fn(&Npc) -> bool) -> Vec<Arc<Npc>> {
    let mut gone = game.npcs.all(|npc| npc.id != crate::npc::FIRST_ID && wanted(npc));
    let ids: std::collections::HashSet<u32> = gone.iter().map(|n| n.id).collect();
    gone.extend(game.npcs.all(|npc| ids.contains(&npc.source) && !ids.contains(&npc.id)));
    gone.iter().for_each(|npc| game.npcs.remove(npc.id));
    game.dungeons.change_templates(|all| {
        all.values_mut().for_each(|t| t.npcs.retain(|npc| !gone.iter().any(|g| g.id == npc.id)));
    });
    gone
}

/// Runs a part of a change that must not take the others with it.
pub(crate) fn guarded<T>(what: &str, map: &str, act: impl FnOnce() -> T) -> Option<T> {
    let result = caught(act);
    if result.is_none() {
        error!("{what} on map {map} crashed");
    }
    result
}
