//! Copies the parts of an rAthena checkout we use into the folders `conf`,
//! `db`, `npc` and `rules`, once it is clear that they work, and tells what is
//! different. Files somebody changed here are kept.

mod report;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread::ScopedJoinHandle;
use std::time::Duration;

use anyhow::{Context, anyhow, bail, ensure};
use md5::{Digest, Md5};
use rusthena_data::{Ruleset, Source};
use rusthena_map::rules::update;

use report::{Report, Version};

/// Folders and files an import replaces, and where they are in rAthena. The
/// rest of `conf` belongs to the server's owner.
const PARTS: [(&str, &str); 8] = [
    ("conf/atcommands.yml", "conf/atcommands.yml"),
    ("conf/battle", "conf/battle"),
    ("conf/groups.yml", "conf/groups.yml"),
    ("conf/motd.txt", "conf/motd.txt"),
    ("conf/msg_conf", "conf/msg_conf"),
    ("db", "db"),
    ("npc", "npc"),
    ("rules", "src"),
];
/// The parts of `src` with rules in them.
const RULES: [&str; 4] = ["config", "common", "map", "char"];
/// Never read by the server.
const SKIP: [&str; 5] = ["import", "import-tmpl", "generator", "test", "CMakeLists.txt"];
const TYPES: [&str; 7] = ["yml", "txt", "conf", "dat", "md", "hpp", "cpp"];
const MODES: [Ruleset; 2] = [Ruleset::Renewal, Ruleset::PreRenewal];

/// The rAthena commit the files are from.
const COMMIT: &str = "rules/COMMIT";
/// Every file as it came from rAthena, to see later which ones were changed.
const ORIGINALS: &str = "rules/files.txt";

/// Folders of an update, all in `update`:
///
/// - `new`: a version that is put together and checked
/// - `ready`: the same once it is decided that it goes live, see [`finish`]
/// - `replaced`: what it has replaced so far
/// - `previous`: the version before, for [`back`]
/// - `theirs`: rAthena's version of files that were changed on both sides
struct Places {
    root: PathBuf,
}

impl Places {
    fn of(&self, folder: &str) -> PathBuf {
        self.root.join("update").join(folder)
    }

    fn report(&self) -> PathBuf {
        self.of("last-import.md")
    }
}

/// A file changed here that rAthena changed as well.
pub struct Conflict {
    pub file: String,
    /// It is gone from rAthena.
    pub gone: bool,
}

/// Updates the server in the folder `root`.
pub fn run(rathena: &Path, root: &Path) -> anyhow::Result<()> {
    ensure!(rathena.join("db/map_cache.dat").is_file(), "{} is not an rAthena folder", rathena.display());
    let places = Places { root: root.into() };
    finish(root)?;
    remove(&places.of("new"))?;
    let report = match prepare(rathena, &places) {
        Ok(report) => report,
        Err(e) => {
            let _ = remove(&places.of("new"));
            return Err(e.context("nothing was imported, the data is as it was"));
        }
    };
    std::fs::write(places.report(), report.full()).with_context(|| places.report().display().to_string())?;
    rename(&places.of("new"), &places.of("ready"))?;
    finish(root).context("the new version works but is not in place; stop the server and import again")?;
    println!("\n{}", report.short());
    println!("Written to {}. Restart the server to use the new data.", places.report().display());
    Ok(())
}

/// Swaps the live version with the one before it. Doing it twice changes nothing.
pub fn back(root: &Path) -> anyhow::Result<()> {
    let places = Places { root: root.into() };
    finish(root)?;
    let previous = places.of("previous");
    ensure!(previous.is_dir(), "there is no version before this one");
    let from = commit_of(root);
    rename(&previous, &places.of("ready"))?;
    finish(root)?;
    let text = format!("Went back from rAthena {from} to {}.\n", commit_of(root));
    std::fs::write(places.report(), format!("# Last import\n\n{text}")).context("writing the report")?;
    println!("{text}Restart the server to use it.");
    Ok(())
}

/// Puts a version in place that is `ready`. Can be repeated after a crash at
/// any point; does nothing if there is none.
pub fn finish(root: &Path) -> anyhow::Result<()> {
    let places = Places { root: root.into() };
    let [ready, replaced, previous] = ["ready", "replaced", "previous"].map(|f| places.of(f));
    if !ready.is_dir() {
        return Ok(());
    }
    for (part, _) in PARTS {
        let (fresh, live) = (ready.join(part), root.join(part));
        if fresh.exists() {
            if live.exists() {
                rename(&live, &replaced.join(part))?;
            }
            rename(&fresh, &live)?;
        }
    }
    if replaced.is_dir() {
        remove(&previous)?;
        rename(&replaced, &previous)?;
    }
    remove(&ready)
}

