//! Rusthena: login, character and map servers in one program.

mod accounts;
mod clif;

pub use rusthena_common::{Ports, config, db, password};
pub use rusthena_import as import;
pub use rusthena_migrate as migrate;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow, ensure};
use rusthena_data::{Extra, GameData, Source};
use rusthena_map::{Changes, LeaveReason, Loader, Origin, Rates, Saved, Stored, World, WorldEvent, WorldHandle, cells};
use rusthena_plugins::PluginSet;
use rusthena_protocol::frame::LengthTable;
use rusthena_protocol::server;
use rusthena_script::Vars;
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tokio::task::{JoinError, JoinHandle};
use tracing::{debug, error, info, warn};

use config::Config;
use db::Db;
use rusthena_common::net::{self, Limits, LoginGuard};
use rusthena_common::sessions::Sessions;
use rusthena_common::{Peer, Shared, now};

pub struct Server {
    pub ports: Ports,
    db: Arc<Db>,
    world: World,
    listeners: Vec<JoinHandle<()>>,
    saver: JoinHandle<Result<(), JoinError>>,
    ending: Arc<Notify>,
    last_wait: Ending,
    /// Until everything is saved.
    _claim: db::Claim,
}

fn rates_of(config: &Config) -> Rates {
    let r = config.rates;
    Rates { base_exp: r.base_exp, job_exp: r.job_exp, drop: r.drop, death_penalty: r.death_penalty }
}

#[derive(Clone, Copy)]
enum Service {
    Login,
    Character,
    Map,
}

impl Server {
    pub async fn start(config: Config, db: Db) -> anyhow::Result<Self> {
        let claim = db.claim().await?;
        let (mode, folder) = (config.mode, config.data.clone());
        import::finish(&folder)?;
        let (plugin_folder, grants) = (config.plugin_folder.clone(), config.plugins.clone());
        let (folders, given) = (plugin_folder.clone(), grants.clone());
        let source = move || {
            let found = rusthena_plugins::discover(&folders, &given)?;
            let extras = found.into_iter().map(|p| Extra { folder: p.folder, commands: p.manifest.script_commands });
            anyhow::Ok(Source::new(mode.into(), &folder).with_extras(extras.collect()))
        };
        let loader: Loader = Box::new(move || PluginSet::load(rusthena_plugins::discover(&plugin_folder, &grants)?));
        let rates = rates_of(&config);
        let first = source()?;
        // A reload takes the rates from the config as it is then.
        let file = config.file.clone();
        let origin: Origin = Box::new(move || {
            let now = file.as_deref().map(Config::load).transpose()?;
            Ok((source()?, now.as_ref().map_or(rates, rates_of)))
        });
        let load = move || {
            let source = first;
            // The rules take the longest, so the rest is read meanwhile.
            std::thread::scope(|threads| {
                let rules = threads.spawn(|| rusthena_map::rules::load(&source, &source.names()?, rates));
                let maps = cells::load_caches(&source.map_caches())?;
                let data = GameData::load(&source)?;
                anyhow::Ok((maps, data, rules.join().map_err(|_| anyhow!("reading the rules failed"))??))
            })
        };
        let (maps, data, rules) = tokio::task::spawn_blocking(load).await??;
        ensure!(maps.contains_key(&config.start.map), "start map {} does not exist", config.start.map);
        for item in &config.start.items {
            ensure!(data.items.get(item.id).is_some(), "start item {} does not exist", item.id);
        }
        let workers = match config.workers {
            0 => std::thread::available_parallelism().map_or(1, |n| n.get()),
            n => n,
        };
        info!("{:?}: {} maps, {workers} map workers", config.mode, maps.len());

        let (events_tx, events) = unbounded_channel();
        let vars = db.server_vars().await?;
        let stored = Stored { vars: vars.clone(), records: db.records().await?, people: db.everyone().await? };
        let traders = rusthena_map::autotraders(&stored.records);
        let start = move || World::start(maps, data, Some(rules), rates, stored, workers, (loader, origin), events_tx);
        // Compiles plugins, which takes a moment.
        let world = tokio::task::spawn_blocking(start).await??;
        let ending = Arc::new(Notify::new());
        let desk = accounts::Desk::new(world.handle(), ending.clone());
        let (db, sessions) = (Arc::new(db), Arc::new(Sessions::default()));
        let last_wait = Ending::default();
        let saver = tokio::spawn(save_players(db.clone(), sessions.clone(), events, vars, desk, last_wait.clone()));
        let stop = ending.clone();
        let saver = tokio::spawn(async move {
            let result = saver.await;
            if result.is_err() {
                // Without it nothing is saved any more, so nobody should play on.
                error!("saving crashed, so the server ends");
                stop.notify_one();
            }
            result
        });

        let bind = async |port| {
            let address = (config.listen, port);
            TcpListener::bind(address).await.with_context(|| format!("port {port} cannot be opened"))
        };
        let login = bind(config.login_port).await?;
        let character = bind(config.char_port).await?;
        let map = bind(config.map_port).await?;
        let web = bind(config.web_port).await?;
        let metrics = match config.metrics_port {
            Some(port) => {
                let address = (config.metrics_listen, port);
                Some(TcpListener::bind(address).await.with_context(|| format!("port {port} cannot be opened"))?)
            }
            None => None,
        };
        let ports = Ports {
            login: login.local_addr()?.port(),
            character: character.local_addr()?.port(),
            map: map.local_addr()?.port(),
            web: web.local_addr()?.port(),
            metrics: metrics.as_ref().map(TcpListener::local_addr).transpose()?.map(|address| address.port()),
        };
        let limits = Limits::new(config.max_connections, config.max_connections_per_ip);
        let world_handle = world.handle();
        let shared = Arc::new(Shared {
            config,
            ports,
            db: db.clone(),
            sessions,
            login_guard: LoginGuard::default(),
            world: world_handle,
        });
        clif::resume_autotraders(&shared, traders).await;
        let listeners = [
            (login, Service::Login, LengthTable::login()),
            (character, Service::Character, LengthTable::character()),
            (map, Service::Map, LengthTable::map()),
        ]
        .map(|(listener, service, lengths)| {
            tokio::spawn(accept(listener, service, Arc::new(lengths), limits.clone(), shared.clone()))
        });
        let web = tokio::spawn(accept_web(web, limits, rusthena_web::Web::new(shared.clone())));
        let metrics = metrics.map(|listener| {
            info!("metrics are at port {}", ports.metrics.unwrap_or_default());
            tokio::spawn(accept_metrics(listener, world.handle()))
        });
        let listeners = listeners.into_iter().chain([web]).chain(metrics).collect();
        info!("ready on ports {}, {}, {} and {}", ports.login, ports.character, ports.map, ports.web);
        Ok(Self { ports, db, world, listeners, saver, ending, last_wait, _claim: claim })
    }

