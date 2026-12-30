//! Worker threads. Each owns some of the maps and runs them alone.

use std::collections::{BTreeMap, HashMap};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Barrier, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::Context;
use chrono::{Datelike, Local, Timelike};
use rusthena_data::GameData;
use rusthena_plugins::{Hook, PluginSet};
use rusthena_protocol::Bytes;
use rusthena_protocol::client::MapRequest;
use rusthena_protocol::server::{self, Vanish};
use rusthena_script::Vars;
use tokio::sync::mpsc::UnboundedSender;
use tracing::{error, info, warn};

use crate::cells::Cells;
use crate::clif::{ClientLink, Outbox};
use crate::dungeon::{Dungeon, End, Template, mode};
use crate::game::{Game, MapInfo, Rates};
use crate::ids::IdMap;
use crate::map::{Effect, Map, Order};
use crate::npc::{NOWHERE, Npcs, Setup};
use crate::path::PathFinder;
use crate::pc::{Player, Saved};
use crate::plugins::{self, Instances, Loader};
use crate::rules::{AUTOTRADE, Castles, Group, Hub, Message, Outside, Person, Rules, Stocks, To};

pub(crate) const STACK: usize = 64 << 20;
const TICK: Duration = Duration::from_millis(10);
const SLOW_TICK: Duration = Duration::from_millis(50);
const SAVE_EVERY: Duration = Duration::from_secs(60);
/// Requests handled before movement gets its turn again.
const REQUESTS_PER_TICK: usize = 4096;
/// How often the first worker looks at the clock when nothing else happens.
const CLOCK: Duration = Duration::from_secs(1);
/// The worker that also looks after the clock and NPCs without a place.
pub(crate) const FIRST: usize = 0;

pub enum Command {
    Enter {
        player: Box<Player>,
        map: String,
    },
    Request {
        account_id: u32,
        connection: u64,
        request: MapRequest,
    },
    Disconnect {
        account_id: u32,
        connection: u64,
    },
    Order {
        map: String,
        order: Order,
    },
    Everyone(Bytes),
    /// To the members of a party or guild, except on one map.
    Group {
        kind: Group,
        group: u32,
        from: String,
        packet: Bytes,
    },
    /// From the hub to one map or, for 0, to all but `except`.
    Hub {
        map: u16,
        except: u16,
        packet: Bytes,
    },
    /// Runs a rule on every map.
    Everywhere {
        rule: String,
        numbers: [i64; 4],
        text: String,
    },
    EndInstance(u32, End),
    /// Replaces all plugins.
    Plugins(Arc<PluginSet>),
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaveReason {
    Disconnected,
    CharacterSelect,
    Quit,
}

#[derive(Debug)]
pub struct Departure {
    pub saved: Saved,
    pub link: ClientLink,
    pub reason: LeaveReason,
}

/// Parties, guilds, pets, letters and the like: kind, number and content,
/// which is `None` once it is gone.
#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    pub kind: String,
    pub id: u32,
    pub data: Option<Arc<str>>,
}

#[derive(Debug, Default)]
pub struct Changes {
    pub players: Vec<Saved>,
    pub records: Vec<Record>,
}

/// What the database holds when the world starts.
#[derive(Debug, Default)]
pub struct Stored {
    pub vars: Vars,
    pub records: Vec<Record>,
    pub people: Vec<Person>,
}

#[derive(Debug)]
pub enum WorldEvent {
    /// Players who stay online, and records. All of it is written or nothing,
    /// so no crash leaves an item with two owners.
    Save(Changes),
    /// Variables of the server (`$name`) that changed.
    ServerVars(Vars),
    /// Keeps an account out for so many seconds, or for good with 0.
    Ban { account: u32, seconds: u64 },
    /// The player is out of the world. Sent exactly once per entry.
    Left(Box<Departure>),
    /// Nothing follows this: every worker has ended.
    Stopped,
}

/// What maps use to reach the outside at once, in the order of their doing.
pub(crate) struct Exits {
    pub events: UnboundedSender<WorldEvent>,
    pub hub: Option<Sender<Message>>,
    pub castles: Castles,
    pub stocks: Stocks,
}

