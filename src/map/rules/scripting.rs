//! Script commands that need a whole world with players in it.

use rusthena_data::Ruleset;
use rusthena_protocol::Pos;
use rusthena_protocol::client::MapRequest;

use super::instances::{Server, command, holds, long};

impl Server {
    pub(super) fn types(&self, id: u32, line: &str) {
        self.ask(id, MapRequest::Chat(format!("Player{id} : {line}").into_bytes()));
    }
}

const BINDER: &str = r#"prontera,150,150,4	script	Binder	100,{
	switch (select("greet:take:use:sizes")) {
	case 1:
		bindatcmd "greet", strnpcinfo(3) + "::OnGreet";
		bindatcmd "@secret", strnpcinfo(3) + "::OnSecret", 60, 60;
		dispbottom "bound";
		break;
	case 2:
		dispbottom "taken " + unbindatcmd("greet") + unbindatcmd("greet");
		break;
	case 3:
		useatcmd "@greet from script";
		break;
	}
	end;
OnGreet:
	dispbottom .@atcmd_command$ + " " + .@atcmd_numparameters + " " + .@atcmd_parameters$[0] + "/" + .@atcmd_parameters$[1] + " on " + strcharinfo(3);
	end;
OnSecret:
	dispbottom "secret";
	end;
OnAlone:
	atcommand "@kick Player2";
	end;
}
"#;

#[test]
fn bound_commands() {
    let mut s = Server::with(Ruleset::PreRenewal, BINDER);
    s.enter(Server::person(1, "prontera", Pos::new(150, 146)));
    let mut other = Server::person(2, "gef_fild10", Pos::new(241, 199));
    other.group = 0;
    s.enter(other);
    let binder = s.npc("Binder");
    s.click(1, binder);
    s.choose(1, binder, 1);
    s.hears(1, "bound");
    s.types(1, "@greet  one   two");
    s.hears(1, "@greet 2 one/two on prontera");
    // Known everywhere, with the words of whoever uses it.
    s.types(2, "@greet you");
    s.hears(2, "@greet 1 you/ on gef_fild10");
    s.types(1, "@secret");
    s.hears(1, "secret");
    s.types(2, "@secret");
    s.hears(2, "Player2 : @secret");
    s.types(1, "@help greet");
    s.types(1, "@commands");
    s.hears(1, "greet");
    s.click(1, binder);
    s.choose(1, binder, 3);
    s.hears(1, "@greet 2 from/script on prontera");
    // Also for a player on the same map, by name.
    s.types(1, "#secret Player1");
    s.hears(1, "secret");
    s.click(1, binder);
    s.choose(1, binder, 2);
    s.hears(1, "taken 10");
    s.types(1, "@greet again");
    s.hears(1, "@greet is Unknown Command");
    // Without a player, a script may do everything.
    s.event("Binder", "OnAlone");
    s.wait_for(2, "the end", |p| command(p) == 0x0081);
    s.check();
}

const COPIER: &str = r#"prontera,150,150,4	script	Copier	100,{
	switch (select("far:own:away:wrong:self")) {
	case 1:
		.@far$ = duplicate("Model", "gef_fild10", 241, 200, "Shown#x", 101, 2);
		donpcevent .@far$ + "::OnGo";
		dispbottom "copy " + .@far$ + " " + (duplicate("Model", "gef_fild10", 241, 200) != .@far$);
		break;
	case 2:
		dispbottom "own [" + duplicate_dynamic("Model") + "]";
		break;
	case 3:
		unloadnpc "Model";
		dispbottom "gone [" + getnpcid(0, "Model") + "]";
		break;
	case 4:
		duplicate "Model", "gef_fild10", 5000, 1;
		dispbottom "not here";
		break;
	case 5:
		unloadnpc "Copier";
		dispbottom "not here";
	}
	end;
}
prontera,152,150,4	script	Model	100,{
	dispbottom "I am " + strnpcinfo(3) + " " + strnpcinfo(1);
	end;
OnInit:
	$@began++;
	end;
OnGo:
	$@went$ = strnpcinfo(3) + " " + $@began;
	end;
}
"#;

