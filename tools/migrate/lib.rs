//! `rusthena migrate`: takes over the database of an rAthena server. That one is
//! only read. Ours must be empty, and gets everything or nothing.

mod groups;
mod people;
mod source;
mod web;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use anyhow::{Context, anyhow, bail, ensure};
use rusthena_data::{Extra, GameData, Source as Data};
use rusthena_map::{Record, Saved, cells};
use rusthena_script::Vars;
use sqlx::mysql::{MySqlConnectOptions, MySqlConnection};
use sqlx::query_builder::Separated;
use sqlx::{ConnectOptions, Connection, MySql, QueryBuilder};
use tracing::info;

use groups::Groups;
use people::{Account, Hero, NAME};
use rusthena_common::config::Config;
use rusthena_common::db::{self, Claim, Db};
use rusthena_common::password;
use rusthena_import as import;
use source::Source;
use web::Web;

/// What the game knows, to find out what it does not.
struct Known {
    data: GameData,
    maps: HashSet<String>,
    slots: u8,
}

/// Parts of accounts and items that Rusthena has no place for. Too many have them
/// to name each owner.
const NEVER: &str = "web logins, marks for favourite items and for the second set of equipment";

/// What was taken over, and what was not.
#[derive(Default)]
pub struct Report {
    counts: Vec<(String, usize)>,
    changed: BTreeMap<String, Vec<String>>,
    lost: BTreeMap<String, Vec<String>>,
}

impl Report {
    fn count(&mut self, what: &str, count: usize) {
        self.counts.push((what.to_owned(), count));
    }

    /// Something was taken over in another way than it was.
    fn note(&mut self, what: impl Into<String>, who: impl Into<String>) {
        self.changed.entry(what.into()).or_default().push(who.into());
    }

    /// Something, or a part of it, was not taken over.
    fn lost(&mut self, what: impl Into<String>, who: impl Into<String>) {
        self.lost.entry(what.into()).or_default().push(who.into());
    }

    /// How many of something were taken over.
    pub fn taken(&self, what: &str) -> usize {
        self.counts.iter().filter(|(name, _)| name == what).map(|(_, count)| count).sum()
    }

    /// The whole report, with at most this many names for each problem.
    pub fn text(&self, names: usize) -> String {
        let mut text = "Taken over:\n".to_owned();
        self.counts.iter().for_each(|(what, count)| text += &format!("  {count:>9} {what}\n"));
        for (title, problems) in
            [("Taken over with changes", &self.changed), ("Not taken over, or only in part", &self.lost)]
        {
            if problems.is_empty() {
                continue;
            }
            text += &format!("{title}:\n");
            for (what, who) in problems {
                text += &format!("  {what} ({}): {}", who.len(), who[..who.len().min(names)].join(", "));
                if who.len() > names {
                    text += &format!(", and {} more", who.len() - names);
                }
                text.push('\n');
            }
        }
        text + &format!("Never taken over: {NEVER}\n")
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text(20))
    }
}