impl Exits {
    pub fn save(&self, changes: Changes) {
        let _ = self.events.send(WorldEvent::Save(changes));
    }

    pub fn hub(&self, message: Message) {
        if let Some(hub) = &self.hub
            && hub.send(message).is_err()
        {
            error!("the hub is gone");
        }
    }
}

struct Shared {
    exits: Arc<Exits>,
    workers: Vec<Sender<Command>>,
    game: Arc<Game>,
    events: UnboundedSender<WorldEvent>,
    started: Instant,
    /// Passed once every worker has sent its last handover.
    all_stopping: Barrier,
    /// Held while plugins are reloaded, so all workers end with the same ones.
    loader: Mutex<Loader>,
}

impl Outside for Arc<Shared> {
    fn answer(&self, to: To, packet: Bytes) {
        match to {
            To::Map(number) => {
                let worker = self.game.map_name(number).and_then(|name| self.worker_of(&name));
                match worker {
                    Some(worker) => Shared::send(self, worker, Command::Hub { map: number, except: 0, packet }),
                    None => warn!("the hub answers map {number}, which is not there"),
                }
            }
            To::AllBut(except) => {
                for worker in 0..self.workers.len() {
                    Shared::send(self, worker, Command::Hub { map: 0, except, packet: packet.clone() });
                }
            }
        }
    }

    fn save(&self, changes: Changes) {
        self.exits.save(changes);
    }
}

impl Shared {
    fn worker_of(&self, map: &str) -> Option<usize> {
        if map == NOWHERE { Some(FIRST) } else { self.game.map_info(map, |m| m.worker) }
    }

    fn send(&self, worker: usize, command: Command) {
        if self.workers[worker].send(command).is_err() {
            error!("map worker {worker} is gone");
        }
    }
}

pub struct World {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
    hub: Option<JoinHandle<()>>,
}

/// Lets the network side talk to the world.
#[derive(Clone)]
pub struct WorldHandle(Arc<Shared>);

impl World {
    #[expect(clippy::too_many_arguments, reason = "each is given once, at the start")]
    pub fn start(
        cells: HashMap<String, Cells>,
        data: GameData,
        rules: Option<Rules>,
        rates: Rates,
        stored: Stored,
        workers: usize,
        loader: Loader,
        events: UnboundedSender<WorldEvent>,
    ) -> anyhow::Result<Self> {
        let Stored { vars, records, people } = stored;
        let workers = workers.max(1);
        // Sorted, so map placement is the same on every start.
        let cells: BTreeMap<_, _> = cells.into_iter().collect();
        let (npcs, mut setups) = Npcs::build(&data, |map| cells.contains_key(map));
        info!("{} NPCs, shops and portals", npcs.len());
        let infos = cells.keys().enumerate().map(|(i, name)| (name.clone(), MapInfo::new(i % workers))).collect();
        let mut game = Game::new(data, rates, npcs, infos, vars);
        game.rules = rules.map(Arc::new);
        let cells: BTreeMap<_, _> = cells.into_iter().map(|(name, cells)| (name, Arc::new(cells))).collect();
        let template = |(name, cells): (&String, &Arc<Cells>)| {
            let Setup { npcs, flags, .. } = setups.get(name).cloned().unwrap_or_default();
            (name.clone(), Template { cells: cells.clone(), npcs, flags })
        };
        game.dungeons.templates = cells.iter().map(template).collect();
        let game = Arc::new(game);
        let set = loader()?;
        plugins::check(&set, &game)?;
        let set = Arc::new(set);
        let mut owned: Vec<HashMap<String, Map>> = (0..workers).map(|_| HashMap::new()).collect();
        let nowhere = Arc::new(Cells::new(0, 0, vec![])?);
        for (name, cells) in cells.into_iter().chain([(NOWHERE.to_owned(), nowhere)]) {
            let worker = game.maps.get(&name).map_or(FIRST, |m| m.worker);
            let setup = setups.remove(&name).unwrap_or_default();
            owned[worker].insert(name.clone(), Map::new(name, cells, game.clone(), setup));
        }
        let (to_hub, hub_inbox) = channel();
        let castles = Castles::of(&records);
        let stocks = Stocks::of(&records);
        let hub = game.rules.is_some().then_some(to_hub);
        let exits = Arc::new(Exits { events: events.clone(), hub, castles, stocks });
        for map in owned.iter_mut().flat_map(HashMap::values_mut) {
            map.exits = Some(exits.clone());
        }

        let (senders, receivers): (Vec<_>, Vec<_>) = (0..workers).map(|_| channel()).unzip();
        let shared = Arc::new(Shared {
            exits,
            workers: senders,
            game,
            events,
            started: Instant::now(),
            all_stopping: Barrier::new(workers),
            loader: Mutex::new(loader),
        });
        let hub = match &shared.game.rules {
            Some(rules) => {
                let (program, outside) = (rules.hub.clone(), Box::new(shared.clone()));
                let run = move || Hub::new(program, records, people, outside).run(hub_inbox);
                let thread = std::thread::Builder::new().name("hub".into()).stack_size(STACK);
                Some(thread.spawn(run).context("starting the hub")?)
            }
            None => None,
        };
        let threads = receivers
            .into_iter()
            .zip(owned)
            .enumerate()
            .map(|(index, (inbox, maps))| {
                let mut worker = Worker {
                    index,
                    shared: shared.clone(),
                    inbox,
                    maps,
                    locations: HashMap::default(),
                    paths: PathFinder::default(),
                    active: true,
                    minute: None,
                    timers: Vec::new(),
                    plugins: Arc::default(),
                    dungeons: Vec::new(),
                    next_look: Instant::now(),
                };
                worker.use_plugins(set.clone());
                std::thread::Builder::new()
                    .name(format!("map-{index}"))
                    // Rules call each other a long way down.
                    .stack_size(STACK)
                    .spawn(move || worker.run())
                    .context("starting a map worker")
            })
            .collect::<anyhow::Result<_>>()?;
        Ok(Self { shared, threads, hub })
    }