#[test]
fn duplicates() {
    let mut s = Server::with(Ruleset::PreRenewal, COPIER);
    s.enter(Server::person(1, "prontera", Pos::new(150, 146)));
    s.enter(Server::person(2, "gef_fild10", Pos::new(241, 199)));
    s.enter(Server::person(3, "prontera", Pos::new(150, 147)));
    let copier = s.npc("Copier");
    let count = |s: &Server| s.world.handle().game().npcs.all(|n| n.source == s.npc("Model")).len();
    let shown = |p: &rusthena_protocol::Bytes| command(p) == 0x09ff && holds(p, "Shown");

    s.click(1, copier);
    s.choose(1, copier, 1);
    s.wait_for(1, "both names", |p| holds(p, "copy 0_") && holds(p, "_241_200 1"));
    s.wait_for(2, "the copy", shown);
    let far = s.world.handle().game().npcs.all(|n| n.shown == "Shown#x").pop().unwrap();
    assert_eq!((far.sprite, far.dir, &*far.map), (Some(101), 2, "gef_fild10"));
    s.click(2, far.id);
    s.hears(2, &format!("I am {} Shown", far.name));
    // The model, and both copies.
    s.until("OnInit and OnGo", |s| {
        let vars = s.world.handle().game().clone();
        let at = |name| vars.temp_vars().get(rusthena_script::VarRef::named(name, 0, 0));
        at("$@began").as_int() == 3 && at("$@went$").as_text().starts_with(&*far.name)
    });

    // One for a single player, and only one.
    s.forget();
    s.click(1, copier);
    s.choose(1, copier, 2);
    let own = s.wait_for(1, "the answer", |p| holds(p, "own ["));
    let own = String::from_utf8_lossy(&own).split(['[', ']']).nth(1).unwrap().to_owned();
    let id = s.npc(&own);
    s.wait_for(1, "the own one", |p| command(p) == 0x09ff && long(p, 5) == id);
    s.click(3, id);
    s.click(1, id);
    s.hears(1, &format!("I am {own} Model"));
    assert!(!s.clients[&3].seen.iter().any(|p| holds(p, "I am") || command(p) == 0x09ff && long(p, 5) == id));
    s.click(1, copier);
    s.choose(1, copier, 2);
    s.hears(1, "own []");

    for wrong in [4, 5] {
        s.click(1, copier);
        s.choose(1, copier, wrong);
    }
    s.until("the reasons", |s| {
        s.world.handle().game().problems().iter().filter(|(p, _)| p.contains("Copier")).count() == 2
    });
    assert_eq!(count(&s), 3);
    s.forget();
    s.click(1, copier);
    s.choose(1, copier, 3);
    s.hears(1, "gone [0]");
    s.wait_for(2, "the end of the copy", |p| command(p) == 0x0080 && long(p, 2) == far.id);
    assert!(!s.has_npc(&far.name) && !s.has_npc(&own) && !s.has_npc("Model"));
}

