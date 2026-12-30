//! Runs every `@command` of rAthena in a whole world with two workers.

use std::time::{Duration, Instant};

use rusthena_data::Ruleset;
use rusthena_protocol::Pos;
use rusthena_protocol::client::MapRequest;

use super::instances::{Server, command};

const SCRIPT: &str = r#"prontera,150,150,4	script	Keeper	100,{
	end;
OnTold:
	dispbottom "told " + .@atcmd_command$ + " " + .@atcmd_parameters$[0];
	end;
}
"#;

/// One use of each, in an order in which they make sense.
const LINES: &str = include_str!("atcommands.txt");

impl Server {
    /// What a player reads after a line in the chat.
    pub(super) fn says(&mut self, id: u32, line: &str) -> Vec<String> {
        self.forget();
        let say = |s: &Self, line: &str| {
            s.ask(id, MapRequest::Chat(format!("Player{id} : {line}").into_bytes()));
        };
        say(self, line);
        self.ask(id, MapRequest::Tick);
        let start = Instant::now();
        let mut done = false;
        // Answers from other maps take a moment longer.
        while !done && start.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(10));
            self.look();
            let new_map = self.clients[&id].seen.iter().any(|p| command(p) == 0x0091 || command(p) == 0x0ac7);
            if new_map {
                self.clients.get_mut(&id).unwrap().seen.retain(|p| command(p) != 0x0091 && command(p) != 0x007f);
                self.ask(id, MapRequest::Loaded);
                self.ask(id, MapRequest::Tick);
                continue;
            }
            done = self.clients[&id].seen.iter().any(|p| command(p) == 0x007f);
        }
        std::thread::sleep(Duration::from_millis(30));
        self.look();
        if !done {
            return vec![format!("no answer: {}", self.story(id))];
        }
        self.lines(id)
    }

    pub(super) fn lines(&self, id: u32) -> Vec<String> {
        let own = self.clients[&id].seen.iter().filter(|p| command(p) == 0x008e);
        own.map(|p| String::from_utf8_lossy(&p[4..]).trim_end_matches('\0').to_owned()).collect()
    }
}

/// The names in rAthena's own list.
fn known_commands() -> Vec<String> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let source = std::fs::read(root.join("rules/map/atcommand.cpp")).unwrap();
    let source = String::from_utf8_lossy(&source);
    let list = source.split_once("atcommand_basecommands(").unwrap().1;
    let entries = list.lines().map(str::trim).filter(|line| line.starts_with("ACMD_DEF"));
    let name =
        |line: &str| line.split_once('(')?.1.split([',', ')']).next().map(|n| n.trim().trim_matches('"').to_owned());
    entries.filter_map(name).collect()
}

#[test]
fn every_command() {
    let names = known_commands();
    assert!(names.len() > 250, "{}", names.len());
    let used: std::collections::HashSet<&str> =
        LINES.lines().filter_map(|l| l.split_whitespace().next()?.strip_prefix(['@', '#'])).collect();
    let left: Vec<_> = names.iter().filter(|name| !used.contains(name.as_str())).collect();
    assert!(left.is_empty(), "nobody tries {left:?}");
    let mut s = Server::with(Ruleset::Renewal, SCRIPT);
    s.enter(Server::person(1, "prontera", Pos::new(156, 191)));
    for (id, map, x) in [(2, "prontera", 157), (3, "gef_fild10", 241)] {
        let mut saved = Server::person(id, map, Pos::new(x, if id == 2 { 191 } else { 199 }));
        saved.group = 0;
        s.enter(saved);
    }
    let mut known = Vec::new();
    let mut silent = Vec::new();
    for line in LINES.lines().filter(|l| !l.is_empty()) {
        let before =
            s.world.handle().game().problems().into_iter().filter(|(p, _)| p.starts_with("rules")).collect::<Vec<_>>();
        let answer = s.says(1, line);
        if answer.iter().any(|a| *a == format!("Player1 : {line}")) {
            silent.push(line);
        }
        println!("{line}\n    {}", answer.join("\n    "));
        for (problem, _) in s.world.handle().game().problems() {
            if problem.starts_with("rules") && !before.iter().any(|(p, _)| *p == problem) && !known.contains(&problem) {
                println!("  ! {problem}");
                known.push(problem);
            }
        }
    }
    // What the rules themselves say is fine.
    known.retain(|problem| !problem.starts_with("rules say: "));
    assert!(silent.is_empty() && known.is_empty(), "these are no commands: {silent:?}; problems: {known:#?}");
}

#[test]
fn rights_go_along_to_other_maps() {
    let mut s = Server::with(Ruleset::PreRenewal, SCRIPT);
    s.enter(Server::person(1, "prontera", Pos::new(156, 191)));
    let mut saved = Server::person(2, "prontera", Pos::new(157, 191));
    saved.group = 0;
    s.enter(saved);
    let chat = |s: &mut Server, line: &str| s.says(2, line).contains(&format!("Player2 : {line}"));
    assert!(chat(&mut s, "@heal"));
    s.says(1, "#adjgroup \"Player2\" 99");
    assert!(!chat(&mut s, "@heal"));
    s.says(2, "@warp gef_fild10 241 199");
    s.until("the other map", |s| s.world.handle().game().online(2).is_some_and(|p| &*p.map == "gef_fild10"));
    assert!(!chat(&mut s, "@heal"));
    s.says(2, "@adjgroup 0");
    assert!(chat(&mut s, "@heal"));
}