    pub fn handle(&self) -> WorldHandle {
        WorldHandle(self.shared.clone())
    }

    /// Removes every player, which saves them, and ends the workers.
    pub fn stop(self) {
        for worker in 0..self.shared.workers.len() {
            self.shared.send(worker, Command::Stop);
        }
        for thread in self.threads {
            if thread.join().is_err() {
                error!("a map worker crashed");
            }
        }
        self.shared.exits.hub(Message::Stop);
        if self.hub.is_some_and(|hub| hub.join().is_err()) {
            error!("the hub crashed");
        }
        if let Some(vars) = self.shared.game.changed_vars() {
            let _ = self.shared.events.send(WorldEvent::ServerVars(vars));
        }
        let _ = self.shared.events.send(WorldEvent::Stopped);
    }
}

/// Account and character of those who sold without a client when the server
/// ended. Whoever starts it lets them enter again.
pub fn autotraders(records: &[Record]) -> Vec<(u32, u32)> {
    let shops = records.iter().filter(|r| r.kind == AUTOTRADE);
    let data = |r: &Record| serde_json::from_str::<serde_json::Value>(r.data.as_deref()?).ok();
    let account = |r: &Record| u32::try_from(data(r)?.get("account_id")?.as_u64()?).ok();
    shops.filter_map(|r| Some((account(r)?, r.id))).collect()
}

impl WorldHandle {
    /// Whether the server always has this map, unlike those of instances.
    pub fn has_map(&self, name: &str) -> bool {
        self.0.game.maps.contains_key(name)
    }

    /// Whether a player who logged out in an instance still belongs there. Its
    /// number may also be that of another one, from before a restart.
    pub fn may_return(&self, saved: &Saved) -> bool {
        let character = &saved.character;
        self.0.game.dungeons.of_map(&character.map).is_some_and(|dungeon| match dungeon.mode {
            mode::CHARACTER => dungeon.owner == character.id,
            mode::PARTY => dungeon.owner == character.party,
            mode::GUILD => dungeon.owner == character.guild,
            mode::CLAN => saved.status["clan_id"] == dungeon.owner,
            _ => true,
        })
    }

    /// Two maps on different workers, or none when there is one worker.
    pub fn worker_of(&self, map: &str) -> Option<usize> {
        self.0.worker_of(map)
    }