/// `from` is the address of rAthena's database. With `online`, characters who
/// are marked as online do not matter.
pub async fn run(config: &Config, from: &str, online: bool) -> anyhow::Result<Report> {
    ensure!(config.database != "memory", "this needs a real database; set `database` in the config");
    let mut report = Report::default();
    let mut source = Source::open(from).await?;
    let (db, _claim) = target(&config.database).await?;
    info!("reading the game's data");
    let known = known(config).await?;

    info!("reading rAthena's database");
    let now = rusthena_common::now();
    let playing = source.all("char", "", "WHERE online <> 0").await?.len();
    ensure!(
        playing == 0 || online,
        "{playing} characters are online. Stop rAthena first, or items could exist twice. \
         If it is not running, add --ignore-online"
    );
    let mut accounts = people::accounts(&mut source, now, &mut report).await?;
    let mut heroes = people::heroes(&mut source, &mut accounts, &known, &mut report).await?;
    let groups = Groups::read(&mut source).await?;
    let web = Web::read(&mut source).await?;
    let vars = groups::server_vars(&mut source, &mut report).await?;
    for (table, count) in source.left_over().await? {
        report.lost("tables Rusthena has no use for", format!("{table} ({count} entries)"));
    }
    for name in source.missing() {
        report.note("missing in this version of rAthena, so taken as empty", name);
    }

    accounts = tokio::task::spawn_blocking(move || hash_all(accounts)).await??;

    info!("writing");
    let Db::MariaDb(pool) = &db else { bail!("this needs a real database") };
    // Numbers that rAthena gave out once are not used again: forged items and
    // more still name characters who are gone. This cannot be undone, and does
    // no harm if the rest fails.
    let mut connection = pool.acquire().await?;
    for (table, last) in [("accounts", source.last("login")), ("characters", source.last("char"))] {
        let mut query = QueryBuilder::<MySql>::new("ALTER TABLE ");
        query.push(table).push(" AUTO_INCREMENT = ").push((last + 1).to_string());
        query.build().execute(&mut *connection).await?;
    }
    let mut tx = connection.begin().await?;
    write_accounts(&mut tx, &mut accounts, &mut report).await?;
    write_names(&mut tx, &mut heroes, &mut report).await?;
    let names: HashMap<u32, (u32, String)> =
        heroes.iter().map(|h| (h.id(), (h.saved.character.account_id, h.name()))).collect();
    let records = groups.records(&mut heroes, &known, &mut report);
    let nobody = Saved::default();
    for hero in &mut heroes {
        hero.finish(&names);
        // Next to nobody, everything about the character is new.
        let written = db::save_player(&mut tx, &hero.saved, Some(&nobody)).await;
        written.with_context(|| format!("writing {} ({})", hero.name(), hero.id()))?;
    }
    write_records(&mut tx, &records).await?;
    let settings = web
        .write(&mut tx, |kind, owner, character| match kind {
            "emblem" => records.iter().any(|r| r.kind == "guild" && r.id == owner),
            "user" => accounts.iter().any(|a| a.id == owner),
            _ => names.get(&character).is_some_and(|(account, _)| *account == owner),
        })
        .await?;
    db::save_vars(&mut tx, "server_variables", 0, &vars, Some(&Vars::default())).await?;
    tx.commit().await?;
    report.counts.insert(0, ("accounts".into(), accounts.len()));
    report.counts.insert(1, ("characters".into(), heroes.len()));
    report.counts.push(("emblems and settings of the web server".into(), settings));
    Ok(report)
}

/// Our database, with its tables made. Refuses one that is in use.
async fn target(url: &str) -> anyhow::Result<(Db, Claim)> {
    // Looked at first, as opening it already creates tables.
    let options: MySqlConnectOptions = url.parse().context("`database` in the config is not valid")?;
    let mut connection = options.connect().await.context("connecting to our database")?;
    let query = "SELECT COUNT(*) FROM information_schema.tables \
                 WHERE table_schema = DATABASE() AND table_name IN ('login', 'char')";
    let theirs: i64 = sqlx::query_scalar(query).fetch_one(&mut connection).await?;
    connection.close().await?;
    ensure!(
        theirs == 0,
        "`database` in the config is rAthena's own database. Rusthena needs one for itself; create an empty one"
    );
    let db = Db::open(url).await?;
    let claim = db.claim().await?;
    let Db::MariaDb(pool) = &db else { bail!("this needs a real database") };
    for table in ["accounts", "characters", "records", "server_variables"] {
        let mut query = QueryBuilder::<MySql>::new("SELECT COUNT(*) FROM ");
        let count: i64 = query.push(table).build_query_scalar().fetch_one(pool).await?;
        ensure!(
            count == 0,
            "our database is not empty: `{table}` has {count} entries. Nothing was changed. \
             Taking over rAthena's needs a new, empty database"
        );
    }
    Ok((db, claim))
}

async fn known(config: &Config) -> anyhow::Result<Known> {
    let (mode, folder, slots) = (config.mode, config.data.clone(), config.character_slots);
    import::finish(&folder)?;
    let plugins = rusthena_plugins::discover(&config.plugin_folder, &config.plugins)?;
    let load = move || {
        let extras = plugins.into_iter().map(|p| Extra { folder: p.folder, commands: p.manifest.script_commands });
        let data = Data::new(mode.into(), &folder).with_extras(extras.collect());
        let maps = cells::load_caches(&data.map_caches())?.into_keys().collect();
        anyhow::Ok(Known { data: GameData::load(&data)?, maps, slots })
    };
    tokio::task::spawn_blocking(load).await?
}

