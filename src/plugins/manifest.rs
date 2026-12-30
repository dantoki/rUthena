use anyhow::ensure;
use serde::Deserialize;

use crate::{API, Permission};

/// `plugin.toml`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// Also the name of the folder.
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    /// The version of the plugin interface it was written for.
    pub api: u32,
    /// Lower ones run first; equal ones by name.
    #[serde(default)]
    pub order: i32,
    #[serde(default)]
    pub permissions: Vec<Permission>,
    /// How often `timer` is called.
    pub timer_ms: Option<u64>,
    #[serde(default)]
    pub commands: Vec<Command>,
    /// New commands for NPC scripts.
    #[serde(default)]
    pub script_commands: Vec<String>,
}

/// A command players type as `@name`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Command {
    pub name: String,
    #[serde(default)]
    pub who: Who,
    #[serde(default)]
    pub help: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Who {
    Everyone,
    #[default]
    GameMaster,
}

const SHORTEST_TIMER_MS: u64 = 100;
const LONGEST_NAME: usize = 32;

fn is_name(text: &str, also: u8) -> bool {
    let fits = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == also;
    (1..=LONGEST_NAME).contains(&text.len()) && text.bytes().all(fits)
}

impl Manifest {
    pub fn read(text: &str) -> anyhow::Result<Self> {
        let m: Self = toml::from_str(text)?;
        ensure!(m.api == API, "it is written for plugin interface {}, this server has {API}", m.api);
        ensure!(is_name(&m.name, b'-'), "a name is up to {LONGEST_NAME} of a-z, 0-9 and -");
        for name in m.commands.iter().map(|c| &c.name).chain(&m.script_commands) {
            let valid = is_name(name, b'_') && !name.starts_with(|c: char| c.is_ascii_digit());
            ensure!(valid, "a command is up to {LONGEST_NAME} of a-z, 0-9 and _, not {name:?}");
        }
        let timer = m.timer_ms.is_none_or(|ms| ms >= SHORTEST_TIMER_MS);
        ensure!(timer, "timer_ms is at least {SHORTEST_TIMER_MS}");
        Ok(m)
    }

    /// What the server owner writes to enable it.
    pub fn grant_line(&self) -> String {
        let permissions: Vec<String> = self.permissions.iter().map(|p| format!("\"{}\"", p.name())).collect();
        format!("{} = [{}]", self.name, permissions.join(", "))
    }
}