    pub fn game(&self) -> &Game {
        &self.0.game
    }

    #[cfg(test)]
    pub(crate) fn command(&self, worker: usize, command: Command) {
        self.0.send(worker, command);
    }

    /// A character was made; letters can reach it from now on.
    pub fn created(&self, person: Person) {
        self.0.exits.hub(Message::Created(person));
    }

    /// A character is gone for good, and with it its place in party and guild.
    pub fn deleted(&self, character: u32) {
        self.0.exits.hub(Message::Deleted(character));
    }

    /// `character.map` must be a known map.
    pub fn enter(&self, saved: Saved, link: ClientLink) -> anyhow::Result<()> {
        let map = saved.character.map.clone();
        let worker = self.worker_of(&map).with_context(|| format!("unknown map {map}"))?;
        link.claim(worker);
        let player = Box::new(Player::new(saved, link));
        self.0.send(worker, Command::Enter { player, map });
        Ok(())
    }

    pub fn request(&self, account_id: u32, link: &ClientLink, request: MapRequest) {
        let command = Command::Request { account_id, connection: link.connection, request };
        self.0.send(link.route(), command);
    }

    pub fn disconnect(&self, account_id: u32, link: &ClientLink) {
        link.close();
        self.0.send(link.route(), Command::Disconnect { account_id, connection: link.connection });
    }
}

struct Worker {
    index: usize,
    shared: Arc<Shared>,
    inbox: Receiver<Command>,
    maps: HashMap<String, Map>,
    /// The map each of our players is on.
    locations: IdMap<String>,
    paths: PathFinder,
    /// Some map has something to do on the next tick.
    active: bool,
    /// The minute whose clock events ran last.
    minute: Option<u32>,
    /// Plugin, interval and next time of every plugin timer.
    timers: Vec<(usize, Duration, Instant)>,
    plugins: Arc<Instances>,
    /// The instances whose maps are here, and when their time is checked next.
    dungeons: Vec<Arc<Dungeon>>,
    next_look: Instant,
}

impl Worker {
    fn use_plugins(&mut self, set: Arc<PluginSet>) {
        let now = Instant::now();
        if self.index == FIRST {
            let timer = |(i, p): (usize, &rusthena_plugins::Plugin)| {
                let every = Duration::from_millis(p.manifest.timer_ms.filter(|_| p.has(Hook::Timer))?);
                Some((i, every, now + every))
            };
            self.timers = set.plugins.iter().enumerate().filter_map(timer).collect();
        }
        let instances = Arc::new(Instances::new(set, &self.shared.game));
        self.maps.values_mut().for_each(|map| map.plugins = instances.clone());
        self.plugins = instances;
    }

    fn run_plugin_timers(&mut self) {
        let (time, now) = (Instant::now(), self.now());
        for index in 0..self.timers.len() {
            let (plugin, every, next) = &mut self.timers[index];
            if time < *next {
                continue;
            }
            *next = time + *every;
            if let Some(map) = self.maps.get_mut(NOWHERE) {
                map.plugin_timer(*plugin, now);
                let effects = std::mem::take(&mut map.effects);
                self.apply(effects);
            }
        }
    }

    /// Compiling takes a while, so the maps carry on meanwhile.
    fn reload_plugins(&self, answer: Outbox) {
        let shared = self.shared.clone();
        std::thread::spawn(move || {
            let loader = shared.loader.lock().unwrap_or_else(PoisonError::into_inner);
            let text = match plugins::reload(&loader, &shared.game) {
                Ok(set) => {
                    let (set, count) = (Arc::new(set), shared.workers.len());
                    (0..count).for_each(|worker| shared.send(worker, Command::Plugins(set.clone())));
                    let names: Vec<_> = set.plugins.iter().map(|p| p.manifest.name.as_str()).collect();
                    format!("Reloaded: {}. Their tables and scripts change with a restart.", names.join(", "))
                }
                Err(e) => format!("Nothing changed: {e:#}"),
            };
            answer.send(&server::chat_own(text.as_bytes()));
        });
    }

    fn now(&self) -> u64 {
        self.shared.started.elapsed().as_millis() as u64
    }

