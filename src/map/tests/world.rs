//! Runs real map workers with fake clients.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use rusthena_data::{GameData, Ruleset};
use rusthena_map::cells::Cells;
use rusthena_map::{ClientLink, LeaveReason, Outbox, Packets, Rates, Saved, World, WorldEvent, WorldHandle};
use rusthena_protocol::client::MapRequest;
use rusthena_protocol::server::Character;
use rusthena_protocol::{Bytes, Pos};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

const VANISH: u16 = 0x0080;
const CHANGE_MAP: u16 = 0x0091;
const WALK_OK: u16 = 0x0087;
const SPAWN: u16 = 0x09fe;
const IDLE: u16 = 0x09ff;
const WALKING: u16 = 0x09fd;
const CHAT_OTHER: u16 = 0x008d;
const CHAT_OWN: u16 = 0x008e;

struct Client {
    id: u32,
    link: ClientLink,
    rx: Packets,
    world: WorldHandle,
}

fn id_of(packet: &Bytes) -> u16 {
    u16::from_le_bytes([packet[0], packet[1]])
}

impl Client {
    fn join(world: &WorldHandle, id: u32, map: &str, pos: Pos) -> Self {
        let (outbox, rx) = Outbox::new();
        let link = ClientLink::new(u64::from(id), outbox);
        let character = Character {
            id: id + 1000,
            account_id: id,
            name: format!("Player{id}").into_bytes(),
            map: map.into(),
            hp: 40,
            base_level: 1,
            job_level: 1,
            stats: [1; 6],
            ..Character::default()
        };
        let saved = Saved { character, pos, ..Saved::default() };
        world.enter(saved, link.clone()).unwrap();
        Self { id, link, rx, world: world.clone() }
    }

    fn request(&self, request: MapRequest) {
        self.world.request(self.id, &self.link, request);
    }

    /// Skips packets until one with this id arrives.
    fn expect(&mut self, id: u16) -> Bytes {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            match self.rx.pop() {
                Some(p) if id_of(&p) == id => return p,
                Some(_) => {}
                None => std::thread::sleep(Duration::from_millis(1)),
            }
        }
        panic!("player {} never got packet {id:#06x}", self.id);
    }

    fn load(&mut self) {
        self.expect(CHANGE_MAP);
        self.request(MapRequest::Loaded);
        self.expect(0x00b0);
    }

    /// Everything received within a short time.
    fn drain(&mut self) -> Vec<u16> {
        std::thread::sleep(Duration::from_millis(80));
        std::iter::from_fn(|| self.rx.pop()).map(|p| id_of(&p)).collect()
    }
}

/// Open maps `a` and `b`, on different workers, joined by a warp at (50, 50).
fn world() -> (World, UnboundedReceiver<WorldEvent>) {
    let open = || Cells::new(100, 100, vec![0; 10_000]).unwrap();
    let cells = HashMap::from([("a".to_owned(), open()), ("b".to_owned(), open())]);
    let mut data = GameData::empty(Ruleset::PreRenewal);
    let warp = "a,50,50,0\twarp\tgate\t1,1,b,20,20\n";
    std::sync::Arc::get_mut(&mut data.npcs).unwrap().entries =
        rusthena_script::file::parse("test.txt", warp, &data.names).0;
    let (tx, rx) = unbounded_channel();
    let world = World::start(
        cells,
        data,
        None,
        Rates::default(),
        Default::default(),
        2,
        (Box::new(rusthena_plugins::PluginSet::empty), Box::new(|| anyhow::bail!("no files"))),
        tx,
    )
    .unwrap();
    assert_ne!(world.handle().worker_of("a"), world.handle().worker_of("b"));
    (world, rx)
}

fn left(events: &mut UnboundedReceiver<WorldEvent>) -> Box<rusthena_map::Departure> {
    loop {
        if let WorldEvent::Left(d) = events.blocking_recv().unwrap() {
            return d;
        }
    }
}

#[test]
fn players_see_each_other_walk_and_chat() {
    let (world, _events) = world();
    let handle = world.handle();
    let mut a = Client::join(&handle, 1, "a", Pos::new(10, 10));
    a.load();
    let mut b = Client::join(&handle, 2, "a", Pos::new(24, 10));
    b.load();
    a.expect(SPAWN);
    b.expect(IDLE);

    a.request(MapRequest::Walk(Pos::new(12, 10)));
    a.expect(WALK_OK);
    b.expect(WALKING);

    b.request(MapRequest::Chat(b"Player2 : hi".to_vec()));
    assert_eq!(&a.expect(CHAT_OTHER)[8..], b"Player2 : hi\0");
    b.expect(CHAT_OWN);

    // Walking out of sight and back.
    a.drain();
    b.drain();
    a.request(MapRequest::Walk(Pos::new(5, 10)));
    b.expect(VANISH);
    a.expect(VANISH);
    a.drain();
    a.request(MapRequest::Walk(Pos::new(12, 10)));
    b.expect(WALKING);
    a.expect(IDLE);
    world.stop();
}

