//! Worker threads. Each owns some of the maps and runs them alone.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Barrier, Mutex, PoisonError, RwLock, TryLockError};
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
use tracing::{debug, error, info, warn};

use crate::cells::Cells;
use crate::clif::{ClientLink, Outbox};
use crate::dungeon::{Dungeon, End, Template, mode};
use crate::errand::Errand;
use crate::game::{Game, MapInfo, Rates};
use crate::ids::IdMap;
use crate::map::{Effect, Map, Order};
use crate::metrics::{Events, SLOW_TICK, Times, caught};
use crate::npc::{FIRST_ID, NOWHERE, Npcs, Setup};
use crate::path::PathFinder;
use crate::pc::{Player, Saved};
use crate::plugins::{self, Instances, Loader};
use crate::reload::{self, Origin, Renewal, What};
use crate::rules::command::{Gather, Goal, Online, Visit};
use crate::rules::{
    AUTOTRADE, Battlegrounds, Castles, Group, Hub, Message, Outside, Person, Rules, Sales, Stocks, To, Vendors,
};
use crate::waiting::{Address, Reply, Rows};

pub(crate) const STACK: usize = 64 << 20;
const TICK: Duration = Duration::from_millis(10);
const SAVE_EVERY: Duration = Duration::from_secs(60);
/// Requests handled before movement gets its turn again.
const REQUESTS_PER_TICK: usize = 4096;
/// How often the first worker looks at the clock when nothing else happens.
const CLOCK: Duration = Duration::from_secs(1);
/// The worker that also looks after the clock and NPCs without a place.
pub(crate) const FIRST: usize = 0;

pub(crate) enum Command {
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
    /// Moves a player, wherever they are.
    Warp {
        account_id: u32,
        map: String,
        pos: rusthena_protocol::Pos,
    },
    /// An `@command` about somebody on another map.
    Visit(Box<Visit>),
    /// What a script waits for.
    Answer(Address, Reply),
    /// A script command about something or somebody here.
    Errand(Box<Errand>),
    /// An `@command` about everyone.
    Gather(Arc<Gather>),
    /// Replaces all plugins.
    Plugins(Arc<PluginSet>),
    /// Changes over to files that were read again.
    Renew(Arc<Renewal>),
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
    /// Somebody changes an account or character by its name.
    Account(AccountOrder),
    /// A script asks the database. [`WorldHandle::answer`] takes the rows.
    Query(Address, String),
    /// A game master ends the server.
    Shutdown,
    /// Nothing follows this: every worker has ended.
    Stopped,
}

/// What a game master wants to do to an account or a character.
#[derive(Debug, Clone)]
pub struct AccountOrder {
    /// Like `ban` or `changesex`.
    pub what: String,
    /// The account that asks, or 0 for the server itself.
    pub by: u32,
    pub group: u32,
    pub number: i64,
    pub name: Vec<u8>,
    pub text: Vec<u8>,
}

/// What maps use to reach the outside at once, in the order of their doing.
pub(crate) struct Exits {
    pub events: Events,
    pub hub: Option<Sender<Message>>,
    pub castles: Castles,
    pub stocks: Stocks,
    pub battlegrounds: Battlegrounds,
    pub vendors: Vendors,
    pub sales: Sales,
}

impl Exits {
    pub fn save(&self, changes: Changes) {
        self.events.send(WorldEvent::Save(changes));
    }

    pub fn save_record(&self, record: Record) {
        self.save(Changes { records: vec![record], ..Changes::default() });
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
    /// The one all maps have, or are just changing to.
    game: RwLock<Arc<Game>>,
    events: Events,
    /// Those of each worker.
    ticks: Vec<Times>,
    started: Instant,
    /// Passed once every worker has sent its last handover.
    all_stopping: Barrier,
    /// Held while plugins are reloaded, so all workers end with the same ones.
    loader: Mutex<Loader>,
    /// How to read the files again. Held while that is done.
    origin: Mutex<Origin>,
    /// Whether the server ends. Held while something is sent to all workers
    /// that all have to get, or none.
    ending: Mutex<bool>,
    saver_behind: AtomicBool,
    /// Whether a change of rates waits for the tables to be read again.
    tables_wanted: AtomicBool,
}

impl Shared {
    /// Does what a command wants with files. Returns what to answer.
    fn change_tables(self: &Arc<Self>) {
        let game = self.game();
        let Some(renewal) = Renewal::of_changes(&game, self.workers.len()).map(Arc::new) else { return };
        {
            let ending = self.ending.lock().unwrap_or_else(PoisonError::into_inner);
            if *ending {
                return;
            }
            (0..self.workers.len()).for_each(|worker| Shared::send(self, worker, Command::Renew(renewal.clone())));
        }
        renewal.done.wait();
    }