    fn run(mut self) {
        let mut next_tick = Instant::now() + TICK;
        let mut next_save = Instant::now() + SAVE_EVERY;
        if self.index == FIRST {
            let castles = ["OnAgitInit", "OnAgitInit2", "OnAgitInit3"];
            for label in ["OnInit", "OnInterIfInit", "OnInterIfInitOnce"].into_iter().chain(castles) {
                self.event_all(label);
            }
        }
        loop {
            // With nothing going on, sleep until a message.
            let wait = match self.active {
                true => next_tick.saturating_duration_since(Instant::now()),
                false if self.index == FIRST || !self.dungeons.is_empty() => CLOCK,
                false => SAVE_EVERY,
            };
            let timer = self.timers.iter().map(|(_, _, next)| next.saturating_duration_since(Instant::now())).min();
            let wait = timer.map_or(wait, |timer| wait.min(timer));
            let mut next = match self.inbox.recv_timeout(wait) {
                Ok(command) => Some(command),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            };
            let mut handled = 0;
            while let Some(command) = next {
                if matches!(command, Command::Stop) {
                    self.remove_everyone();
                    return;
                }
                self.guarded(command);
                self.active = true;
                handled += 1;
                next = if handled < REQUESTS_PER_TICK { self.inbox.try_recv().ok() } else { None };
            }

            if !self.timers.is_empty() && catch_unwind(AssertUnwindSafe(|| self.run_plugin_timers())).is_err() {
                error!("a plugin's timer crashed the server's side");
            }
            let started = Instant::now();
            if started >= next_tick {
                if self.index == FIRST {
                    self.check_clock();
                }
                self.tick();
                next_tick = started + TICK;
                let took = started.elapsed();
                if took > SLOW_TICK {
                    warn!("map worker {} needed {took:?} for one tick", self.index);
                }
            }
            if !self.dungeons.is_empty() && started >= self.next_look {
                self.next_look = started + CLOCK;
                self.look_at_instances();
            }
            if started >= next_save {
                next_save = started + SAVE_EVERY;
                self.save_everyone();
            }
        }
    }

    /// A bug triggered by one player must not take down everyone else's map.
    fn guarded(&mut self, command: Command) {
        let account = match &command {
            Command::Request { account_id, .. } | Command::Disconnect { account_id, .. } => Some(*account_id),
            _ => None,
        };
        if catch_unwind(AssertUnwindSafe(|| self.handle(command))).is_ok() {
            return;
        }
        error!("a request from account {account:?} crashed; dropping the player");
        if let Some(id) = account {
            self.leave(id, LeaveReason::Disconnected);
        }
    }

    fn handle(&mut self, command: Command) {
        match command {
            Command::Enter { player, map } => self.enter(*player, &map),
            Command::Request { account_id, connection, request } => {
                if !self.owns(account_id, connection) {
                    return; // The player has moved on; stale requests are dropped.
                }
                let now = self.now();
                let map = self.locations.get(&account_id).and_then(|map| self.maps.get_mut(map));
                if let Some(map) = map {
                    map.request(account_id, request, now, &mut self.paths);
                    let effects = std::mem::take(&mut map.effects);
                    self.apply(effects);
                }
            }
            Command::Disconnect { account_id, connection } => {
                if self.owns(account_id, connection) {
                    self.leave(account_id, LeaveReason::Disconnected);
                }
            }
            Command::Order { map, order } => {
                let now = self.now();
                if let Some(map) = self.maps.get_mut(&map) {
                    map.order(order, now);
                }
            }
            Command::Everyone(packet) => {
                self.maps.values().flat_map(Map::players).for_each(|p| p.link.outbox.send(&packet));
            }
            Command::Group { kind, group, from, packet } => {
                let maps = self.maps.values().filter(|m| m.name != from);
                maps.flat_map(|m| m.members(kind, group)).for_each(|p| p.link.outbox.send(&packet));
            }
            Command::Hub { map, except, packet } => {
                let now = self.now();
                let game = self.shared.game.clone();
                let name = |number| game.map_name(number);
                if map != 0 {
                    if let Some(map) = name(map).and_then(|name| self.maps.get_mut(&name)) {
                        map.hub_answer(&packet, true, now);
                    }
                } else {
                    let except = name(except);
                    for map in self.maps.values_mut().filter(|m| Some(&m.name) != except.as_ref()) {
                        map.hub_answer(&packet, false, now);
                    }
                }
                self.apply_all();
            }
            Command::Everywhere { rule, numbers, text } => {
                let now = self.now();
                self.maps.values_mut().for_each(|map| map.run_everywhere(&rule, numbers, &text, now));
                self.apply_all();
            }
            Command::EndInstance(id, why) => self.end_instance(id, why),
            Command::Plugins(set) => self.use_plugins(set),
            Command::Stop => {}
        }
    }