const HOSTESS: &str = r#"prontera,150,150,4	script	Hostess	100,1,1,{
	switch (select("walk:skill:title:quiet:loud:stay:log")) {
	case 1:
		npcspeed 100;
		npcwalkto 153, 150;
		sleep2 2500;
		getmapxy .@map$, .@x, .@y, BL_NPC;
		dispbottom "at " + .@x + " " + .@y;
		break;
	case 2:
		npcskill "AL_HEAL", 5, 99, 60;
		skilleffect "AL_BLESSING", 3;
		npcskilleffect "AL_ANGELUS", 1, 150, 150;
		dispbottom "skills";
		break;
	case 3:
		setunittitle getnpcid(0), "of the house";
		unitstopattack getnpcid(0);
		dispbottom "title " + getunittitle(getnpcid(0));
		break;
	case 4:
		disable_command;
		mes "quiet";
		next;
		enable_command;
		mes "loud";
		next;
		break;
	case 5:
		dispbottom "quest";
		setquest 1000;
		break;
	case 6:
		ignoretimeout 1;
		mes "stay";
		next;
		break;
	case 7:
		logmes "written down";
		dispbottom "logged";
		break;
	}
	end;
}
prontera,146,150,4	script	Room	100,{
	end;
OnInit:
	waitingroom "Come in", 3, "Room::OnFull", 1;
	questinfo QTYPE_QUEST, QMARK_YELLOW, "checkquest(1000) == -1";
	end;
OnFull:
	$full$ = "full " + getwaitingroomstate(0) + "/" + getwaitingroomstate(1) + " " + getwaitingroomstate(4);
	delwaitingroom;
	end;
}
"#;

#[test]
fn npcs_with_more() {
    let mut s = Server::with(Ruleset::Renewal, HOSTESS);
    s.enter(Server::person(1, "prontera", Pos::new(150, 146)));
    let (hostess, room) = (s.npc("Hostess"), s.npc("Room"));
    // Whoever comes sees the waiting room and the sign for the quest.
    let open = s.wait_for(1, "the waiting room", |p| command(p) == 0x00d7 && long(p, 4) == room);
    let chat = long(&open, 8);
    let sign =
        |icon: u8| move |p: &rusthena_protocol::Bytes| command(p) == 0x0446 && long(p, 2) == room && p[10] == icon;
    s.wait_for(1, "the sign", sign(0));
    s.click(1, hostess);
    s.choose(1, hostess, 5);
    s.hears(1, "quest");
    s.wait_for(1, "no sign", |p| command(p) == 0x0446 && long(p, 2) == room && p[10..12] == [0x0f, 0x27]);
    // One guest is enough here.
    s.send(1, super::realm::Packet::new(0x00d9).l(chat).text("", 8));
    s.until("the event", |s| {
        let vars = s.world.handle().game().clone();
        vars.server_vars().get(rusthena_script::VarRef::named("$full$", 0, 0)).as_text() == "full 1/3 Come in".into()
    });
    s.wait_for(1, "the room to go", |p| command(p) == 0x00d8 && long(p, 2) == chat);

    s.click(1, hostess);
    s.choose(1, hostess, 1);
    s.wait_for(1, "steps", |p| command(p) == 0x09fd && long(p, 5) == hostess);
    // Those who come later see her where she is now.
    s.hears(1, "at 153 150");
    s.enter(Server::person(2, "prontera", Pos::new(154, 146)));
    s.wait_for(2, "her", |p| command(p) == 0x09ff && long(p, 5) == hostess);
    for (choice, words) in [(2, "skills"), (3, "title of the house"), (7, "logged")] {
        s.click(1, hostess);
        s.choose(1, hostess, choice);
        s.hears(1, words);
    }
    // Commands are off while a script says so.
    s.click(1, hostess);
    s.choose(1, hostess, 4);
    s.hears(1, "quiet");
    s.types(1, "@time");
    s.hears(1, "Player1 : @time");
    s.ask(1, MapRequest::NpcNext { id: hostess });
    s.hears(1, "loud");
    s.types(1, "@time");
    s.hears(1, "time");
    s.ask(1, MapRequest::NpcNext { id: hostess });
    s.check();
}

/// Script commands that rAthena's rules answer, one line for each. A line with
/// `=` shows a value, and what follows `##` is the value it must show.
const LINES: &str = include_str!("scripts.txt");