/// Takes the files over that somebody changed or added in the folder of
/// another version of this server.
pub fn keep(from: &Path, root: &Path) -> anyhow::Result<()> {
    ensure!(from.join(ORIGINALS).is_file(), "{} is not a server folder", from.display());
    ensure!(from.canonicalize()? != root.canonicalize()?, "this is the same folder");
    let theirs = Places { root: root.into() }.of("theirs");
    let (kept, conflicts) = carry(from, root, &["conf", "db", "npc", "rules"], &theirs)?;
    println!("{kept} changed files taken over from {}.", from.display());
    for conflict in conflicts {
        println!("- {}", report::describe(&conflict));
    }
    Ok(())
}

/// Copies what was changed in `folders` of one version into another one.
/// Returns how many files that were and those to look at.
fn carry(from: &Path, to: &Path, folders: &[&str], theirs: &Path) -> anyhow::Result<(usize, Vec<Conflict>)> {
    let (before, after) = (originals(from)?, originals(to)?);
    let mut kept = 0;
    let mut conflicts = Vec::new();
    remove(theirs)?;
    for file in folders.iter().map(|f| files(from, f)).collect::<anyhow::Result<Vec<_>>>()?.concat() {
        if made_here(&file) {
            continue;
        }
        let mine = digest(&from.join(&file))?;
        let (old, new) = (before.get(&file), after.get(&file));
        if old == Some(&mine) || new == Some(&mine) {
            continue;
        }
        let target = to.join(&file);
        if old != new {
            conflicts.push(Conflict { gone: new.is_none(), file: file.clone() });
            if new.is_some() {
                copy_file(&target, &theirs.join(&file))?;
            }
        }
        // Both can be one folder by two names, and copying a file onto itself empties it.
        if digest(&target).ok() != Some(mine) {
            copy_file(&from.join(&file), &target)?;
        }
        kept += 1;
    }
    Ok((kept, conflicts))
}

/// Whether an import or the server itself brings this file.
fn made_here(file: &str) -> bool {
    [COMMIT, ORIGINALS].contains(&file) || file.starts_with("rules/constants/") || file.ends_with(".example.toml")
}

fn originals(root: &Path) -> anyhow::Result<BTreeMap<String, String>> {
    let path = root.join(ORIGINALS);
    let text = std::fs::read_to_string(&path).with_context(|| path.display().to_string())?;
    let lines = text.lines().filter_map(|l| l.split_once(' '));
    Ok(lines.map(|(digest, file)| (file.to_owned(), digest.to_owned())).collect())
}

/// Notes down how all files of a version look that nobody has changed yet.
pub fn note_originals(root: &Path) -> anyhow::Result<()> {
    let mut text = String::new();
    for (part, _) in PARTS {
        for file in files(root, part)?.into_iter().filter(|f| !made_here(f)) {
            text += &format!("{} {file}\n", digest(&root.join(&file))?);
        }
    }
    std::fs::create_dir_all(root.join("rules"))?;
    std::fs::write(root.join(ORIGINALS), text).context("writing the list of files")
}

fn digest(file: &Path) -> anyhow::Result<String> {
    let mut bytes = std::fs::read(file).with_context(|| file.display().to_string())?;
    // Git and editors may have changed the ends of lines.
    bytes.retain(|b| *b != b'\r');
    Ok(Md5::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect())
}

/// Builds the new version beside the live one and compares both.
fn prepare(rathena: &Path, places: &Places) -> anyhow::Result<Report> {
    let fresh = places.of("new");
    println!("Copying {}", rathena.display());
    for (part, theirs) in PARTS {
        // A folder that was imported before is as good as rAthena's.
        let from = if rathena.join(theirs).exists() { rathena.join(theirs) } else { rathena.join(part) };
        if part == "rules" {
            for folder in RULES {
                copy(&from.join(folder), &fresh.join(part).join(folder))?;
            }
        } else if from.is_file() {
            copy_file(&from, &fresh.join(part))?;
        } else {
            copy(&from, &fresh.join(part))?;
        }
    }
    std::fs::copy(rathena.join("LICENSE"), fresh.join("rules/LICENSE")).context("copying LICENSE")?;
    std::fs::write(fresh.join(COMMIT), commit(rathena) + "\n")?;
    note_originals(&fresh)?;

    let live = places.root.join(ORIGINALS).is_file();
    let mut conflicts = Vec::new();
    if live {
        let kept;
        (kept, conflicts) = carry(&places.root, &fresh, &PARTS.map(|(part, _)| part), &places.of("theirs"))?;
        println!("Keeping {kept} files that were changed or added here");
    }

    let constants = fresh.join("rules/constants");
    std::fs::create_dir_all(&constants)?;
    let mut unknown = Vec::new();
    let made = std::thread::scope(|threads| {
        let fresh = &fresh;
        MODES.map(|mode| threads.spawn(move || update::constants(&Source::new(mode, fresh)))).map(joined)
    });
    for (mode, made) in MODES.into_iter().zip(made) {
        let made = made.context("reading the constants of scripts")?;
        let name = if mode == Ruleset::Renewal { "renewal.txt" } else { "pre-renewal.txt" };
        std::fs::write(constants.join(name), made.names)?;
        std::fs::write(constants.join("commands.txt"), made.commands)?;
        unknown.extend(made.unknown);
    }
    println!("Checking the new version and comparing it with the present one");
    let (new, old) = std::thread::scope(|threads| {
        let new = threads.spawn(|| Version::read(&fresh));
        let old = threads.spawn(|| if live { Version::read(&places.root) } else { Err(anyhow!("there is none")) });
        (joined(new), joined(old))
    });
    let mut new = new?;
    unknown.sort();
    unknown.dedup();
    new.problems.extend(unknown.into_iter().map(|name| format!("the value of the constant {name} is not known")));
    Ok(Report::new(old, new, &conflicts))
}

