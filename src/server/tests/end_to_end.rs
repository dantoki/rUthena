//! Plays on a complete server over real sockets.
//!
//! Uses the in-memory database, or a real one when `RUSTHENA_TEST_DATABASE` is
//! set to a MariaDB database whose user may create others: every test gets its
//! own, as a server does not share one.

use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use rusthena_bot::{
    Connection, Player, character_count, create_character, enter_characters, enter_world, id_of, login, map_ticket,
    open_characters, press_pin,
};
use rusthena_map::{Changes, Record, Saved, Skill};
use rusthena_plugins::Grants;
use rusthena_protocol::Pos;
use rusthena_protocol::wire::Writer;
use rusthena_server::config::{Config, Mode, Start};
use rusthena_server::db::Db;
use rusthena_server::{Server, password};
use sqlx::Connection as _;

const PASSWORD: &str = "secret1";

struct Game {
    server: Server,
    db: Arc<Db>,
    address: SocketAddr,
    tag: u32,
    own: Own,
}

/// The database of one test, which goes with it.
struct Own {
    url: String,
    created: Option<(String, String)>,
}

impl Own {
    async fn new(tag: u32) -> Self {
        let Ok(url) = std::env::var("RUSTHENA_TEST_DATABASE") else {
            return Self { url: "memory".into(), created: None };
        };
        let name = format!("e2e_{tag}");
        run(&url, format!("DROP DATABASE IF EXISTS {name}; CREATE DATABASE {name}")).await.unwrap();
        Self { url: format!("{}/{name}", url.rsplit_once('/').unwrap().0), created: Some((url, name)) }
    }
}

impl Drop for Own {
    fn drop(&mut self) {
        let Some((url, name)) = self.created.take() else { return };
        // The runtime of the test may be ending.
        let drop = async move { run(&url, format!("DROP DATABASE {name}")).await };
        let work = move || tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(drop);
        if !matches!(std::thread::spawn(work).join(), Ok(Ok(()))) {
            eprintln!("a test database is left");
        }
    }
}

async fn run(url: &str, sql: String) -> sqlx::Result<()> {
    let mut db = sqlx::MySqlConnection::connect(url).await?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(&mut db).await?;
    db.close().await
}

/// Every test gets its own server.
async fn game(accounts: usize) -> Game {
    game_with(accounts, &[]).await
}

fn config(plugins: Grants) -> Config {
    Config {
        mode: Mode::PreRenewal,
        data: Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."),
        listen: Ipv4Addr::LOCALHOST.into(),
        login_port: 0,
        char_port: 0,
        map_port: 0,
        web_port: 0,
        workers: 4,
        plugin_folder: Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins"),
        plugins,
        // Two cells from the warp into the building prt_in.
        start: Start { map: "prontera".into(), x: 111, y: 217, ..Start::default() },
        ..Config::default()
    }
}

async fn game_with(accounts: usize, plugins: &[&str]) -> Game {
    // What the example config shows for the plugin.
    let example = include_str!("../../../conf/rusthena.example.toml");
    let grant = |name: &&str| example.lines().find_map(|l| l.strip_prefix("# ").filter(|l| l.starts_with(name)));
    let plugins = plugins.iter().map(|name| grant(name).unwrap()).collect::<Vec<_>>().join("\n");
    let allowed: Config = toml::from_str(&format!("[plugins]\n{plugins}")).unwrap();
    static TAG: AtomicU32 = AtomicU32::new(0);
    let tag = std::process::id() % 100_000 * 100 + TAG.fetch_add(1, Ordering::Relaxed);
    let own = Own::new(tag).await;
    let db = Db::open(&own.url).await.unwrap();
    let hash = password::hash(PASSWORD.as_bytes()).unwrap();
    for i in 0..accounts {
        db.create_account(&format!("u{tag}_{i}"), &hash, true).await.unwrap().unwrap();
    }
    let server = Server::start(config(allowed.plugins), db).await.unwrap();
    let address = (Ipv4Addr::LOCALHOST, server.ports.login).into();
    Game { db: server.db(), server, address, tag, own }
}

impl Game {
    fn user(&self, i: usize) -> String {
        format!("u{}_{i}", self.tag)
    }

    fn name(&self, i: usize) -> String {
        format!("Hero{} {i}", self.tag)
    }

    async fn restart(self) -> Self {
        self.restart_with(config(Grants::new())).await
    }