#[test]
fn every_script_command() {
    use std::fmt::Write;
    let mut text = "prontera,157,190,4\tscript\tRunner\t100,{\n\tend;\nOnTimerX:\n\tend;\n".to_owned();
    // Other lines to try, for whoever works on the commands.
    let own = std::env::var("RUSTHENA_TRY_SCRIPT").ok();
    let lines: Vec<&str> = own.as_deref().unwrap_or(LINES).lines().filter(|l| !l.is_empty()).collect();
    // What the rules answer has to be on the list; the rest has its own tests.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let known = std::fs::read_to_string(root.join("rules/constants/commands.txt")).unwrap();
    let used: std::collections::HashSet<String> =
        LINES.split(|c: char| !c.is_alphanumeric() && c != '_').map(str::to_ascii_lowercase).collect();
    // Parts of the language, a rule of ours, and what only the script of a pet can use.
    let others = ["return", "end", "callshop", "achievement_condition"];
    let is_other = |name: &str| others.contains(&name) || name.starts_with("petautobonus");
    let names = known.lines().filter_map(|line| line.split_whitespace().next()).map(str::to_ascii_lowercase);
    let left: Vec<String> = names
        .filter(|name| {
            !is_other(name) && !crate::script::is_own(rusthena_script::Symbol::new(name)) && !used.contains(name)
        })
        .collect();
    assert!(own.is_some() || left.is_empty(), "nobody tries {left:?}");
    let part = |line: &str, at: usize| line.split(" ## ").nth(at).map(str::to_owned);
    for (number, line) in lines.iter().enumerate() {
        let line = &*part(line, 0).unwrap();
        let line = match line.strip_prefix("= ") {
            Some(value) => format!("dispbottom \"= \" + {value};"),
            None => line.to_owned(),
        };
        write!(text, "OnTry{number}:\n\tattachrid 1;\n\t{line}\n\tdispbottom \"#{number}.\";\n\tend;\n").unwrap();
    }
    text += "}\nprontera,150,150,4\tshop\town_shop\t100,501:10\n";
    let mut s = Server::with(Ruleset::Renewal, &text);
    for id in [1, 2] {
        s.enter(Server::person(id, "prontera", Pos::new(155 + id as u16, 191)));
    }
    let problems = |s: &Server| s.world.handle().game().problems().into_iter().map(|(problem, _)| problem);
    let ours = |problem: &String| problem.starts_with("rules: ") || problem.starts_with("own Runner");
    let (mut known, mut stuck, mut wrong) = (Vec::new(), Vec::new(), Vec::new());
    // The original ends the script as well if there is nothing to take away or no such guild.
    let ends = |line: &str| {
        line.contains("storagedelitem") || line.starts_with("openstorage2") || line.contains("getguildinfo(1")
    };
    for (number, line) in lines.iter().enumerate() {
        s.forget();
        s.event("Runner", &format!("OnTry{number}"));
        let start = std::time::Instant::now();
        let mark = format!("#{number}.");
        let mut done = false;
        // A busy computer needs its time.
        let most = if ends(line) { 700 } else { 10_000 };
        while !done && start.elapsed().as_millis() < most {
            std::thread::sleep(std::time::Duration::from_millis(5));
            s.look();
            // Nobody keeps a database here.
            for (map, ticket, _) in std::mem::take(&mut s.questions) {
                s.world.handle().answer(map, ticket, None);
            }
            done = s.clients[&1].seen.iter().any(|p| holds(p, &mark));
        }
        let value = s.clients[&1].seen.iter().find(|p| holds(p, "= ")).map(|p| {
            let at = p.windows(2).position(|w| w == b"= ").unwrap();
            String::from_utf8_lossy(&p[at..]).trim_end_matches('\0').to_owned()
        });
        let value = value.unwrap_or_default();
        if part(line, 1).is_some_and(|wanted| value != format!("= {wanted}")) {
            wrong.push(format!("{line}: {value}"));
        }
        println!("{line}\n    {value}{}", if done { "" } else { "  (did not end)" });
        if !done {
            stuck.push(*line);
        }
        for problem in problems(&s) {
            if !known.contains(&problem) {
                println!("  ! {problem}");
                known.push(problem);
            }
        }
    }
    stuck.retain(|line| !ends(line));
    let known: Vec<String> = known.into_iter().filter(ours).collect();
    assert!(known.is_empty() && stuck.is_empty() && wrong.is_empty(), "{known:#?} {stuck:#?} {wrong:#?}");
}

