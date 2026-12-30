//! What an import wants to know about a version of rAthena: the names its
//! scripts can use, what we do not have, and which functions changed.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;

use anyhow::Context;
use rusthena_cpp::{Error, Host, Options, Program, Result, State, Value};
use rusthena_data::{GameData, Ruleset, Source};
use rusthena_script::Symbol;
use rusthena_script::compile::Op;
use rusthena_script::file::Entry;

use super::load::{CLIENT, HEADERS, INSIDE};
use super::{Rules, names};

/// The names of [`Source::names`], read from the C++ that defines them.
pub struct Constants {
    /// Lines of `name value` or `name param id`.
    pub names: String,
    /// Lines of `command arguments`.
    pub commands: String,
    /// Constants whose value is not known, so scripts cannot use them.
    pub unknown: Vec<String>,
}

/// Writes down what rAthena's `script_set_constant_` is called with.
#[derive(Default)]
struct Writer {
    state: State,
    out: String,
}

impl Host for Writer {
    fn state(&mut self) -> &mut State {
        &mut self.state
    }

    fn call(&mut self, program: &Program, _: usize, args: &mut [Value]) -> Result<Value> {
        let name = program.string(self, args[0])?;
        let param = if args[3].truth() { "param " } else { "" };
        writeln!(self.out, "{name} {param}{}", args[1].int()?).map_err(|e| Error::new(e.to_string()))?;
        Ok(Value::Null)
    }
}

fn defines(ruleset: Ruleset) -> Vec<(&'static str, i64)> {
    let mode = (ruleset == Ruleset::PreRenewal).then_some(("PRERE", 1));
    [("PACKETVER", CLIENT)].into_iter().chain(mode).collect()
}

fn read(source: &Source, file: String) -> anyhow::Result<(String, String)> {
    let mut text = source.read(&file)?;
    for name in INSIDE {
        let line = format!("#include \"{name}\"");
        if text.contains(&line) {
            text = text.replace(&line, &source.read(&format!("rules/map/{name}"))?);
        }
    }
    Ok((file, text))
}

pub fn constants(source: &Source) -> anyhow::Result<Constants> {
    const SET: &str = "script_hardcoded_constants";
    const LIST: &str = "#include \"script_constants.hpp\"";
    let mut files =
        HEADERS.map(|h| read(source, format!("rules/{h}.hpp"))).into_iter().collect::<anyhow::Result<Vec<_>>>()?;
    let (file, code) = read(source, "rules/map/script.cpp".into())?;
    let mut list = source.read("rules/map/script_constants.hpp")?;
    files.push((file, String::new()));
    let defines = defines(source.ruleset);
    let options = Options { natives: &["script_set_constant_"], hosted: &[], defines: &defines };
    let mut build = |list: &str| {
        files.last_mut().expect("just added").1 = code.replace(LIST, list);
        Program::build(&files, &options, Writer::default(), |_, _| Ok(()))
    };
    let mut program = build(&list)?;
    // One new name must not keep us from all others.
    let unknown: Vec<String> = program.gaps(SET).names.into_iter().collect();
    if !unknown.is_empty() {
        let word = |c: char| !c.is_ascii_alphanumeric() && c != '_';
        let known = |line: &&str| !line.split(word).any(|w| unknown.iter().any(|u| u == w));
        list = list.lines().filter(known).collect::<Vec<_>>().join("\n");
        program = build(&list)?;
    }
    let mut writer = Writer { state: program.state(), out: String::new() };
    program.call(&mut writer, SET, &mut []).context("reading script_constants.hpp")?;
    let names = std::mem::take(&mut writer.out);

    let table = program.global(&mut writer, "buildin_func")?;
    let [name, arguments] = ["name", "arg"].map(|n| program.name(n).unwrap_or_default());
    let mut commands = String::new();
    for entry in program.entries(&mut writer, table)? {
        let name = program.get(&mut writer, entry, name)?;
        if !name.is_null() {
            let arguments = program.get(&mut writer, entry, arguments)?;
            let [name, arguments] = [program.string(&mut writer, name)?, program.string(&mut writer, arguments)?];
            writeln!(commands, "{name} {arguments}")?;
        }
    }
    // Only in the table if rAthena is built with PCRE. We have them always.
    for line in ["defpattern iss", "activatepset i", "deactivatepset i", "deletepset i"] {
        if !commands.lines().any(|known| known == line) {
            writeln!(commands, "{line}")?;
        }
    }
    Ok(Constants { names, commands, unknown })
}