    /// Does what the maps want done outside of them.
    fn apply_all(&mut self) {
        let effects = self.maps.values_mut().flat_map(|m| std::mem::take(&mut m.effects)).collect();
        self.apply(effects);
    }

    fn owns(&self, account_id: u32, connection: u64) -> bool {
        self.locations
            .get(&account_id)
            .and_then(|map| self.maps.get(map)?.player(account_id))
            .is_some_and(|p| p.link.connection == connection)
    }

    fn enter(&mut self, player: Player, map: &str) {
        let account_id = player.id();
        player.link.claim(self.index);
        let closed = player.link.is_closed();
        let now = self.now();
        if !self.maps.contains_key(map) {
            // A script may have just asked for it.
            self.apply_all();
        }
        let Some(target) = self.maps.get_mut(map) else {
            return self.send_home(player, map);
        };
        let person = Person::of(&player.saved.character);
        target.enter(player, now);
        if let Some(number) = target.number() {
            self.shared.exits.hub(Message::Arrived { person, map: number });
        }
        self.locations.insert(account_id, map.to_owned());
        if closed {
            self.leave(account_id, LeaveReason::Disconnected);
        }
    }

    /// The map is gone, like that of an instance which ended meanwhile.
    fn send_home(&mut self, mut player: Player, from: &str) {
        let saved = &mut player.saved;
        let home = saved.home_map.clone();
        (saved.character.map, saved.pos) = (home.clone(), saved.home);
        match self.shared.game.maps.get(&home).map(|m| m.worker) {
            Some(worker) if home != from => {
                self.shared.send(worker, Command::Enter { player: Box::new(player), map: home });
            }
            _ => {
                error!("map {from} is not on worker {}", self.index);
                self.depart(player, LeaveReason::Disconnected);
            }
        }
    }

    // Instances

    /// Makes the maps of an instance that a script here asked for.
    fn open_instance(&mut self, id: u32) {
        let game = self.shared.game.clone();
        let Some(dungeon) = game.dungeons.find(id) else { return };
        for place in &dungeon.places {
            let Some((cells, setup)) = dungeon.setup(place, &game.dungeons.templates) else { continue };
            let mut map = Map::new(place.name.clone(), cells, game.clone(), setup);
            map.exits = Some(self.shared.exits.clone());
            map.plugins = self.plugins.clone();
            self.maps.insert(place.name.clone(), map);
        }
        info!("instance {id} of kind {} opens", dungeon.kind);
        self.dungeons.push(dungeon.clone());
        self.run_in_instance(&dungeon, "OnInstanceInit");
    }

    /// Runs a label of all NPCs in an instance at once.
    fn run_in_instance(&mut self, dungeon: &Dungeon, label: &str) {
        let now = self.now();
        for place in &dungeon.places {
            let Some(map) = self.maps.get_mut(&place.name) else { continue };
            if catch_unwind(AssertUnwindSafe(|| map.run_label(label, now))).is_err() {
                error!("{label} on map {} crashed", place.name);
            }
            let effects = std::mem::take(&mut map.effects);
            self.apply(effects);
        }
    }

    /// Ends instances whose time is up, or that nobody comes to.
    fn look_at_instances(&mut self) {
        /// The numbers of `HOST_INSTANCE_*`.
        const EMPTY: i64 = 1;
        const ENTERED: i64 = 2;
        let now = chrono::Utc::now().timestamp();
        for dungeon in self.dungeons.clone() {
            let (changed, end) = dungeon.look(now);
            if let Some(why) = end {
                self.end_instance(dungeon.id, why);
            } else if changed {
                self.shared.game.dungeons.note(dungeon.id);
                let what = if dungeon.deserted() == 0 { ENTERED } else { EMPTY };
                self.everywhere("host_instance_news", [dungeon.id.into(), what, 0, 0]);
            }
        }
    }