const WAITERS: &str = r##"prontera,150,150,4	script	Waiter	100,{
	switch (select("sleep:wake:bar:join:ask:listen:timer:far:wall:item:drop:told")) {
	case 12:
		dispbottom "told " + @told;
		break;
	case 1:
		donpcevent "Sleeper::OnSleep";
		dispbottom "asleep";
		break;
	case 2:
		awake "Sleeper";
		break;
	case 3:
		progressbar_npc "0xffff00", 1;
		dispbottom "bar done";
		break;
	case 4:
		.@own = 5;
		addrid 0;
		dispbottom "joined " + strcharinfo(0) + " " + .@own;
		break;
	case 5:
		.@rows = query_sql("SELECT a, b", .@a, .@b$);
		dispbottom "rows " + .@rows + " " + .@a[1] + " " + .@b$[0] + " it\\" + escape_sql("'");
		break;
	case 6:
		donpcevent "Sleeper::OnListen";
		dispbottom "listens";
		break;
	case 7:
		donpcevent "Sleeper::OnCount";
		attachrid getcharid(3);
		break;
	case 8:
		areapercentheal "gef_fild10", 230, 190, 250, 210, -50, 0;
		getitem 512, 3, getcharid(3, "Player2");
		sc_start SC_BLESSING, 60000, 5, 10000, SCSTART_NOAVOID, getcharid(3, "Player2");
		set @told, 7, getcharid(0, "Player2");
		unitwarp getcharid(3, "Player2"), "prontera", 150, 148;
		dispbottom "sent " + strcharinfo(3, "Player2") + isloggedin(getcharid(3, "Player2"));
		break;
	case 9:
		setwall "gef_fild10", 241, 205, 3, 6, 0, "far_wall";
		setwall "prontera", 153, 150, 1, 6, 0, "wall";
		.@there = checkwall("wall");
		delwall "wall";
		dispbottom "walls " + .@there + checkwall("wall") + checkwall("far_wall");
		break;
	case 10:
		setiteminfo 501, ITEMINFO_WEIGHT, 990;
		setitemscript 501, "{ dispbottom \"tastes new\"; }";
		dispbottom "item changed";
		break;
	case 11:
		dispbottom "drops " + addmonsterdrop(1002, 607, 10000) + delmonsterdrop(1002, 909);
		break;
	}
	end;
}
prontera,146,150,4	script	Sleeper	100,{
	end;
OnSleep:
	sleep 3600000;
	npctalk "good morning";
	end;
OnListen:
	defpattern 1, "([^:]+) : open (\\w+)", "OnHeard";
	activatepset 1;
	end;
OnHeard:
	dispbottom strcharinfo(0) + " opens " + $@p2$;
	deletepset 1;
	end;
OnCount:
	attachnpctimer "Player1";
	initnpctimer;
	end;
OnTimer200:
	dispbottom "timer of " + strcharinfo(0);
	detachnpctimer;
	stopnpctimer;
	end;
}
gef_fild10,240,200,4	script	Far	100,{
	switch (select("item:walls:hunt")) {
	case 1:
		dispbottom "weighs " + getiteminfo(501, ITEMINFO_WEIGHT);
		break;
	case 2:
		dispbottom "far walls " + checkwall("far_wall") + checkwall("wall");
		break;
	case 3:
		dispbottom "drops " + getmobdrops(1002) + " " + $@MobDrop_item[$@MobDrop_count - 1];
		break;
	}
	end;
}
"##;

