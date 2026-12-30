//! Accounts, characters and script variables. All values are bound parameters.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use anyhow::{Context, ensure};
use rusthena_map::{Changes, Person, Quest, QuestState, Record, Saved, Skill, Stack};
use rusthena_protocol::Pos;
use rusthena_protocol::server::Character;
use rusthena_script::{Value, VarRef, Vars};
use serde_json::Value as Json;
use sqlx::mysql::{MySqlConnection, MySqlPool, MySqlPoolOptions, MySqlRow};
use sqlx::{MySql, MySqlExecutor, QueryBuilder, Row};
use tracing::error;

const WALK_SPEED: u16 = 150;

#[derive(Debug, Clone)]
pub struct Account {
    pub id: u32,
    pub password_hash: String,
    pub male: bool,
    pub blocked: bool,
    /// Unix time; zero when there is no ban.
    pub banned_until: u64,
}

/// What an account proves itself with at character selection.
#[derive(Debug, Clone, Default)]
pub struct Secrets {
    pub pin_hash: Option<String>,
    pub birth_date: String,
}

/// Whose character it is.
#[derive(Debug, Clone)]
pub struct Owner {
    pub character: u32,
    pub group: u32,
    pub account: Account,
}

/// What `@accinfo` shows.
#[derive(Debug, Clone, Default)]
pub struct AccountInfo {
    pub id: u32,
    pub name: String,
    pub group: u32,
    pub blocked: bool,
    pub email: String,
    pub birth_date: String,
    pub last_ip: String,
    pub logins: u32,
    /// Unix time; zero if never.
    pub last_login: u64,
}

/// Those of an account that nothing else needs, without a database.
#[derive(Default)]
struct More {
    email: String,
    last_ip: String,
    logins: u32,
    last_login: u64,
}

/// What an account without an address has.
const NO_EMAIL: &str = "a@a.com";

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Taken {
    Name,
    Slot,
}

/// Where something that came over HTTP is kept.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct WebKey {
    kind: &'static str,
    owner: u32,
    character: u32,
    number: u8,
}

impl WebKey {
    pub fn new(kind: &'static str, owner: u32, character: u32, number: u8) -> Self {
        Self { kind, owner, character, number }
    }
}

pub enum Db {
    MariaDb(MySqlPool),
    /// Lost on exit. For tests and for trying the server without a database.
    Memory(Box<Mutex<Memory>>),
}

#[derive(Default)]
pub struct Memory {
    accounts: HashMap<String, Account>,
    characters: HashMap<u32, Saved>,
    account_vars: HashMap<u32, Vars>,
    groups: HashMap<u32, u32>,
    server_vars: Vars,
    storage: HashMap<u32, Vec<Option<Stack>>>,
    records: HashMap<(String, u32), Arc<str>>,
    secrets: HashMap<u32, (Secrets, u32)>,
    /// When characters may be deleted.
    deletes: HashMap<u32, u64>,
    /// Until when characters are banned.
    bans: HashMap<u32, u64>,
    more: HashMap<u32, More>,
    last_character: u32,
    web: HashMap<WebKey, (u32, Vec<u8>)>,
}

fn lock(memory: &Mutex<Memory>) -> MutexGuard<'_, Memory> {
    memory.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The right to be the only server on a database.
#[must_use = "it ends when this is dropped"]
pub struct Claim(Option<tokio::task::AbortHandle>);

impl Drop for Claim {
    fn drop(&mut self) {
        // This closes the connection that holds the lock.
        self.0.iter().for_each(tokio::task::AbortHandle::abort);
    }
}

impl Db {
    pub async fn open(url: &str) -> anyhow::Result<Self> {
        if url == "memory" {
            return Ok(Self::Memory(Box::default()));
        }
        let pool =
            MySqlPoolOptions::new().max_connections(16).connect(url).await.context("connecting to the database")?;
        sqlx::migrate!("../../sql-files").run(&pool).await.context("updating the database tables")?;
        Ok(Self::MariaDb(pool))
    }

    /// Makes sure that no other server uses this database until the answer is
    /// dropped. Two of them would overwrite each other's players.
    pub async fn claim(&self) -> anyhow::Result<Claim> {
        async fn lock(connection: &mut MySqlConnection) -> sqlx::Result<bool> {
            // The database ends the lock together with the connection.
            let query = sqlx::query("SELECT GET_LOCK(CONCAT('rusthena-', MD5(DATABASE())), 10) <=> 1 AS mine");
            query.fetch_one(connection).await?.try_get("mine")
        }
        let Self::MariaDb(pool) = self else { return Ok(Claim(None)) };
        let pool = pool.clone();
        let mut connection = pool.acquire().await?.detach();
        ensure!(lock(&mut connection).await?, "another Rusthena server is using this database; stop it first");
        let task = tokio::spawn(async move {
            let mut mine = true;
            loop {
                tokio::time::sleep(Duration::from_secs(30)).await;
                // Asking also keeps the connection from ending for being idle.
                let connected = sqlx::query("SELECT 1").execute(&mut connection).await.is_ok();
                if connected && mine {
                    continue;
                }
                if !connected {
                    let Ok(new) = pool.acquire().await else { continue };
                    connection = new.detach();
                }
                let answer = lock(&mut connection).await;
                mine = matches!(answer, Ok(true));
                if let Ok(false) = answer {
                    error!("another Rusthena server started to use this database; stop one of them now");
                }
            }
        });
        Ok(Claim(Some(task.abort_handle())))
    }

    /// Returns `None` when the name is taken.
    pub async fn create_account(&self, name: &str, password_hash: &str, male: bool) -> anyhow::Result<Option<u32>> {
        match self {
            Self::MariaDb(pool) => {
                let result = sqlx::query("INSERT INTO accounts (name, password_hash, male) VALUES (?, ?, ?)")
                    .bind(name)
                    .bind(password_hash)
                    .bind(male)
                    .execute(pool)
                    .await;
                match result {
                    Ok(done) => Ok(Some(u32::try_from(done.last_insert_id())?)),
                    Err(e) if is_duplicate(&e) => Ok(None),
                    Err(e) => Err(e.into()),
                }
            }
            Self::Memory(memory) => {
                let accounts = &mut lock(memory).accounts;
                let key = name.to_ascii_lowercase();
                if accounts.contains_key(&key) {
                    return Ok(None);
                }
                let id = 2_000_000 + accounts.len() as u32;
                let account =
                    Account { id, password_hash: password_hash.into(), male, blocked: false, banned_until: 0 };
                accounts.insert(key, account);
                Ok(Some(id))
            }
        }
    }

