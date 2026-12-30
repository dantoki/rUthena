//! `rusthena setup` and `rusthena check`.

use std::net::Ipv4Addr;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, anyhow, bail, ensure};
use clap::{Args, ValueEnum};
use rusthena_server::Server;
use rusthena_server::config::{Config, DATABASE_VARIABLE, Mode, database_variable};
use rusthena_server::db::Db;
use sqlx::mysql::{MySqlConnectOptions, MySqlConnection, MySqlDatabaseError};
use sqlx::{ConnectOptions, Connection, Row};

use crate::terminal;

const EXAMPLE: &str = include_str!("../../conf/rusthena.example.toml");

#[derive(Args)]
pub struct Answers {
    /// Name players see in the server list
    #[arg(long)]
    name: Option<String>,
    #[arg(long, value_enum)]
    mode: Option<Mode>,
    /// mysql://user:password@host/database, or "memory" for a try.
    /// "-" reads it from the input, so that no other user of this machine sees the password
    #[arg(long)]
    database: Option<String>,
    /// Address for players from the internet
    #[arg(long)]
    public_ip: Option<Ipv4Addr>,
    /// Replace an existing config
    #[arg(long)]
    force: bool,
}

pub async fn run(path: &Path, answers: Answers) -> anyhow::Result<()> {
    ensure!(answers.force || !path.exists(), "{} exists already; --force replaces it", path.display());
    let interactive = terminal::is_interactive() && answers.database.as_deref() != Some("-");
    let ask = |question, default: &str| {
        if interactive { terminal::ask(question, default) } else { Ok(default.to_owned()) }
    };
    let name = answers.name.map_or_else(|| ask("Server name", "Rusthena"), Ok)?;
    ensure!((1..=20).contains(&name.len()), "the client shows names of 1 to 20 characters");
    let mode = match answers.mode {
        Some(mode) => mode,
        None => Mode::from_str(&ask("renewal or pre-renewal", "renewal")?, true).map_err(|e| anyhow!(e))?,
    };
    let public_ip = match answers.public_ip {
        Some(ip) => Some(ip),
        None => match ask("Public IP address, for players from the internet", "none")?.as_str() {
            "none" => None,
            ip => Some(ip.parse().with_context(|| format!("{ip} is not an IPv4 address"))?),
        },
    };
    let from_environment = database_variable().filter(|_| answers.database.is_none());
    let database = match (answers.database, &from_environment) {
        (Some(input), _) if input == "-" => terminal::line()?,
        (Some(url), _) => url,
        (None, Some(url)) => url.clone(),
        (None, None) if interactive => ask_database(mode)?,
        (None, None) => bail!("give --database or set {DATABASE_VARIABLE}; `--database memory` is enough for a try"),
    };
    if database != "memory" {
        pending_updates(&database).await?;
        println!("The database can be reached.");
    }

    let stored = if from_environment.is_some() { "" } else { &database };
    write_private(path, &fill(&name, mode, stored, public_ip)?)?;
    println!("Wrote {}. Rates and more can be changed there.", path.display());
    if from_environment.is_some() {
        println!("The database is not in it: {DATABASE_VARIABLE} must be set whenever the server starts.");
    }
    if database != "memory" {
        println!("Next: `rusthena add-account NAME`, `rusthena game-master NAME`, then `rusthena` to start.");
    }
    Ok(())
}

fn ask_database(mode: Mode) -> anyhow::Result<String> {
    let host = terminal::ask("Database address, or memory to try without one", "127.0.0.1")?;
    if host == "memory" {
        return Ok(host);
    }
    let database = terminal::ask("Database name", if mode == Mode::Renewal { "rusthena" } else { "rusthena_pre" })?;
    let user = terminal::ask("Database user", "rusthena")?;
    let password = terminal::secret("Database password")?;
    Ok(format!("mysql://{}:{}@{host}/{}", escape(&user), escape(&password), escape(&database)))
}

fn escape(text: &str) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"-_.~".contains(&b);
    text.bytes().map(|b| if plain(b) { char::from(b).to_string() } else { format!("%{b:02X}") }).collect()
}

/// The example config with these values, so that its explanations stay.
fn fill(name: &str, mode: Mode, database: &str, public_ip: Option<Ipv4Addr>) -> anyhow::Result<String> {
    let text = |value: &str| toml::Value::from(value).to_string();
    let mode = mode.to_possible_value().context("this mode has no name")?;
    let mut values = vec![("name = ", text(name)), ("mode = ", text(mode.get_name())), ("database = ", text(database))];
    if database == "memory" {
        // A try with accounts everyone knows is only for this computer.
        values.push(("listen = ", text("127.0.0.1")));
    }
    values.extend(public_ip.map(|ip| ("# public_ip = ", text(&ip.to_string()))));
    let mut lines: Vec<String> = EXAMPLE.lines().skip_while(|l| !l.starts_with("name")).map(str::to_owned).collect();
    for (key, value) in values {
        let line = lines.iter_mut().find(|l| l.starts_with(key)).with_context(|| format!("no line for {key}"))?;
        *line = format!("{}{value}", key.trim_start_matches("# "));
    }
    Ok(lines.join("\n") + "\n")
}

/// Only for the owner, because it can hold the database password.
fn write_private(path: &Path, text: &str) -> anyhow::Result<()> {
    let fresh = path.with_extension("new");
    let _ = std::fs::remove_file(&fresh);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let write = || {
        std::io::Write::write_all(&mut options.open(&fresh)?, text.as_bytes())?;
        std::fs::rename(&fresh, path)
    };
    write().with_context(|| format!("writing {}", path.display()))
}