/// What a version of the rules needs and what it is made of.
#[derive(Default)]
pub struct Survey {
    /// What exists nowhere and the functions that use it. Functions end in `()`.
    pub missing: BTreeMap<String, BTreeSet<String>>,
    /// Functions that cannot be read, with the reason.
    pub unread: BTreeMap<String, String>,
    /// The code of all functions, see [`rusthena_cpp::digest`].
    pub code: BTreeMap<String, BTreeMap<String, u64>>,
}

fn is_code(file: &str) -> bool {
    file.ends_with(".hpp") || file.ends_with(".cpp")
}

pub fn survey(source: &Source, rules: &Rules) -> anyhow::Result<Survey> {
    let mut survey = Survey::default();
    for program in [&rules.program, &rules.hub] {
        for (user, gaps) in program.direct_gaps() {
            let functions = gaps.functions.into_iter().map(|f| f + "()");
            for name in functions.chain(gaps.fields).chain(gaps.names) {
                survey.missing.entry(name).or_default().insert(user.clone());
            }
        }
        // Without the line, which changes all the time.
        let reason = |e: &Error| e.to_string().split_once(": ").map_or(String::new(), |r| r.1.to_owned());
        survey.unread.extend(program.skipped().map(|(name, e)| (name.to_owned(), reason(e))));
    }
    let mut files: Vec<String> = HEADERS.iter().map(|h| format!("rules/{h}.hpp")).collect();
    let others: Vec<_> = source.files("rules").into_iter().filter(|f| is_code(f) && !files.contains(f)).collect();
    let (headers, code): (Vec<_>, Vec<_>) = others.into_iter().partition(|f| f.ends_with(".hpp"));
    // These are parts of others.
    files.extend(headers.into_iter().filter(|f| !INSIDE.iter().any(|i| f.ends_with(i))).chain(code));
    let files = files.into_iter().map(|f| read(source, f)).collect::<anyhow::Result<Vec<_>>>()?;
    survey.code = rusthena_cpp::digest(&files, &defines(source.ruleset));
    Ok(survey)
}

/// Functions of rAthena that we replace, and where: a file of ours or `Rust`.
pub fn replaced() -> BTreeMap<String, &'static str> {
    let own = [
        ("shared.hpp", include_str!("shared.hpp")),
        ("host.hpp", include_str!("host.hpp")),
        ("commands.hpp", include_str!("commands.hpp")),
        ("battleground.hpp", include_str!("battleground.hpp")),
        ("vendors.hpp", include_str!("vendors.hpp")),
        ("sales.hpp", include_str!("sales.hpp")),
        ("travel.hpp", include_str!("travel.hpp")),
        ("hub.hpp", include_str!("hub.hpp")),
    ];
    let own = own.into_iter().flat_map(|(file, text)| {
        let code = rusthena_cpp::digest(&[(file.to_owned(), text.to_owned())], &[]);
        code.into_keys().map(move |name| (name, file))
    });
    names::all().into_iter().map(|name| (name.to_owned(), "Rust")).chain(own).collect()
}

/// Script commands that the NPCs use and that cannot work, with the scripts:
/// `name`, or `name (needs …)` if there is a rule that itself lacks something.
pub fn missing_commands(data: &GameData, rules: &Rules, survey: &Survey) -> BTreeMap<String, BTreeSet<String>> {
    let lacks = |name: Symbol| -> Option<String> {
        if crate::script::is_known(name) {
            return None;
        }
        let Some(Value::Function(rule)) = rules.commands.get(&name) else { return Some(name.name().to_string()) };
        let rule = rules.program.text(*rule);
        if survey.unread.contains_key(rule) {
            return Some(format!("{} (cannot be read)", name.name()));
        }
        let needs: Vec<_> =
            survey.missing.iter().filter(|(_, users)| users.contains(rule)).map(|(n, _)| &**n).collect();
        (!needs.is_empty()).then(|| format!("{} (needs {})", name.name(), needs.join(", ")))
    };
    let scripts = data.npcs.entries.iter().filter_map(|entry| match entry {
        Entry::Script { program, .. } => Some(program),
        _ => None,
    });
    let mut known = HashMap::new();
    let mut missing = BTreeMap::<String, BTreeSet<String>>::new();
    for program in scripts.chain(data.npcs.functions.values()) {
        for op in &program.code {
            if let Op::Command { name, .. } = op
                && let Some(what) = known.entry(*name).or_insert_with(|| lacks(*name))
            {
                missing.entry(what.clone()).or_default().insert(program.name.clone());
            }
        }
    }
    missing
}