    pub async fn account(&self, name: &str) -> anyhow::Result<Option<Account>> {
        match self {
            Self::MariaDb(pool) => {
                let row = "SELECT id, password_hash, male, blocked, banned_until FROM accounts WHERE name = ?";
                let row = sqlx::query(row).bind(name).fetch_optional(pool).await?;
                row.map(|r| {
                    Ok(Account {
                        id: r.try_get("id")?,
                        password_hash: r.try_get("password_hash")?,
                        male: r.try_get("male")?,
                        blocked: r.try_get("blocked")?,
                        banned_until: r.try_get("banned_until")?,
                    })
                })
                .transpose()
            }
            Self::Memory(memory) => Ok(lock(memory).accounts.get(&name.to_ascii_lowercase()).cloned()),
        }
    }

    /// Who owns the character with this name.
    pub async fn owner(&self, character: &str) -> anyhow::Result<Option<Owner>> {
        match self {
            Self::MariaDb(pool) => {
                let row =
                    "SELECT c.id AS character_id, a.id, a.password_hash, a.male, a.blocked, a.banned_until, a.group_id
                    FROM characters c JOIN accounts a ON a.id = c.account_id WHERE c.name = ?";
                let row = sqlx::query(row).bind(character).fetch_optional(pool).await?;
                row.map(|r| {
                    let account = Account {
                        id: r.try_get("id")?,
                        password_hash: r.try_get("password_hash")?,
                        male: r.try_get("male")?,
                        blocked: r.try_get("blocked")?,
                        banned_until: r.try_get("banned_until")?,
                    };
                    Ok(Owner { character: r.try_get("character_id")?, group: r.try_get("group_id")?, account })
                })
                .transpose()
            }
            Self::Memory(memory) => {
                let memory = lock(memory);
                let mut all = memory.characters.values().map(|s| &s.character);
                let found = all.find(|c| c.name.eq_ignore_ascii_case(character.as_bytes()));
                Ok(found.and_then(|c| {
                    let account = memory.accounts.values().find(|a| a.id == c.account_id)?.clone();
                    let group = memory.groups.get(&account.id).copied().unwrap_or(0);
                    Some(Owner { character: c.id, group, account })
                }))
            }
        }
    }

    pub async fn logged_in(&self, account_id: u32, address: &str) -> anyhow::Result<()> {
        match self {
            Self::MariaDb(pool) => {
                let query = "UPDATE accounts SET last_login_at = CURRENT_TIMESTAMP, last_ip = ?, logins = logins + 1
                    WHERE id = ?";
                sqlx::query(query).bind(address).bind(account_id).execute(pool).await?;
            }
            Self::Memory(memory) => {
                let mut memory = lock(memory);
                let more = memory.more.entry(account_id).or_default();
                (more.last_ip, more.last_login) = (address.to_owned(), crate::now());
                more.logins += 1;
            }
        }
        Ok(())
    }

    pub async fn account_info(&self, id: u32) -> anyhow::Result<Option<AccountInfo>> {
        let info = match self {
            Self::MariaDb(pool) => {
                let query = "SELECT id, name, group_id, blocked, email, birth_date, last_ip, logins,
                    CAST(COALESCE(UNIX_TIMESTAMP(last_login_at), 0) AS UNSIGNED) AS last_login
                    FROM accounts WHERE id = ?";
                let rows = fetch(pool, query, id).await?;
                let Some(r) = rows.first() else { return Ok(None) };
                AccountInfo {
                    id: r.try_get("id")?,
                    name: r.try_get("name")?,
                    group: r.try_get("group_id")?,
                    blocked: r.try_get("blocked")?,
                    email: r.try_get("email")?,
                    birth_date: r.try_get("birth_date")?,
                    last_ip: r.try_get("last_ip")?,
                    logins: r.try_get("logins")?,
                    last_login: r.try_get("last_login")?,
                }
            }
            Self::Memory(memory) => {
                let memory = lock(memory);
                let Some((name, account)) = memory.accounts.iter().find(|(_, a)| a.id == id) else { return Ok(None) };
                let mut info = AccountInfo { id, name: name.clone(), blocked: account.blocked, ..Default::default() };
                info.group = memory.groups.get(&id).copied().unwrap_or(0);
                info.birth_date = memory.secrets.get(&id).map(|s| s.0.birth_date.clone()).unwrap_or_default();
                if let Some(more) = memory.more.get(&id) {
                    info.email.clone_from(&more.email);
                    info.last_ip.clone_from(&more.last_ip);
                    (info.logins, info.last_login) = (more.logins, more.last_login);
                }
                info
            }
        };
        let email = if info.email.is_empty() { NO_EMAIL.into() } else { info.email };
        Ok(Some(AccountInfo { email, ..info }))
    }

    /// Changes the address of an account if the old one is right.
    pub async fn change_email(&self, id: u32, old: &str, new: &str) -> anyhow::Result<bool> {
        let info = self.account_info(id).await?;
        if !info.is_some_and(|info| info.email.eq_ignore_ascii_case(old)) {
            return Ok(false);
        }
        match self {
            Self::MariaDb(pool) => {
                let query = sqlx::query("UPDATE accounts SET email = ? WHERE id = ?");
                query.bind(new).bind(id).execute(pool).await?;
            }
            Self::Memory(memory) => lock(memory).more.entry(id).or_default().email = new.to_owned(),
        }
        Ok(true)
    }

    /// Characters whose name is like this, where `%` stands for any letters
    /// and `_` for one.
    pub async fn characters_like(&self, pattern: &str, most: u32) -> anyhow::Result<Vec<Character>> {
        match self {
            Self::MariaDb(pool) => {
                let query = sqlx::query("SELECT * FROM characters WHERE name LIKE ? ORDER BY id LIMIT ?");
                let rows = query.bind(pattern).bind(most).fetch_all(pool).await?;
                rows.iter().map(|r| Ok(from_row(r)?.character)).collect()
            }
            Self::Memory(memory) => {
                let memory = lock(memory);
                let pattern = pattern.to_lowercase().into_bytes();
                let all = memory.characters.values().map(|s| &s.character);
                let mut found: Vec<_> =
                    all.filter(|c| is_like(&c.name.to_ascii_lowercase(), &pattern)).cloned().collect();
                found.sort_by_key(|c| c.id);
                found.truncate(most as usize);
                Ok(found)
            }
        }
    }

    pub async fn is_male(&self, id: u32) -> anyhow::Result<bool> {
        match self {
            Self::MariaDb(pool) => {
                let rows = fetch(pool, "SELECT male FROM accounts WHERE id = ?", id).await?;
                Ok(rows.first().context("the account is gone")?.try_get("male")?)
            }
            Self::Memory(memory) => {
                let memory = lock(memory);
                Ok(memory.accounts.values().find(|a| a.id == id).context("the account is gone")?.male)
            }
        }
    }

    pub async fn set_male(&self, id: u32, male: bool) -> anyhow::Result<()> {
        match self {
            Self::MariaDb(pool) => {
                let query = sqlx::query("UPDATE accounts SET male = ? WHERE id = ?");
                query.bind(male).bind(id).execute(pool).await?;
            }
            Self::Memory(memory) => {
                if let Some(account) = lock(memory).accounts.values_mut().find(|a| a.id == id) {
                    account.male = male;
                }
            }
        }
        Ok(())
    }

