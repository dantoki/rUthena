//! Reads every NPC file the server would load and reports what fails.
use rusthena_script::compile::{Names, Op};
use rusthena_script::file::{Entry, parse};
use std::collections::{BTreeMap, HashSet};

fn main() {
    let root = std::path::Path::new(".");
    for (mode, constants) in [("re", "renewal"), ("pre-re", "pre-renewal")] {
        let started = std::time::Instant::now();
        let mut names = Names::default();
        names.read_constants(&std::fs::read_to_string(root.join(format!("rules/constants/{constants}.txt"))).unwrap());
        let commands = std::fs::read_to_string(root.join("rules/constants/commands.txt")).unwrap();
        names.commands = commands.lines().filter_map(|l| l.split(' ').next()).map(str::to_lowercase).collect();
        let mut files = Vec::new();
        list(root, &format!("npc/{mode}/scripts_main.conf"), &mut files);
        let (mut counts, mut errors) = (BTreeMap::<&str, usize>::new(), 0);
        let (mut uses, mut functions, mut calls) = (BTreeMap::<_, usize>::new(), HashSet::new(), Vec::new());
        for file in &files {
            let bytes = std::fs::read(root.join(file)).unwrap();
            let (entries, bad) = parse(file, &String::from_utf8_lossy(&bytes), &names);
            errors += bad.len();
            bad.iter().take(3).for_each(|e| println!("{file} {e}"));
            for entry in entries {
                let program = match &entry {
                    Entry::Function { name, program } => {
                        functions.insert(name.to_lowercase());
                        *counts.entry("function").or_default() += 1;
                        program.clone()
                    }
                    Entry::Script { program, .. } => {
                        *counts.entry("script").or_default() += 1;
                        program.clone()
                    }
                    other => {
                        let kind = format!("{other:?}");
                        let kind = kind.split(' ').next().unwrap().to_owned();
                        *counts.entry(kind.leak()).or_default() += 1;
                        continue;
                    }
                };
                for op in &program.code {
                    match op {
                        Op::Command { name, .. } => *uses.entry(name.name()).or_default() += 1,
                        Op::CallGlobal { name, .. } => calls.push((name.name(), program.name.clone())),
                        _ => {}
                    }
                }
            }
        }
        println!("{mode}: {} files, {counts:?}, {errors} errors, {:?}", files.len(), started.elapsed());
        let builtin: HashSet<_> = rusthena_script::builtins::names().map(|n| n.name()).collect();
        let mut uses: Vec<_> = uses.into_iter().filter(|(n, _)| !builtin.contains(n)).collect();
        uses.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        println!(
            "{} commands: {}",
            uses.len(),
            uses.iter().map(|(k, v)| format!("{k}:{v}")).collect::<Vec<_>>().join(" ")
        );
        let missing: BTreeMap<_, _> = calls.into_iter().filter(|(n, _)| !functions.contains(&**n)).collect();
        println!("unknown functions: {missing:?}");
    }
}

fn list(root: &std::path::Path, conf: &str, files: &mut Vec<String>) {
    let text = std::fs::read_to_string(root.join(conf)).unwrap();
    for line in text.lines().map(|l| l.split("//").next().unwrap().trim()) {
        if let Some(file) = line.strip_prefix("npc:") {
            files.push(file.trim().into());
        } else if let Some(file) = line.strip_prefix("import:") {
            list(root, file.trim(), files);
        }
    }
}