/// Loads everything as for a start, but touches neither the database nor the
/// configured ports, so it can run next to the live server.
pub async fn check(config: Config) -> anyhow::Result<()> {
    if config.database == "memory" {
        println!("Database: memory. Everything is lost when the server stops.");
    } else {
        match pending_updates(&config.database).await? {
            0 => println!("Database: reached, up to date."),
            n => println!("Database: reached. The next start makes {n} updates to its tables; back it up before."),
        }
    }
    let (login_port, char_port, map_port, web_port) = (0, 0, 0, 0);
    let listen = Ipv4Addr::LOCALHOST.into();
    let config = Config { listen, login_port, char_port, map_port, web_port, metrics_port: None, ..config };
    // Scripts and plugins run at the start; what they save must not reach the real database.
    let server = Server::start(config, Db::open("memory").await?).await.context("the server would not start")?;
    server.stop().await?;
    println!("Config, data, rules and plugins: fine.");
    Ok(())
}

/// How many table updates of this version the database does not have yet.
async fn pending_updates(url: &str) -> anyhow::Result<usize> {
    const FORM: &str = "the database must look like mysql://user:password@host/name; \
                        special characters in the password are written as in web addresses, @ is %40";
    ensure!(url.starts_with("mysql://") || url.starts_with("mariadb://"), FORM);
    let options: MySqlConnectOptions = url.parse().context(FORM)?;
    ensure!(options.get_database().is_some_and(|name| !name.is_empty()), FORM);
    let connecting = tokio::time::timeout(Duration::from_secs(10), options.connect());
    let mut connection = match connecting.await {
        Ok(result) => result.map_err(|e| explain(e, &options))?,
        Err(_) => bail!("the database at {} does not answer; is a firewall in between?", place(&options)),
    };
    let result = compare(&mut connection).await;
    let _ = connection.close().await;
    result
}

async fn compare(connection: &mut MySqlConnection) -> anyhow::Result<usize> {
    let query = sqlx::query("SELECT version, checksum, success FROM _sqlx_migrations ORDER BY version");
    let rows = match query.fetch_all(connection).await {
        Err(e) if number(&e) == Some(NO_SUCH_TABLE) => Vec::new(),
        other => other.context("reading the state of the database")?,
    };
    let known = sqlx::migrate!("../../sql-files");
    for row in &rows {
        let version: i64 = row.try_get("version")?;
        let success: bool = row.try_get("success")?;
        ensure!(success, "table update {version} failed halfway; restore a backup");
        let update = known.iter().find(|m| m.version == version);
        let update = update.context("the database was used by a newer version of this server")?;
        let checksum: Vec<u8> = row.try_get("checksum")?;
        ensure!(
            update.checksum[..] == checksum[..],
            "table update {version} is not the one the database was made with"
        );
    }
    Ok(known.iter().count() - rows.len())
}

const DATABASE_DENIED: u16 = 1044;
const LOGIN_DENIED: u16 = 1045;
const NO_SUCH_DATABASE: u16 = 1049;
const NO_SUCH_TABLE: u16 = 1146;

fn number(error: &sqlx::Error) -> Option<u16> {
    Some(error.as_database_error()?.try_downcast_ref::<MySqlDatabaseError>()?.number())
}

fn place(options: &MySqlConnectOptions) -> String {
    match options.get_socket() {
        Some(socket) => socket.display().to_string(),
        None => format!("{}:{}", options.get_host(), options.get_port()),
    }
}

fn explain(error: sqlx::Error, options: &MySqlConnectOptions) -> anyhow::Error {
    let (user, name) = (options.get_username(), options.get_database().unwrap_or_default());
    let place = place(options);
    let create = format!(
        "To create it, run this in MariaDB as its administrator, with your own password:\n  \
         CREATE DATABASE `{name}`;\n  \
         CREATE USER '{user}'@'localhost' IDENTIFIED BY '...';\n  \
         GRANT ALL ON `{name}`.* TO '{user}'@'localhost';"
    );
    match (number(&error), &error) {
        (Some(LOGIN_DENIED), _) => anyhow!("{place} refuses user {user}: wrong password, or no such user.\n{create}"),
        (Some(NO_SUCH_DATABASE), _) => anyhow!("there is no database {name} on {place}.\n{create}"),
        (Some(DATABASE_DENIED), _) => anyhow!("user {user} may not use database {name}, or it is missing.\n{create}"),
        (_, sqlx::Error::Io(e)) => anyhow!("no database answers at {place} ({e}). Is MariaDB running there?"),
        _ => anyhow::Error::new(error).context(format!("connecting to the database at {place}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_end_up_in_the_config() {
        let url = format!("mysql://me:{}@db/x", escape("p@ss/w\"rd"));
        let text = fill("My \"RO\"", Mode::PreRenewal, &url, Some(Ipv4Addr::new(203, 0, 113, 9))).unwrap();
        let config = Config::parse(&text).unwrap();
        assert_eq!(
            (config.name.as_str(), config.mode, config.database.as_str(), config.public_ip),
            ("My \"RO\"", Mode::PreRenewal, "mysql://me:p%40ss%2Fw%22rd@db/x", Some(Ipv4Addr::new(203, 0, 113, 9)))
        );
        let tried = Config::parse(&fill("a", Mode::Renewal, "memory", None).unwrap()).unwrap();
        assert!(tried.listen.is_loopback());
    }
}