    /// Keeps an account out until then, or for good with `None`. Zero lets it in again.
    pub async fn ban(&self, id: u32, until: Option<u64>) -> anyhow::Result<()> {
        let (blocked, until) = (until.is_none(), until.unwrap_or(0));
        match self {
            Self::MariaDb(pool) => {
                let query = sqlx::query("UPDATE accounts SET blocked = ?, banned_until = ? WHERE id = ?");
                query.bind(blocked).bind(until).bind(id).execute(pool).await?;
            }
            Self::Memory(memory) => {
                if let Some(account) = lock(memory).accounts.values_mut().find(|a| a.id == id) {
                    (account.blocked, account.banned_until) = (blocked, until);
                }
            }
        }
        Ok(())
    }

    /// Whether the account or this character is kept out right now.
    pub async fn is_banned(&self, account: u32, character: u32) -> anyhow::Result<bool> {
        let (blocked, until) = match self {
            Self::MariaDb(pool) => {
                let rows = fetch(pool, "SELECT blocked, banned_until FROM accounts WHERE id = ?", account).await?;
                let row = rows.first().context("the account is gone")?;
                (row.try_get("blocked")?, row.try_get("banned_until")?)
            }
            Self::Memory(memory) => {
                let memory = lock(memory);
                let account = memory.accounts.values().find(|a| a.id == account);
                account.map(|a| (a.blocked, a.banned_until)).context("the account is gone")?
            }
        };
        let now = crate::now();
        Ok(blocked || until > now || self.character_ban(character).await? > now)
    }

    pub async fn set_password(&self, id: u32, hash: &str) -> anyhow::Result<()> {
        match self {
            Self::MariaDb(pool) => {
                let query = sqlx::query("UPDATE accounts SET password_hash = ? WHERE id = ?");
                query.bind(hash).bind(id).execute(pool).await?;
            }
            Self::Memory(memory) => {
                if let Some(account) = lock(memory).accounts.values_mut().find(|a| a.id == id) {
                    account.password_hash = hash.into();
                }
            }
        }
        Ok(())
    }

    /// The same password with another hash, unless it was changed meanwhile.
    pub async fn renew_password(&self, id: u32, old: &str, hash: &str) -> anyhow::Result<()> {
        match self {
            Self::MariaDb(pool) => {
                let query = sqlx::query("UPDATE accounts SET password_hash = ? WHERE id = ? AND password_hash = ?");
                query.bind(hash).bind(id).bind(old).execute(pool).await?;
            }
            Self::Memory(memory) => {
                let accounts = &mut lock(memory).accounts;
                if let Some(account) = accounts.values_mut().find(|a| a.id == id && a.password_hash == old) {
                    account.password_hash = hash.into();
                }
            }
        }
        Ok(())
    }

    pub async fn set_birth_date(&self, id: u32, date: &str) -> anyhow::Result<()> {
        match self {
            Self::MariaDb(pool) => {
                let query = sqlx::query("UPDATE accounts SET birth_date = ? WHERE id = ?");
                query.bind(date).bind(id).execute(pool).await?;
            }
            Self::Memory(memory) => lock(memory).secrets.entry(id).or_default().0.birth_date = date.into(),
        }
        Ok(())
    }

    pub async fn secrets(&self, id: u32) -> anyhow::Result<Secrets> {
        match self {
            Self::MariaDb(pool) => {
                let rows = fetch(pool, "SELECT pin_hash, birth_date FROM accounts WHERE id = ?", id).await?;
                let row = rows.first().context("the account is gone")?;
                Ok(Secrets { pin_hash: row.try_get("pin_hash")?, birth_date: row.try_get("birth_date")? })
            }
            Self::Memory(memory) => Ok(lock(memory).secrets.entry(id).or_default().0.clone()),
        }
    }

    /// `None` makes the player choose a new one.
    pub async fn set_pin(&self, id: u32, hash: Option<&str>) -> anyhow::Result<()> {
        match self {
            Self::MariaDb(pool) => {
                let query = sqlx::query("UPDATE accounts SET pin_hash = ?, pin_failures = 0 WHERE id = ?");
                query.bind(hash).bind(id).execute(pool).await?;
            }
            Self::Memory(memory) => {
                let mut memory = lock(memory);
                let (secrets, failures) = memory.secrets.entry(id).or_default();
                (secrets.pin_hash, *failures) = (hash.map(str::to_owned), 0);
            }
        }
        Ok(())
    }

    /// Counts wrong PINs in a row, across logins.
    pub async fn pin_tried(&self, id: u32, correct: bool) -> anyhow::Result<u32> {
        match self {
            Self::MariaDb(pool) => {
                let failures = if correct { "0" } else { "pin_failures + 1" };
                let mut query = QueryBuilder::<MySql>::new("UPDATE accounts SET pin_failures = ");
                query.push(failures).push(" WHERE id = ").push_bind(id);
                query.build().execute(pool).await?;
                let rows = fetch(pool, "SELECT pin_failures FROM accounts WHERE id = ?", id).await?;
                Ok(rows.first().context("the account is gone")?.try_get("pin_failures")?)
            }
            Self::Memory(memory) => {
                let mut memory = lock(memory);
                let failures = &mut memory.secrets.entry(id).or_default().1;
                *failures = if correct { 0 } else { *failures + 1 };
                Ok(*failures)
            }
        }
    }

    /// From when on the character may be deleted; zero if nobody asked for it.
    pub async fn deletion(&self, character: u32) -> anyhow::Result<u64> {
        match self {
            Self::MariaDb(pool) => {
                let rows = fetch(pool, "SELECT deletes FROM characters WHERE id = ?", character).await?;
                Ok(rows.first().map_or(Ok(0), |r| r.try_get::<u32, _>("deletes"))?.into())
            }
            Self::Memory(memory) => Ok(lock(memory).deletes.get(&character).copied().unwrap_or(0)),
        }
    }

    pub async fn set_deletion(&self, character: u32, at: u64) -> anyhow::Result<()> {
        match self {
            Self::MariaDb(pool) => {
                let query = sqlx::query("UPDATE characters SET deletes = ? WHERE id = ?");
                query.bind(u32::try_from(at)?).bind(character).execute(pool).await?;
            }
            Self::Memory(memory) => {
                lock(memory).deletes.insert(character, at);
            }
        }
        Ok(())
    }

    /// Until when the character may not play; zero if it may.
    pub async fn character_ban(&self, character: u32) -> anyhow::Result<u64> {
        match self {
            Self::MariaDb(pool) => {
                let rows = fetch(pool, "SELECT banned_until FROM characters WHERE id = ?", character).await?;
                Ok(rows.first().map_or(Ok(0), |r| r.try_get("banned_until"))?)
            }
            Self::Memory(memory) => Ok(lock(memory).bans.get(&character).copied().unwrap_or(0)),
        }
    }

