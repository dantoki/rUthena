//! Game tables: items, monsters, jobs, experience. Read from rAthena's files
//! and never changed afterwards; a reload makes new ones.

pub mod items;
pub mod jobs;
pub mod mobs;
pub mod npcs;
pub mod quests;
pub mod yaml;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, ensure};
use rusthena_script::Names;
use tracing::warn;
use yaml::Node;

pub use items::{Item, ItemType, Items};
pub use jobs::Jobs;
pub use mobs::{Mob, Mobs};
pub use npcs::Npcs;
pub use quests::{Quest, Quests};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ruleset {
    Renewal,
    PreRenewal,
}

impl Ruleset {
    pub fn folder(self) -> &'static str {
        match self {
            Self::Renewal => "re",
            Self::PreRenewal => "pre-re",
        }
    }
}

/// Tables and scripts that a plugin brings along.
#[derive(Debug, Clone, Default)]
pub struct Extra {
    pub folder: PathBuf,
    /// New commands its scripts, and all others, can use.
    pub commands: Vec<String>,
}

/// Where files come from.
pub struct Source {
    pub ruleset: Ruleset,
    /// Has the folders `conf`, `db`, `npc` and `rules`.
    root: PathBuf,
    extras: Vec<Extra>,
}

impl Source {
    pub fn new(ruleset: Ruleset, root: &Path) -> Self {
        Self { ruleset, root: root.into(), extras: Vec::new() }
    }

    pub fn with_extras(self, extras: Vec<Extra>) -> Self {
        Self { extras, ..self }
    }

    pub fn path(&self, file: &str) -> PathBuf {
        // Rules and settings a plugin brings; tables of plugins are added to ours instead.
        if ["rules/", "conf/battle/"].iter().any(|folder| file.starts_with(folder))
            && let Some(theirs) = self.extras.iter().rev().map(|e| e.folder.join(file)).find(|p| p.is_file())
        {
            return theirs;
        }
        self.root.join(file)
    }

    /// The terrain of all maps; later files win.
    pub fn map_caches(&self) -> Vec<PathBuf> {
        let own = Some(self.path("db/import/map_cache.dat")).filter(|p| p.is_file());
        let common = [self.path("db/map_cache.dat"), self.path(&format!("db/{}/map_cache.dat", self.ruleset.folder()))];
        common.into_iter().chain(own).collect()
    }

    /// Files are UTF-8 or, for older ones, some local encoding.
    pub fn read(&self, file: &str) -> anyhow::Result<String> {
        read_text(&self.path(file)).with_context(|| format!("reading {file}"))
    }

    fn table(&self, file: &str, out: &mut Vec<Node>) -> anyhow::Result<()> {
        let mut root = yaml::parse(&self.read(file)?).with_context(|| file.to_owned())?;
        let imports: Vec<String> = root
            .get("Footer")
            .map_or(&[][..], |f| f.items("Imports"))
            .iter()
            .filter(|i| match i.text("Mode") {
                Some("Renewal") => self.ruleset == Ruleset::Renewal,
                Some("Prerenewal") => self.ruleset == Ruleset::PreRenewal,
                _ => true,
            })
            .filter_map(|i| i.text("Path").map(str::to_owned))
            .collect();
        if let Node::Map(entries) = &mut root
            && let Some((_, Node::List(body))) = entries.iter_mut().find(|(k, _)| k == "Body")
        {
            out.append(body);
        }
        for import in imports {
            // Those in `db/import` are for own entries and optional.
            if self.path(&import).is_file() {
                self.table(&import, out)?;
            }
        }
        Ok(())
    }