#[test]
fn scripts_that_wait_and_reach_out() {
    let mut s = Server::with(Ruleset::Renewal, WAITERS);
    s.enter(Server::person(1, "prontera", Pos::new(150, 146)));
    s.enter(Server::person(2, "gef_fild10", Pos::new(241, 199)));
    let (waiter, far) = (s.npc("Waiter"), s.npc("Far"));
    let pick = |s: &mut Server, choice| {
        s.click(1, waiter);
        s.choose(1, waiter, choice);
    };
    pick(&mut s, 1);
    s.hears(1, "asleep");
    pick(&mut s, 2);
    s.hears(1, "good morning");
    pick(&mut s, 3);
    s.wait_for(1, "a bar", |p| command(p) == 0x09d1 && long(p, 2) == waiter);
    s.hears(1, "bar done");
    pick(&mut s, 4);
    s.hears(1, "joined Player1 5");
    s.hears(2, "joined Player2 0");

    pick(&mut s, 5);
    let mut asked = None;
    s.until("the question", |s| {
        asked = asked.take().or_else(|| s.questions.pop());
        asked.is_some()
    });
    let (map, ticket, text) = asked.unwrap();
    assert_eq!(text, "SELECT a, b");
    let row = |a: &str, b: Option<&str>| vec![Some(a.to_owned()), b.map(str::to_owned)];
    s.world.handle().answer(map, ticket, Some(vec![row("1", Some("one")), row("2", None)]));
    s.hears(1, "rows 2 2 one it\\\\'");

    pick(&mut s, 6);
    s.hears(1, "listens");
    s.types(1, "OPEN sesame");
    s.hears(1, "Player1 opens sesame");
    pick(&mut s, 7);
    s.hears(1, "timer of Player1");

    // Items and monsters are the same on all maps.
    pick(&mut s, 10);
    s.hears(1, "item changed");
    pick(&mut s, 11);
    s.hears(1, "drops 11");
    s.until("the new tables", |s| {
        let data = s.world.handle().game().data.clone();
        let poring = data.mobs.get(1002).unwrap();
        let has = |name: &str| poring.drops.iter().any(|d| d.item.eq_ignore_ascii_case(name));
        data.items.get(501).unwrap().weight == 990 && has("Yggdrasilberry") && !has("Jellopy")
    });
    pick(&mut s, 9);
    s.hears(1, "walls 100");
    for (choice, words) in [(1, "weighs 990"), (2, "far walls 10"), (3, " 607")] {
        s.click(2, far);
        s.choose(2, far, choice);
        s.hears(2, words);
    }

    // About somebody on another map.
    s.forget();
    pick(&mut s, 8);
    s.hears(1, "sent gef_fild101");
    s.wait_for(2, "apples", |p| command(p) == 0x0b41);
    s.wait_for(2, "the blessing", |p| command(p) == 0x0983 && p[2] == 10);
    assert_eq!(s.arrives(2), "prontera");
    s.wait_for(1, "the visitor", |p| holds(p, "Player2"));
    s.click(2, waiter);
    s.choose(2, waiter, 12);
    s.hears(2, "told 7");
    s.check();
}

#[test]
fn monsters_step_on_areas() {
    let text = "prontera,157,190,4\tscript\tFinish\t100,2,2,{\n\tend;\nOnGo:\n\tmonster \"prontera\",157,184,\"Racer\",1002,1;\n\
        \tunitwalk $@mobid[0], 157, 190;\n\tlogmes \"go\";\n\tend;\nOnTouchNPC:\n\t$touched$ += \"x\";\n\tannounce \"a winner\", bc_all;\n\tend;\n}\n";
    let mut s = Server::with(Ruleset::Renewal, text);
    s.enter(Server::person(1, "prontera", Pos::new(156, 191)));
    s.event("Finish", "OnGo");
    s.hears(1, "a winner");
    std::thread::sleep(std::time::Duration::from_millis(600));
    let touched = s.world.handle().game().server_vars().get(rusthena_script::VarRef::named("$touched$", 0, 0));
    assert_eq!(touched.as_text(), "x".into(), "once for the whole area");
    s.check();
}