fn joined<T>(thread: ScopedJoinHandle<'_, anyhow::Result<T>>) -> anyhow::Result<T> {
    thread.join().unwrap_or_else(|_| bail!("reading the data crashed"))
}

/// The commit of a checkout or of something imported before.
fn commit(folder: &Path) -> String {
    if !folder.join(".git").exists() {
        return commit_of(folder);
    }
    let output = Command::new("git").arg("-C").arg(folder).args(["rev-parse", "HEAD"]).output();
    let output = output.ok().filter(|o| o.status.success());
    output.map_or_else(|| "unknown".into(), |o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
}

fn commit_of(root: &Path) -> String {
    std::fs::read_to_string(root.join(COMMIT)).map_or_else(|_| "unknown".into(), |c| c.trim().to_owned())
}

fn copy(from: &Path, to: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from).with_context(|| from.display().to_string())? {
        let entry = entry?;
        let (path, name) = (entry.path(), entry.file_name());
        if SKIP.iter().any(|s| name == *s) {
            continue;
        }
        if entry.file_type()?.is_dir() {
            copy(&path, &to.join(name))?;
        } else if path.extension().is_some_and(|e| TYPES.iter().any(|t| e == *t)) {
            std::fs::copy(&path, to.join(name)).with_context(|| path.display().to_string())?;
        }
    }
    Ok(())
}

fn copy_file(from: &Path, to: &Path) -> anyhow::Result<()> {
    if let Some(folder) = to.parent() {
        std::fs::create_dir_all(folder)?;
    }
    std::fs::copy(from, to).with_context(|| from.display().to_string())?;
    Ok(())
}

/// All files in a folder that may not exist, as `db/re/item_db.yml`, or the
/// file itself.
fn files(root: &Path, folder: &str) -> anyhow::Result<Vec<String>> {
    if root.join(folder).is_file() {
        return Ok(vec![folder.to_owned()]);
    }
    let mut out = Vec::new();
    let mut folders = vec![folder.to_owned()];
    while let Some(folder) = folders.pop() {
        let path = root.join(&folder);
        if !path.is_dir() {
            continue;
        }
        for entry in std::fs::read_dir(&path).with_context(|| path.display().to_string())? {
            let entry = entry?;
            let name = format!("{folder}/{}", entry.file_name().to_string_lossy());
            if entry.path().is_dir() { folders.push(name) } else { out.push(name) }
        }
    }
    out.sort();
    Ok(out)
}

fn remove(folder: &Path) -> anyhow::Result<()> {
    if !folder.exists() {
        return Ok(());
    }
    std::fs::remove_dir_all(folder).with_context(|| format!("removing {}", folder.display()))
}