/// Replaces passwords and PINs by their hashes, on all cores. Argon2 is slow on
/// purpose, so this takes the longest.
fn hash_all(mut accounts: Vec<Account>) -> anyhow::Result<Vec<Account>> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let secrets = |a: &Account| usize::from(!a.password.is_empty()) + usize::from(!a.pin.is_empty());
    let work: usize = accounts.iter().map(secrets).sum();
    // One on each core at the same time, as they slow each other down.
    let start = Instant::now();
    std::thread::scope(|scope| {
        (0..threads).for_each(|_| drop(scope.spawn(|| password::hash(b"to see how long it takes"))));
    });
    let seconds = start.elapsed().as_secs_f64() * work as f64 / threads as f64;
    info!("hashing {work} passwords and PINs on {threads} threads; this takes about {:.0} seconds", seconds.ceil());

    let next = AtomicUsize::new(0);
    let list = &accounts;
    let hash = || {
        let mut done = Vec::new();
        loop {
            let at = next.fetch_add(1, Ordering::Relaxed);
            let Some(account) = list.get(at) else { return anyhow::Ok(done) };
            done.push((at, hash_password(&account.password)?, hash_pin(&account.pin)?));
        }
    };
    let made = std::thread::scope(|scope| {
        let running: Vec<_> = (0..threads).map(|_| scope.spawn(hash)).collect();
        let results = running.into_iter().map(|thread| thread.join().map_err(|_| anyhow!("hashing crashed"))?);
        results.collect::<anyhow::Result<Vec<_>>>()
    })?;
    for (at, password, pin) in made.into_iter().flatten() {
        (accounts[at].password_hash, accounts[at].pin_hash) = (password, pin);
    }
    info!("hashing took {:.1} seconds", start.elapsed().as_secs_f64());
    Ok(accounts)
}

fn hash_password(password: &[u8]) -> anyhow::Result<String> {
    let md5 = password.len() == 32 && password.iter().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    match std::str::from_utf8(password) {
        // Fits no password at all.
        _ if password.is_empty() => Ok(String::new()),
        Ok(text) if md5 => password::hash_md5(text),
        _ => password::hash(password),
    }
}

fn hash_pin(pin: &[u8]) -> anyhow::Result<Option<String>> {
    if pin.is_empty() { Ok(None) } else { password::hash(pin).map(Some) }
}

/// Adds entries whose names must differ. Which names count as the same is up
/// to the database, so it is asked: entries it refuses get another name.
async fn insert<T>(
    db: &mut MySqlConnection,
    start: &'static str,
    list: &mut [T],
    values: fn(&T, Separated<'_, MySql, &'static str>),
    mut rename: impl FnMut(&mut T),
) -> anyhow::Result<()> {
    async fn add<T>(
        db: &mut MySqlConnection,
        start: &'static str,
        list: &[T],
        values: fn(&T, Separated<'_, MySql, &'static str>),
    ) -> sqlx::Result<()> {
        let mut query = QueryBuilder::<MySql>::new(start);
        query.push_values(list, |row, entry| values(entry, row));
        query.build().execute(db).await.map(drop)
    }
    for part in list.chunks_mut(db::ROWS) {
        match add(db, start, part, values).await {
            // Then none of them was added.
            Err(e) if db::is_duplicate(&e) => {}
            result => {
                result?;
                continue;
            }
        }
        for one in part {
            let one = std::slice::from_mut(one);
            match add(db, start, one, values).await {
                Err(e) if db::is_duplicate(&e) => {
                    rename(&mut one[0]);
                    add(db, start, one, values).await.context("the new name is taken as well")?;
                }
                result => result?,
            }
        }
    }
    Ok(())
}

/// The start of a name and a number that nobody else has.
fn other_name(name: &str, between: char, id: u32) -> String {
    let end = format!("{between}{id}");
    let start: String = name.chars().take(NAME - end.len()).collect();
    start + &end
}

