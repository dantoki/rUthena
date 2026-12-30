//! Rusthena: login, character and map servers in one program.

mod clif;

pub use rusthena_common::{Ports, config, db, password};
pub use rusthena_import as import;
pub use rusthena_migrate as migrate;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, anyhow, ensure};
use rusthena_data::{Extra, GameData, Source};
use rusthena_map::{Changes, LeaveReason, Loader, Rates, Saved, Stored, World, WorldEvent, cells};
use rusthena_plugins::PluginSet;
use rusthena_protocol::frame::LengthTable;
use rusthena_protocol::server;
use rusthena_script::Vars;
use tokio::net::TcpListener;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tokio::task::JoinHandle;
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
    saver: JoinHandle<()>,
}

#[derive(Clone, Copy)]
enum Service {
    Login,
    Character,
    Map,
}

impl Server {
    pub async fn start(config: Config, db: Db) -> anyhow::Result<Self> {
        let (mode, folder) = (config.mode, config.data.clone());
        import::finish(&folder)?;
        let (plugin_folder, grants) = (config.plugin_folder.clone(), config.plugins.clone());
        let found = rusthena_plugins::discover(&plugin_folder, &grants)?;
        let extras = found.into_iter().map(|p| Extra { folder: p.folder, commands: p.manifest.script_commands });
        let extras = extras.collect();
        let loader: Loader = Box::new(move || PluginSet::load(rusthena_plugins::discover(&plugin_folder, &grants)?));
        let r = config.rates;
        let rates = Rates { base_exp: r.base_exp, job_exp: r.job_exp, drop: r.drop, death_penalty: r.death_penalty };
        let load = move || {
            let source = Source::new(mode.into(), &folder).with_extras(extras);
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
        let start = move || World::start(maps, data, Some(rules), rates, stored, workers, loader, events_tx);
        // Compiles plugins, which takes a moment.
        let world = tokio::task::spawn_blocking(start).await??;
        let (db, sessions) = (Arc::new(db), Arc::new(Sessions::default()));
        let saver = tokio::spawn(save_players(db.clone(), sessions.clone(), events, vars));

        let bind = async |port| {
            let address = (config.listen, port);
            TcpListener::bind(address).await.with_context(|| format!("port {port} cannot be opened"))
        };
        let login = bind(config.login_port).await?;
        let character = bind(config.char_port).await?;
        let map = bind(config.map_port).await?;
        let web = bind(config.web_port).await?;
        let ports = Ports {
            login: login.local_addr()?.port(),
            character: character.local_addr()?.port(),
            map: map.local_addr()?.port(),
            web: web.local_addr()?.port(),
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
        let listeners = listeners.into_iter().chain([web]).collect();
        info!("ready on ports {}, {}, {} and {}", ports.login, ports.character, ports.map, ports.web);
        Ok(Self { ports, db, world, listeners, saver })
    }

    pub fn db(&self) -> Arc<Db> {
        self.db.clone()
    }

    /// Takes everyone out of the world and waits until they are saved.
    pub async fn stop(self) -> anyhow::Result<()> {
        self.listeners.iter().for_each(JoinHandle::abort);
        for listener in self.listeners {
            let _ = listener.await;
        }
        let world = self.world;
        tokio::task::spawn_blocking(move || world.stop()).await?;
        tokio::time::timeout(Duration::from_secs(660), self.saver).await.context("saving took too long")??;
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

/// Writes all of it or nothing. A database that is away for a while does not
/// lose anything: later changes wait, and nobody can log in with old data.
async fn save(db: &Db, changes: &Changes, known: &mut HashMap<u32, Saved>) -> bool {
    let mut attempt = 0u64;
    while let Err(e) = db.save(changes, known).await {
        attempt += 1;
        let ids: Vec<u32> = changes.players.iter().map(|p| p.character.id).collect();
        error!("saving characters {ids:?} and {} records failed (try {attempt}): {e:#}", changes.records.len());
        // Unknown now what was written, so the next try writes all.
        ids.iter().for_each(|id| drop(known.remove(id)));
        // A database that answers with a refusal will hardly change its mind.
        let refused = e.downcast_ref::<sqlx::Error>().is_some_and(|e| e.as_database_error().is_some());
        if attempt == if refused { 3 } else { TRIES } {
            error!("giving up on this change");
            return false;
        }
        tokio::time::sleep(Duration::from_secs(attempt.min(10))).await;
    }
    true
}

/// About ten minutes.
const TRIES: u64 = 65;

/// Writes players to the database. An account stays locked until its character
/// is saved, so a quick relog can never load old data.
async fn save_players(
    db: Arc<Db>,
    sessions: Arc<Sessions>,
    mut events: UnboundedReceiver<WorldEvent>,
    mut server_vars: Vars,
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
        match event {
            None | Some(WorldEvent::Stopped) => return,
            Some(WorldEvent::Save(changes)) => {
                if save(&db, &changes, &mut known).await {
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
            Some(WorldEvent::ServerVars(vars)) => match db.save_server_vars(&vars, &server_vars).await {
                Ok(()) => server_vars = vars,
                Err(e) => error!("saving the server's variables failed: {e:#}"),
            },
            Some(WorldEvent::Left(left)) => {
                let changes = Changes { players: vec![left.saved], ..Changes::default() };
                save(&db, &changes, &mut known).await;
                let character = &changes.players[0].character;
                known.remove(&character.id);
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
