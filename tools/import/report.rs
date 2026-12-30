//! What is different between two versions of the data.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::{Context, bail};
use rusthena_data::{GameData, Ruleset, Source};
use rusthena_map::rules::update::{self, Survey};
use rusthena_map::{Rates, cells};

use super::{Conflict, MODES, PARTS, commit_of, files, joined as finished, made_here};

/// Tables whose entries have an id and a name, by the column of the name.
const TABLES: [(&str, &str, &str); 3] =
    [("Items", "item_db", "AegisName"), ("Monsters", "mob_db", "AegisName"), ("Skills", "skill_db", "Name")];

/// Everything we compare of a version, all of which had to work.
pub struct Version {
    commit: String,
    files: BTreeMap<String, u64>,
    modes: Vec<Mode>,
    pub problems: BTreeSet<String>,
}

struct Mode {
    ruleset: Ruleset,
    /// For each of `TABLES` the entries by id, with the name and a hash.
    tables: Vec<BTreeMap<u32, (String, u64)>>,
    constants: BTreeMap<String, String>,
    commands: BTreeMap<String, String>,
    survey: Survey,
    missing_commands: BTreeMap<String, BTreeSet<String>>,
}

impl Version {
    /// Reads all that a server reads when it starts, in both modes.
    pub fn read(root: &Path) -> anyhow::Result<Self> {
        let constants = &root.join("rules/constants");
        let mut hashes = BTreeMap::new();
        for (part, _) in PARTS {
            for file in files(root, part)?.into_iter().filter(|f| !made_here(f) && f != "rules/LICENSE") {
                let mut bytes = std::fs::read(root.join(&file)).with_context(|| file.clone())?;
                // Git may have changed the ends of lines.
                bytes.retain(|b| *b != b'\r');
                hashes.insert(file, hash(&bytes));
            }
        }
        let read = &|mode| {
            let source = Source::new(mode, root);
            Mode::read(&source, &hashes, constants).with_context(|| format!("in {} mode", name_of(mode)))
        };
        let modes = std::thread::scope(|threads| MODES.map(|mode| threads.spawn(move || read(mode))).map(finished));
        let mut problems = BTreeSet::new();
        let modes = modes.into_iter().map(|mode| {
            let (mode, found) = mode?;
            problems.extend(found);
            Ok(mode)
        });
        let modes = modes.collect::<anyhow::Result<_>>()?;
        Ok(Self { commit: commit_of(root), files: hashes, modes, problems })
    }
}

impl Mode {
    /// Also gives what could not be read, which is no reason to stop.
    fn read(
        source: &Source,
        files: &BTreeMap<String, u64>,
        constants: &Path,
    ) -> anyhow::Result<(Self, BTreeSet<String>)> {
        check_imports(source, files)?;
        cells::load_caches(&source.map_caches())?;
        let data = GameData::load(source)?;
        let mut problems: BTreeSet<String> = data.npcs.problems.iter().cloned().collect();
        let (rules, warnings) = warnings(|| rusthena_map::rules::load(source, &data.names, Rates::default()));
        let rules = rules.context("reading the rules")?;
        problems.extend(warnings.lines().map(|l| l.trim().to_owned()).filter(|l| !l.is_empty()));

        let table = |(_, table, name): (&str, &str, &str)| {
            let entries = source.by_id(table)?.into_iter();
            let entry = |(id, node): (u32, rusthena_data::yaml::Node)| {
                (id, (node.text(name).unwrap_or_default().to_owned(), hash(format!("{node:?}").as_bytes())))
            };
            anyhow::Ok(entries.map(entry).collect())
        };
        let lines = |file: &str| -> anyhow::Result<BTreeMap<String, String>> {
            let text = std::fs::read_to_string(constants.join(file)).with_context(|| file.to_owned())?;
            Ok(text.lines().filter_map(|l| l.split_once(' ')).map(|(n, v)| (n.to_owned(), v.to_owned())).collect())
        };
        let survey = update::survey(source, &rules)?;
        let mode = Self {
            ruleset: source.ruleset,
            tables: TABLES.into_iter().map(table).collect::<anyhow::Result<_>>()?,
            constants: lines(&format!("{}.txt", name_of(source.ruleset)))?,
            commands: lines("commands.txt")?,
            missing_commands: update::missing_commands(&data, &rules, &survey),
            survey,
        };
        Ok((mode, problems))
    }
}

