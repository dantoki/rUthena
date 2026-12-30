//! Takes over a small rAthena database and plays on with it. Needs MariaDB:
//! skipped unless `RUSTHENA_TEST_DATABASE` is set. Its user has to be allowed to
//! create databases, as this one uses two of its own.

use std::net::Ipv4Addr;
use std::path::Path;
use std::time::Duration;

use rusthena_bot::{character_count, enter_characters, enter_world, login};
use rusthena_map::QuestState;
use rusthena_protocol::Pos;
use rusthena_script::{Value, VarRef, Vars};
use rusthena_server::config::{Config, Mode};
use rusthena_server::db::{Db, WebKey};
use rusthena_server::{Server, migrate, password};
use serde_json::{Value as Json, json};
use sqlx::mysql::{MySqlConnectOptions, MySqlConnection};
use sqlx::{AssertSqlSafe, ConnectOptions, Row};

const SCHEMA: &str = include_str!("migrate/main.sql");
const PLAYERS: &str = include_str!("migrate/players.sql");

struct Databases {
    admin: MySqlConnection,
    names: [String; 2],
    urls: [String; 2],
}

async fn run(db: &mut MySqlConnection, sql: String) {
    sqlx::raw_sql(AssertSqlSafe(sql)).execute(db).await.unwrap();
}

/// An rAthena database with this in it, and an empty one for us.
async fn databases(test: &str, players: &str) -> Option<Databases> {
    let Ok(url) = std::env::var("RUSTHENA_TEST_DATABASE") else {
        eprintln!("skipped: RUSTHENA_TEST_DATABASE is not set");
        return None;
    };
    let options: MySqlConnectOptions = url.parse().unwrap();
    let mut admin = options.connect().await.unwrap();
    let names = ["from", "to"].map(|end| format!("mig_{test}_{}_{end}", std::process::id()));
    for name in &names {
        run(&mut admin, format!("DROP DATABASE IF EXISTS {name}; CREATE DATABASE {name}")).await;
    }
    let mut source = options.clone().database(&names[0]).connect().await.unwrap();
    run(&mut source, SCHEMA.into()).await;
    run(&mut source, players.into()).await;
    let server = url.rsplit_once('/').unwrap().0;
    let urls = [&names[0], &names[1]].map(|name| format!("{server}/{name}"));
    Some(Databases { admin, names, urls })
}

impl Databases {
    async fn drop(mut self) {
        for name in &self.names {
            run(&mut self.admin, format!("DROP DATABASE {name}")).await;
        }
    }

    fn config(&self) -> Config {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        Config {
            mode: Mode::PreRenewal,
            database: self.urls[1].clone(),
            data: root.clone(),
            listen: Ipv4Addr::LOCALHOST.into(),
            login_port: 0,
            char_port: 0,
            map_port: 0,
            web_port: 0,
            workers: 2,
            plugin_folder: root.join("plugins"),
            ..Config::default()
        }
    }

    /// Every table of a database and what is in it.
    async fn checksum(&mut self, at: usize) -> Vec<(String, Option<i64>)> {
        let name = &self.names[at];
        let query = "SELECT CAST(table_name AS CHAR) FROM information_schema.tables WHERE table_schema = ?";
        let tables: Vec<String> = sqlx::query_scalar(query).bind(name).fetch_all(&mut self.admin).await.unwrap();
        let mut sums = Vec::new();
        for table in tables {
            let query = AssertSqlSafe(format!("CHECKSUM TABLE `{name}`.`{table}`"));
            let row = sqlx::query(query).fetch_one(&mut self.admin).await.unwrap();
            sums.push((table, row.try_get(1).unwrap()));
        }
        sums.sort();
        sums
    }
}

async fn record(db: &Db, kind: &str, id: u32) -> Json {
    let all = db.records().await.unwrap();
    let found = all.iter().find(|r| r.kind == kind && r.id == id).unwrap_or_else(|| panic!("no {kind} {id}"));
    serde_json::from_str(found.data.as_deref().unwrap()).unwrap()
}