    pub fn db(&self) -> Arc<Db> {
        self.db.clone()
    }

    /// Waits until a game master ends the server.
    pub async fn ended(&self) {
        self.ending.notified().await;
    }

    /// Takes everyone out of the world and waits until they are saved.
    pub async fn stop(self) -> anyhow::Result<()> {
        self.listeners.iter().for_each(JoinHandle::abort);
        for listener in self.listeners {
            let _ = listener.await;
        }
        let world = self.world;
        tokio::task::spawn_blocking(move || world.stop()).await?;
        let _ = self.last_wait.set(Instant::now());
        tokio::time::timeout(Duration::from_secs(700), self.saver).await.context("saving took too long")???;
        Ok(())
    }
}

async fn accept_web(listener: TcpListener, limits: Arc<Limits>, web: Arc<rusthena_web::Web>) {
    loop {
        let Ok((stream, remote)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        };
        let Some(permit) = limits.admit(remote.ip()) else { continue };
        let web = web.clone();
        tokio::spawn(async move {
            let _permit = permit;
            if let Err(e) = web.serve(stream).await {
                debug!("{remote} over HTTP: {e:#}");
            }
        });
    }
}

async fn accept_metrics(listener: TcpListener, world: WorldHandle) {
    /// More would only be a mistake.
    const MOST: usize = 8;
    let limit = Arc::new(tokio::sync::Semaphore::new(MOST));
    loop {
        let Ok((stream, remote)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        };
        let Ok(permit) = limit.clone().try_acquire_owned() else { continue };
        let world = world.clone();
        tokio::spawn(async move {
            let _permit = permit;
            if let Err(e) = rusthena_web::serve_metrics(stream, || world.metrics()).await {
                debug!("{remote} asks for metrics: {e:#}");
            }
        });
    }
}

