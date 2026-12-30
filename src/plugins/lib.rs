//! Finds, checks and compiles plugins. What they can do to the game is in the
//! world crate; this one knows only names, permissions and signatures.

mod manifest;
mod rules;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use anyhow::{Context, bail, ensure};
use tracing::{info, warn};
use wasmtime::{Config, Engine, ExternType, Module, ValType};

pub use manifest::{Command, Manifest, Who};
pub use rules::{FUNCTIONS, Hook, Permission};

/// The plugin interface this server speaks.
pub const API: u32 = 1;
/// Imports of plugins come from this WebAssembly module.
pub const NAMESPACE: &str = "rusthena";

/// What the server owner allows, by plugin name. Others are not loaded.
pub type Grants = BTreeMap<String, Vec<Permission>>;

/// A plugin that is allowed to run, not compiled yet.
#[derive(Debug, Clone)]
pub struct Found {
    pub folder: PathBuf,
    pub manifest: Manifest,
}

/// Reads the plugins that `grants` names, in the order they are to run.
pub fn discover(folder: &Path, grants: &Grants) -> anyhow::Result<Vec<Found>> {
    let mut found = Vec::new();
    if folder.is_dir() {
        let entries = std::fs::read_dir(folder).with_context(|| format!("reading {}", folder.display()))?;
        for entry in entries {
            let folder = entry?.path();
            let file = folder.join("plugin.toml");
            if !file.is_file() {
                continue;
            }
            let name = folder.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_owned();
            let text = std::fs::read_to_string(&file).with_context(|| format!("reading {}", file.display()))?;
            // A broken plugin nobody asked for is no reason to stop.
            let manifest = match Manifest::read(&text) {
                Err(e) if !grants.contains_key(&name) => {
                    warn!("plugin {name} is not enabled and has a broken plugin.toml: {e:#}");
                    continue;
                }
                other => other.with_context(|| format!("plugin {name}: plugin.toml"))?,
            };
            ensure!(manifest.name == name, "plugin {} must be in a folder of that name, not {name}", manifest.name);
            let Some(allowed) = grants.get(&name) else {
                info!("plugin {name} is not enabled; to enable it, add to [plugins]: {}", manifest.grant_line());
                continue;
            };
            let missing: Vec<_> = manifest.permissions.iter().filter(|p| !allowed.contains(p)).collect();
            ensure!(
                missing.is_empty(),
                "plugin {name} also wants {missing:?}; if you agree, put this under [plugins]: {}",
                manifest.grant_line()
            );
            let uses = |sub: &str, permission| {
                let present = folder.join(sub).is_dir();
                ensure!(
                    !present || manifest.permissions.contains(&permission),
                    "plugin {name} has a folder {sub} without asking for the permission {permission:?}"
                );
                Ok(())
            };
            uses("db", Permission::Data)?;
            uses("npc", Permission::Scripts)?;
            found.push(Found { folder, manifest });
        }
    }
    for name in grants.keys() {
        ensure!(found.iter().any(|f| f.manifest.name == *name), "there is no plugin {name} in {}", folder.display());
    }
    found.sort_by(|a, b| (a.manifest.order, &a.manifest.name).cmp(&(b.manifest.order, &b.manifest.name)));
    Ok(found)
}

pub struct Plugin {
    pub manifest: Manifest,
    /// Plugins without code only bring data or scripts.
    pub module: Option<Module>,
    hooks: u32,
}

impl Plugin {
    pub fn has(&self, hook: Hook) -> bool {
        self.hooks & hook.bit() != 0
    }