fn number(vars: &Vars, name: &str, index: u32) -> i64 {
    vars.get(VarRef::named(name, index, 0)).as_int()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_moves_to_rusthena() {
    let Some(mut databases) = databases("all", PLAYERS).await else { return };
    let before = databases.checksum(0).await;
    let config = databases.config();
    let report = migrate::run(&config, &databases.urls[0], false).await.unwrap();
    assert_eq!(databases.checksum(0).await, before, "rAthena's database was changed");
    let text = report.text(usize::MAX);
    for (what, count) in [
        ("accounts", 5),
        ("characters", 4),
        ("parties", 1),
        ("guilds", 1),
        ("letters", 1),
        ("auctions", 1),
        ("sales of the cash shop", 1),
        ("pets", 2),
    ] {
        assert_eq!(report.taken(what), count, "{what}");
    }
    for told in [
        "toohigh (4294967295)",
        "PLAYER is now PLAYER_2000003",
        "Nobodys (150004)",
        "Same Place is now in place 1",
        "Same Place (job 9999)",
        "Same Place (old_custom)",
        "Second (nowhere)",
        "Second: `int` was 300 and is now 255",
        "Second: `zeny` was 4294967295 and is now 2147483647",
        "Second: `status_point` was 70000 and is now 65535",
        "501 of Master Smith, had 40000",
        "4000000000 of Second",
        "1 items in inventories of Second",
        "Zoë",
        "Empty (8)",
        "Ghosts (4)",
        "castle 1 of guild 4",
        "from Second to Gone, 7 zeny, 0 items",
        "\"#wrong\" of Master Smith",
        "Second (clan 9)",
        "Same Place (3)",
    ] {
        assert!(text.contains(told), "{told:?} is not in\n{text}");
    }

    let db = Db::open(&config.database).await.unwrap();
    let account = async |name: &str| db.account(name).await.unwrap().unwrap();
    let opens = async |name: &str, password: &str| {
        password::verify(password.into(), Some(account(name).await.password_hash)).await.unwrap()
    };
    assert!(opens("admin", "secret1").await && opens("Player", "secret1").await);
    assert!(opens("PLAYER_2000003", "other pass").await && !opens("expired", "").await);
    let banned = account("banned").await;
    assert!(banned.blocked && banned.banned_until == 4_000_000_000 && account("expired").await.blocked);
    assert_eq!(db.secrets(2_000_000).await.unwrap().birth_date, "900517");
    assert!(db.secrets(2_000_002).await.unwrap().pin_hash.is_none());

    let smith = db.load(2_000_000, 0).await.unwrap().unwrap();
    let c = &smith.character;
    assert_eq!((c.id, c.job, c.base_level, c.base_exp, c.zeny), (150_000, 10, 99, 1_234_567_890_123, 2_147_483_647));
    assert_eq!((c.hp, c.party, c.guild, c.effect_state, c.stats), (8000, 7, 3, 0, [99, 1, 1, 1, 80, 1]));
    assert_eq!((smith.home_map.as_str(), smith.home), ("geffen", Pos::new(119, 59)));
    assert_eq!(smith.group, 99);
    let knife = smith.inventory[0].as_ref().unwrap();
    assert_eq!((knife.item, knife.worn, knife.refine, knife.cards), (1201, 2, 7, [4001, 0, 0, 4002]));
    assert_eq!((knife.options[0], knife.bound, knife.grade, knife.unique), ((1, -50, 3), 4, 2, 644_245_094_400_017));
    let shirt = smith.inventory[2].as_ref().unwrap();
    assert!(!shirt.identified && shirt.damaged && shirt.expires == 2_000_000_000);
    assert_eq!(smith.inventory[1].as_ref().unwrap().amount, 30_000);
    assert_eq!((smith.cart.len(), smith.storage[0].as_ref().unwrap().amount), (1, 500));
    let skills: Vec<_> = smith.skills.iter().map(|s| (s.id, s.level, s.flag)).collect();
    assert_eq!(skills, [(1, 9, 0), (110, 5, 0), (142, 1, 3)]);
    assert_eq!(
        (smith.quests[1].id, smith.quests[1].state, smith.quests[1].counts[0]),
        (60_001, QuestState::Active, 12)
    );
    assert_eq!(
        (smith.effects.as_slice(), smith.cooldowns.as_slice()),
        (&[[12, 600_000, 10, 0, 0, 0]][..], &[(110, 60_000)][..])
    );
    assert_eq!((number(&smith.vars, "my_quest", 0), number(&smith.vars, "my_list", 7)), (5, -9));
    assert_eq!(smith.vars.get(VarRef::named("my_name$", 0, 0)), Value::text("it's \"me\""));
    for (name, value) in [("#CASHPOINTS", 1500), ("#BANKVAULT", 2_000_000_000), ("##votes", 8)] {
        assert_eq!(number(&smith.account_vars, name, 0), value, "{name}");
    }
    let known = &smith.status["character"];
    assert_eq!(known["friends"], json!([{ "char_id": 150_001, "account_id": 2_000_001, "name": "Second" }]));
    assert_eq!(known["hotkeys"][0], json!({ "id": 110, "lv": 5, "type": 1 }));
    assert_eq!(
        (&known["pet_id"], &known["mer_id"], &known["clan_id"], &known["manner"]),
        (&json!(21), &json!(41), &json!(1), &json!(-5))
    );
    let vars = db.server_vars().await.unwrap();
    assert_eq!(number(&vars, "$event", 0), 42);
    assert_eq!(vars.get(VarRef::named("$winner$", 3, 0)), Value::text("Second"));

    // What did not fit is with the account.
    let second = db.load(2_000_001, 2).await.unwrap().unwrap();
    assert_eq!((second.inventory.len(), second.storage.len()), (100, 1));
    assert!(second.inventory.iter().flatten().all(|item| item.worn == 0));
    assert_eq!(db.deletion(150_001).await.unwrap(), 1_900_000_000);

    let guild = record(&db, "guild", 3).await;
    assert_eq!((&guild["member"][0]["char_id"], &guild["member"][1]["position"]), (&json!(150_000), &json!(1)));
    assert_eq!((&guild["skill"][4]["lv"], &guild["position"][0]["mode"]), (&json!(2), &json!(273)));
    assert_eq!((guild["emblem_data"].as_str(), &guild["alliance"]), (Some("x\u{9c}\0\u{ff}\0A"), &json!([])));
    let web = [WebKey::new("emblem", 3, 0, 0), WebKey::new("shop", 2_000_000, 150_000, 1)];
    assert_eq!(db.web_get(&web[0]).await.unwrap(), Some((4, b"BM\0\xff".to_vec())));
    assert_eq!(db.web_get(&web[1]).await.unwrap(), Some((1, br#"{"shop":2}"#.to_vec())));
    assert!(text.contains("4 emblems and settings"), "{text}");
    // Midnight wherever the database server is.
    let change = guild["last_leader_change"].as_i64().unwrap() - 1_767_225_600;
    assert!(change.abs() <= 14 * 3600, "{change}");
    let done = record(&db, "achievements", 150_000).await["list"][0]["completed"].as_i64().unwrap();
    assert!((1_770_000_000..1_770_200_000).contains(&done), "{done}");
    assert!(!text.contains("missing in this version"), "{text}");
    assert_eq!(record(&db, "guild_storage", 3).await["u"]["items_guild"][0]["refine"], 4);
    assert_eq!(record(&db, "castle", 0).await["guild_id"], 3);
    assert_eq!(record(&db, "homunculus", 31).await["exp"], 5_000_000_000u64);
    assert_eq!(record(&db, "mailbox", 150_000).await, json!({ "ids": [1] }));
    assert_eq!(record(&db, "mail", 1).await["item"][1]["amount"], 5);
    assert_eq!(record(&db, "sale", 512).await["amount"], json!(30));
    let auction = record(&db, "auction", 1).await;
    assert_eq!((&auction["seller_id"], &auction["item"]["nameid"]), (&json!(150_000), &json!(1201)));
    assert_eq!((&auction["item"]["amount"], &auction["price"]), (&json!(1), &json!(300)));
    assert_eq!(record(&db, "fame", 1).await["list"][0][0]["fame"], 900);

    // Only once, and never into rAthena's own database.
    let again = migrate::run(&config, &databases.urls[0], false).await.err().unwrap().to_string();
    assert!(again.contains("not empty"), "{again}");
    let own = Config { database: databases.urls[0].clone(), ..config.clone() };
    let refused = migrate::run(&own, &databases.urls[0], false).await.err().unwrap().to_string();
    assert!(refused.contains("rAthena's own"), "{refused}");
    assert_eq!(databases.checksum(0).await, before);

    // The game itself: with the password known only as MD5, and the old PIN.
    let server = Server::start(config, db).await.unwrap();
    let db = server.db();
    let address = (Ipv4Addr::LOCALHOST, server.ports.login).into();
    let wrong = login(address, "Player", "5ebe2294ecd0e0f08eab7690d2a6ee69").await.unwrap();
    assert!(wrong.is_err());
    assert!(password::is_outdated(&account_hash(&db, "Player").await));
    let ticket = login(address, "Player", "secret1").await.unwrap().unwrap();
    let normal = account_hash(&db, "Player").await;
    assert!(!password::is_outdated(&normal));
    assert!(password::verify("secret1".into(), Some(normal)).await.unwrap());
    let mut characters = enter_characters(&ticket).await.unwrap();
    assert_eq!(character_count(&mut characters).await.unwrap(), 2);
    drop(characters);

    let ticket = login(address, "admin", "secret1").await.unwrap().unwrap();
    let characters = enter_characters(&ticket).await.unwrap();
    let mut player = enter_world(&ticket, characters, "Master Smith", 0).await.unwrap();
    assert_eq!((player.map.as_str(), player.pos), ("prontera", Pos::new(156, 191)));
    player.loaded().await.unwrap();
    // The guild: its number, level 50, and the name behind the other numbers.
    let guild = player.connection.expect(&[0x0b7b]).await.unwrap();
    assert_eq!((&guild[2..10], &guild[46..53]), (&[3, 0, 0, 0, 50, 0, 0, 0][..], &b"Smiths\0"[..]));
    tokio::time::sleep(Duration::from_secs(2)).await;
    drop(player);
    server.stop().await.unwrap();

    // The rules understood all of it, or it would be gone now.
    let after = db.load(2_000_000, 0).await.unwrap().unwrap();
    assert_eq!(
        (&after.inventory[..3], &after.cart, &after.storage),
        (&smith.inventory[..3], &smith.cart, &smith.storage)
    );
    assert_eq!((after.character.party, after.character.guild, after.character.zeny), (7, 3, 2_147_483_647));
    assert_eq!((&after.account_vars, after.quests.len()), (&smith.account_vars, 2));
    let kept = &after.status["character"];
    for field in ["friends", "fame", "partner_id", "clan_id", "pet_id", "mer_id", "manner", "arch_faith"] {
        assert_eq!(kept[field], known[field], "{field}");
    }
    assert_eq!((&kept["hotkeys"][0], &kept["memo_point"][0]), (&known["hotkeys"][0], &known["memo_point"][0]));
    assert_eq!(record(&db, "guild", 3).await["member"][1]["char_id"], 150_001);
    assert_eq!(record(&db, "party", 7).await["member"][1]["char_id"], 150_001);
    databases.drop().await;
}

async fn account_hash(db: &Db, name: &str) -> String {
    db.account(name).await.unwrap().unwrap().password_hash
}

/// A problem on the way leaves nothing behind.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_in_use_or_a_strange_database_is_refused() {
    let Some(databases) = databases("no", "UPDATE login SET sex = 'S'").await else { return };
    let config = databases.config();
    let mut source = databases.urls[0].parse::<MySqlConnectOptions>().unwrap().connect().await.unwrap();
    run(&mut source, "INSERT INTO `char` (name, online, sex) VALUES ('Here', 1, 'M')".into()).await;
    let error = migrate::run(&config, &databases.urls[0], false).await.err().unwrap().to_string();
    assert!(error.contains("1 characters are online"), "{error}");
    // The empty one is not rAthena's.
    let error = migrate::run(&config, &databases.urls[1], false).await.err().unwrap().to_string();
    assert!(error.contains("not a database of rAthena"), "{error}");
    let report = migrate::run(&config, &databases.urls[0], true).await.unwrap();
    assert_eq!((report.taken("accounts"), report.taken("characters")), (0, 0));
    databases.drop().await;
}