    fn everywhere(&self, rule: &str, numbers: [i64; 4]) {
        for worker in 0..self.shared.workers.len() {
            let command = Command::Everywhere { rule: rule.to_owned(), numbers, text: String::new() };
            self.shared.send(worker, command);
        }
    }

    /// Takes the maps of an instance away; everyone inside goes home.
    fn end_instance(&mut self, id: u32, why: End) {
        let Some(at) = self.dungeons.iter().position(|d| d.id == id) else { return };
        let dungeon = self.dungeons.swap_remove(at);
        if dungeon.end() {
            self.shared.game.dungeons.note(id);
        }
        self.run_in_instance(&dungeon, "OnInstanceDestroy");
        for place in &dungeon.places {
            let inside: Vec<u32> =
                self.maps.get(&place.name).into_iter().flat_map(Map::players).map(Player::id).collect();
            for player in inside {
                if let Some(player) = self.remove(player, Vanish::OutOfSight) {
                    self.send_home(player, &place.name);
                }
            }
        }
        for place in &dungeon.places {
            self.maps.remove(&place.name);
        }
        self.shared.game.dungeons.remove(id);
        info!("instance {id} ends: {why:?}");
        self.everywhere("host_instance_gone", [why as i64, dungeon.mode, dungeon.owner.into(), 0]);
    }

    fn tick(&mut self) {
        let now = self.now();
        let mut effects = Vec::new();
        for map in self.maps.values_mut().filter(|m| m.is_active()) {
            if catch_unwind(AssertUnwindSafe(|| map.tick(now, &mut self.paths))).is_err() {
                error!("map {} crashed during its tick", map.name);
            }
            effects.append(&mut map.effects);
        }
        self.apply(effects);
        self.active = self.maps.values().any(Map::is_active);
    }