const TAKEN: &str = "that differ from another name only in capital letters or accents, renamed";

async fn write_accounts(db: &mut MySqlConnection, accounts: &mut [Account], report: &mut Report) -> anyhow::Result<()> {
    let start = "INSERT INTO accounts (id, name, password_hash, male, blocked, banned_until, group_id, email, \
                 birth_date, pin_hash, last_login_at) ";
    let values = |a: &Account, mut row: Separated<'_, MySql, &'static str>| {
        row.push_bind(a.id).push_bind(a.name.clone()).push_bind(a.password_hash.clone()).push_bind(a.male);
        row.push_bind(a.blocked).push_bind(a.banned_until).push_bind(a.group).push_bind(a.email.clone());
        row.push_bind(a.birth_date.clone()).push_bind(a.pin_hash.clone());
        row.push("FROM_UNIXTIME(NULLIF(").push_bind_unseparated(a.last_login).push_unseparated(", 0))");
    };
    let rename = |a: &mut Account| {
        let name = other_name(&a.name, '_', a.id);
        report.note(format!("accounts {TAKEN}"), format!("{} is now {name}", a.name));
        a.name = name;
    };
    insert(db, start, accounts, values, rename).await?;
    for account in accounts {
        if !account.storage.is_empty() {
            db::save_items(db, db::STORAGE, account.id, &account.storage).await?;
        }
        db::save_vars(db, "account_variables", account.id, &account.vars, Some(&Vars::default())).await?;
    }
    Ok(())
}

/// Adds the characters with the values that have to be there. All others are
/// saved like after a game.
async fn write_names(db: &mut MySqlConnection, heroes: &mut [Hero], report: &mut Report) -> anyhow::Result<()> {
    let start = "INSERT INTO characters (id, account_id, slot, name, male, hp, max_hp, sp, max_sp, hair_style, \
                 hair_color, map, x, y, deletes, banned_until) ";
    let values = |hero: &Hero, mut row: Separated<'_, MySql, &'static str>| {
        let c = &hero.saved.character;
        row.push_bind(c.id).push_bind(c.account_id).push_bind(c.slot).push_bind(hero.name()).push_bind(c.male);
        // What `save_player` writes in a moment.
        for _ in 0..9 {
            row.push("0");
        }
        row.push_bind(hero.deletes).push_bind(hero.banned_until);
    };
    let rename = |hero: &mut Hero| {
        let name = other_name(&hero.name(), ' ', hero.id());
        report.note(format!("characters {TAKEN}"), format!("{} is now {name}", hero.name()));
        hero.saved.character.name = name.into_bytes();
    };
    insert(db, start, heroes, values, rename).await
}

/// In parts that a database accepts at once; guilds with full storages are large.
async fn write_records(db: &mut MySqlConnection, records: &[Record]) -> anyhow::Result<()> {
    const BYTES: usize = 1 << 20;
    let (mut start, mut size) = (0, 0);
    for (at, record) in records.iter().enumerate() {
        size += record.data.as_ref().map_or(0, |data| data.len());
        if size >= BYTES || at + 1 - start == db::ROWS || at + 1 == records.len() {
            db::save_records(db, &records[start..=at]).await?;
            (start, size) = (at + 1, 0);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{hash_password, other_name};
    use rusthena_common::password::is_outdated;

    #[test]
    fn made_up_names_fit() {
        assert_eq!(other_name("Hero", ' ', 150_001), "Hero 150001");
        assert_eq!(other_name("TwentyThreeCharactersAb", '_', u32::MAX), "TwentyThreeC_4294967295");
    }

    #[test]
    fn which_passwords_are_md5() {
        let md5 = |password: &[u8]| is_outdated(&hash_password(password).unwrap());
        assert!(md5(b"5ebe2294ecd0e0f08eab7690d2a6ee69"));
        assert!(!md5(b"5ebe2294ecd0e0f08eab7690d2a6ee6"));
        assert!(!md5(b"5EBE2294ECD0E0F08EAB7690D2A6EE69"), "rAthena writes small letters");
        assert_eq!(hash_password(b"").unwrap(), "");
    }
}