    /// The files in a folder and its folders, of the server and
    /// plugins, each once and sorted.
    pub fn files(&self, folder: &str) -> Vec<String> {
        fn walk(folder: &Path, name: &str, out: &mut std::collections::BTreeSet<String>) {
            for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
                let name = format!("{name}/{}", entry.file_name().to_string_lossy());
                if entry.path().is_dir() {
                    walk(&entry.path(), &name, out);
                } else {
                    out.insert(name);
                }
            }
        }
        let mut out = Default::default();
        for root in std::iter::once(&self.root).chain(self.extras.iter().map(|e| &e.folder)) {
            walk(&root.join(folder), folder, &mut out);
        }
        out.into_iter().collect()
    }

    /// All entries of a table in reading order.
    pub fn entries(&self, name: &str) -> anyhow::Result<Vec<Node>> {
        self.entries_of(&format!("db/{name}.yml"))
    }

    pub fn entries_of(&self, file: &str) -> anyhow::Result<Vec<Node>> {
        let mut out = Vec::new();
        self.table(file, &mut out)?;
        let (folder, name) = file.split_once('/').unwrap_or(("", file));
        // Entries of plugins come last, so they change earlier ones.
        for extra in &self.extras {
            for file in [file.to_owned(), format!("{folder}/{}/{name}", self.ruleset.folder())] {
                let path = extra.folder.join(file);
                if path.is_file() {
                    let root = yaml::parse(&read_text(&path)?).with_context(|| path.display().to_string())?;
                    out.extend_from_slice(root.items("Body"));
                }
            }
        }
        Ok(out)
    }

    /// Entries by id, with repeated ones merged.
    pub fn by_id(&self, name: &str) -> anyhow::Result<Vec<(u32, Node)>> {
        let mut order: Vec<(u32, Node)> = Vec::new();
        let mut index = HashMap::new();
        for node in self.entries(name)? {
            let Some(id) = node.number("Id") else {
                warn!("{name}: an entry has no id");
                continue;
            };
            match index.get(&id) {
                Some(at) => {
                    let slot: &mut (u32, Node) = &mut order[*at];
                    slot.1.merge(node);
                }
                None => {
                    index.insert(id, order.len());
                    order.push((id, node));
                }
            }
        }
        Ok(order)
    }

    pub fn names(&self) -> anyhow::Result<Names> {
        let mut names = Names::default();
        let mode = if self.ruleset == Ruleset::Renewal { "renewal" } else { "pre-renewal" };
        let read = |file: String| {
            let path = self.root.join("rules/constants").join(file);
            std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))
        };
        names.read_constants(&read(format!("{mode}.txt"))?);
        for line in read("commands.txt".into())?.lines() {
            names.commands.extend(line.split(' ').next().map(str::to_ascii_lowercase));
        }
        for command in self.extras.iter().flat_map(|e| &e.commands) {
            ensure!(names.commands.insert(command.clone()), "the script command {command} exists already");
        }
        for entry in self.entries("const")? {
            if let (Some(name), Some(value)) = (entry.text("Name"), entry.number("Value")) {
                names.constants.entry(name.to_ascii_lowercase()).or_insert(value);
            }
        }
        Ok(names)
    }
}

fn read_text(path: &Path) -> anyhow::Result<String> {
    let bytes = std::fs::read(path)?;
    Ok(String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
}

/// Everything the world needs, shared by all map workers. A reload replaces
/// some of the parts and keeps the others.
#[derive(Clone)]
pub struct GameData {
    pub ruleset: Ruleset,
    pub names: Arc<Names>,
    pub items: Arc<Items>,
    pub mobs: Arc<Mobs>,
    pub jobs: Arc<Jobs>,
    pub npcs: Arc<Npcs>,
    pub quests: Arc<Quests>,
}

impl GameData {
    pub fn load(source: &Source) -> anyhow::Result<Self> {
        let names = source.names()?;
        let (items, mobs, jobs, npcs) = std::thread::scope(|s| {
            let items = s.spawn(|| Items::load(source, &names));
            let mobs = s.spawn(|| Mobs::load(source, &names));
            let jobs = s.spawn(|| Jobs::load(source, &names));
            let npcs = Npcs::load(source, &names);
            let done = |what: &'static str| move |_| anyhow::anyhow!("loading {what} crashed");
            anyhow::Ok((
                items.join().map_err(done("items"))??,
                mobs.join().map_err(done("monsters"))??,
                jobs.join().map_err(done("jobs"))??,
                npcs?,
            ))
        })?;
        let quests = Quests::load(source, &mobs)?;
        Ok(Self {
            ruleset: source.ruleset,
            names: names.into(),
            items: items.into(),
            mobs: mobs.into(),
            jobs: jobs.into(),
            npcs: npcs.into(),
            quests: quests.into(),
        })
    }

    /// Others that share these tables keep what they have.
    pub fn change_item(&mut self, id: u32, change: impl FnOnce(&mut Item)) {
        if let Some(mut item) = self.items.get(id).map(|item| Item::clone(item)) {
            change(&mut item);
            Arc::make_mut(&mut self.items).add(item);
        }
    }

    pub fn change_mob(&mut self, id: u32, change: impl FnOnce(&mut Mob)) {
        if let Some(mut mob) = self.mobs.get(id).map(|mob| Mob::clone(mob)) {
            change(&mut mob);
            Arc::make_mut(&mut self.mobs).add(mob);
        }
    }

    /// No monsters, items or NPCs, for tests of single parts.
    pub fn empty(ruleset: Ruleset) -> Self {
        Self {
            ruleset,
            names: Arc::default(),
            items: Arc::default(),
            mobs: Arc::default(),
            jobs: Arc::default(),
            npcs: Arc::default(),
            quests: Arc::default(),
        }
    }

    pub fn constant(&self, name: &str) -> Option<i64> {
        self.names.constants.get(&name.to_ascii_lowercase()).copied()
    }
}