    fn apply(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::Leave { account_id, reason } => self.leave(account_id, reason),
                Effect::Warp { account_id, map, pos } => self.warp(account_id, map, pos),
                Effect::Order { map, order } => match self.shared.worker_of(&map) {
                    Some(worker) => self.shared.send(worker, Command::Order { map, order }),
                    None => warn!("order for unknown map {map}"),
                },
                Effect::Everyone(packet) => {
                    for worker in 0..self.shared.workers.len() {
                        self.shared.send(worker, Command::Everyone(packet.clone()));
                    }
                }
                Effect::Group { kind, group, from, packet } => {
                    for worker in 0..self.shared.workers.len() {
                        let (from, packet) = (from.clone(), packet.clone());
                        self.shared.send(worker, Command::Group { kind, group, from, packet });
                    }
                }
                Effect::Everywhere { rule, numbers, text } => {
                    for worker in 0..self.shared.workers.len() {
                        let (rule, text) = (rule.clone(), text.clone());
                        self.shared.send(worker, Command::Everywhere { rule, numbers, text });
                    }
                }
                Effect::EventAll(label) => self.event_all(&label),
                Effect::OpenInstance(id) => self.open_instance(id),
                Effect::EndInstance(id, why) => {
                    if let Some(dungeon) = self.shared.game.dungeons.find(id) {
                        self.shared.send(dungeon.worker, Command::EndInstance(id, why));
                    }
                }
                Effect::ReloadPlugins(answer) => self.reload_plugins(answer),
            }
        }
    }

    /// Runs a label on every NPC that has it, on the workers of their maps.
    fn event_all(&self, label: &str) {
        for (npc, label) in self.shared.game.npcs.listeners(label) {
            if let Some(worker) = self.shared.worker_of(&npc.map) {
                let order = Order::Event { npc: npc.id, label: *label };
                self.shared.send(worker, Command::Order { map: npc.map.clone(), order });
            }
        }
    }

    /// Labels such as `OnMinute30`, `OnClock1200`, `OnHour06`, `OnSun1200` and
    /// `OnDay1224`.
    fn check_clock(&mut self) {
        let time = Local::now();
        let (hour, minute) = (time.hour(), time.minute());
        let current = hour * 60 + minute;
        // The first look only notes the time: no minute has begun yet.
        if self.minute.replace(current).is_none_or(|last| last == current) {
            return;
        }
        self.event_all(&format!("OnMinute{minute:02}"));
        self.event_all(&format!("OnClock{hour:02}{minute:02}"));
        self.event_all(&format!("On{}{hour:02}{minute:02}", time.weekday()));
        if minute == 0 {
            self.event_all(&format!("OnHour{hour:02}"));
        }
        if current == 0 {
            self.event_all(&format!("OnDay{:02}{:02}", time.month(), time.day()));
        }
    }

    fn warp(&mut self, account_id: u32, map: String, pos: rusthena_protocol::Pos) {
        let Some(worker) = self.shared.game.map_info(&map, |m| m.worker) else {
            warn!("warp to unknown map {map}");
            return;
        };
        let clock = self.now();
        if let Some(here) = self.locations.get(&account_id).and_then(|here| self.maps.get_mut(here)) {
            here.clock = clock;
            // What plugins do here takes effect on the next tick.
            if here.is_stopped(Hook::BeforeMapChange, &[account_id, pos.x.into(), pos.y.into()], &map) {
                return;
            }
        }
        let Some(mut player) = self.remove(account_id, Vanish::OutOfSight) else {
            return;
        };
        player.saved.pos = pos;
        if worker == self.index {
            self.enter(player, &map);
        } else {
            self.shared.send(worker, Command::Enter { player: Box::new(player), map });
        }
    }

    fn remove(&mut self, account_id: u32, how: Vanish) -> Option<Player> {
        let map = self.locations.remove(&account_id)?;
        self.maps.get_mut(&map)?.leave(account_id, how)
    }

    fn leave(&mut self, account_id: u32, reason: LeaveReason) {
        let now = self.now();
        if let Some(map) = self.locations.get(&account_id).and_then(|map| self.maps.get_mut(map)) {
            // The script may crash, the player is saved in any case.
            if catch_unwind(AssertUnwindSafe(|| map.farewell(account_id, now))).is_err() {
                error!("a logout script crashed");
            }
        }
        if let Some(player) = self.remove(account_id, Vanish::LoggedOut) {
            self.depart(player, reason);
        }
    }

    fn depart(&self, player: Player, reason: LeaveReason) {
        let Player { saved, link, .. } = player;
        self.shared.exits.hub(Message::Left(Person::of(&saved.character)));
        let left = Departure { saved, link, reason };
        let _ = self.shared.events.send(WorldEvent::Left(Box::new(left)));
    }

    fn save_everyone(&mut self) {
        for map in self.maps.values_mut() {
            if catch_unwind(AssertUnwindSafe(|| map.save_ruled())).is_err() {
                error!("map {} crashed while saving", map.name);
            }
        }
        // The rules know everyone else and have saved them.
        let others = self.maps.values().flat_map(|m| m.players().filter(|p| !m.is_ruled(p.id())));
        for player in others {
            let changes = Changes { players: vec![player.saved.clone()], records: vec![] };
            let _ = self.shared.events.send(WorldEvent::Save(changes));
        }
        if self.index == FIRST
            && let Some(vars) = self.shared.game.changed_vars()
        {
            let _ = self.shared.events.send(WorldEvent::ServerVars(vars));
        }
    }

    fn remove_everyone(&mut self) {
        let ids: Vec<u32> = self.locations.keys().copied().collect();
        if !ids.is_empty() {
            info!("map worker {} saves {} players", self.index, ids.len());
        }
        self.maps.values_mut().for_each(|m| m.engine.stopping = true);
        for id in ids {
            self.leave(id, LeaveReason::Disconnected);
        }
        // Players handed to us by other workers while stopping must be saved too.
        self.shared.all_stopping.wait();
        while let Ok(command) = self.inbox.try_recv() {
            if let Command::Enter { player, .. } = command {
                self.depart(*player, LeaveReason::Disconnected);
            }
        }
    }
}