#[test]
fn a_warp_moves_the_player_to_another_worker() {
    let (world, mut events) = world();
    let handle = world.handle();
    let mut a = Client::join(&handle, 1, "a", Pos::new(45, 50));
    a.load();
    let mut watcher = Client::join(&handle, 2, "a", Pos::new(44, 50));
    watcher.load();
    a.request(MapRequest::Walk(Pos::new(50, 50)));
    let change = a.expect(CHANGE_MAP);
    assert_eq!(&change[2..7], b"b.gat");
    assert_eq!(&change[18..], [20, 0, 20, 0]);
    watcher.expect(VANISH);

    // The new worker answers, and stale walks before loading are ignored.
    a.request(MapRequest::Walk(Pos::new(22, 20)));
    assert!(!a.drain().contains(&WALK_OK));
    a.request(MapRequest::Loaded);
    a.request(MapRequest::Walk(Pos::new(22, 20)));
    a.expect(WALK_OK);
    std::thread::sleep(Duration::from_millis(500));
    handle.disconnect(1, &a.link);
    let gone = left(&mut events);
    assert_eq!((gone.saved.character.map.as_str(), gone.saved.pos), ("b", Pos::new(22, 20)));
    world.stop();
}

/// Disconnecting at any moment around a warp must release the player once.
#[test]
fn disconnecting_during_a_warp_never_loses_or_doubles_a_player() {
    let (world, mut events) = world();
    let handle = world.handle();
    for round in 0..200u32 {
        let mut c = Client::join(&handle, 100 + round, "a", Pos::new(48, 50));
        c.expect(CHANGE_MAP);
        c.request(MapRequest::Loaded);
        c.request(MapRequest::Walk(Pos::new(50, 50)));
        std::thread::sleep(Duration::from_micros(u64::from(round) * 200));
        handle.disconnect(c.id, &c.link);
        assert_eq!(left(&mut events).saved.character.account_id, c.id);
    }
    world.stop();
    assert!(!std::iter::from_fn(|| events.try_recv().ok()).any(|e| matches!(e, WorldEvent::Left(_))));
}

#[test]
fn cheating_is_refused() {
    let (world, _events) = world();
    let handle = world.handle();
    let mut a = Client::join(&handle, 1, "a", Pos::new(10, 10));
    a.load();
    a.drain();
    // Too far, and off the map.
    a.request(MapRequest::Walk(Pos::new(90, 90)));
    a.request(MapRequest::Walk(Pos::new(1000, 10)));
    // Invalid directions.
    a.request(MapRequest::Turn { head: 9, body: 200 });
    assert!(a.drain().is_empty());

    // Chat flood: only the allowed burst passes.
    for _ in 0..100 {
        a.request(MapRequest::Chat(b"Player1 : spam".to_vec()));
    }
    assert!((1..=8).contains(&a.drain().len()));

    // Speaking under another name ends the connection.
    a.request(MapRequest::Chat(b"Admin : hello".to_vec()));
    let kicked = async { tokio::time::timeout(Duration::from_secs(2), a.link.outbox.disconnected()).await };
    let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    runtime.block_on(kicked).expect("the impostor stays connected");
    world.stop();
}

#[test]
fn a_client_that_stops_reading_is_dropped() {
    let (world, _events) = world();
    let handle = world.handle();
    let slow = Client::join(&handle, 1, "a", Pos::new(10, 10));
    // Two megabytes of answers to a question of the client.
    (0..400_000).for_each(|_| slow.request(MapRequest::Tick));
    let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    runtime
        .block_on(async { tokio::time::timeout(Duration::from_secs(10), slow.link.outbox.disconnected()).await })
        .expect("a stuck client stays connected");
    world.stop();
}

#[test]
fn stopping_saves_everyone() {
    let (world, mut events) = world();
    let handle = world.handle();
    let clients: Vec<_> = (1..=50)
        .map(|id| {
            let mut c = Client::join(&handle, id, "a", Pos::new(48, 50));
            c.load();
            c.request(MapRequest::Walk(Pos::new(50, 50)));
            c
        })
        .collect();
    std::thread::sleep(Duration::from_millis(15));
    world.stop();
    let mut saved = 0;
    while let Ok(event) = events.try_recv() {
        if let WorldEvent::Left(d) = event {
            assert_eq!(d.reason, LeaveReason::Disconnected);
            saved += 1;
        }
    }
    assert_eq!(saved, clients.len());
}