    fn new(manifest: Manifest, code: Option<&[u8]>, engine: &Engine) -> anyhow::Result<Self> {
        let Some(code) = code else {
            ensure!(
                manifest.commands.is_empty() && manifest.script_commands.is_empty(),
                "commands need a plugin.wasm to run them"
            );
            return Ok(Self { manifest, module: None, hooks: 0 });
        };
        let module = Module::from_binary(engine, code)?;
        for import in module.imports() {
            let known = FUNCTIONS.iter().find(|(name, _)| *name == import.name());
            let Some((name, permission)) = known.filter(|_| import.module() == NAMESPACE) else {
                bail!("it needs {}.{}, which this server does not have", import.module(), import.name());
            };
            if let Some(permission) = permission.filter(|p| !manifest.permissions.contains(p)) {
                bail!("it uses {name} without asking for the permission {permission:?}");
            }
        }
        let mut hooks = 0;
        for export in module.exports() {
            let name = export.name();
            let Some(hook) = Hook::ALL.into_iter().find(|h| h.name() == name) else {
                ensure!(!name.starts_with("before_") && !name.starts_with("after_"), "there is no hook {name}");
                continue;
            };
            let ExternType::Func(ty) = export.ty() else {
                bail!("{name} is not a function");
            };
            let (parameters, result) = hook.signature();
            let is_i32 = |t: ValType| matches!(t, ValType::I32);
            let fits = ty.params().len() == parameters
                && ty.params().all(is_i32)
                && ty.results().map(|t| t.to_string()).eq(result.map(str::to_owned));
            ensure!(fits, "{name} must take {parameters} x i32 and return {}", result.unwrap_or("nothing"));
            if let Some(permission) = hook.permission().filter(|p| !manifest.permissions.contains(p)) {
                bail!("it uses the hook {name} without asking for the permission {permission:?}");
            }
            hooks |= hook.bit();
        }
        let needs = |hook: Hook, wanted: bool, what: &str| {
            ensure!(!wanted || hooks & hook.bit() != 0, "it has {what} but no function {}", hook.name());
            Ok(())
        };
        needs(Hook::Command, !manifest.commands.is_empty(), "commands")?;
        needs(Hook::ScriptCommand, !manifest.script_commands.is_empty(), "script commands")?;
        needs(Hook::Timer, manifest.timer_ms.is_some(), "a timer")?;
        ensure!(module.get_export("memory").is_some_and(|m| m.memory().is_some()), "it does not export its memory");
        Ok(Self { manifest, module: Some(module), hooks })
    }
}

/// All plugins of the server, compiled and in order.
pub struct PluginSet {
    pub engine: Engine,
    pub plugins: Vec<Plugin>,
    hooks: u32,
    /// Command name to plugin and place in its list.
    commands: HashMap<String, (usize, usize)>,
    script_commands: HashMap<String, (usize, usize)>,
}

impl PluginSet {
    /// The set of a server without plugins.
    pub fn empty() -> anyhow::Result<Self> {
        Self::build(Vec::new())
    }

    pub fn load(found: Vec<Found>) -> anyhow::Result<Self> {
        let read = |f: Found| {
            let file = f.folder.join("plugin.wasm");
            let code = file.is_file().then(|| std::fs::read(&file)).transpose();
            Ok((f.manifest, code.with_context(|| format!("reading {}", file.display()))?))
        };
        Self::build(found.into_iter().map(read).collect::<anyhow::Result<_>>()?)
    }

    /// From manifests and WebAssembly code.
    pub fn build(parts: Vec<(Manifest, Option<Vec<u8>>)>) -> anyhow::Result<Self> {
        let mut config = Config::new();
        // Counts instructions, so an endless loop ends at the same place everywhere.
        config.consume_fuel(true);
        let engine = Engine::new(&config)?;
        let mut set =
            Self { engine, plugins: Vec::new(), hooks: 0, commands: HashMap::new(), script_commands: HashMap::new() };
        for (manifest, code) in parts {
            let name = manifest.name.clone();
            let plugin =
                Plugin::new(manifest, code.as_deref(), &set.engine).with_context(|| format!("plugin {name}"))?;
            let index = set.plugins.len();
            for (at, command) in plugin.manifest.commands.iter().enumerate() {
                let taken = set.commands.insert(command.name.clone(), (index, at)).is_some();
                ensure!(!taken, "plugin {name}: another plugin already has the command @{}", command.name);
            }
            for (at, command) in plugin.manifest.script_commands.iter().enumerate() {
                let taken = set.script_commands.insert(command.clone(), (index, at)).is_some();
                ensure!(!taken, "plugin {name}: another plugin already has the script command {command}");
            }
            set.hooks |= plugin.hooks;
            info!("plugin {name} {} may use {:?}", plugin.manifest.version, plugin.manifest.permissions);
            set.plugins.push(plugin);
        }
        Ok(set)
    }

    /// Whether any plugin has this hook.
    pub fn has(&self, hook: Hook) -> bool {
        self.hooks & hook.bit() != 0
    }

    /// The plugin and place of an at-command.
    pub fn command(&self, name: &str) -> Option<(usize, usize, &Command)> {
        let (plugin, at) = *self.commands.get(name)?;
        Some((plugin, at, &self.plugins[plugin].manifest.commands[at]))
    }

    pub fn commands(&self) -> impl Iterator<Item = &Command> {
        self.plugins.iter().flat_map(|p| &p.manifest.commands)
    }

    pub fn script_command(&self, name: &str) -> Option<(usize, usize)> {
        self.script_commands.get(name).copied()
    }

    pub fn script_commands(&self) -> impl Iterator<Item = &str> {
        self.script_commands.keys().map(String::as_str)
    }
}

#[cfg(test)]
mod tests;