    pub async fn ban_character(&self, character: u32, until: u64) -> anyhow::Result<()> {
        match self {
            Self::MariaDb(pool) => {
                let query = sqlx::query("UPDATE characters SET banned_until = ? WHERE id = ?");
                query.bind(until).bind(character).execute(pool).await?;
            }
            Self::Memory(memory) => {
                lock(memory).bans.insert(character, until);
            }
        }
        Ok(())
    }

    pub async fn delete_character(&self, character: u32) -> anyhow::Result<()> {
        match self {
            // Items, skills, quests and variables go with it.
            Self::MariaDb(pool) => {
                sqlx::query("DELETE FROM characters WHERE id = ?").bind(character).execute(pool).await?;
            }
            Self::Memory(memory) => {
                let memory = &mut *lock(memory);
                memory.characters.remove(&character);
                memory.deletes.remove(&character);
                memory.bans.remove(&character);
            }
        }
        Ok(())
    }

    /// The version, counted from 1, and the data.
    pub async fn web_get(&self, key: &WebKey) -> anyhow::Result<Option<(u32, Vec<u8>)>> {
        let pool = match self {
            Self::MariaDb(pool) => pool,
            Self::Memory(memory) => return Ok(lock(memory).web.get(key).cloned()),
        };
        let query = sqlx::query(
            "SELECT version, data FROM web_data WHERE kind = ? AND owner = ? AND character_id = ? AND number = ?",
        );
        let query = query.bind(key.kind).bind(key.owner).bind(key.character).bind(key.number);
        let row = query.fetch_optional(pool).await?;
        row.map(|r| anyhow::Ok((r.try_get("version")?, r.try_get("data")?))).transpose()
    }

    /// Returns the new version.
    pub async fn web_set(&self, key: &WebKey, data: &[u8]) -> anyhow::Result<u32> {
        for _ in 0..TRIES {
            match self.try_web_set(key, data).await {
                Err(e) if is_deadlock(&e) => continue,
                result => return result,
            }
        }
        self.try_web_set(key, data).await
    }

    async fn try_web_set(&self, key: &WebKey, data: &[u8]) -> anyhow::Result<u32> {
        let pool = match self {
            Self::MariaDb(pool) => pool,
            Self::Memory(memory) => {
                let mut memory = lock(memory);
                let entry = memory.web.entry(key.clone()).or_default();
                *entry = (entry.0 + 1, data.into());
                return Ok(entry.0);
            }
        };
        let mut tx = pool.begin().await?;
        let query = sqlx::query(
            "INSERT INTO web_data (kind, owner, character_id, number, data) VALUES (?, ?, ?, ?, ?) \
             ON DUPLICATE KEY UPDATE version = version + 1, data = VALUES(data)",
        );
        let query = query.bind(key.kind).bind(key.owner).bind(key.character).bind(key.number).bind(data);
        query.execute(&mut *tx).await?;
        let query = sqlx::query(
            "SELECT version FROM web_data WHERE kind = ? AND owner = ? AND character_id = ? AND number = ?",
        );
        let query = query.bind(key.kind).bind(key.owner).bind(key.character).bind(key.number);
        let version = query.fetch_one(&mut *tx).await?.try_get("version")?;
        tx.commit().await?;
        Ok(version)
    }

    /// The character who leads a guild, always its first member.
    pub async fn guild_leader(&self, guild: u32) -> anyhow::Result<Option<u32>> {
        let Some(text) = self.record("guild", guild).await? else { return Ok(None) };
        let data: Json = serde_json::from_str(&text)?;
        Ok(data.pointer("/member/0/char_id").and_then(Json::as_u64).and_then(|id| id.try_into().ok()))
    }