    async fn restart_with(self, config: Config) -> Self {
        self.server.stop().await.unwrap();
        let mut db = self.db;
        let db = loop {
            match Arc::try_unwrap(db) {
                Ok(db) => break db,
                Err(shared) => db = shared,
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        let server = Server::start(config, db).await.unwrap();
        let address = (Ipv4Addr::LOCALHOST, server.ports.login).into();
        Self { db: server.db(), server, address, tag: self.tag, own: self.own }
    }

    async fn join(&self, i: usize) -> Player {
        Player::join(self.address, &self.user(i), PASSWORD, &self.name(i)).await.unwrap()
    }

    /// An account is free again once its character is saved.
    async fn rejoin(&self, i: usize) -> Player {
        for _ in 0..100 {
            if let Ok(player) = Player::join(self.address, &self.user(i), PASSWORD, &self.name(i)).await {
                return player;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("account {i} stays locked");
    }
}

/// Two of them would overwrite each other's players.
#[tokio::test(flavor = "multi_thread")]
async fn a_second_server_on_the_same_database_does_not_start() {
    let game = game(1).await;
    if game.own.created.is_none() {
        return;
    }
    let other = Server::start(config(Grants::new()), Db::open(&game.own.url).await.unwrap()).await;
    let refused = other.err().expect("the second one started").to_string();
    assert!(refused.contains("another Rusthena server"), "{refused}");
    // Free again as soon as the first has saved everyone.
    let game = game.restart().await;
    game.server.stop().await.unwrap();
}

/// A save of zeny and items at once is also seen at once.
#[tokio::test(flavor = "multi_thread")]
async fn a_character_is_never_read_half_saved() {
    let game = game(1).await;
    let player = game.join(0).await;
    let account = player.login.account_id;
    drop(player);
    drop(game.rejoin(0).await);
    let db = game.db.clone();
    game.server.stop().await.unwrap();
    let mut saved = db.load(account, 0).await.unwrap().unwrap();
    let item = saved.inventory.iter().flatten().next().unwrap().clone();
    let writer = db.clone();
    let saves = tokio::spawn(async move {
        for n in 1..=300_u16 {
            saved.character.zeny = n.into();
            saved.inventory = vec![Some(rusthena_map::Stack { amount: n, ..item.clone() })];
            writer
                .save(&Changes { players: vec![saved.clone()], records: Vec::new() }, &Default::default())
                .await
                .unwrap();
        }
    });
    let mut seen = std::collections::HashSet::new();
    while !saves.is_finished() {
        let read = db.load(account, 0).await.unwrap().unwrap();
        if read.inventory.len() == 1 {
            assert_eq!(read.character.zeny, u32::from(read.inventory[0].as_ref().unwrap().amount));
            seen.insert(read.character.zeny);
        }
    }
    saves.await.unwrap();
    assert!(seen.len() > 1, "{seen:?}");
}

/// The goal of milestone 1.
#[tokio::test(flavor = "multi_thread")]
async fn two_players_meet_talk_and_change_maps() {
    let game = game(2).await;
    let mut a = game.join(0).await;
    a.connection.expect(&[0x00bd]).await.unwrap();
    let mut b = game.join(1).await;
    a.connection.expect(&[0x09fe]).await.unwrap(); // b appears
    b.connection.expect(&[0x09ff]).await.unwrap(); // a is standing there

    a.walk(Pos::new(110, 217)).await.unwrap();
    a.connection.expect(&[0x0087]).await.unwrap();
    b.connection.expect(&[0x09fd]).await.unwrap();
    b.say("hello").await.unwrap();
    let heard = a.connection.expect(&[0x008d]).await.unwrap();
    assert_eq!(heard[8..], *format!("{} : hello\0", game.name(1)).as_bytes());

    a.walk(Pos::new(107, 215)).await.unwrap();
    a.map_change().await.unwrap();
    assert_eq!((a.map.as_str(), a.pos), ("prt_in", Pos::new(240, 139)));
    b.connection.expect(&[0x0080]).await.unwrap(); // a is gone
    a.loaded().await.unwrap();
    a.connection.expect(&[0x0b0b]).await.unwrap();

    // Back to character selection, then in again at the same place.
    a.character_select().await.unwrap();
    let c = enter_characters(&a.login).await.unwrap();
    let again = enter_world(&a.login, c, &a.name, 0).await.unwrap();
    assert_eq!((again.map.as_str(), again.pos), ("prt_in", Pos::new(240, 139)));
    game.server.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn position_survives_a_dropped_connection() {
    let game = game(1).await;
    let mut a = game.join(0).await;
    a.walk(Pos::new(114, 217)).await.unwrap();
    a.connection.expect(&[0x0087]).await.unwrap();
    tokio::time::sleep(Duration::from_millis(700)).await;
    drop(a);
    let a = game.rejoin(0).await;
    assert_eq!(a.pos, Pos::new(114, 217));
    game.server.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_character_cannot_be_online_twice() {
    let game = game(1).await;
    let mut first = game.join(0).await;
    first.connection.expect(&[0x00bd]).await.unwrap();

    // A second login is refused and ends the first.
    let refused = login(game.address, &game.user(0), PASSWORD).await.unwrap().unwrap_err();
    assert_eq!(refused[..], [0x81, 0x00, 8]);
    first.connection.closed().await.unwrap();

    // Reusing the old ticket on either server gets nowhere.
    let player = game.rejoin(0).await;
    let map = SocketAddr::from((Ipv4Addr::LOCALHOST, game.server.ports.map));
    for ticket in [map_ticket(&player.login, player.char_id), map_ticket(&first.login, first.char_id)] {
        let mut c = Connection::open(map).await.unwrap();
        c.send(&ticket).await.unwrap();
        c.expect(&[0x0081]).await.unwrap();
        c.closed().await.unwrap();
    }
    assert!(enter_characters(&player.login).await.is_err());
    game.server.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_logins_and_characters_are_refused() {
    let game = game(2).await;
    let refused = |user: String, password: &'static str| async move {
        login(game.address, &user, password).await.unwrap().unwrap_err()
    };
    // An unknown account looks the same as a wrong password.
    let wrong = refused(game.user(0), "wrong").await;
    assert_eq!(wrong, refused("nobody".into(), PASSWORD).await);
    assert_eq!(wrong, refused("' OR 1=1 -- ".into(), PASSWORD).await);

    let ticket = login(game.address, &game.user(0), PASSWORD).await.unwrap().unwrap();
    let mut c = enter_characters(&ticket).await.unwrap();
    for (name, slot) in [("ab", 0), ("bad;name", 0), ("Good Name", 15), ("Good Name", 200)] {
        assert_eq!(id_of(&create_character(&mut c, name, slot).await.unwrap()), 0x006e, "{name} {slot}");
    }
    let name = game.name(0);
    assert_eq!(id_of(&create_character(&mut c, &name, 0).await.unwrap()), 0x0b6f);
    assert_eq!(create_character(&mut c, &name, 1).await.unwrap()[2], 0x00, "name taken");
    assert_eq!(create_character(&mut c, &game.name(9), 0).await.unwrap()[2], 0xff, "slot taken");
    assert_eq!(character_count(&mut c).await.unwrap(), 1);
    game.server.stop().await.unwrap();
}

/// Answers the last question about the PIN; returns the next one and its state.
async fn pin(c: &mut Connection, asked: &[u8], account: u32, id: u16, pins: &[&[u8; 4]]) -> (Vec<u8>, u16) {
    let seed = u32::from_le_bytes(asked[2..6].try_into().unwrap());
    let mut request = Writer::fixed(id).u32(account);
    for digits in pins {
        request = request.raw(&press_pin(**digits, seed));
    }
    c.send(&request.finish()).await.unwrap();
    let next = c.expect(&[0x08b9]).await.unwrap();
    let state = u16::from_le_bytes([next[10], next[11]]);
    (next.to_vec(), state)
}

const PIN_ENTER: u16 = 0x08b8;
const PIN_NEW: u16 = 0x08ba;
const PIN_CHANGE: u16 = 0x08be;

#[tokio::test(flavor = "multi_thread")]
async fn a_pin_is_chosen_changed_and_guarded() {
    // Off unless the config asks for it.
    let game = game(1).await.restart_with(Config { pin: true, ..config(Grants::new()) }).await;
    let ticket = async || login(game.address, &game.user(0), PASSWORD).await.unwrap();

    let first = ticket().await.unwrap();
    let id = first.account_id;
    let (mut c, asked) = open_characters(&first).await.unwrap();
    let (asked, state) = pin(&mut c, &asked, id, PIN_NEW, &[b"1234"]).await;
    assert_eq!(state, 5, "too simple");
    let (asked, state) = pin(&mut c, &asked, id, PIN_NEW, &[b"2846"]).await;
    assert_eq!(state, 0);
    let (_, state) = pin(&mut c, &asked, id, PIN_CHANGE, &[b"2846", b"9317"]).await;
    assert_eq!(state, 0);
    drop(c);

    // Nothing works before the PIN is entered.
    let again = ticket().await.unwrap();
    let (mut c, asked) = open_characters(&again).await.unwrap();
    assert_eq!(asked[10], 1, "asks for it");
    c.send(&Writer::fixed(0x0066).u8(0).finish()).await.unwrap();
    c.closed().await.unwrap();

    // The third wrong one keeps the account out for a while.
    let again = ticket().await.unwrap();
    let (mut c, asked) = open_characters(&again).await.unwrap();
    let (asked, state) = pin(&mut c, &asked, id, PIN_ENTER, &[b"2846"]).await;
    assert_eq!(state, 8, "the old one");
    let (asked, _) = pin(&mut c, &asked, id, PIN_ENTER, &[b"5555"]).await;
    pin(&mut c, &asked, id, PIN_ENTER, &[b"5556"]).await;
    c.closed().await.unwrap();
    let refused = ticket().await.unwrap_err();
    assert_eq!(id_of(&refused), 0x083e);
    game.db.ban(id, Some(0)).await.unwrap();
    let again = ticket().await.unwrap();
    let (mut c, asked) = open_characters(&again).await.unwrap();
    assert_eq!(pin(&mut c, &asked, id, PIN_ENTER, &[b"9317"]).await.1, 0);
    game.server.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn bans_keep_players_out() {
    let game = game(1).await;
    let user = game.user(0);
    let id = login(game.address, &user, PASSWORD).await.unwrap().unwrap().account_id;
    for until in [None, Some(u64::from(u32::MAX))] {
        game.db.ban(id, until).await.unwrap();
        let refused = login(game.address, &user, PASSWORD).await.unwrap().unwrap_err();
        assert_eq!(id_of(&refused), 0x083e, "{until:?}");
    }
    // Over by now.
    game.db.ban(id, Some(1_000_000)).await.unwrap();
    login(game.address, &user, PASSWORD).await.unwrap().unwrap();
    game.server.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn characters_are_deleted_only_by_their_owner_after_the_delay() {
    let game = game(2).await;
    let mut lists = Vec::new();
    let mut characters = Vec::new();
    for i in 0..2 {
        let ticket = login(game.address, &game.user(i), PASSWORD).await.unwrap().unwrap();
        game.db.set_birth_date(ticket.account_id, "900102").await.unwrap();
        let mut c = enter_characters(&ticket).await.unwrap();
        create_character(&mut c, &game.name(i), 0).await.unwrap();
        characters.push(game.db.characters(ticket.account_id).await.unwrap()[0].character.id);
        lists.push(c);
    }
    let result = |packet: &[u8]| packet[6];
    let reserve = |id: u32| Writer::fixed(0x0827).u32(id).finish();
    let delete = |id: u32, date: &str| Writer::fixed(0x0829).u32(id).raw(date.as_bytes()).finish();
    let (mine, other) = (characters[0], characters[1]);
    let c = &mut lists[0];

    // Not that of someone else, and not at once.
    c.send(&reserve(other)).await.unwrap();
    assert_eq!(result(&c.expect(&[0x0828]).await.unwrap()), 3);
    c.send(&delete(other, "900102")).await.unwrap();
    assert_eq!(result(&c.expect(&[0x082a]).await.unwrap()), 3);
    c.send(&delete(mine, "900102")).await.unwrap();
    assert_eq!(result(&c.expect(&[0x082a]).await.unwrap()), 4);

    // One that waits for it cannot play, until the player thinks again.
    c.send(&reserve(mine)).await.unwrap();
    assert_eq!(result(&c.expect(&[0x0828]).await.unwrap()), 1);
    c.send(&delete(mine, "900102")).await.unwrap();
    assert_eq!(result(&c.expect(&[0x082a]).await.unwrap()), 4);
    c.send(&Writer::fixed(0x0066).u8(0).finish()).await.unwrap();
    c.expect(&[0x006c]).await.unwrap();
    c.send(&Writer::fixed(0x082b).u32(mine).finish()).await.unwrap();
    assert_eq!(result(&c.expect(&[0x082c]).await.unwrap()), 1);
    assert_eq!(game.db.deletion(mine).await.unwrap(), 0);

    c.send(&reserve(mine)).await.unwrap();
    c.expect(&[0x0828]).await.unwrap();
    game.db.set_deletion(mine, 1).await.unwrap();
    c.send(&delete(mine, "900103")).await.unwrap();
    assert_eq!(result(&c.expect(&[0x082a]).await.unwrap()), 5);
    c.send(&delete(mine, "900102")).await.unwrap();
    assert_eq!(result(&c.expect(&[0x082a]).await.unwrap()), 1);
    assert_eq!(character_count(c).await.unwrap(), 0);
    // The name is free again, and the other one is still there.
    assert_eq!(id_of(&create_character(c, &game.name(0), 0).await.unwrap()), 0x0b6f);
    assert_eq!(character_count(&mut lists[1]).await.unwrap(), 1);
    game.server.stop().await.unwrap();
}

/// Two requests for one slot or name at the same moment: only one may win.
#[tokio::test(flavor = "multi_thread")]
async fn simultaneous_creation_makes_one_character() {
    let game = game(8).await;
    let mut tasks = tokio::task::JoinSet::new();
    for i in 0..8 {
        let (address, user, name) = (game.address, game.user(i), game.name(100));
        tasks.spawn(async move {
            let ticket = login(address, &user, PASSWORD).await.unwrap().unwrap();
            let mut c = enter_characters(&ticket).await.unwrap();
            id_of(&create_character(&mut c, &name, 0).await.unwrap())
        });
    }
    let results = tasks.join_all().await;
    assert_eq!(results.iter().filter(|id| **id == 0x0b6f).count(), 1, "{results:04x?}");
    game.server.stop().await.unwrap();
}

/// The first characters of a new server, whose tables are still empty.
#[tokio::test(flavor = "multi_thread")]
async fn everyone_can_start_at_the_same_moment() {
    let game = game(16).await;
    let mut tasks = tokio::task::JoinSet::new();
    for i in 0..16 {
        let (address, user, name) = (game.address, game.user(i), game.name(i));
        tasks.spawn(async move {
            let ticket = login(address, &user, PASSWORD).await.unwrap().unwrap();
            let mut c = enter_characters(&ticket).await.unwrap();
            create_character(&mut c, &name, 0).await.map(|answer| id_of(&answer)).unwrap_or(0)
        });
    }
    let results = tasks.join_all().await;
    assert!(results.iter().all(|id| *id == 0x0b6f), "{results:04x?}");
    game.server.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn garbage_and_floods_only_end_their_own_connection() {
    let game = game(2).await;
    let mut good = game.join(0).await;
    let ports = [game.server.ports.login, game.server.ports.character, game.server.ports.map];
    for port in ports {
        for data in [&[0xff; 64][..], &[0xf3, 0, 2, 0], &[0x5f, 0x03, 1, 2, 3], &[0x66, 0, 0]] {
            let mut c = Connection::open((Ipv4Addr::LOCALHOST, port).into()).await.unwrap();
            c.send(data).await.unwrap();
            c.closed().await.unwrap();
        }
    }
    let mut flooder = game.join(1).await;
    let flood: Vec<u8> = Writer::fixed(0x0360).u32(0).finish().repeat(5000);
    let _ = flooder.connection.send(&flood).await;
    flooder.connection.closed().await.unwrap();

    good.ask_time().await.unwrap();
    good.connection.expect(&[0x007f]).await.unwrap();
    game.server.stop().await.unwrap();
}

/// The goal of milestone 2: talk to an NPC of rAthena, fight, loot, and find
/// everything again after a relog.
#[tokio::test(flavor = "multi_thread")]
async fn a_character_fights_loots_and_keeps_everything() {
    let game = game(1).await;
    assert!(game.db.set_group(&game.user(0), 99).await.unwrap());
    let mut a = game.join(0).await;
    a.connection.expect(&[0x00bd]).await.unwrap();
    for command in ["@blvl 97", "@stpoint 500", "@zeny 12345", "@item Knife 1", "@item 501 7", "@warp prontera 150 325"]
    {
        a.say(command).await.unwrap();
    }
    a.map_change().await.unwrap();
    a.loaded().await.unwrap();

    // The Kafra: a script file of rAthena, used as it is.
    let kafra = loop {
        let p = a.connection.expect(&[0x09ff]).await.unwrap();
        if p.windows(14).any(|w| w == b"Kafra Employee") {
            break u32::from_le_bytes([p[5], p[6], p[7], p[8]]);
        }
    };
    a.talk_to(kafra).await.unwrap();
    let said = a.connection.expect(&[0x00b4]).await.unwrap();
    assert!(said.windows(5).any(|w| w == b"Kafra"), "{said:?}");
    a.next(kafra).await.unwrap();
    let menu = a.connection.expect(&[0x00b7]).await.unwrap();
    assert!(menu[8..].starts_with(b"Save"), "{:?}", String::from_utf8_lossy(&menu));
    a.choose(kafra, 1).await.unwrap();
    a.connection.expect(&[0x00b6]).await.unwrap();
    a.close(kafra).await.unwrap();

    // Dexterity, then a monster on a map where nothing else interferes.
    a.connection.send(&Writer::fixed(0x00bb).u16(17).u8(60).finish()).await.unwrap();
    a.say("@warp prt_fild08 170 370").await.unwrap();
    a.map_change().await.unwrap();
    a.loaded().await.unwrap();
    a.connection.expect(&[0x00bd, 0x0b0b]).await.unwrap();
    a.say("@monster 1002 1").await.unwrap();
    let monster = loop {
        // Others of this map can appear as well.
        let p = a.connection.expect(&[0x09fe]).await.unwrap();
        if p[23..25] == 1002u16.to_le_bytes() {
            break p;
        }
    };
    let monster = u32::from_le_bytes([monster[5], monster[6], monster[7], monster[8]]);
    // Too far at first: the client walks up when told so.
    a.attack(monster).await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        assert!(tokio::time::Instant::now() < deadline, "the monster does not die");
        // It may wander off without a word; players click again then.
        let news = tokio::time::timeout(Duration::from_secs(2), a.connection.expect(&[0x0139, 0x0080])).await;
        let Ok(p) = news else {
            a.attack(monster).await.unwrap();
            continue;
        };
        let p = p.unwrap();
        if id_of(&p) == 0x0080 && p[2..6] == monster.to_le_bytes() && p[6] == 1 {
            break;
        }
        if id_of(&p) == 0x0139 {
            let to = Pos::new(u16::from_le_bytes([p[6], p[7]]), u16::from_le_bytes([p[8], p[9]]));
            a.walk(to).await.unwrap();
            tokio::time::sleep(Duration::from_millis(600)).await;
            a.attack(monster).await.unwrap();
        }
    }

    // What the database holds after leaving is what was there.
    let account = a.login.account_id;
    drop(a);
    let again = game.rejoin(0).await;
    drop(again);
    let saved = loop {
        let saved = game.db.load(account, 0).await.unwrap().unwrap();
        if saved.character.zeny == 12345 {
            break saved;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!((saved.character.base_level, saved.character.map.as_str()), (98, "prt_fild08"));
    assert!(saved.character.stats[4] > 50);
    assert_eq!(saved.home_map, "prontera");
    let held: Vec<_> = saved.inventory.iter().flatten().map(|s| (s.item, s.amount, s.worn)).collect();
    assert_eq!(held[..4], [(1201, 1, 2), (2301, 1, 16), (1201, 1, 0), (501, 7, 0)], "{held:?}");
    game.server.stop().await.unwrap();
}

/// A shop stays when its owner leaves and the server starts again.
#[tokio::test(flavor = "multi_thread")]
async fn shops_go_on_without_their_owner() {
    const BUYING_STORE: u16 = 2535;
    const JELLOPY: u32 = 909;
    let mut game = game(2).await;
    for i in 0..2 {
        assert!(game.db.set_group(&game.user(i), 99).await.unwrap());
    }
    let mut buyer = game.join(0).await;
    for command in ["@job 5", "@zeny 5000", "@item 909 1", "@item 6377 5"] {
        buyer.say(command).await.unwrap();
    }
    let account = buyer.login.account_id;
    drop(buyer);
    // Written when the player left. The last skill needs the others.
    let mut saved = loop {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let saved = game.db.load(account, 0).await.unwrap().unwrap();
        if saved.character.zeny == 5000 {
            break saved;
        }
    };
    let merchant = [(1, 9), (36, 10), (37, 10), (38, 10), (39, 10), (40, 1), (41, 10), (BUYING_STORE, 1)];
    saved.skills = merchant.map(|(id, level)| Skill { id, level, flag: 0 }).into();
    let changes = Changes { players: vec![saved], records: Vec::new() };
    game.db.save(&changes, &Default::default()).await.unwrap();

    let mut buyer = game.rejoin(0).await;
    buyer.say("@warp prt_fild08 170 370").await.unwrap();
    buyer.map_change().await.unwrap();
    buyer.loaded().await.unwrap();
    buyer.connection.expect(&[0x0b0b]).await.unwrap();
    let cast = Writer::fixed(0x0438).u16(1).u16(BUYING_STORE).u32(account).finish();
    buyer.connection.send(&cast).await.unwrap();
    buyer.connection.expect(&[0x0810]).await.unwrap();
    let open = Writer::variable(0x0811).u32(1000).u8(1).text(b"I buy", 80).u32(JELLOPY).u16(5).u32(100).finish();
    buyer.connection.send(&open).await.unwrap();
    buyer.connection.expect(&[0x0813]).await.unwrap();
    buyer.say("@autotrade").await.unwrap();
    buyer.connection.expect(&[0x0081]).await.unwrap();
    buyer.connection.closed().await.unwrap();
    drop(buyer);

    // The seller finds the shop, before and after a restart.
    for amount in [2_u16, 3] {
        let mut seller = game.rejoin(1).await;
        if amount == 2 {
            seller.say("@item 909 10").await.unwrap();
            seller.say("@warp prt_fild08 171 371").await.unwrap();
            seller.map_change().await.unwrap();
            seller.loaded().await.unwrap();
        }
        let sign = seller.connection.expect(&[0x0814]).await.unwrap();
        assert_eq!(sign[2..6], account.to_le_bytes());
        seller.connection.send(&Writer::fixed(0x0817).u32(account).finish()).await.unwrap();
        let list = seller.connection.expect(&[0x0818]).await.unwrap();
        let store = u32::from_le_bytes(list[8..12].try_into().unwrap());
        // A novice's first items are a knife and a shirt.
        let sell = Writer::variable(0x0819).u32(account).u32(store).u16(4).u32(JELLOPY).u16(amount).finish();
        seller.connection.send(&sell).await.unwrap();
        seller.connection.expect(&[0x081c]).await.unwrap();
        drop(seller);
        if amount == 2 {
            game = game.restart().await;
        }
    }
    // All five are there, so the shop closed.
    game.rejoin(0).await;
    game = game.restart().await;
    let count = |s: &Saved| s.inventory.iter().flatten().filter(|s| s.item == JELLOPY).map(|s| s.amount).sum::<u16>();
    let bought = game.db.load(account, 0).await.unwrap().unwrap();
    assert_eq!((count(&bought), bought.character.zeny), (6, 4500));
    assert!(game.db.records().await.unwrap().iter().all(|r| r.kind != "autotrade" || r.data.is_none()));
    game.server.stop().await.unwrap();
}

/// The goal of milestone 3: a mod adds a command, a drop, a script command and
/// an NPC without a rebuild of the server.
#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_works_on_a_real_server() {
    let game = game_with(2, &["lucky-drops"]).await;
    let mut a = game.join(0).await;
    a.connection.expect(&[0x00bd]).await.unwrap();
    a.say("@luck").await.unwrap();
    let answer = a.connection.expect(&[0x008e]).await.unwrap();
    let expected = format!("{}, level 1: 0 kills, 10 until a lucky one.\0", game.name(0));
    assert_eq!(String::from_utf8_lossy(&answer[4..]), expected);
    drop(a);

    assert!(game.db.set_group(&game.user(1), 99).await.unwrap());
    let mut b = game.join(1).await;
    b.connection.expect(&[0x00bd]).await.unwrap();
    b.say("@warp prontera 150 183").await.unwrap();
    b.map_change().await.unwrap();
    b.loaded().await.unwrap();
    let lou = loop {
        let p = b.connection.expect(&[0x09ff]).await.unwrap();
        if p.windows(9).any(|w| w == b"Lucky Lou") {
            break u32::from_le_bytes([p[5], p[6], p[7], p[8]]);
        }
    };
    b.talk_to(lou).await.unwrap();
    b.connection.expect(&[0x00b4]).await.unwrap();
    let said = b.connection.expect(&[0x00b4]).await.unwrap();
    assert!(said.windows(8).any(|w| w == b"After 10"), "{:?}", String::from_utf8_lossy(&said));
    b.close(lou).await.unwrap();

    b.say("@reloadplugins").await.unwrap();
    let answer = b.connection.expect(&[0x008e]).await.unwrap();
    assert!(answer[4..].starts_with(b"Reloaded: lucky-drops"), "{:?}", String::from_utf8_lossy(&answer));
    b.say("@luck").await.unwrap();
    b.connection.expect(&[0x008e]).await.unwrap();
    game.server.stop().await.unwrap();
}

/// Sends a form as the client does and returns the status and the answer.
async fn post(game: &Game, path: &str, fields: &[(&str, &[u8])]) -> (u16, Vec<u8>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut body = Vec::new();
    for (name, value) in fields {
        body.extend(format!("--edge\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n").bytes());
        body.extend(*value);
        body.extend(b"\r\n");
    }
    body.extend(b"--edge--\r\n");
    let head = format!(
        "POST {path} HTTP/1.1\r\nHost: x\r\nContent-Type: multipart/form-data; boundary=edge\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    let mut stream = tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, game.server.ports.web)).await.unwrap();
    stream.write_all(&[head.into_bytes(), body].concat()).await.unwrap();
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await.unwrap();
    let end = answer.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let status = std::str::from_utf8(&answer[9..12]).unwrap().parse().unwrap();
    (status, answer[end + 4..].to_vec())
}

async fn get(port: u16, path: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await.unwrap();
    stream.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    answer
}

#[tokio::test(flavor = "multi_thread")]
async fn metrics_have_a_port_of_their_own() {
    let game = game(1).await;
    assert_eq!(game.server.ports.metrics, None);
    let game = game.restart_with(Config { metrics_port: Some(0), ..config(Grants::new()) }).await;
    let port = game.server.ports.metrics.unwrap();
    let number = |page: &str, name: &str| -> f64 {
        let line = page.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix(' '));
        line.unwrap_or_else(|| panic!("no {name} in {page}")).parse().unwrap()
    };
    let page = get(port, "/metrics").await;
    assert!(page.starts_with("HTTP/1.1 200") && page.contains("text/plain; version=0.0.4"), "{page}");
    assert_eq!(number(&page, "rusthena_players"), 0.0);

    let player = game.join(0).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let page = get(port, "/metrics").await;
    assert_eq!(number(&page, "rusthena_players"), 1.0);
    assert_eq!(number(&page, "rusthena_map_players{map=\"prontera\"}"), 1.0);
    let ticks = |page: &str| number(page, "rusthena_map_tick_seconds_count{map=\"prontera\"}");
    assert!(ticks(&page) > 5.0 && number(&page, "rusthena_map_tick_seconds_sum{map=\"prontera\"}") > 0.0);
    assert!((0..4).all(|w| number(&page, &format!("rusthena_worker_tick_seconds_count{{worker=\"{w}\"}}")) > 0.0));
    assert!(number(&page, "rusthena_uptime_seconds") > 0.4);
    let before = number(&page, "rusthena_save_seconds_count");

    drop(player);
    let mut page = String::new();
    for _ in 0..100 {
        page = get(port, "/metrics").await;
        if number(&page, "rusthena_players") == 0.0 && number(&page, "rusthena_database_queue") == 0.0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(number(&page, "rusthena_save_seconds_count") > before, "{page}");
    for name in ["players", "database_queue", "failed_saves_total", "unsaved_total", "panics_total"] {
        assert_eq!(number(&page, &format!("rusthena_{name}")), 0.0, "{page}");
    }
    // Each kind of number is explained once.
    let mut kinds: Vec<_> = page.lines().filter(|l| l.starts_with("# TYPE")).collect();
    let all = kinds.len();
    kinds.sort_unstable();
    kinds.dedup();
    assert_eq!(kinds.len(), all);

    // Nothing else is there, and players do not find it at their port.
    assert!(get(port, "/").await.starts_with("HTTP/1.1 404"));
    assert!(get(game.server.ports.web, "/metrics").await.starts_with("HTTP/1.1 404"));
    game.server.stop().await.unwrap();
    assert!(tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn emblems_settings_and_party_searches_go_over_http() {
    let game = game(2).await;
    let mut people = Vec::new();
    for i in 0..2 {
        let login = login(game.address, &game.user(i), PASSWORD).await.unwrap().unwrap();
        let mut c = enter_characters(&login).await.unwrap();
        create_character(&mut c, &game.name(i), 0).await.unwrap();
        let id = game.db.characters(login.account_id).await.unwrap()[0].character.id;
        people.push((login.account_id.to_string(), login.token, id, c));
    }
    let [(a, a_token, a_id, _a), (b, b_token, b_id, b_connection)] = <[_; 2]>::try_from(people).ok().unwrap();
    let (guild, a_gid, b_gid) = (game.tag, a_id.to_string(), b_id.to_string());
    let gdid = guild.to_string();
    let record = |kind: &str, data: Option<String>| {
        let records = vec![Record { kind: kind.into(), id: guild, data: data.map(Into::into) }];
        Changes { players: vec![], records }
    };
    let members = format!(r#"{{"member":[{{"char_id":{a_id},"leader":1}},{{"char_id":{b_id}}}]}}"#);
    for kind in ["guild", "party"] {
        game.db.save(&record(kind, Some(members.clone())), &Default::default()).await.unwrap();
    }
    let from_a: [(&str, &[u8]); 3] = [("AID", a.as_bytes()), ("AuthToken", a_token.as_bytes()), ("WorldName", b"W")];
    let from_b: [(&str, &[u8]); 3] = [("AID", b.as_bytes()), ("AuthToken", b_token.as_bytes()), ("WorldName", b"W")];
    let with = |who: &[(&'static str, &[u8])], more: &[(&'static str, &[u8])]| -> Vec<(&'static str, Vec<u8>)> {
        who.iter().chain(more).map(|(name, value)| (*name, value.to_vec())).collect()
    };
    let ask = async |path: &str, fields: Vec<(&'static str, Vec<u8>)>| {
        let fields: Vec<_> = fields.iter().map(|(name, value)| (*name, &value[..])).collect();
        let (status, body) = post(&game, path, &fields).await;
        (status, String::from_utf8_lossy(&body).into_owned())
    };
    let json = |text: &str| serde_json::from_str::<serde_json::Value>(text).unwrap();

    // Emblems: only from the leader, with the right token.
    let picture: [(&str, &[u8]); 3] = [("GDID", gdid.as_bytes()), ("ImgType", b"GIF"), ("Img", b"GIF89a one")];
    assert_eq!(ask("/emblem/download", with(&from_b, &picture[..1])).await.0, 404);
    assert_eq!(ask("/emblem/upload", with(&from_b, &picture)).await.0, 400);
    let stolen: [(&str, &[u8]); 2] = [("AID", a.as_bytes()), ("AuthToken", b_token.as_bytes())];
    assert_eq!(ask("/emblem/upload", with(&stolen, &picture)).await.0, 400);
    assert_eq!(ask("/emblem/upload", with(&from_a[..1], &picture)).await.0, 400);
    for version in 1..3 {
        let (status, answer) = ask("/emblem/upload", with(&from_a, &picture)).await;
        assert_eq!((status, &json(&answer)["version"]), (200, &version.into()));
    }
    assert_eq!(ask("/emblem/download", with(&from_b, &picture[..1])).await, (200, "GIF89a one".into()));

    // Settings of the account and of a character, which has to be one's own.
    let set = |data: &'static str| -> [(&'static str, &[u8]); 1] { [("data", data.as_bytes())] };
    assert_eq!(json(&ask("/userconfig/load", with(&from_a, &[])).await.1), json(r#"{"Type":1}"#));
    ask("/userconfig/save", with(&from_a, &set(r#"{"k":{"a":1,"b":2}}"#))).await;
    ask("/userconfig/save", with(&from_a, &set(r#"{"k":{"b":null}}"#))).await;
    let kept = ask("/userconfig/load", with(&from_a[..1], &[])).await;
    assert_eq!(json(&kept.1), json(r#"{"Type":1,"k":{"a":1}}"#));
    for (gid, status) in [(&a_gid, 200), (&b_gid, 400)] {
        let fields = [("GID", gid.as_bytes()), ("data", br#"{"x":[1]}"#), ("Type", b"1")];
        for path in ["/charconfig/save", "/charconfig/load", "/MerchantStore/save", "/MerchantStore/load"] {
            assert_eq!(ask(path, with(&from_a, &fields)).await.0, status, "{path}");
        }
    }

    // Parties are shown while their leader is logged in.
    let entry = |gid| -> [(&'static str, &[u8]); 6] {
        [("GID", gid), ("Type", b"2"), ("Healer", b"1"), ("MinLV", b"1"), ("MaxLV", b"99"), ("Memo", b"to Glast Heim")]
    };
    assert_eq!(ask("/party/add", with(&from_a, &entry(b_gid.as_bytes()))).await.0, 400);
    assert_eq!(ask("/party/add", with(&from_b, &entry(b_gid.as_bytes()))).await.0, 400);
    assert_eq!(ask("/party/add", with(&from_a, &entry(a_gid.as_bytes()))).await.0, 200);
    let list = json(&ask("/party/list", with(&from_b, &[("page", b"1")])).await.1);
    assert_eq!((&list["totalPage"], &list["data"][0]["Healer"]), (&1.into(), &1.into()));
    assert_eq!(list["data"][0]["CharName"], game.name(0));
    let wanted = [("MinLV", &b"1"[..]), ("MaxLV", b"99"), ("Memo", b"Glast"), ("Tanker", b"1")];
    assert_eq!(json(&ask("/party/search", with(&from_b, &wanted)).await.1)["totalPage"], 0);
    assert_eq!(json(&ask("/party/search", with(&from_b, &wanted[..3])).await.1)["totalPage"], 1);

    // Nothing works once the account is logged out, nor for unknown paths.
    assert_eq!(ask("/etc/passwd", with(&from_a, &[])).await.0, 404);
    drop(b_connection);
    let mut out = false;
    for _ in 0..100 {
        out = out || ask("/party/list", with(&from_b, &[])).await.0 == 400;
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(out, "the token outlives the connection");
    for kind in ["guild", "party"] {
        game.db.save(&record(kind, None), &Default::default()).await.unwrap();
    }
    game.server.stop().await.unwrap();
}

/// Waits for a line in the chat with these words.
async fn hears(player: &mut Player, words: &str) -> String {
    loop {
        let packet = player.connection.expect(&[0x008e]).await.unwrap_or_else(|e| panic!("no {words:?}: {e:#}"));
        let text = String::from_utf8_lossy(&packet[4..]).trim_end_matches('\0').to_owned();
        if text.contains(words) {
            return text;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn game_masters_manage_accounts() {
    let game = game(2).await;
    game.db.set_group(&game.user(0), 99).await.unwrap();
    let mut master = game.join(0).await;
    let mut other = game.join(1).await;
    let (id, name) = (other.login.account_id, game.name(1));
    let user = game.user(1);

    // Who is this?
    master.say("@accinfo Nobody%").await.unwrap();
    hears(&mut master, "No matches were found").await;
    master.say(&format!("@accinfo Hero{}%", game.tag)).await.unwrap();
    hears(&mut master, "following 2 results").await;
    let line = hears(&mut master, &name).await;
    assert_eq!(line, format!("[AID: {id}] {name} | Novice | Level: 1/1 | Online"));
    master.say(&format!("@accinfo {id}")).await.unwrap();
    hears(&mut master, &format!("User: {user} | GM Group: 0 | State: 0")).await;
    hears(&mut master, "a@a.com").await;
    hears(&mut master, "Last IP: 127.0.0.1").await;
    hears(&mut master, "logged in 1 times").await;
    hears(&mut master, &format!("{name} | Novice | Level: 1/1 | Online")).await;

    // Only who knows the old address may change it.
    let email = async |id: u32| game.db.account_info(id).await.unwrap().unwrap().email;
    let own = master.login.account_id;
    master.say("@email b@b.com new@example.com").await.unwrap();
    hears(&mut master, "Information sent").await;
    master.say("@email a@a.com new@example.com").await.unwrap();
    hears(&mut master, "Information sent").await;
    master.say("@email a@a.com other@example.com").await.unwrap();
    hears(&mut master, "Information sent").await;
    // Orders are done one after the other.
    master.say("@accinfo Nobody%").await.unwrap();
    hears(&mut master, "No matches").await;
    assert_eq!(email(own).await, "new@example.com");

    // One character is banned; the account may still log in.
    master.say(&format!("@charban +1h {name}")).await.unwrap();
    other.connection.closed().await.unwrap();
    let ticket = loop {
        // Free once the character is saved.
        match login(game.address, &user, PASSWORD).await.unwrap() {
            Ok(ticket) => break ticket,
            Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
        }
    };
    let mut c = enter_characters(&ticket).await.unwrap();
    assert_eq!(character_count(&mut c).await.unwrap(), 1);
    let banned = c.expect(&[0x020d]).await.unwrap();
    assert_eq!((banned.len(), &banned[4..8]), (28, &other.char_id.to_le_bytes()[..]));
    c.send(&Writer::fixed(0x0066).u8(0).finish()).await.unwrap();
    c.expect(&[0x006c]).await.unwrap();
    drop(c);
    master.say(&format!("@charunban {name}")).await.unwrap();
    hears(&mut master, "Sending request").await;
    let mut other = game.rejoin(1).await;

    // The whole account, for some time and for good.
    for (ban, free) in [("@ban +1h", "@unban"), ("@block", "@unblock")] {
        master.say(&format!("{ban} {name}")).await.unwrap();
        other.connection.closed().await.unwrap();
        hears(&mut master, "has been asked to").await;
        assert_eq!(id_of(&login(game.address, &user, PASSWORD).await.unwrap().unwrap_err()), 0x083e, "{ban}");
        master.say(&format!("{free} {name}")).await.unwrap();
        hears(&mut master, "has been asked to").await;
        other = game.rejoin(1).await;
    }
    master.say("@block Nobody").await.unwrap();
    hears(&mut master, "doesn't exist").await;
    game.server.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sex_change_is_kept() {
    let game = game(1).await;
    game.db.set_group(&game.user(0), 99).await.unwrap();
    let mut player = game.join(0).await;
    let id = player.login.account_id;
    let state = async || {
        let c = game.db.characters(id).await.unwrap().remove(0).character;
        (game.db.is_male(id).await.unwrap(), c.male, c.job)
    };
    // A bard becomes a dancer, first the character alone, then all of the account.
    for (command, expected) in [
        ("@job 19", (true, true, 19)),
        ("@changecharsex", (true, false, 20)),
        ("@changesex", (false, false, 20)),
        ("@changesex", (true, true, 19)),
    ] {
        player.say(command).await.unwrap();
        if command.starts_with("@job") {
            hears(&mut player, "job").await;
            continue;
        }
        player.connection.closed().await.unwrap();
        player = game.rejoin(0).await;
        assert_eq!(state().await, expected, "{command}");
    }
    game.server.stop().await.unwrap();
}
