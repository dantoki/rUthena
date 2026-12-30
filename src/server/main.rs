mod setup;
mod terminal;

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail, ensure};
use clap::{Parser, Subcommand};
use rusthena_server::config::Config;
use rusthena_server::db::{Account, Db};
use rusthena_server::{Server, import, migrate, password};
use tracing::info;
use tracing_subscriber::EnvFilter;

/// Many threads allocate at the same time, and what one of them allocated is
/// often freed by another.
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// What `rusthena migrate` leaves behind.
const REPORT: &str = "migrate-report.txt";

#[derive(Parser)]
#[command(name = "rusthena", version, about = "Ragnarok Online server")]
struct Cli {
    #[arg(long, default_value = "conf/rusthena.toml", global = true)]
    config: PathBuf,
    #[command(subcommand)]
    command: Option<Task>,
}

#[derive(Subcommand)]
enum Task {
    /// Run the server (default)
    Run,
    /// Write a config; asks for what is not given
    Setup(setup::Answers),
    /// Load everything as for a start, without starting; fails if something is wrong
    Check,
    /// Create a game account; asks for the password
    AddAccount {
        name: String,
        #[arg(long)]
        female: bool,
        /// YYMMDD; the client asks for it when a character is deleted
        #[arg(long, value_parser = birth_date)]
        birth_date: Option<String>,
    },
    /// Keep an account out, for good or for some hours
    Ban {
        name: String,
        #[arg(long)]
        hours: Option<u32>,
    },
    /// Let a banned account in again
    Unban { name: String },
    /// Change an account's password; asks for the new one
    Password { name: String },
    /// Let a player who forgot the PIN choose a new one
    ResetPin { name: String },
    /// Put an account into a group of conf/groups.yml, which says what it may do
    Group { name: String, number: u32 },
    /// Allow an account to use all @commands (group 99), or forbid it with --remove
    GameMaster {
        name: String,
        #[arg(long)]
        remove: bool,
    },
    /// Take over accounts, characters and all else from the database of an rAthena server
    Migrate {
        /// mysql://user:password@host/database of rAthena, which is only read. "-" reads it
        /// from the input, so that no other user of this machine sees the password
        rathena: String,
        /// Go on although characters are marked as online, after rAthena crashed
        #[arg(long)]
        ignore_online: bool,
    },
    /// Update to the version in an rAthena folder; says what changed
    Import {
        /// Leave this out with --back
        #[arg(required_unless_present = "back")]
        rathena: Option<PathBuf>,
        /// Return to the version before the last import
        #[arg(long, conflicts_with = "rathena")]
        back: bool,
        /// The folder of the server
        #[arg(long, default_value = ".")]
        to: PathBuf,
    },
    /// Take over the config and all files you changed from another server folder, for upgrades
    Keep { from: PathBuf },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    // A check says at its end whether all is well; only problems matter before.
    let level = if matches!(cli.command, Some(Task::Check)) { "warn" } else { "info" };
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| level.into());
    tracing_subscriber::fmt().with_env_filter(filter).with_ansi(std::io::stdout().is_terminal()).init();
    let config = || Config::load(&cli.config);
    match cli.command.unwrap_or(Task::Run) {
        Task::Run => run(config()?).await,
        Task::Setup(answers) => setup::run(&cli.config, answers).await,
        Task::Check => setup::check(config()?).await,
        Task::AddAccount { name, female, birth_date } => add_account(&config()?, &name, !female, birth_date).await,
        Task::Ban { name, hours } => {
            let (db, account) = find(&config()?, &name).await?;
            let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
            db.ban(account.id, hours.map(|h| now + u64::from(h) * 3600)).await?;
            println!("{name} is banned {}.", hours.map_or("for good".into(), |h| format!("for {h} hours")));
            println!("This counts from the next login. A player who is in the game now stays until then.");
            Ok(())
        }
        Task::Unban { name } => {
            let (db, account) = find(&config()?, &name).await?;
            db.ban(account.id, Some(0)).await?;
            println!("{name} can log in again.");
            Ok(())
        }
        Task::Password { name } => {
            let (db, account) = find(&config()?, &name).await?;
            db.set_password(account.id, &new_password()?).await?;
            println!("{name} has a new password.");
            Ok(())
        }
        Task::ResetPin { name } => {
            let (db, account) = find(&config()?, &name).await?;
            db.set_pin(account.id, None).await?;
            println!("{name} chooses a new PIN at the next login.");
            Ok(())
        }
        Task::GameMaster { name, remove } => {
            let (db, _) = find(&config()?, &name).await?;
            db.set_group(&name, if remove { 0 } else { rusthena_map::ADMIN }).await?;
            println!("{name} {} a game master from the next login", if remove { "is no longer" } else { "is" });
            Ok(())
        }
        Task::Group { name, number } => {
            let config = config()?;
            let mut groups = std::fs::read_to_string("conf/groups.yml").context("reading conf/groups.yml")?;
            groups += &std::fs::read_to_string("conf/import/groups.yml").unwrap_or_default();
            let known = groups.lines().filter_map(|l| l.trim_start().strip_prefix("- Id:"));
            let known: Vec<&str> = known.map(str::trim).collect();
            ensure!(
                known.contains(&&*number.to_string()),
                "there is no group {number} in conf/groups.yml, only {}",
                known.join(", ")
            );
            let (db, _) = find(&config, &name).await?;
            db.set_group(&name, number).await?;
            println!("{name} is in group {number} from the next login");
            Ok(())
        }
        Task::Migrate { rathena, ignore_online } => {
            let rathena = if rathena == "-" { terminal::line()? } else { rathena };
            let report = migrate::run(&config()?, &rathena, ignore_online).await?;
            println!("{report}");
            std::fs::write(REPORT, report.text(usize::MAX)).with_context(|| format!("writing {REPORT}"))?;
            println!("{REPORT} has all of this with every name.");
            Ok(())
        }
        Task::Import { rathena, to, .. } => match rathena {
            Some(rathena) => import::run(&rathena, &to),
            None => import::back(&to),
        },
        Task::Keep { from } => import::keep(&from, Path::new(".")),
    }
}