/// Virus scanners on Windows hold new files for a moment.
fn rename(from: &Path, to: &Path) -> anyhow::Result<()> {
    if let Some(folder) = to.parent() {
        std::fs::create_dir_all(folder)?;
    }
    for _ in 0..20 {
        if std::fs::rename(from, to).is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    match std::fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(e) => bail!("{} cannot be moved, does a program use it? {e}", from.display()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);

    impl Folder {
        /// Files by path, each with its text.
        fn new(name: &str, files: &[(&str, &str)]) -> Self {
            let root = std::env::temp_dir().join(format!("rusthena-import-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            let folder = Self(root);
            files.iter().for_each(|(file, text)| folder.write(file, text));
            folder
        }

        fn write(&self, file: &str, text: &str) {
            let path = self.0.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }

        /// All files and their texts.
        fn all(&self) -> String {
            let folders = ["conf", "db", "npc", "rules", "update"];
            let files = folders.iter().flat_map(|f| files(&self.0, f).unwrap()).filter(|f| f != ORIGINALS);
            files.map(|f| format!("{f}={} ", std::fs::read_to_string(self.0.join(&f)).unwrap())).collect()
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const DONE: &str = "db/a=2 npc/a=2 rules/COMMIT=2 update/previous/db/a=1 update/previous/npc/a=1 \
                        update/previous/rules/COMMIT=1 ";

    #[test]
    fn a_crash_at_any_point_can_be_finished() {
        let (live, ready) = (|p: &str| p.to_owned(), |p: &str| format!("update/ready/{p}"));
        let (replaced, previous) = (|p: &str| format!("update/replaced/{p}"), |p: &str| format!("update/previous/{p}"));
        let parts = ["db/a", "npc/a", "rules/COMMIT"];
        for done in 0..=4 {
            for half in [false, true] {
                let mut inside = vec![(previous("db/a"), "0")];
                for (at, part) in parts.into_iter().enumerate() {
                    if at < done {
                        inside.extend([(live(part), "2"), (replaced(part), "1")]);
                    } else if at == done && half {
                        inside.extend([(ready(part), "2"), (replaced(part), "1")]);
                    } else {
                        inside.extend([(ready(part), "2"), (live(part), "1")]);
                    }
                }
                if done == 4 {
                    // All moved; only the last steps are left.
                    inside.remove(0);
                    if half {
                        inside.iter_mut().for_each(|(file, _)| *file = file.replace("replaced", "previous"));
                    }
                }
                let inside: Vec<_> = inside.iter().map(|(file, text)| (file.as_str(), *text)).collect();
                let folder = Folder::new(&format!("crash{done}{half}"), &inside);
                std::fs::create_dir_all(folder.0.join("update/ready")).unwrap();
                finish(&folder.0).unwrap();
                assert_eq!(folder.all(), DONE, "after {done} {half}");
                assert!(!folder.0.join("update/ready").exists());
                finish(&folder.0).unwrap();
                assert_eq!(folder.all(), DONE, "nothing left to do");
            }
        }
    }

    #[test]
    fn what_is_not_ready_never_goes_live() {
        let folder = Folder::new("unready", &[("db/a", "1"), ("update/new/db/a", "2")]);
        finish(&folder.0).unwrap();
        assert_eq!(folder.all(), "db/a=1 update/new/db/a=2 ");
    }

    #[test]
    fn back_and_forth() {
        let old = [("update/previous/db/a", "1"), ("update/previous/rules/COMMIT", "1")];
        let folder =
            Folder::new("back", &[&[("db/a", "2"), ("rules/COMMIT", "2"), ("conf/mine", "x")], &old[..]].concat());
        let versions = || (commit_of(&folder.0), std::fs::read_to_string(folder.0.join("db/a")).unwrap());
        back(&folder.0).unwrap();
        assert_eq!(versions(), ("1".into(), "1".into()));
        back(&folder.0).unwrap();
        assert_eq!(versions(), ("2".into(), "2".into()));
        remove(&folder.0.join("update/previous")).unwrap();
        assert!(back(&folder.0).is_err());
        assert_eq!(versions().0, "2");
        assert!(folder.0.join("conf/mine").is_file());
    }

    #[test]
    fn own_changes_are_kept() {
        let files = [("db/same", "1"), ("db/mine", "1"), ("db/both", "1"), ("db/gone", "1"), ("db/theirs", "1")];
        let old = Folder::new("old", &files);
        note_originals(&old.0).unwrap();
        for file in ["db/mine", "db/both", "db/gone", "db/import/item_db.yml", "npc/custom/shop.txt", "conf/own.conf"] {
            old.write(file, "own");
        }
        // Only the ends of its lines are different.
        old.write("db/same", "1\r");
        let new = [("db/same", "1"), ("db/mine", "1"), ("db/both", "2"), ("db/theirs", "2")];
        let new = Folder::new("new", &new);
        note_originals(&new.0).unwrap();
        let (kept, conflicts) =
            carry(&old.0, &new.0, &["conf", "db", "npc", "rules"], &new.0.join("update/theirs")).unwrap();
        assert_eq!(kept, 6);
        let found: Vec<_> = conflicts.iter().map(|c| (c.file.as_str(), c.gone)).collect();
        assert_eq!(found, [("db/both", false), ("db/gone", true)]);
        assert_eq!(
            new.all(),
            "conf/own.conf=own db/both=own db/gone=own db/import/item_db.yml=own db/mine=own db/same=1 db/theirs=2 \
             npc/custom/shop.txt=own update/theirs/db/both=2 "
        );
    }
}
