use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow, ensure};
use clap::ValueEnum;
use rusthena_data::Ruleset;
use rusthena_plugins::Grants;
use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    Renewal,
    PreRenewal,
}

impl From<Mode> for Ruleset {
    fn from(mode: Mode) -> Self {
        match mode {
            Mode::Renewal => Self::Renewal,
            Mode::PreRenewal => Self::PreRenewal,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Config {
    pub name: String,
    pub mode: Mode,
    /// `mysql://user:password@host/database`, or `memory` for a throwaway test.
    pub database: String,
    /// The folder with `conf`, `db`, `npc` and `rules`.
    pub data: PathBuf,
    pub listen: IpAddr,
    /// Address given to players from the internet. Without it, players are sent
    /// to the address they connected to, which is right for LAN and direct hosting.
    pub public_ip: Option<Ipv4Addr>,
    pub login_port: u16,
    pub char_port: u16,
    pub map_port: u16,
    /// For emblems and settings, over HTTP; its address is set in the client.
    pub web_port: u16,
    /// Numbers for Prometheus, under `/metrics`. Without it there are none.
    pub metrics_port: Option<u16>,
    /// Anyone who reaches this address can read them.
    pub metrics_listen: IpAddr,
    /// Map worker threads; 0 picks one per core.
    pub workers: usize,
    pub character_slots: u8,
    /// Ask for four digits before a character can be chosen.
    pub pin: bool,
    /// Hours between asking for a character's deletion and being allowed to do it.
    pub delete_delay_hours: u32,
    pub max_connections: usize,
    pub max_connections_per_ip: usize,
    /// Where plugins are.
    pub plugin_folder: PathBuf,
    /// Plugins that may run, and what they may do.
    pub plugins: Grants,
    pub rates: Rates,
    pub start: Start,
    /// Where this was read from.
    #[serde(skip)]
    pub file: Option<PathBuf>,
}

/// How generous the server is, in percent.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Rates {
    pub base_exp: u32,
    pub job_exp: u32,
    pub drop: u32,
    /// Part of the experience needed for the next level that a death costs.
    pub death_penalty: u32,
}

/// What a new character begins with.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Start {
    pub map: String,
    pub x: u16,
    pub y: u16,
    pub zeny: u32,
    pub items: Vec<StartItem>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartItem {
    pub id: u32,
    #[serde(default = "one")]
    pub amount: u16,
    /// Put it on at once.
    #[serde(default)]
    pub worn: bool,
}

fn one() -> u16 {
    1
}

impl Default for Rates {
    fn default() -> Self {
        Self { base_exp: 100, job_exp: 100, drop: 100, death_penalty: 1 }
    }
}

impl Default for Start {
    fn default() -> Self {
        const KNIFE: u32 = 1201;
        const COTTON_SHIRT: u32 = 2301;
        let items = [KNIFE, COTTON_SHIRT].map(|id| StartItem { id, amount: 1, worn: true }).into();
        Self { map: "prontera".into(), x: 156, y: 191, zeny: 0, items }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            name: "Rusthena".into(),
            mode: Mode::Renewal,
            database: "memory".into(),
            data: ".".into(),
            listen: Ipv4Addr::UNSPECIFIED.into(),
            public_ip: None,
            login_port: 6900,
            char_port: 6121,
            map_port: 5121,
            web_port: 8888,
            metrics_port: None,
            metrics_listen: Ipv4Addr::LOCALHOST.into(),
            workers: 0,
            character_slots: 15,
            pin: false,
            delete_delay_hours: 24,
            max_connections: 10_000,
            max_connections_per_ip: 20,
            plugin_folder: "plugins".into(),
            plugins: Grants::new(),
            rates: Rates::default(),
            start: Start::default(),
            file: None,
        }
    }
}

/// Replaces `database`, so that the password need not be in a file.
pub const DATABASE_VARIABLE: &str = "RUSTHENA_DATABASE";

/// The database from the environment, if there is one.
pub fn database_variable() -> Option<String> {
    std::env::var(DATABASE_VARIABLE).ok().filter(|url| !url.is_empty())
}

impl Config {
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading {} (`rusthena setup` creates it)", path.display()))?;
        let mut config = Self::parse(&text).with_context(|| path.display().to_string())?;
        config.file = Some(path.to_owned());
        if let Some(url) = database_variable() {
            config.database = url;
        }
        ensure!(!config.database.is_empty(), "set {DATABASE_VARIABLE}, or `database` in {}", path.display());
        Ok(config)
    }

    pub fn parse(text: &str) -> anyhow::Result<Self> {
        let config: Self = toml::from_str(text).map_err(|e| {
            // The error's own text shows the line, which can hold the database password.
            let line = e.span().map_or(0, |s| text[..s.start].matches('\n').count() + 1);
            anyhow!("line {line}: {}", e.message())
        })?;
        // The client shows slots in pages of three.
        ensure!(
            (3..=15).contains(&config.character_slots) && config.character_slots.is_multiple_of(3),
            "character_slots must be 3, 6, 9, 12 or 15"
        );
        // Windows would let both have it, at different addresses.
        let ports = [config.login_port, config.char_port, config.map_port, config.web_port];
        ensure!(
            config.metrics_port.is_none_or(|port| !ports.contains(&port)),
            "metrics_port must not be one of the ports for players"
        );
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metrics_are_off_and_never_where_players_connect() {
        let config = Config::parse("").unwrap();
        assert!(config.metrics_port.is_none() && config.metrics_listen.is_loopback());
        assert_eq!(Config::parse("metrics_port = 9180").unwrap().metrics_port, Some(9180));
        assert!(Config::parse("metrics_port = 8888").is_err());
        assert!(Config::parse("web_port = 80\nmetrics_port = 80").is_err());
    }

    #[test]
    fn errors_do_not_show_the_password() {
        let error = Config::parse("workers = 1\ndatabase = \"mysql://a:secret@b/c\n").unwrap_err();
        let text = format!("{error:?}");
        assert!(text.contains("line 2") && !text.contains("secret"), "{text}");
    }
}