    fn reload(self: &Arc<Self>, origin: &Origin, command: &str, about: &str) -> anyhow::Result<String> {
        let start = Instant::now();
        let game = self.game();
        let message = |number: i64| game.rules.as_ref().map(|r| r.message(number).to_owned()).unwrap_or_default();
        if let Some((what, done)) = What::of(command) {
            let renewal = Arc::new(reload::read(origin, &game, what, self.workers.len())?);
            let read = start.elapsed();
            {
                let ending = self.ending.lock().unwrap_or_else(PoisonError::into_inner);
                anyhow::ensure!(!*ending, "the server ends");
                (0..self.workers.len()).for_each(|worker| Shared::send(self, worker, Command::Renew(renewal.clone())));
            }
            renewal.done.wait();
            info!("@{command}: read in {read:?}, taken over in {:?}", start.elapsed() - read);
            let problem = renewal.hub_problem().map(|problem| format!("\n{problem}"));
            return Ok(message(done) + &problem.unwrap_or_default());
        }
        const LOADED: i64 = 262;
        const UNLOADED: i64 = 1386;
        const NOT_FOUND: i64 = 1387;
        let load = || -> anyhow::Result<()> {
            for (map, setup) in reload::read_file(origin, &game, about)? {
                self.order(&map, Order::Add(Box::new(setup), true));
            }
            Ok(())
        };
        let unload = || {
            let gone =
                reload::forget_npcs(&game, |npc| npc.file.as_deref().is_some_and(|f| f.eq_ignore_ascii_case(about)));
            gone.iter().for_each(|npc| self.order(&npc.map, Order::RemoveNpc(npc.id)));
            let file: Arc<str> = about.into();
            game.maps.keys().for_each(|map| self.order(map, Order::RemoveSpawns(file.clone())));
            !gone.is_empty()
        };
        match command {
            "unloadnpcfile" => Ok(message(if unload() { UNLOADED } else { NOT_FOUND })),
            // What is there already must not be there twice.
            "loadnpc" | "reloadnpcfile" => {
                // A file with a mistake must not cost the NPCs that work.
                reload::check_file(origin, &game, about)?;
                unload();
                load().map(|()| message(LOADED))
            }
            "reloadlogconf" => Ok("This server has no log settings. What it logs is set by RUST_LOG.".to_owned()),
            _ => anyhow::bail!("nobody knows @{command}"),
        }
    }

    /// An order for a map that is gone. The NPCs it brought would stay for ever.
    fn lost(&self, order: &Order) {
        if let Order::Add(setup, _) = order {
            setup.npcs.iter().for_each(|npc| self.game().npcs.remove(npc.id));
        }
    }