    /// Whether the character leads a party. Asks the parties, since what is
    /// saved with the character can be a minute old.
    pub async fn leads_party(&self, character: u32) -> anyhow::Result<bool> {
        let texts = match self {
            Self::MariaDb(pool) => {
                let query = sqlx::query("SELECT data FROM records WHERE kind = 'party' AND data LIKE ?");
                let rows = query.bind(format!("%\"char_id\":{character}%")).fetch_all(pool).await?;
                rows.iter().map(|r| r.try_get("data")).collect::<Result<Vec<String>, _>>()?
            }
            Self::Memory(memory) => {
                let memory = lock(memory);
                memory.records.iter().filter(|((kind, _), _)| kind == "party").map(|(_, d)| d.to_string()).collect()
            }
        };
        for text in texts {
            let data: Json = serde_json::from_str(&text)?;
            let members = data.get("member").and_then(Json::as_array).into_iter().flatten();
            let number = |member: &Json, field| member.get(field).and_then(Json::as_u64).unwrap_or(0);
            if members.into_iter().any(|m| number(m, "char_id") == u64::from(character) && number(m, "leader") != 0) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    async fn record(&self, kind: &str, id: u32) -> anyhow::Result<Option<String>> {
        Ok(match self {
            Self::MariaDb(pool) => {
                let query = sqlx::query("SELECT data FROM records WHERE kind = ? AND id = ?");
                let row = query.bind(kind).bind(id).fetch_optional(pool).await?;
                row.map(|r| r.try_get::<String, _>("data")).transpose()?
            }
            Self::Memory(memory) => lock(memory).records.get(&(kind.to_owned(), id)).map(|data| data.to_string()),
        })
    }

    /// Whether the character is a member of this party or guild (`kind`). What
    /// the character itself remembers can be older than an expulsion.
    pub async fn is_member(&self, kind: &str, id: u32, character: u32) -> anyhow::Result<bool> {
        if id == 0 {
            return Ok(false);
        }
        let text = self.record(kind, id).await?;
        Ok(text.map_or(Ok(false), |text| serde_json::from_str(&text).map(|data| mentions(&data, character)))?)
    }

    /// What the account may do, as a group of `conf/groups.yml`. Returns
    /// whether the account exists.
    pub async fn set_group(&self, name: &str, group: u32) -> anyhow::Result<bool> {
        let Some(account) = self.account(name).await? else {
            return Ok(false);
        };
        match self {
            Self::MariaDb(pool) => {
                sqlx::query("UPDATE accounts SET group_id = ? WHERE id = ?")
                    .bind(group)
                    .bind(account.id)
                    .execute(pool)
                    .await?;
            }
            Self::Memory(memory) => {
                lock(memory).groups.insert(account.id, group);
            }
        }
        Ok(true)
    }

    /// Ordered by slot. Without inventory, quests and variables.
    pub async fn characters(&self, account_id: u32) -> anyhow::Result<Vec<Saved>> {
        match self {
            Self::MariaDb(pool) => {
                let rows = sqlx::query("SELECT * FROM characters WHERE account_id = ? ORDER BY slot")
                    .bind(account_id)
                    .fetch_all(pool)
                    .await?;
                rows.iter().map(from_row).collect()
            }
            Self::Memory(memory) => {
                let memory = lock(memory);
                let mut list: Vec<Saved> =
                    memory.characters.values().filter(|s| s.character.account_id == account_id).cloned().collect();
                list.sort_by_key(|s| s.character.slot);
                Ok(list)
            }
        }
    }

    /// Fills in the id of the new character.
    pub async fn create_character(&self, new: &mut Saved) -> anyhow::Result<Result<(), Taken>> {
        for _ in 0..TRIES {
            match self.try_create_character(new).await {
                Err(e) if is_deadlock(&e) => continue,
                result => return result,
            }
        }
        self.try_create_character(new).await
    }

    async fn try_create_character(&self, new: &mut Saved) -> anyhow::Result<Result<(), Taken>> {
        match self {
            Self::MariaDb(pool) => {
                let mut tx = pool.begin().await?;
                let c = &mut new.character;
                let result = sqlx::query(
                    "INSERT INTO characters (account_id, slot, name, male, job, hp, max_hp, sp, max_sp, \
                     status_points, hair_style, hair_color, map, x, y, home_map, home_x, home_y, \
                     zeny) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(c.account_id)
                .bind(c.slot)
                .bind(std::str::from_utf8(&c.name)?)
                .bind(c.male)
                .bind(c.job)
                .bind(c.hp)
                .bind(c.max_hp)
                .bind(c.sp)
                .bind(c.max_sp)
                .bind(c.status_points)
                .bind(c.hair_style)
                .bind(c.hair_color)
                .bind(&c.map)
                .bind(new.pos.x)
                .bind(new.pos.y)
                .bind(&new.home_map)
                .bind(new.home.x)
                .bind(new.home.y)
                .bind(c.zeny)
                .execute(&mut *tx)
                .await;
                match result {
                    Ok(done) => c.id = u32::try_from(done.last_insert_id())?,
                    Err(e) if is_duplicate(&e) => {
                        let by_name = e.to_string().contains("character_name");
                        return Ok(Err(if by_name { Taken::Name } else { Taken::Slot }));
                    }
                    Err(e) => return Err(e.into()),
                }
                add_items(&mut tx, INVENTORY, c.id, &new.inventory).await?;
                tx.commit().await?;
            }
            Self::Memory(memory) => {
                let c = &mut new.character;
                let memory = &mut *lock(memory);
                let characters = &mut memory.characters;
                for other in characters.values().map(|s| &s.character) {
                    if other.name.eq_ignore_ascii_case(&c.name) {
                        return Ok(Err(Taken::Name));
                    }
                    if (other.account_id, other.slot) == (c.account_id, c.slot) {
                        return Ok(Err(Taken::Slot));
                    }
                }
                memory.last_character += 1;
                c.id = 150_000 - 1 + memory.last_character;
                characters.insert(c.id, new.clone());
            }
        }
        Ok(Ok(()))
    }

    /// Everything about one character.
    pub async fn load(&self, account_id: u32, slot: u8) -> anyhow::Result<Option<Saved>> {
        match self {
            Self::MariaDb(pool) => {
                // One view of everything: a save in between must not mix the
                // zeny from before it with the items from after it.
                let mut tx = pool.begin().await?;
                let saved = load_player(&mut tx, account_id, slot).await?;
                tx.commit().await?;
                Ok(saved)
            }
            Self::Memory(memory) => {
                let memory = lock(memory);
                let ours = |s: &&Saved| (s.character.account_id, s.character.slot) == (account_id, slot);
                let Some(mut saved) = memory.characters.values().find(ours).cloned() else {
                    return Ok(None);
                };
                // It ends with the logout, as with MariaDB, which never has it.
                saved.session = Json::default();
                saved.account_vars = memory.account_vars.get(&account_id).cloned().unwrap_or_default();
                saved.storage = memory.storage.get(&account_id).cloned().unwrap_or_default();
                saved.group = memory.groups.get(&account_id).copied().unwrap_or(0);
                Ok(Some(saved))
            }
        }
    }

    /// Writes players and records, all of it or nothing. `known` holds what the
    /// database already has of players, so only their changes are written.
    pub async fn save(&self, changes: &Changes, known: &HashMap<u32, Saved>) -> anyhow::Result<()> {
        match self {
            Self::MariaDb(pool) => {
                let mut tx = pool.begin().await?;
                for player in &changes.players {
                    save_player(&mut tx, player, known.get(&player.character.id)).await?;
                }
                for part in changes.records.chunks(ROWS) {
                    save_records(&mut tx, part).await?;
                }
                tx.commit().await?;
            }
            Self::Memory(memory) => {
                let mut memory = lock(memory);
                for new in &changes.players {
                    let c = &new.character;
                    memory.account_vars.insert(c.account_id, new.account_vars.clone());
                    memory.storage.insert(c.account_id, new.storage.clone());
                    memory.characters.insert(c.id, new.clone());
                }
                for record in &changes.records {
                    let key = (record.kind.clone(), record.id);
                    match &record.data {
                        Some(data) => memory.records.insert(key, data.clone()),
                        None => memory.records.remove(&key),
                    };
                }
            }
        }
        Ok(())
    }

    /// Everything that belongs to no single character.
    pub async fn records(&self) -> anyhow::Result<Vec<Record>> {
        let record = |kind: String, id, data| Record { kind, id, data: Some(data) };
        match self {
            Self::MariaDb(pool) => {
                let rows = sqlx::query("SELECT kind, id, data FROM records").fetch_all(pool).await?;
                let read = |r: &MySqlRow| {
                    let data: String = r.try_get("data")?;
                    Ok(record(r.try_get("kind")?, r.try_get("id")?, data.into()))
                };
                rows.iter().map(read).collect()
            }
            Self::Memory(memory) => Ok(lock(memory)
                .records
                .iter()
                .map(|((kind, id), data)| record(kind.clone(), *id, data.clone()))
                .collect()),
        }
    }

    /// Who is who, for letters to players who are not online.
    pub async fn everyone(&self) -> anyhow::Result<Vec<Person>> {
        match self {
            Self::MariaDb(pool) => {
                let query = "SELECT id, account_id, name, male, job, base_level, party, guild FROM characters";
                let rows = sqlx::query(query).fetch_all(pool).await?;
                let read = |r: &MySqlRow| {
                    Ok(Person {
                        id: r.try_get("id")?,
                        account_id: r.try_get("account_id")?,
                        name: r.try_get::<String, _>("name")?.into_bytes(),
                        male: r.try_get("male")?,
                        job: r.try_get("job")?,
                        level: r.try_get("base_level")?,
                        party: r.try_get("party")?,
                        guild: r.try_get("guild")?,
                    })
                };
                rows.iter().map(read).collect()
            }
            Self::Memory(memory) => Ok(lock(memory).characters.values().map(|s| Person::of(&s.character)).collect()),
        }
    }

    /// Runs what a script of the owner asks for. Every value comes as text.
    pub async fn query(&self, text: String) -> anyhow::Result<Vec<Vec<Option<String>>>> {
        const MOST: usize = 10_000;
        let Self::MariaDb(pool) = self else { anyhow::bail!("this needs MariaDB; the server runs without a database") };
        let rows = sqlx::raw_sql(sqlx::AssertSqlSafe(text)).fetch_all(pool).await?;
        let value = |row: &MySqlRow, at: usize| {
            let bytes = row.try_get_unchecked::<Option<Vec<u8>>, _>(at)?;
            anyhow::Ok(bytes.map(|b| String::from_utf8_lossy(&b).into_owned()))
        };
        rows.iter().take(MOST).map(|row| (0..row.len()).map(|at| value(row, at)).collect()).collect()
    }

    pub async fn server_vars(&self) -> anyhow::Result<Vars> {
        match self {
            Self::MariaDb(pool) => load_vars(pool, "server_variables", 0).await,
            Self::Memory(memory) => Ok(lock(memory).server_vars.clone()),
        }
    }

    pub async fn save_server_vars(&self, new: &Vars, old: &Vars) -> anyhow::Result<()> {
        match self {
            Self::MariaDb(pool) => {
                let mut tx = pool.begin().await?;
                save_vars(&mut tx, "server_variables", 0, new, Some(old)).await?;
                tx.commit().await?;
            }
            Self::Memory(memory) => lock(memory).server_vars = new.clone(),
        }
        Ok(())
    }
}

fn mentions(data: &Json, character: u32) -> bool {
    match data {
        Json::Object(fields) => {
            fields.get("char_id").and_then(Json::as_u64) == Some(character.into())
                || fields.values().any(|v| mentions(v, character))
        }
        Json::Array(list) => list.iter().any(|v| mentions(v, character)),
        _ => false,
    }
}

/// `LIKE` of SQL.
fn is_like(text: &[u8], pattern: &[u8]) -> bool {
    match pattern {
        [] => text.is_empty(),
        [b'%', rest @ ..] => (0..=text.len()).any(|at| is_like(&text[at..], rest)),
        [one, rest @ ..] => text.first().is_some_and(|c| c == one || *one == b'_') && is_like(&text[1..], rest),
    }
}

/// Rows per statement, well below the limit of 65,535 values.
pub const ROWS: usize = 1000;

async fn fetch(db: impl MySqlExecutor<'_>, query: &'static str, id: u32) -> sqlx::Result<Vec<MySqlRow>> {
    sqlx::query(query).bind(id).fetch_all(db).await
}

async fn load_player(db: &mut MySqlConnection, account_id: u32, slot: u8) -> anyhow::Result<Option<Saved>> {
    let query = sqlx::query("SELECT * FROM characters WHERE account_id = ? AND slot = ?");
    let Some(row) = query.bind(account_id).bind(slot).fetch_optional(&mut *db).await? else {
        return Ok(None);
    };
    let mut saved = from_row(&row)?;
    let id = saved.character.id;
    saved.inventory = load_items(&mut *db, INVENTORY, id).await?;
    saved.cart = load_items(&mut *db, CART, id).await?;
    saved.storage = load_items(&mut *db, STORAGE, account_id).await?;
    let skills = fetch(&mut *db, "SELECT * FROM skills WHERE character_id = ? ORDER BY skill", id).await?;
    saved.skills = skills.iter().map(skill_from).collect::<sqlx::Result<_>>()?;
    let quests = fetch(&mut *db, "SELECT * FROM quests WHERE character_id = ? ORDER BY quest", id).await?;
    saved.quests = quests.iter().map(quest_from).collect::<sqlx::Result<_>>()?;
    saved.vars = load_vars(&mut *db, "character_variables", id).await?;
    saved.account_vars = load_vars(&mut *db, "account_variables", account_id).await?;
    let account = fetch(&mut *db, "SELECT group_id FROM accounts WHERE id = ?", account_id).await?;
    saved.group = account.first().map_or(Ok(0), |r| r.try_get("group_id"))?;
    Ok(Some(saved))
}

pub async fn save_player(tx: &mut MySqlConnection, new: &Saved, old: Option<&Saved>) -> anyhow::Result<()> {
    let c = &new.character;
    sqlx::query(
        "UPDATE characters SET male = ?, job = ?, base_level = ?, job_level = ?, base_exp = ?, \
         job_exp = ?, zeny = ?, hp = ?, max_hp = ?, sp = ?, max_sp = ?, status_points = ?, \
         skill_points = ?, strength = ?, agility = ?, vitality = ?, intelligence = ?, dexterity = ?, \
         luck = ?, hair_style = ?, hair_color = ?, clothes_color = ?, map = ?, x = ?, y = ?, \
         home_map = ?, home_x = ?, home_y = ?, party = ?, guild = ?, options = ?, extra = ? WHERE id = ?",
    )
    .bind(c.male)
    .bind(c.job)
    .bind(c.base_level)
    .bind(c.job_level)
    .bind(c.base_exp)
    .bind(c.job_exp)
    .bind(c.zeny)
    .bind(c.hp)
    .bind(c.max_hp)
    .bind(c.sp)
    .bind(c.max_sp)
    .bind(c.status_points)
    .bind(c.skill_points)
    .bind(c.stats[0])
    .bind(c.stats[1])
    .bind(c.stats[2])
    .bind(c.stats[3])
    .bind(c.stats[4])
    .bind(c.stats[5])
    .bind(c.hair_style)
    .bind(c.hair_color)
    .bind(c.clothes_color)
    .bind(&c.map)
    .bind(new.pos.x)
    .bind(new.pos.y)
    .bind(&new.home_map)
    .bind(new.home.x)
    .bind(new.home.y)
    .bind(c.party)
    .bind(c.guild)
    .bind(c.effect_state & LASTING)
    .bind(extra_of(new).to_string())
    .bind(c.id)
    .execute(&mut *tx)
    .await?;
    for (table, id, items, old) in [
        (INVENTORY, c.id, &new.inventory, old.map(|o| &o.inventory)),
        (CART, c.id, &new.cart, old.map(|o| &o.cart)),
        (STORAGE, c.account_id, &new.storage, old.map(|o| &o.storage)),
    ] {
        if old != Some(items) {
            save_items(tx, table, id, items).await?;
        }
    }
    if old.is_none_or(|old| old.quests != new.quests) {
        save_quests(tx, c.id, &new.quests).await?;
    }
    if old.is_none_or(|old| old.skills != new.skills) {
        save_skills(tx, c.id, &new.skills).await?;
    }
    save_vars(tx, "character_variables", c.id, &new.vars, old.map(|o| &o.vars)).await?;
    save_vars(tx, "account_variables", c.account_id, &new.account_vars, old.map(|o| &o.account_vars)).await?;
    Ok(())
}

/// Falcon, mounts and the like, which stay after a logout. All others
/// come from status effects.
const LASTING: u32 = 0x07f8_0070;

fn extra_of(saved: &Saved) -> Json {
    serde_json::json!({ "effects": saved.effects, "cooldowns": saved.cooldowns, "status": saved.status })
}

fn read_extra(saved: &mut Saved, text: &str) -> anyhow::Result<()> {
    let mut extra: Json = serde_json::from_str(text).context("a character's extra data is damaged")?;
    let mut take = |name| extra.get_mut(name).map(Json::take).unwrap_or_default();
    saved.effects = serde_json::from_value(take("effects")).unwrap_or_default();
    saved.cooldowns = serde_json::from_value(take("cooldowns")).unwrap_or_default();
    saved.status = take("status");
    Ok(())
}

pub async fn save_records(db: &mut MySqlConnection, records: &[Record]) -> sqlx::Result<()> {
    for record in records.iter().filter(|r| r.data.is_none()) {
        let query = sqlx::query("DELETE FROM records WHERE kind = ? AND id = ?");
        query.bind(&record.kind).bind(record.id).execute(&mut *db).await?;
    }
    let kept: Vec<_> = records.iter().filter_map(|r| Some((r, r.data.as_ref()?))).collect();
    if kept.is_empty() {
        return Ok(());
    }
    let mut query = QueryBuilder::<MySql>::new("INSERT INTO records (kind, id, data) ");
    query.push_values(kept, |mut row, (r, data)| {
        row.push_bind(&r.kind).push_bind(r.id).push_bind(data.to_string());
    });
    query.push(" ON DUPLICATE KEY UPDATE data = VALUES(data)");
    query.build().execute(db).await?;
    Ok(())
}

async fn save_skills(db: &mut MySqlConnection, id: u32, skills: &[Skill]) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM skills WHERE character_id = ?").bind(id).execute(&mut *db).await?;
    for part in skills.chunks(ROWS) {
        let mut query = QueryBuilder::<MySql>::new("INSERT INTO skills (character_id, skill, level, flag) ");
        query.push_values(part, |mut row, s| {
            row.push_bind(id).push_bind(s.id).push_bind(s.level).push_bind(s.flag);
        });
        query.build().execute(&mut *db).await?;
    }
    Ok(())
}

/// Where items are kept: the table and whose they are.
pub type Items = (&'static str, &'static str);
const INVENTORY: Items = ("inventory", "character_id");
const CART: Items = ("cart", "character_id");
pub const STORAGE: Items = ("storage", "account_id");

async fn load_items(db: impl MySqlExecutor<'_>, (table, owner): Items, id: u32) -> anyhow::Result<Vec<Option<Stack>>> {
    let mut query = QueryBuilder::<MySql>::new("SELECT * FROM ");
    query.push(table).push(" WHERE ").push(owner).push(" = ").push_bind(id).push(" ORDER BY slot");
    let mut items = Vec::new();
    for row in query.build().fetch_all(db).await? {
        items.resize(usize::from(row.try_get::<u16, _>("slot")?), None);
        items.push(Some(stack_from(&row)?));
    }
    Ok(items)
}

pub async fn save_items(
    db: &mut MySqlConnection,
    (table, owner): Items,
    id: u32,
    items: &[Option<Stack>],
) -> sqlx::Result<()> {
    let mut query = QueryBuilder::<MySql>::new("DELETE FROM ");
    query.push(table).push(" WHERE ").push(owner).push(" = ").push_bind(id);
    query.build().execute(&mut *db).await?;
    add_items(db, (table, owner), id, items).await
}

/// For someone without any so far. Deleting those that are not there would
/// lock the place where others put theirs.
async fn add_items(
    db: &mut MySqlConnection,
    (table, owner): Items,
    id: u32,
    items: &[Option<Stack>],
) -> sqlx::Result<()> {
    let held: Vec<(u16, &Stack)> = (0u16..).zip(items).filter_map(|(slot, s)| Some((slot, s.as_ref()?))).collect();
    for part in held.chunks(ROWS) {
        let mut query = QueryBuilder::<MySql>::new("INSERT INTO ");
        query.push(table).push(" (").push(owner).push(
            ", slot, item, amount, worn, identified, damaged, refine, card1, card2, card3, card4, \
             grade, bound, expires, serial, options) ",
        );
        query.push_values(part, |mut row, (slot, s)| {
            row.push_bind(id).push_bind(*slot).push_bind(s.item).push_bind(s.amount).push_bind(s.worn);
            row.push_bind(s.identified).push_bind(s.damaged).push_bind(s.refine);
            s.cards.iter().for_each(|card| {
                row.push_bind(*card);
            });
            row.push_bind(s.grade).push_bind(s.bound).push_bind(s.expires).push_bind(s.unique);
            row.push_bind(options_text(&s.options));
        });
        query.build().execute(&mut *db).await?;
    }
    Ok(())
}

fn options_text(options: &[(i16, i16, u8); 5]) -> String {
    let used = options.iter().rposition(|o| *o != (0, 0, 0)).map_or(0, |last| last + 1);
    let options: Vec<_> = options[..used].iter().map(|(id, value, param)| format!("{id}:{value}:{param}")).collect();
    options.join(",")
}

fn options_from(text: &str) -> [(i16, i16, u8); 5] {
    let mut options = [(0, 0, 0); 5];
    for (option, text) in options.iter_mut().zip(text.split(',')) {
        let mut parts = text.split(':');
        let mut next = || parts.next().and_then(|n| n.parse::<i16>().ok()).unwrap_or(0);
        *option = (next(), next(), next() as u8);
    }
    options
}

async fn save_quests(db: &mut MySqlConnection, id: u32, quests: &[Quest]) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM quests WHERE character_id = ?").bind(id).execute(&mut *db).await?;
    for part in quests.chunks(ROWS) {
        let mut query = QueryBuilder::<MySql>::new("INSERT INTO quests (character_id, quest, state, ends, counts) ");
        query.push_values(part, |mut row, q| {
            let counts: Vec<String> = q.counts.iter().map(u16::to_string).collect();
            row.push_bind(id).push_bind(q.id).push_bind(q.state as u8).push_bind(q.ends).push_bind(counts.join(","));
        });
        query.build().execute(&mut *db).await?;
    }
    Ok(())
}

type VarKey = (Arc<str>, u32);

fn entries(vars: &Vars) -> HashMap<VarKey, &Value> {
    const LONGEST: usize = 100;
    let named = vars.iter().map(|(name, index, value)| ((name.name(), index), value));
    named
        .filter(|((name, _), _)| {
            let fits = name.len() <= LONGEST;
            if !fits {
                error!("the variable {name} cannot be saved: its name is too long");
            }
            fits
        })
        .collect()
}

/// `table` is one of our own table names, never input.
pub async fn save_vars(
    db: &mut MySqlConnection,
    table: &'static str,
    owner: u32,
    new: &Vars,
    old: Option<&Vars>,
) -> sqlx::Result<()> {
    if old == Some(new) {
        return Ok(());
    }
    let new = entries(new);
    let old = match old {
        Some(old) => entries(old),
        None => {
            let mut query = QueryBuilder::<MySql>::new("DELETE FROM ");
            query.push(table).push(" WHERE owner = ").push_bind(owner);
            query.build().execute(&mut *db).await?;
            HashMap::new()
        }
    };
    let gone: Vec<&VarKey> = old.keys().filter(|key| !new.contains_key(key)).collect();
    for part in gone.chunks(ROWS) {
        let mut query = QueryBuilder::<MySql>::new("DELETE FROM ");
        query.push(table).push(" WHERE owner = ").push_bind(owner).push(" AND (name, idx) IN ");
        query.push_tuples(part, |mut row, (name, index)| {
            row.push_bind(name.to_string()).push_bind(*index);
        });
        query.build().execute(&mut *db).await?;
    }
    let changed: Vec<_> = new.iter().filter(|(key, value)| old.get(key) != Some(value)).collect();
    for part in changed.chunks(ROWS) {
        let mut query = QueryBuilder::<MySql>::new("INSERT INTO ");
        query.push(table).push(" (owner, name, idx, number, text) ");
        query.push_values(part, |mut row, ((name, index), value)| {
            let (number, text) = match value {
                Value::Str(text) => (None, Some(text.to_string())),
                other => (Some(other.as_int()), None),
            };
            row.push_bind(owner).push_bind(name.to_string()).push_bind(*index).push_bind(number).push_bind(text);
        });
        query.push(" ON DUPLICATE KEY UPDATE number = VALUES(number), text = VALUES(text)");
        query.build().execute(&mut *db).await?;
    }
    Ok(())
}

async fn load_vars(db: impl MySqlExecutor<'_>, table: &'static str, owner: u32) -> anyhow::Result<Vars> {
    let mut query = QueryBuilder::<MySql>::new("SELECT name, idx, number, text FROM ");
    query.push(table).push(" WHERE owner = ").push_bind(owner);
    let mut vars = Vars::default();
    for row in query.build().fetch_all(db).await? {
        let (name, index): (String, u32) = (row.try_get("name")?, row.try_get("idx")?);
        let value = match row.try_get::<Option<i64>, _>("number")? {
            Some(number) => Value::Int(number),
            None => Value::text(row.try_get::<Option<String>, _>("text")?.unwrap_or_default()),
        };
        vars.set(VarRef::named(&name, index, 0), value);
    }
    Ok(vars)
}

fn stack_from(r: &MySqlRow) -> sqlx::Result<Stack> {
    Ok(Stack {
        item: r.try_get("item")?,
        amount: r.try_get("amount")?,
        worn: r.try_get("worn")?,
        identified: r.try_get("identified")?,
        damaged: r.try_get("damaged")?,
        refine: r.try_get("refine")?,
        cards: [r.try_get("card1")?, r.try_get("card2")?, r.try_get("card3")?, r.try_get("card4")?],
        grade: r.try_get("grade")?,
        options: options_from(r.try_get("options")?),
        bound: r.try_get("bound")?,
        expires: r.try_get("expires")?,
        unique: r.try_get("serial")?,
    })
}

fn skill_from(r: &MySqlRow) -> sqlx::Result<Skill> {
    Ok(Skill { id: r.try_get("skill")?, level: r.try_get("level")?, flag: r.try_get("flag")? })
}

fn quest_from(r: &MySqlRow) -> sqlx::Result<Quest> {
    let counts: String = r.try_get("counts")?;
    Ok(Quest {
        id: r.try_get("quest")?,
        state: match r.try_get::<u8, _>("state")? {
            0 => QuestState::Inactive,
            1 => QuestState::Active,
            _ => QuestState::Complete,
        },
        ends: r.try_get("ends")?,
        counts: counts.split(',').filter_map(|n| n.parse().ok()).collect(),
    })
}

/// How often to repeat what the database gave up because of others.
const TRIES: usize = 5;

/// The database undid the transaction, as two of them waited for each other.
fn is_deadlock(error: &anyhow::Error) -> bool {
    let code = error.downcast_ref::<sqlx::Error>().and_then(|e| e.as_database_error()?.code());
    code.is_some_and(|code| code == "40001")
}

pub fn is_duplicate(error: &sqlx::Error) -> bool {
    error.as_database_error().is_some_and(|e| e.is_unique_violation())
}

fn from_row(r: &MySqlRow) -> anyhow::Result<Saved> {
    let stats = [
        r.try_get("strength")?,
        r.try_get("agility")?,
        r.try_get("vitality")?,
        r.try_get("intelligence")?,
        r.try_get("dexterity")?,
        r.try_get("luck")?,
    ];
    let character = Character {
        id: r.try_get("id")?,
        account_id: r.try_get("account_id")?,
        slot: r.try_get("slot")?,
        name: r.try_get::<String, _>("name")?.into_bytes(),
        job: r.try_get("job")?,
        male: r.try_get("male")?,
        base_level: r.try_get("base_level")?,
        job_level: r.try_get("job_level")?,
        base_exp: r.try_get("base_exp")?,
        job_exp: r.try_get("job_exp")?,
        zeny: r.try_get("zeny")?,
        hp: r.try_get("hp")?,
        max_hp: r.try_get("max_hp")?,
        sp: r.try_get("sp")?,
        max_sp: r.try_get("max_sp")?,
        status_points: r.try_get("status_points")?,
        skill_points: r.try_get("skill_points")?,
        stats,
        hair_style: r.try_get("hair_style")?,
        hair_color: r.try_get("hair_color")?,
        clothes_color: r.try_get("clothes_color")?,
        map: r.try_get("map")?,
        speed: WALK_SPEED,
        party: r.try_get("party")?,
        guild: r.try_get("guild")?,
        effect_state: r.try_get("options")?,
        // Worked out from the equipment.
        ..Character::default()
    };
    let mut saved = Saved {
        character,
        pos: Pos::new(r.try_get("x")?, r.try_get("y")?),
        home_map: r.try_get("home_map")?,
        home: Pos::new(r.try_get("home_x")?, r.try_get("home_y")?),
        ..Saved::default()
    };
    read_extra(&mut saved, r.try_get("extra")?)?;
    Ok(saved)
}

/// A level 1 Novice, with rAthena's starting values.
pub fn novice(account_id: u32) -> Character {
    Character {
        account_id,
        base_level: 1,
        job_level: 1,
        hp: 40,
        max_hp: 40,
        sp: 11,
        max_sp: 11,
        status_points: 48,
        stats: [1; 6],
        speed: WALK_SPEED,
        ..Character::default()
    }
}
