//! All NPC scripts of a ruleset.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context;
use rusthena_script::file::{Entry, Place, Shop, ShopKind, parse};
use rusthena_script::{Names, Program, Symbol};
use tracing::warn;

use crate::{Ruleset, Source, read_text};

#[derive(Debug, Default)]
pub struct Npcs {
    pub functions: HashMap<Symbol, Arc<Program>>,
    /// Everything else, in reading order.
    pub entries: Vec<Entry>,
    /// The files, each with the number of entries up to its end.
    pub files: Vec<(usize, Arc<str>)>,
    pub errors: usize,
    /// What the errors are.
    pub problems: Vec<String>,
}

impl Npcs {
    /// The file an entry comes from.
    pub fn file_of(&self, entry: usize) -> Option<&Arc<str>> {
        self.files.get(self.files.partition_point(|(end, _)| *end <= entry)).map(|(_, file)| file)
    }

    /// Reads one more file, named from the folder of the server.
    pub fn read_one(source: &Source, file: &str, names: &Names) -> anyhow::Result<Self> {
        let theirs = source.extras.iter().map(|e| e.folder.join(file)).find(|p| p.is_file());
        let text = match theirs {
            Some(path) => read_text(&path).with_context(|| format!("reading {}", path.display()))?,
            None => source.read(file)?,
        };
        let (entries, errors) = parse(file, &text, names);
        let mut npcs = Self { errors: errors.len(), ..Self::default() };
        npcs.problems.extend(errors.iter().map(|e| format!("{file} {e}")));
        npcs.add(entries, file);
        Ok(npcs)
    }

    fn add(&mut self, entries: Vec<Entry>, file: &str) {
        for entry in entries {
            match entry {
                Entry::Function { name, program } => {
                    self.functions.insert(Symbol::new(&name), program);
                }
                other => self.entries.push(other),
            }
        }
        self.files.push((self.entries.len(), file.into()));
    }

    pub fn load(source: &Source, names: &Names) -> anyhow::Result<Self> {
        let mut files = Vec::new();
        list(source, &format!("npc/{}/scripts_main.conf", source.ruleset.folder()), &mut files, 0)?;
        let mut files: Vec<_> = files.into_iter().map(|f| (source.path(&f), f)).collect();
        for extra in &source.extras {
            script_files(&extra.folder.join("npc"), source.ruleset, &mut files)?;
        }
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(8);
        let next = std::sync::atomic::AtomicUsize::new(0);
        let mut parts: Vec<_> = std::thread::scope(|s| {
            let work = || {
                let mut done = Vec::new();
                loop {
                    let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some((path, file)) = files.get(index) else {
                        return done;
                    };
                    let text = read_text(path).with_context(|| format!("reading {file}"));
                    let parsed = text.map(|text| parse(file, &text, names));
                    done.push((index, parsed));
                }
            };
            let handles: Vec<_> = (0..threads).map(|_| s.spawn(work)).collect();
            handles.into_iter().flat_map(|h| h.join().expect("a script reader crashed")).collect()
        });
        parts.sort_by_key(|(index, _)| *index);

        let mut npcs = Self::default();
        for (index, parsed) in parts {
            let (entries, errors) = match parsed {
                Ok(parsed) => parsed,
                Err(e) => {
                    warn!("{e:#}");
                    npcs.errors += 1;
                    npcs.problems.push(format!("{e:#}"));
                    continue;
                }
            };
            npcs.errors += errors.len();
            errors.iter().for_each(|e| warn!("{} {e}", files[index].1));
            npcs.problems.extend(errors.iter().map(|e| format!("{} {e}", files[index].1)));
            npcs.add(entries, &files[index].1);
        }
        npcs.entries.extend(barters(source, names)?);
        Ok(npcs)
    }
}

/// Shops that take items; what they sell stays with the rules.
fn barters(source: &Source, names: &Names) -> anyhow::Result<Vec<Entry>> {
    const FILE: &str = "npc/barters.yml";
    if !source.path(FILE).is_file() {
        return Ok(Vec::new());
    }
    let mut known = std::collections::HashSet::new();
    let entry = |node: &crate::yaml::Node| {
        let name = node.text("Name")?.to_owned();
        let number = |key| node.number::<u16>(key).unwrap_or(0);
        let direction = node.text("Direction").map(|d| format!("DIR_{d}"));
        let dir = direction.and_then(|d| names.constants.get(&d.to_ascii_lowercase()).copied()).unwrap_or(0) as u8;
        let place = node.text("Map").map(|m| Place { map: m.to_owned(), x: number("X"), y: number("Y"), dir });
        let shop = Shop { kind: ShopKind::Barter, wares: Vec::new(), currency: String::new(), discount: false };
        let sprite = node.text("Sprite").unwrap_or("-1").to_owned();
        known.insert(name.clone()).then(|| Entry::Shop { place, name, sprite, shop: shop.into() })
    };
    Ok(source.entries_of(FILE)?.iter().filter_map(entry).collect())
}

/// Every `.txt` file of a folder. Those in `re` and `pre-re` are for one
/// ruleset only.
fn script_files(folder: &Path, ruleset: Ruleset, files: &mut Vec<(PathBuf, String)>) -> anyhow::Result<()> {
    if !folder.is_dir() {
        return Ok(());
    }
    let entries = std::fs::read_dir(folder).with_context(|| format!("reading {}", folder.display()))?;
    let mut paths = entries.map(|e| Ok(e?.path())).collect::<std::io::Result<Vec<_>>>()?;
    // The same order on every system.
    paths.sort();
    for path in paths {
        let other = match ruleset {
            Ruleset::Renewal => Ruleset::PreRenewal,
            Ruleset::PreRenewal => Ruleset::Renewal,
        };
        if path.is_dir() {
            if !path.ends_with(other.folder()) {
                script_files(&path, ruleset, files)?;
            }
        } else if path.extension().is_some_and(|e| e == "txt") {
            let shown = path.display().to_string();
            files.push((path, shown));
        }
    }
    Ok(())
}

fn list(source: &Source, conf: &str, files: &mut Vec<String>, depth: u8) -> anyhow::Result<()> {
    anyhow::ensure!(depth < 16, "{conf} includes itself");
    for line in source.read(conf)?.lines() {
        let line = line.split("//").next().unwrap_or("").trim();
        if let Some(file) = line.strip_prefix("npc:") {
            files.push(file.trim().to_owned());
        } else if let Some(file) = line.strip_prefix("delnpc:") {
            files.retain(|f| f != file.trim());
        } else if let Some(file) = line.strip_prefix("import:") {
            list(source, file.trim(), files, depth + 1)?;
        }
    }
    Ok(())
}