    fn order(self: &Arc<Self>, map: &str, order: Order) {
        if let Some(worker) = self.worker_of(map) {
            Shared::send(self, worker, Command::Order { map: map.to_owned(), order });
        }
    }
}

impl Outside for Arc<Shared> {
    fn answer(&self, to: To, packet: Bytes) {
        match to {
            To::Map(number) => {
                let worker = self.game().map_name(number).and_then(|name| self.worker_of(&name));
                match worker {
                    Some(worker) => Shared::send(self, worker, Command::Hub { map: number, except: 0, packet }),
                    None => self.exits.hub(Message::Missed(packet)),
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
    fn game(&self) -> Arc<Game> {
        self.game.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn worker_of(&self, map: &str) -> Option<usize> {
        if map == NOWHERE { Some(FIRST) } else { self.game().map_info(map, |m| m.worker) }
    }

    fn send(&self, worker: usize, command: Command) {
        if self.workers[worker].send(command).is_err() {
            // Everyone is saved by then, and connections still end. Whoever
            // stops the workers holds the lock.
            let ending = self.ending.try_lock().map_or(true, |ending| *ending);
            if !ending {
                error!("map worker {worker} is gone");
            }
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
        (loader, origin): (Loader, Origin),
        events: UnboundedSender<WorldEvent>,
    ) -> anyhow::Result<Self> {
        let events = Events::new(events);
        let Stored { vars, records, people } = stored;
        let workers = workers.max(1);
        // Sorted, so map placement is the same on every start.
        let cells: BTreeMap<_, _> = cells.into_iter().collect();
        let (npcs, mut setups) = Npcs::build(&data, FIRST_ID, |map| cells.contains_key(map));
        info!("{} NPCs, shops and portals", npcs.len());
        let infos = cells.keys().enumerate().map(|(i, name)| (name.clone(), MapInfo::new(i % workers))).collect();
        let mut game = Game::new(data, rates, npcs, infos, vars);
        game.rules = rules.map(Arc::new);
        game.note_spawns(&setups);
        game.flags.begin(setups.iter().map(|(map, setup)| (map.clone(), setup.flags.clone())));
        let cells: BTreeMap<_, _> = cells.into_iter().map(|(name, cells)| (name, Arc::new(cells))).collect();
        let template = |(name, cells): (&String, &Arc<Cells>)| {
            let Setup { npcs, flags, .. } = setups.get(name).cloned().unwrap_or_default();
            (name.clone(), Template { cells: cells.clone(), npcs, flags })
        };
        game.dungeons.change_templates(|all| *all = cells.iter().map(template).collect());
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
        let sales = Sales::of(&records);
        let hub = game.rules.is_some().then_some(to_hub);
        let exits = Arc::new(Exits {
            events: events.clone(),
            hub,
            castles,
            stocks,
            battlegrounds: Default::default(),
            vendors: Default::default(),
            sales,
        });
        for map in owned.iter_mut().flat_map(HashMap::values_mut) {
            map.exits = Some(exits.clone());
        }

        let (senders, receivers): (Vec<_>, Vec<_>) = (0..workers).map(|_| channel()).unzip();
        let shared = Arc::new(Shared {
            exits,
            workers: senders,
            game: RwLock::new(game.clone()),
            events,
            ticks: (0..workers).map(|_| Times::default()).collect(),
            started: Instant::now(),
            all_stopping: Barrier::new(workers),
            loader: Mutex::new(loader),
            origin: Mutex::new(origin),
            ending: Mutex::new(false),
            saver_behind: AtomicBool::new(false),
            tables_wanted: AtomicBool::new(false),
        });
        let hub = match &game.rules {
            Some(rules) => {
                let (rules, outside) = (rules.clone(), Box::new(shared.clone()));
                let run = move || Hub::new(&rules, records, people, outside).run(hub_inbox);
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
                    game: game.clone(),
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
        {
            let mut ending = self.shared.ending.lock().unwrap_or_else(PoisonError::into_inner);
            *ending = true;
            for worker in 0..self.shared.workers.len() {
                self.shared.send(worker, Command::Stop);
            }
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
        if let Some(vars) = self.shared.game().changed_vars() {
            self.shared.events.send(WorldEvent::ServerVars(vars));
        }
        self.shared.events.send(WorldEvent::Stopped);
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
    pub(crate) fn events(&self) -> &Events {
        &self.0.events
    }

    pub(crate) fn ticks(&self) -> &[Times] {
        &self.0.ticks
    }

    pub(crate) fn uptime(&self) -> Duration {
        self.0.started.elapsed()
    }

    /// While saving waits for the database, the regular saves pause.
    pub fn set_saver_behind(&self, behind: bool) {
        self.0.saver_behind.store(behind, Ordering::Relaxed);
    }

    /// Whether the server always has this map, unlike those of instances.
    pub fn has_map(&self, name: &str) -> bool {
        self.0.game().maps.contains_key(name)
    }

    /// Whether a player who logged out in an instance still belongs there. Its
    /// number may also be that of another one, from before a restart.
    pub fn may_return(&self, saved: &Saved) -> bool {
        let character = &saved.character;
        self.0.game().dungeons.of_map(&character.map).is_some_and(|dungeon| match dungeon.mode {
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

    /// The files as they are now. A reload replaces it.
    pub fn game(&self) -> Arc<Game> {
        self.0.game()
    }

    #[cfg(test)]
    pub(crate) fn command(&self, worker: usize, command: Command) {
        self.0.send(worker, command);
    }

    /// What the database says to [`WorldEvent::Query`].
    pub fn answer(&self, to: Address, rows: Rows) {
        if let Some(worker) = self.0.worker_of(&to.map) {
            self.0.send(worker, Command::Answer(to, Reply::Database(rows)));
        }
    }

    /// Runs a rule on all maps with players.
    pub fn tell(&self, rule: &str, numbers: [i64; 4], text: &str) {
        for worker in 0..self.0.workers.len() {
            self.0.send(worker, Command::Everywhere { rule: rule.to_owned(), numbers, text: text.to_owned() });
        }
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
        // Invitations that came while they were leaving.
        self.0.exits.battlegrounds.forget(saved.character.account_id);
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
    game: Arc<Game>,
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
        let instances = Arc::new(Instances::new(set, &self.game));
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
            let text = match plugins::reload(&loader, &shared.game()) {
                Ok(set) => {
                    let (set, count) = (Arc::new(set), shared.workers.len());
                    (0..count).for_each(|worker| shared.send(worker, Command::Plugins(set.clone())));
                    let names: Vec<_> = set.plugins.iter().map(|p| p.manifest.name.as_str()).collect();
                    format!("Reloaded: {}. For their tables and scripts, use @reloadscript as well.", names.join(", "))
                }
                Err(e) => format!("Nothing changed: {e:#}"),
            };
            answer.send(&server::chat_own(text.as_bytes()));
        });
    }

    /// Reads files again beside the game and tells how that went.
    fn reload(&self, answer: Outbox, command: String, about: String) {
        let shared = self.shared.clone();
        let later = about == "later";
        if later && shared.tables_wanted.swap(true, Ordering::Relaxed) {
            return; // one that is about to start will do
        }
        std::thread::Builder::new()
            .name("reload".into())
            .stack_size(STACK)
            .spawn(move || {
                let say = |text: &str| {
                    // The client cuts longer lines.
                    text.lines().take(8).for_each(|line| {
                        let line: String = line.chars().take(200).collect();
                        answer.send(&server::chat_own(line.as_bytes()));
                    });
                };
                if later {
                    // A script seldom changes only one rate.
                    std::thread::sleep(Duration::from_millis(200));
                    let origin = shared.origin.lock().unwrap_or_else(PoisonError::into_inner);
                    shared.tables_wanted.store(false, Ordering::Relaxed);
                    let result = caught(|| shared.reload(&origin, &command, ""));
                    match result.unwrap_or_else(|| Err(anyhow::anyhow!("reading the files crashed"))) {
                        Ok(_) => info!("monsters follow the new rates"),
                        Err(e) => error!("the new rates are not in force: {e:#}"),
                    }
                    return;
                }
                let origin = match shared.origin.try_lock() {
                    Ok(origin) => origin,
                    // It crashed the last time, which changed nothing.
                    Err(TryLockError::Poisoned(origin)) => origin.into_inner(),
                    Err(TryLockError::WouldBlock) => {
                        return say("Files are being read already. Try again in a moment.");
                    }
                };
                let result = caught(|| shared.reload(&origin, &command, &about));
                match result.unwrap_or_else(|| Err(anyhow::anyhow!("reading the files crashed, see the log"))) {
                    Ok(text) => say(&text),
                    Err(e) => {
                        warn!("@{command} {about}: {e:#}");
                        say(&format!("Nothing changed: {e:#}"));
                    }
                }
            })
            .map(drop)
            .unwrap_or_else(|e| error!("a reload does not start: {e}"));
    }

    /// Changes over to files that were read again, together with all others.
    fn renew(&mut self, renewal: &Renewal) {
        if renewal.scripts {
            for id in self.dungeons.iter().map(|d| d.id).collect::<Vec<_>>() {
                reload::guarded("the end of an instance", "", || self.end_instance(id, End::Asked));
            }
        }
        self.apply_all();
        // All workers wait for each other here, so none may crash on the way.
        if renewal.workers.wait().is_leader() {
            reload::guarded("a reload", "", || {
                renewal.tell_hub(&self.shared.exits, &self.game);
                renewal.change_common();
            });
            if renewal.scripts {
                self.shared.exits.stocks.renew();
                self.shared.exits.battlegrounds.renew();
            }
            *self.shared.game.write().unwrap_or_else(PoisonError::into_inner) = renewal.game.clone();
        }
        renewal.workers.wait();
        self.game = renewal.game.clone();
        if let Some(set) = self.plugins.shared_set() {
            let plugins = reload::guarded("starting plugins", "", || Instances::new(set, &self.game));
            self.plugins = plugins.map_or_else(|| self.plugins.clone(), Arc::new);
        }
        let now = self.now();
        let mut back = Vec::new();
        for (name, map) in &mut self.maps {
            let plugins = self.plugins.clone();
            let mut players = Vec::new();
            if reload::guarded("a reload", name, || map.renew(renewal, plugins, now, &mut players)).is_none() {
                map.recover();
            }
            back.extend(players.into_iter().map(|player| (name.clone(), player)));
        }
        for (map, player) in back {
            let id = player.id();
            // Those who sell without a client have nobody who loads the map.
            let (stays, connection) = (player.link.stays(), player.link.connection);
            self.locations.remove(&id);
            self.enter(player, &map);
            if stays {
                self.guarded(Command::Request { account_id: id, connection, request: MapRequest::Loaded });
            }
        }
        self.apply_all();
        if renewal.scripts && self.index == FIRST {
            for label in ["OnAgitInit", "OnAgitInit2", "OnAgitInit3", "OnInit", "OnInterIfInit"] {
                self.event_all(label);
            }
        }
        self.active = true;
        renewal.done.wait();
    }

    fn now(&self) -> u64 {
        self.shared.started.elapsed().as_millis() as u64
    }

    fn run(mut self) {
        if self.index == FIRST {
            let castles = ["OnAgitInit", "OnAgitInit2", "OnAgitInit3"];
            for label in ["OnInit", "OnInterIfInit", "OnInterIfInitOnce"].into_iter().chain(castles) {
                self.event_all(label);
            }
        }
        // Whatever happens, the maps of this worker go on.
        while caught(|| self.work()).is_none() {
            error!("map worker {} crashed and goes on", self.index);
            self.recover();
            std::thread::sleep(TICK);
        }
        self.remove_everyone();
    }

    /// Puts maps right that crashed in the middle of something.
    fn recover(&mut self) {
        self.maps.values_mut().for_each(Map::recover);
    }

    /// Whether this went without a crash. A bug triggered by one player must
    /// not take down everyone else's map.
    fn attempt(&mut self, what: &str, act: impl FnOnce(&mut Self)) -> bool {
        let done = caught(|| act(self)).is_some();
        if !done {
            error!("{what} crashed");
            self.recover();
        }
        done
    }

    /// Runs until the server ends.
    fn work(&mut self) {
        let mut next_tick = Instant::now() + TICK;
        let mut next_save = Instant::now() + SAVE_EVERY;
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
                    return;
                }
                self.guarded(command);
                self.active = true;
                handled += 1;
                next = if handled < REQUESTS_PER_TICK { self.inbox.try_recv().ok() } else { None };
            }

            if !self.timers.is_empty() {
                self.attempt("the timer of a plugin", Self::run_plugin_timers);
            }
            let started = Instant::now();
            if started >= next_tick {
                if self.index == FIRST {
                    self.attempt("the clock", Self::check_clock);
                }
                self.tick();
                next_tick = started + TICK;
                let took = started.elapsed();
                self.shared.ticks[self.index].note(took);
                if took > SLOW_TICK {
                    warn!("map worker {} needed {took:?} for one tick", self.index);
                }
            }
            if !self.dungeons.is_empty() && started >= self.next_look {
                self.next_look = started + CLOCK;
                self.attempt("looking at instances", Self::look_at_instances);
            }
            if started >= next_save {
                next_save = started + SAVE_EVERY;
                self.save_everyone();
            }
        }
    }

    fn guarded(&mut self, command: Command) {
        let account = match &command {
            Command::Request { account_id, .. } | Command::Disconnect { account_id, .. } => Some(*account_id),
            _ => None,
        };
        if self.attempt("a request", |worker| worker.handle(command)) {
            return;
        }
        if let Some(id) = account {
            error!("dropping account {id}, who asked for it");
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
                } else {
                    self.shared.lost(&order);
                }
            }
            Command::Everyone(packet) => {
                self.maps.values().flat_map(Map::players).for_each(|p| p.link.outbox.send(&packet));
            }
            Command::Group { kind, group, from, packet } => {
                for map in self.maps.values().filter(|m| m.name != from) {
                    let listeners = map.members(kind, group).chain(map.spies(kind, group));
                    listeners.for_each(|p| p.link.outbox.send(&packet));
                }
            }
            Command::Hub { map, except, packet } => {
                let now = self.now();
                let game = self.game.clone();
                let name = |number| game.map_name(number);
                if map != 0 {
                    if let Some(map) = name(map).and_then(|name| self.maps.get_mut(&name)) {
                        map.hub_answer(&packet, true, now);
                    } else {
                        self.shared.exits.hub(Message::Missed(packet));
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
            Command::Warp { account_id, map, pos } => self.warp(account_id, map, pos),
            Command::Visit(visit) => self.visit(*visit),
            Command::Errand(errand) => {
                self.run_errand(errand);
                self.apply_all();
            }
            Command::Answer(to, reply) => {
                self.deliver(to, reply);
                self.apply_all();
            }
            Command::Gather(gather) => self.gather(&gather),
            Command::Plugins(set) => self.use_plugins(set),
            Command::Renew(renewal) => self.renew(&renewal),
            Command::Stop => {}
        }
    }

    /// Runs a script command here if what it is about is here, or passes it on.
    fn run_errand(&mut self, errand: Box<Errand>) {
        if let Goal::Everywhere = errand.goal {
            let now = self.now();
            return self.maps.values_mut().filter(|map| map.name != errand.from).for_each(|map| {
                map.run_errand((*errand).clone(), now);
            });
        }
        let (here, map) = match &errand.goal {
            Goal::Everywhere => return,
            Goal::Map(map) => (Some(map.clone()), Some(map.clone())),
            Goal::Player(id) => (self.locations.get(id).cloned(), self.game.online(*id).map(|o| o.map)),
        };
        let now = self.now();
        if let Some(map) = here.and_then(|map| self.maps.get_mut(&map)) {
            // Its effects follow with those of the others.
            return map.run_errand(*errand, now);
        }
        match map.and_then(|map| self.shared.worker_of(&map)).filter(|worker| *worker != self.index) {
            Some(worker) => self.shared.send(worker, Command::Errand(errand)),
            None => debug!("nobody is there for {errand:?}"),
        }
    }

    /// Brings an answer to the script that waits for it, which goes on at once.
    fn deliver(&mut self, mut to: Address, reply: Reply) {
        let now = self.now();
        let mut reply = Some(reply);
        let at = to.player.and_then(|id| self.locations.get(&id)).cloned();
        for name in at.into_iter().chain([to.map.clone()]) {
            let Some(map) = self.maps.get_mut(&name) else { continue };
            let Some(said) = reply.take() else { return };
            reply = map.answered(to.ticket, said);
            if reply.is_none() {
                return map.run_events(now);
            }
        }
        // The player has gone to another map with the script.
        let map = to.player.and_then(|id| self.game.online(id)).map(|o| o.map);
        if let (Some(worker), Some(reply)) = (map.and_then(|map| self.shared.worker_of(&map)), reply)
            && worker != self.index
            && to.go_on()
        {
            self.shared.send(worker, Command::Answer(to, reply));
        }
    }

    /// Runs a command here if the one it is about is here, or passes it on.
    fn visit(&mut self, mut visit: Visit) {
        let here = match &visit.goal {
            Goal::Everywhere => None,
            Goal::Map(map) => Some(map.clone()),
            Goal::Player(id) => self.locations.get(id).cloned(),
        };
        let now = self.now();
        if let Some(map) = here.and_then(|map| self.maps.get_mut(&map)) {
            map.visited(&visit, now);
            return self.apply_all();
        }
        let map = match &visit.goal {
            Goal::Everywhere => None,
            Goal::Map(map) => Some(map.clone()),
            Goal::Player(id) => self.game.online(*id).map(|o| o.map),
        };
        match map.and_then(|map| self.shared.worker_of(&map)) {
            Some(worker) if visit.go_on() => self.shared.send(worker, Command::Visit(Box::new(visit))),
            _ => visit.master.outbox.send(&server::chat_own(b"Character not found.")),
        }
    }

    fn gather(&mut self, gather: &Gather) {
        let now = self.now();
        let mut replies = Vec::new();
        for map in self.maps.values_mut().filter(|m| m.players().next().is_some()) {
            match caught(|| map.gathered(gather, now)) {
                Some(lines) => replies.push(lines),
                None => {
                    error!("a command crashed on map {}", map.name);
                    map.recover();
                }
            }
        }
        if let Some(rules) = &self.game.rules {
            gather.answer(replies, rules);
        }
        self.apply_all();
    }

    /// Items or monsters that scripts changed. Several changes go together.
    fn change_tables(&self) {
        let shared = self.shared.clone();
        let made = std::thread::Builder::new().name("changes".into()).spawn(move || {
            let _alone = shared.origin.lock().unwrap_or_else(PoisonError::into_inner);
            shared.change_tables();
        });
        if let Err(e) = made {
            error!("changes of items do not start: {e}");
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
        let online = Online::of(&player.saved, map);
        let known = (player.saved.clone(), player.link.clone());
        if reload::guarded("entering", map, || target.enter(player, now)).is_none() {
            target.recover();
            // Saved as before, and the account is free again.
            drop(target.leave(account_id, Vanish::OutOfSight));
            return self.depart(known.0, known.1, LeaveReason::Disconnected);
        }
        if let Some(number) = target.number() {
            self.shared.exits.hub(Message::Arrived { person, map: number });
        }
        self.locations.insert(account_id, map.to_owned());
        self.game.note_online(account_id, Some(online));
        if closed {
            self.leave(account_id, LeaveReason::Disconnected);
        }
    }

    /// The map is gone, like that of an instance which ended meanwhile.
    fn send_home(&mut self, mut player: Player, from: &str) {
        let saved = &mut player.saved;
        let home = saved.home_map.clone();
        (saved.character.map, saved.pos) = (home.clone(), saved.home);
        match self.game.maps.get(&home).map(|m| m.worker) {
            Some(worker) if home != from => {
                self.shared.send(worker, Command::Enter { player: Box::new(player), map: home });
            }
            _ => {
                error!("map {from} is not on worker {}", self.index);
                self.depart(player.saved, player.link, LeaveReason::Disconnected);
            }
        }
    }

    // Instances

    /// Makes the maps of an instance that a script here asked for.
    fn open_instance(&mut self, id: u32) {
        let game = self.game.clone();
        let Some(dungeon) = game.dungeons.find(id) else { return };
        for place in &dungeon.places {
            let Some((cells, setup)) = dungeon.setup(place, &game.dungeons) else { continue };
            let mut map = Map::new(place.name.clone(), cells, game.clone(), setup);
            map.catch_up(self.now());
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
            if caught(|| map.run_label(label, now)).is_none() {
                error!("{label} on map {} crashed", place.name);
                map.recover();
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
                self.game.dungeons.note(dungeon.id);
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
            self.game.dungeons.note(id);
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
            if let Some(map) = self.maps.remove(&place.name) {
                map.forget_walls();
                map.forget_units();
            }
            self.game.flags.forget(&place.name);
        }
        self.game.dungeons.remove(id);
        // Last, as nobody can put an NPC there any more.
        self.game.npcs.forget_instance(id);
        info!("instance {id} ends: {why:?}");
        self.everywhere("host_instance_gone", [why as i64, dungeon.mode, dungeon.owner.into(), 0]);
    }

    fn tick(&mut self) {
        let now = self.now();
        let mut effects = Vec::new();
        let mut begun = Instant::now();
        for map in self.maps.values_mut().filter(|m| m.is_active()) {
            if caught(|| map.tick(now, &mut self.paths)).is_none() {
                error!("map {} crashed during its tick", map.name);
                map.recover();
            }
            effects.append(&mut map.effects);
            let ended = Instant::now();
            map.ticks.note(ended - begun);
            begun = ended;
        }
        self.apply(effects);
        self.active = self.maps.values().any(Map::is_active);
    }

    fn apply(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            self.attempt("what a map wants done", |worker| worker.apply_one(effect));
        }
    }

    fn apply_one(&mut self, effect: Effect) {
        match effect {
            Effect::Leave { account_id, reason } => self.leave(account_id, reason),
            Effect::Warp { account_id, map, pos } => self.warp(account_id, map, pos),
            Effect::Order { map, order } => match self.shared.worker_of(&map) {
                Some(worker) => self.shared.send(worker, Command::Order { map, order }),
                None => {
                    self.shared.lost(&order);
                    warn!("order for unknown map {map}");
                }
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
                if let Some(dungeon) = self.game.dungeons.find(id) {
                    self.shared.send(dungeon.worker, Command::EndInstance(id, why));
                }
            }
            Effect::Visit(visit) => self.visit(visit),
            Effect::Errand(errand) if matches!(errand.goal, Goal::Everywhere) => {
                self.game.keep_errand(&errand);
                for worker in 0..self.shared.workers.len() {
                    self.shared.send(worker, Command::Errand(errand.clone()));
                }
            }
            Effect::Errand(errand) => match &errand.goal {
                // Behind the orders for that map, such as for monsters it is about.
                Goal::Map(map) => match self.shared.worker_of(map) {
                    Some(worker) => self.shared.send(worker, Command::Errand(errand)),
                    None => debug!("nobody is there for {errand:?}"),
                },
                _ => self.run_errand(errand),
            },
            Effect::Ask(to, text) => {
                self.shared.events.send(WorldEvent::Query(to, text));
            }
            Effect::Answer(to, reply) => match self.shared.worker_of(&to.map) {
                Some(worker) => self.shared.send(worker, Command::Answer(to, reply)),
                None => debug!("nobody waits at {to:?}"),
            },
            Effect::ChangeTables => self.change_tables(),
            Effect::Gather(master, line) => {
                let gather = Arc::new(Gather::new(master, line, self.shared.workers.len()));
                for worker in 0..self.shared.workers.len() {
                    self.shared.send(worker, Command::Gather(gather.clone()));
                }
            }
            Effect::ReloadPlugins(answer) => self.reload_plugins(answer),
            Effect::Reload { answer, command, about } => self.reload(answer, command, about),
        }
    }

    /// Runs a label on every NPC that has it, on the workers of their maps.
    fn event_all(&self, label: &str) {
        for (npc, label) in self.game.npcs.listeners(label) {
            if let Some(worker) = self.shared.worker_of(&npc.map) {
                let order = Order::Event { npc: npc.id, label };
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
        let Some(worker) = self.game.map_info(&map, |m| m.worker) else {
            warn!("warp to unknown map {map}");
            return;
        };
        if !self.locations.contains_key(&account_id) {
            // A command of a visitor, or one from here about somebody elsewhere.
            let there = self.game.online(account_id).and_then(|o| self.shared.worker_of(&o.map));
            if let Some(there) = there.filter(|w| *w != self.index) {
                self.shared.send(there, Command::Warp { account_id, map, pos });
            }
            return;
        }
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
            let online = Online::of(&player.saved, &map);
            self.game.move_online(account_id, online, || {
                self.shared.send(worker, Command::Enter { player: Box::new(player), map });
            });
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
            if caught(|| map.farewell(account_id, now)).is_none() {
                error!("a logout script crashed");
                map.recover();
            }
        }
        if let Some(player) = self.remove(account_id, Vanish::LoggedOut) {
            self.depart(player.saved, player.link, reason);
        }
    }

    fn depart(&self, saved: Saved, link: ClientLink, reason: LeaveReason) {
        self.game.note_online(saved.character.account_id, None);
        self.shared.exits.hub(Message::Left(Person::of(&saved.character)));
        let left = Departure { saved, link, reason };
        self.shared.events.send(WorldEvent::Left(Box::new(left)));
    }

    fn save_everyone(&mut self) {
        if self.shared.saver_behind.load(Ordering::Relaxed) {
            return;
        }
        for map in self.maps.values_mut() {
            if caught(|| map.save_ruled()).is_none() {
                error!("map {} crashed while saving", map.name);
                map.recover();
            }
            // Maps without players have no other time for it.
            map.tidy();
        }
        // The rules know everyone else and have saved them.
        let others = self.maps.values().flat_map(|m| m.players().filter(|p| !m.is_ruled(p.id())));
        for player in others {
            let changes = Changes { players: vec![player.saved.clone()], records: vec![] };
            self.shared.events.send(WorldEvent::Save(changes));
        }
        if self.index == FIRST
            && let Some(vars) = self.game.changed_vars()
        {
            self.shared.events.send(WorldEvent::ServerVars(vars));
        }
    }

    fn remove_everyone(&mut self) {
        let ids: Vec<u32> = self.locations.keys().copied().collect();
        if !ids.is_empty() {
            info!("map worker {} saves {} players", self.index, ids.len());
        }
        self.maps.values_mut().for_each(|m| m.engine.stopping = true);
        for id in ids {
            self.attempt("a player leaving", |worker| worker.leave(id, LeaveReason::Disconnected));
        }
        // Players handed to us by other workers while stopping must be saved too.
        self.shared.all_stopping.wait();
        while let Ok(command) = self.inbox.try_recv() {
            if let Command::Enter { player, .. } = command {
                self.depart(player.saved, player.link, LeaveReason::Disconnected);
            }
        }
    }
}