fn name_of(mode: Ruleset) -> &'static str {
    if mode == Ruleset::Renewal { "renewal" } else { "pre-renewal" }
}

fn hash(bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

/// A table without one of its parts loads, but half of the game is gone.
fn check_imports(source: &Source, files: &BTreeMap<String, u64>) -> anyhow::Result<()> {
    for file in files.keys().filter(|f| f.starts_with("db/") && f.ends_with(".yml")) {
        let text = source.read(file)?;
        let footer = text.rfind("\nFooter:").map_or("", |at| &text[at..]);
        for line in footer.lines() {
            let path = line.trim_start().trim_start_matches("- ").strip_prefix("Path:").map(str::trim);
            // The first is for own entries, the second only for its tools.
            let optional = |p: &str| p.starts_with("db/import/") || p.contains("/generator/");
            if let Some(path) = path.filter(|p| !optional(p) && !source.path(p).is_file()) {
                bail!("{file} needs {path}, which is not there");
            }
        }
    }
    Ok(())
}

/// Runs something and collects what it warns about in this thread.
fn warnings<T>(act: impl FnOnce() -> T) -> (T, String) {
    #[derive(Clone, Default)]
    struct Text(Arc<Mutex<Vec<u8>>>);
    impl Write for Text {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap_or_else(PoisonError::into_inner).write(bytes)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let text = Text::default();
    let writer = text.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::WARN)
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .with_level(false)
        .with_target(false)
        .without_time()
        .finish();
    let result = tracing::subscriber::with_default(subscriber, act);
    let bytes = std::mem::take(&mut *text.0.lock().unwrap_or_else(PoisonError::into_inner));
    (result, String::from_utf8_lossy(&bytes).into_owned())
}

#[derive(Default)]
struct Changes {
    changed: Vec<String>,
    added: Vec<String>,
    removed: Vec<String>,
}

impl Changes {
    fn new<K: Ord, V: PartialEq>(old: &BTreeMap<K, V>, new: &BTreeMap<K, V>, show: impl Fn(&K, &V) -> String) -> Self {
        let mut changes = Self::default();
        for (key, value) in new {
            match old.get(key) {
                None => changes.added.push(show(key, value)),
                Some(before) if before != value => changes.changed.push(show(key, value)),
                Some(_) => {}
            }
        }
        changes.removed = old.iter().filter(|(k, _)| !new.contains_key(k)).map(|(k, v)| show(k, v)).collect();
        changes
    }

    fn parts(&self) -> [(&'static str, &Vec<String>); 3] {
        [("changed", &self.changed), ("added", &self.added), ("removed", &self.removed)]
    }

    fn is_empty(&self) -> bool {
        self.parts().iter().all(|(_, list)| list.is_empty())
    }
}

pub struct Report {
    text: String,
    /// Only for the file: all that is missing, new or not.
    more: String,
}

/// Longer lists are cut; the counts tell how many there are.
const MOST: usize = 40;

fn cut(list: &[String]) -> String {
    let rest = list.len().saturating_sub(MOST);
    let shown = list[..list.len() - rest].join(", ");
    if rest > 0 { format!("{shown} and {rest} more") } else { shown }
}

/// The same for lists with a line for each; the file has all of them below.
fn shorten(list: impl Iterator<Item = String>) -> Vec<String> {
    let mut list: Vec<_> = list.collect();
    let rest = list.len().saturating_sub(MOST);
    if rest > 0 {
        list.truncate(MOST);
        list.push(format!("and {rest} more, see the end of `update/last-import.md`"));
    }
    list
}

/// `name, used by a, b and 3 more`
fn users((name, users): (&String, &BTreeSet<String>)) -> String {
    const SHOWN: usize = 4;
    let shown: Vec<_> = users.iter().take(SHOWN).map(String::as_str).collect();
    let rest = users.len() - shown.len();
    let rest = if rest > 0 { format!(" and {rest} more") } else { String::new() };
    format!("`{name}`, used by {}{rest}", shown.join(", "))
}

fn area(file: &str) -> &'static str {
    match file {
        f if f.starts_with("db/") => "Tables (`db`)",
        f if f.starts_with("npc/") => "NPCs (`npc`)",
        f if f.starts_with("conf/") => "Settings (`conf`)",
        f if f.starts_with("rules/map/skills/") => "Skills (`rules/map/skills`)",
        _ => "Other rules (`rules`)",
    }
}

/// The same of both modes, joined.
fn joined<'a, V: Clone + 'a>(
    version: &'a Version,
    of: impl Fn(&'a Mode) -> &'a BTreeMap<String, V>,
    join: impl Fn(&mut V, &V),
) -> BTreeMap<String, V> {
    let mut all = BTreeMap::new();
    for (name, value) in version.modes.iter().flat_map(of) {
        all.entry(name.clone()).and_modify(|v| join(v, value)).or_insert_with(|| value.clone());
    }
    all
}

fn missing(
    version: &Version,
    of: fn(&Mode) -> &BTreeMap<String, BTreeSet<String>>,
) -> BTreeMap<String, BTreeSet<String>> {
    joined(version, of, |all, more| all.extend(more.iter().cloned()))
}

impl Report {
    pub fn new(old: anyhow::Result<Version>, new: Version, conflicts: &[Conflict]) -> Self {
        let (mut text, mut more) = (String::from("# Last import\n\n"), String::new());
        // Writing to a text cannot fail.
        let _ = match &old {
            Ok(old) => compare(&mut text, old, &new, conflicts),
            Err(e) => writeln!(
                text,
                "rAthena {}, {} files. Not compared with an earlier version: {e:#}.",
                new.commit,
                new.files.len()
            ),
        };
        let lists = [
            ("Everything the rules use and nobody has", missing(&new, |m| &m.survey.missing)),
            ("All commands NPCs use that cannot work", missing(&new, |m| &m.missing_commands)),
        ];
        for (title, list) in lists {
            section(&mut more, title, "", list.iter().map(users));
        }
        let unread = joined(&new, |m| &m.survey.unread, |_, _| {});
        section(&mut more, "All functions that cannot be read", "", unread.iter().map(|(n, e)| format!("`{n}`: {e}")));
        section(&mut more, "All problems while reading", "", new.problems.iter().cloned());
        Self { text, more }
    }

    pub fn short(&self) -> &str {
        &self.text
    }

    pub fn full(&self) -> String {
        format!("{}\n{}", self.text, self.more)
    }
}

pub fn describe(conflict: &Conflict) -> String {
    let file = &conflict.file;
    if conflict.gone {
        return format!("`{file}` is gone from rAthena");
    }
    format!("`{file}` changed in rAthena, its version is `update/theirs/{file}`")
}

/// A list with a title, or nothing if it is empty.
fn section(out: &mut String, title: &str, note: &str, lines: impl IntoIterator<Item = String>) {
    let lines: Vec<String> = lines.into_iter().collect();
    if lines.is_empty() {
        return;
    }
    let _ = writeln!(out, "\n## {title} ({})\n", lines.len());
    if !note.is_empty() {
        let _ = writeln!(out, "{note}\n");
    }
    for line in lines {
        let _ = writeln!(out, "- {line}");
    }
}

fn compare(out: &mut String, old: &Version, new: &Version, conflicts: &[Conflict]) -> std::fmt::Result {
    writeln!(out, "From rAthena {} to {}.", old.commit, new.commit)?;
    if old.commit != new.commit && ![&old.commit, &new.commit].contains(&&"unknown".to_owned()) {
        writeln!(out, "\nhttps://github.com/rathena/rathena/compare/{}...{}", old.commit, new.commit)?;
    }

    // First what somebody has to act on.
    let note = "You changed these files, and so did rAthena. Yours are used; look whether they need the same change.";
    section(out, "Your files to look at", note, conflicts.iter().map(describe));
    section(out, "New problems while reading", "", shorten(new.problems.difference(&old.problems).cloned()));

    // Functions of both modes; the code can differ between them.
    let code = |version: &Version| {
        let mut all = BTreeMap::<String, BTreeSet<(usize, &String, u64)>>::new();
        for (mode, facts) in version.modes.iter().enumerate() {
            for (name, places) in &facts.survey.code {
                all.entry(name.clone()).or_default().extend(places.iter().map(|(file, code)| (mode, file, *code)));
            }
        }
        // The file does not count: a function that only moved is the same.
        let codes = |places: BTreeSet<(usize, &String, u64)>| {
            let mut codes: Vec<_> = places.into_iter().map(|(mode, _, code)| (mode, code)).collect();
            codes.sort_unstable();
            codes
        };
        all.into_iter().map(|(name, places)| (name, codes(places))).collect::<BTreeMap<_, _>>()
    };
    let functions = Changes::new(&code(old), &code(new), |name, _| name.clone());
    let replaced = update::replaced();
    let ours = |list: &[String], what: &str| -> Vec<String> {
        let found = list.iter().filter_map(|name| Some((name, replaced.get(name)?)));
        found.map(|(name, by)| format!("`{name}` {what}, ours is in {by}")).collect()
    };
    let mut look = ours(&functions.changed, "changed");
    look.extend(ours(&functions.removed, "is gone"));
    look.extend(ours(&functions.added, "is new"));
    let note = "For the developers of this server, which has its own version of these functions.";
    section(out, "Replaced functions to look at", note, look);

    let fresh = |of: fn(&Mode) -> &BTreeMap<String, BTreeSet<String>>| {
        let (before, now) = (missing(old, of), missing(new, of));
        shorten(now.iter().filter(|(name, _)| !before.contains_key(*name)).map(users))
    };
    let note = "Rules that get there stop with a message. For the developers of this server.";
    section(out, "New: the rules use it and nobody has it", note, fresh(|m| &m.survey.missing));
    section(out, "New: script commands that NPCs use and that cannot work", "", fresh(|m| &m.missing_commands));
    let [before, now] = [old, new].map(|v| joined(v, |m| &m.survey.unread, |_, _| {}));
    let unread = now.iter().filter(|(name, _)| !before.contains_key(*name)).map(|(n, e)| format!("`{n}`: {e}"));
    section(out, "New: functions that cannot be read", "", shorten(unread));

    let changes = Changes::new(&old.files, &new.files, |file, _| file.clone());
    writeln!(out, "\n## Files\n")?;
    if changes.is_empty() {
        writeln!(out, "No file is different.")?;
    } else {
        let mut areas = BTreeMap::<&str, [usize; 3]>::new();
        for (at, (_, list)) in changes.parts().into_iter().enumerate() {
            list.iter().for_each(|file| areas.entry(area(file)).or_default()[at] += 1);
        }
        writeln!(out, "| Area | Changed | Added | Removed |\n|---|---|---|---|")?;
        for (area, [changed, added, removed]) in areas {
            writeln!(out, "| {area} | {changed} | {added} | {removed} |")?;
        }
        if !changes.removed.is_empty() {
            writeln!(out, "\nRemoved: {}", cut(&changes.removed))?;
        }
    }

    // What is the same in both modes is written once.
    let mut lines: Vec<(String, Vec<&str>)> = Vec::new();
    let mut add = |mode: Ruleset, title: &str, changes: Changes| {
        for (what, list) in changes.parts().into_iter().filter(|(_, list)| !list.is_empty()) {
            let line = format!("{title} {what} ({}): {}", list.len(), cut(list));
            match lines.iter_mut().find(|(l, _)| *l == line) {
                Some((_, modes)) => modes.push(name_of(mode)),
                None => lines.push((line, vec![name_of(mode)])),
            }
        }
    };
    for (old, new) in old.modes.iter().zip(&new.modes) {
        for ((title, ..), (old, now)) in TABLES.iter().zip(old.tables.iter().zip(&new.tables)) {
            add(new.ruleset, title, Changes::new(old, now, |id, (name, _)| format!("{id} {name}")));
        }
        let show = |name: &String, _: &String| name.clone();
        add(new.ruleset, "Script constants", Changes::new(&old.constants, &new.constants, show));
        add(new.ruleset, "Script commands", Changes::new(&old.commands, &new.commands, show));
    }
    for (what, list) in functions.parts().into_iter().filter(|(_, list)| !list.is_empty()) {
        lines.push((format!("Functions of the rules {what} ({}): {}", list.len(), cut(list)), Vec::new()));
    }
    if !lines.is_empty() {
        writeln!(out, "\n## What changed\n")?;
    }
    for (line, modes) in lines {
        match modes[..] {
            [mode] => writeln!(out, "- {line} (only {mode})")?,
            _ => writeln!(out, "- {line}")?,
        }
    }
    Ok(())
}