async fn open(config: &Config) -> anyhow::Result<Db> {
    ensure!(config.database != "memory", "accounts need a real database; set `database` in the config");
    Db::open(&config.database).await
}

async fn find(config: &Config, name: &str) -> anyhow::Result<(Db, Account)> {
    let db = open(config).await?;
    let account = db.account(name).await?.with_context(|| format!("there is no account {name}"))?;
    Ok((db, account))
}

fn birth_date(text: &str) -> anyhow::Result<String> {
    ensure!(text.len() == 6 && text.bytes().all(|b| b.is_ascii_digit()), "six digits, YYMMDD");
    let (month, day): (u8, u8) = (text[2..4].parse()?, text[4..].parse()?);
    ensure!((1..=12).contains(&month) && (1..=31).contains(&day), "there is no such day; the order is YYMMDD");
    Ok(text.into())
}

/// Asks for a password and returns its hash.
fn new_password() -> anyhow::Result<String> {
    let secret = terminal::secret("Password")?;
    ensure!((6..=23).contains(&secret.len()), "passwords are 6 to 23 characters");
    password::hash(secret.as_bytes())
}

async fn run(config: Config) -> anyhow::Result<()> {
    let db = Db::open(&config.database).await?;
    if config.database == "memory" {
        tracing::warn!("database = \"memory\": everything is lost when the server stops");
        // Everyone knows their password, so they are only for this computer.
        if config.listen.is_loopback() {
            let hash = password::hash(b"test")?;
            for name in ["test1", "test2"] {
                db.create_account(name, &hash, true).await?;
            }
            db.set_group("test1", rusthena_map::ADMIN).await?;
            info!("created accounts test1 (game master) and test2, password: test");
        } else {
            info!("no test accounts, as others can reach {}; for them, set listen = \"127.0.0.1\"", config.listen);
        }
        // More game masters, as name:password with spaces between them.
        for own in std::env::var("RUSTHENA_TRY_ACCOUNT").unwrap_or_default().split_whitespace() {
            let (name, secret) = own.split_once(':').context("RUSTHENA_TRY_ACCOUNT is name:password")?;
            db.create_account(name, &password::hash(secret.as_bytes())?, true).await?;
            db.set_group(name, rusthena_map::ADMIN).await?;
            info!("created the game master {name}");
        }
    }
    let server = Server::start(config, db).await?;
    tokio::select! {
        result = shutdown_requested() => result?,
        () = server.ended() => {}
    }
    info!("stopping");
    server.stop().await?;
    info!("all players saved");
    Ok(())
}

async fn shutdown_requested() -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut terminate = signal(SignalKind::terminate())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result?,
            _ = terminate.recv() => {}
        }
    }
    #[cfg(windows)]
    {
        use tokio::signal::windows::{ctrl_break, ctrl_close, ctrl_logoff, ctrl_shutdown};
        let (mut stop, mut close, mut logoff, mut shutdown) =
            (ctrl_break()?, ctrl_close()?, ctrl_logoff()?, ctrl_shutdown()?);
        // Closing the window leaves about five seconds to save.
        tokio::select! {
            result = tokio::signal::ctrl_c() => result?,
            _ = stop.recv() => {}
            _ = close.recv() => {}
            _ = logoff.recv() => {}
            _ = shutdown.recv() => {}
        }
    }
    Ok(())
}

async fn add_account(config: &Config, name: &str, male: bool, birth_date: Option<String>) -> anyhow::Result<()> {
    let valid = (4..=23).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    ensure!(valid, "account names are 4 to 23 letters, digits or underscores");
    let db = open(config).await?;
    ensure!(db.account(name).await?.is_none(), "account {name} already exists");
    let Some(id) = db.create_account(name, &new_password()?, male).await? else {
        bail!("account {name} already exists");
    };
    if let Some(date) = birth_date {
        db.set_birth_date(id, &date).await?;
    }
    println!("Created account {name} ({id})");
    Ok(())
}