async fn accept(
    listener: TcpListener,
    service: Service,
    lengths: Arc<LengthTable>,
    limits: Arc<Limits>,
    shared: Arc<Shared>,
) {
    loop {
        let (stream, remote) = match listener.accept().await {
            Ok(connection) => connection,
            Err(e) => {
                // Out of sockets, most likely; give others time to close.
                warn!("accepting a connection failed: {e}");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let Some(permit) = limits.admit(remote.ip()) else {
            debug!("{remote} has too many connections");
            continue;
        };
        let Ok(local) = stream.local_addr() else {
            continue;
        };
        let (shared, lengths) = (shared.clone(), lengths.clone());
        tokio::spawn(async move {
            let _permit = permit;
            let (rx, tx) = net::split(stream, lengths);
            let peer = Peer { remote, local };
            let result = match service {
                Service::Login => rusthena_login::login(&shared, rx, tx, peer).await,
                Service::Character => rusthena_char::character(&shared, rx, tx, peer).await,
                Service::Map => clif::map(&shared, rx, tx, peer).await,
            };
            if let Err(e) = result {
                // The player can do nothing about these.
                if e.chain().any(|cause| cause.is::<sqlx::Error>()) {
                    warn!("{remote} disconnected: {e:#}");
                } else {
                    info!("{remote} disconnected: {e:#}");
                }
            }
        });
    }
}

/// When the server began to end, if it did.
type Ending = Arc<OnceLock<Instant>>;

/// How long to wait for a database that is away while the server ends.
const LAST_WAIT: Duration = Duration::from_secs(600);
/// A database that answers with a refusal will hardly change its mind.
const REFUSALS: u32 = 3;

/// Whether the database does not want this data, now or ever. All else, like
/// a full disk, a lock or too many connections, can pass.
fn is_refusal(e: &anyhow::Error) -> bool {
    let answer = e.downcast_ref::<sqlx::Error>().and_then(|e| e.as_database_error());
    let state = answer.and_then(|e| e.code());
    state.is_some_and(|state| ["21", "22", "23", "42"].iter().any(|class| state.starts_with(class)))
}

/// Tries until it works. A database that is away for a while does not lose
/// anything: later changes wait, and nobody can log in with old data.
struct Tries<'a> {
    what: &'a str,
    ending: &'a Ending,
    attempt: u64,
    refusals: u32,
}

impl<'a> Tries<'a> {
    fn new(what: &'a str, ending: &'a Ending) -> Self {
        Self { what, ending, attempt: 0, refusals: 0 }
    }

    fn late(&self) -> bool {
        self.ending.get().is_some_and(|since| since.elapsed() > LAST_WAIT)
    }

    /// Whether it worked. A connection can hang for long when the network is gone.
    async fn once(&mut self, act: impl Future<Output = anyhow::Result<()>>) -> bool {
        self.attempt += 1;
        let patience = Duration::from_secs(if self.late() { 5 } else { 60 });
        let result = tokio::time::timeout(patience, act).await;
        let Err(e) = result.unwrap_or_else(|_| Err(anyhow!("the database does not answer"))) else { return true };
        error!("saving {} failed (try {}): {e:#}", self.what, self.attempt);
        self.refusals += u32::from(is_refusal(&e));
        false
    }

    /// Waits for the next try. False if there is none.
    async fn go_on(&self) -> bool {
        if self.refusals >= REFUSALS || self.late() {
            return false;
        }
        tokio::time::sleep(Duration::from_secs(self.attempt.min(10))).await;
        true
    }
}

/// Keeps what the database does not take, for someone to look at.
fn put_aside(changes: &Changes) {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let file = format!("unsaved/{}-{}.txt", now(), COUNT.fetch_add(1, Ordering::Relaxed));
    let text = format!("{changes:#?}\n");
    match std::fs::create_dir_all("unsaved").and_then(|()| std::fs::write(&file, &text)) {
        Ok(()) => error!("giving up on this change; what was not saved is in {file}"),
        Err(e) => error!("giving up on this change, and {file} cannot be written ({e}): {text}"),
    }
}

/// Writes all of it or nothing.
async fn save(
    db: &Db,
    changes: &Changes,
    known: &mut HashMap<u32, Saved>,
    ending: &Ending,
    world: &WorldHandle,
) -> bool {
    let ids: Vec<u32> = changes.players.iter().map(|p| p.character.id).collect();
    let what = format!("characters {ids:?} and {} records", changes.records.len());
    let mut tries = Tries::new(&what, ending);
    let start = Instant::now();
    while !tries.once(db.save(changes, known)).await {
        world.numbers().failed_saves.fetch_add(1, Ordering::Relaxed);
        // Unknown now what was written, so the next try writes all.
        ids.iter().for_each(|id| drop(known.remove(id)));
        world.set_saver_behind(true);
        if !tries.go_on().await {
            world.set_saver_behind(false);
            put_aside(changes);
            world.numbers().lost_saves.fetch_add(1, Ordering::Relaxed);
            return false;
        }
    }
    world.set_saver_behind(false);
    world.numbers().saves.note(start.elapsed());
    true
}

/// Writes players to the database. An account stays locked until its character
/// is saved, so a quick relog can never load old data.
async fn save_players(
    db: Arc<Db>,
    sessions: Arc<Sessions>,
    mut events: UnboundedReceiver<WorldEvent>,
    mut server_vars: Vars,
    desk: accounts::Desk,
    ending: Ending,
) {
    // What the database holds for players who are online, to write only changes.
    let mut known: HashMap<u32, Saved> = HashMap::new();
    let mut cleanup = tokio::time::interval(Duration::from_secs(30));
    loop {
        let event = tokio::select! {
            event = events.recv() => event,
            _ = cleanup.tick() => {
                sessions.remove_expired();
                continue;
            }
        };
        let _handling = desk.world.handling();
        match event {
            None | Some(WorldEvent::Stopped) => return,
            Some(WorldEvent::Save(changes)) => {
                if save(&db, &changes, &mut known, &ending, &desk.world).await {
                    known.extend(changes.players.into_iter().map(|p| (p.character.id, p)));
                }
            }
            Some(WorldEvent::Ban { account, seconds }) => {
                let until = (seconds > 0).then(|| now() + seconds);
                if let Err(e) = db.ban(account, until).await {
                    error!("banning account {account} failed: {e:#}");
                }
                sessions.kick(account);
            }
            Some(WorldEvent::Account(order)) => desk.handle(&db, &sessions, &order).await,
            Some(WorldEvent::Query(to, text)) => {
                let (db, world) = (db.clone(), desk.world.clone());
                // Saving players does not wait for it.
                tokio::spawn(async move {
                    let rows = match db.query(text.clone()).await {
                        Ok(rows) => Some(rows),
                        Err(e) => {
                            warn!("a script asks the database for {text:?}: {e:#}");
                            None
                        }
                    };
                    world.answer(to, rows);
                });
            }
            Some(WorldEvent::Shutdown) => desk.ending.notify_one(),
            Some(WorldEvent::ServerVars(vars)) => {
                let mut tries = Tries::new("the server's variables", &ending);
                let done = loop {
                    if tries.once(db.save_server_vars(&vars, &server_vars)).await {
                        break true;
                    }
                    if !tries.go_on().await {
                        break false;
                    }
                };
                if done {
                    server_vars = vars;
                }
            }
            Some(WorldEvent::Left(left)) => {
                let changes = Changes { players: vec![left.saved], ..Changes::default() };
                let done = save(&db, &changes, &mut known, &ending, &desk.world).await;
                let character = &changes.players[0].character;
                known.remove(&character.id);
                if !done {
                    // With old data, things given away meanwhile would be there twice.
                    let name = String::from_utf8_lossy(&character.name);
                    error!("account {} of {name} cannot log in until the server restarts", character.account_id);
                    left.link.outbox.disconnect();
                    continue;
                }
                desk.left(&db, character.account_id).await;
                let to_characters = left.reason == LeaveReason::CharacterSelect;
                sessions.leave_world(character.account_id, to_characters);
                match left.reason {
                    LeaveReason::CharacterSelect => left.link.outbox.send(&server::back_to_char_select()),
                    LeaveReason::Quit => left.link.outbox.send(&server::quit_accepted()),
                    LeaveReason::Disconnected => left.link.outbox.disconnect(),
                }
                info!("{} left the world", String::from_utf8_lossy(&character.name));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn only_a_refusal_ends_the_tries() {
        let ending = Ending::default();
        let mut tries = Tries::new("a test", &ending);
        for _ in 0..200 {
            assert!(!tries.once(async { Err(anyhow!("away")) }).await);
            assert!(tries.go_on().await);
        }
        // Also one that comes late.
        for left in [true, true, false] {
            tries.refusals += 1;
            assert_eq!(tries.go_on().await, left);
        }
        let mut tries = Tries::new("a test", &ending);
        assert!(!tries.once(std::future::pending()).await);
        assert!(tries.once(async { Ok(()) }).await);
    }
}
