//! Reads files again while players are in the world.

use std::path::PathBuf;

use rusthena_data::{Extra, Ruleset};
use rusthena_protocol::Pos;
use rusthena_protocol::client::MapRequest;

use super::instances::{Server, command};
use super::realm::Packet;

const NEW_MAP: u16 = 0x0091;
const VANISH: u16 = 0x0080;

/// A folder whose files the server reads on top of its own.
pub(super) struct Folder(pub(super) PathBuf);

impl Folder {
    pub(super) fn new(name: &str) -> Self {
        let folder = std::env::temp_dir().join(format!("rusthena-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        Self(folder)
    }

    pub(super) fn write(&self, file: &str, text: &str) {
        let path = self.0.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn server(&self, scripts: &str) -> Server {
        let extra = Extra { folder: self.0.clone(), ..Extra::default() };
        Server::beside(Ruleset::PreRenewal, scripts, vec![extra])
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Server {
    /// Sends a command, and waits for this in the chat.
    #[track_caller]
    fn does(&mut self, id: u32, line: &str, answer: &str) {
        self.forget();
        self.ask(id, MapRequest::Chat(format!("Player{id} : {line}").into_bytes()));
        let start = std::time::Instant::now();
        while !self.lines(id).iter().any(|l| l.contains(answer)) {
            assert!(start.elapsed().as_secs() < 60, "{line}: {:?}", self.lines(id));
            std::thread::sleep(std::time::Duration::from_millis(20));
            self.look();
        }
    }

    pub(super) fn has_npc(&self, name: &str) -> bool {
        self.world.handle().game().npc_named(name).is_some()
    }

    fn drops_seen(&self, id: u32, kind: u16) -> usize {
        self.clients[&id].seen.iter().filter(|p| command(p) == kind).count()
    }
}

const OLD: &str = r#"prontera,150,150,4	script	Old	100,{
	mes "wait";
	next;
	end;
OnTimer1000:
	$@ticks++;
	end;
OnInit:
	initnpctimer;
	end;
}
"#;

fn fresh(text: &str) -> String {
    format!(
        "prontera,151,150,4\tscript\tFresh\t100,{{\n\tdispbottom \"{text} \" + $@started + callfunc(\"F_Own\");\n\tend;\n\
         OnInit:\n\t$@started += 1;\n\tend;\n}}\nfunction\tscript\tF_Own\t{{\n\treturn \" own {text}\";\n}}\n\
         prontera,150,148,0\tmonster\tPoring\t1002,3,0,0\nprontera\tmapflag\tnoteleport\n"
    )
}

#[test]
fn scripts() {
    let folder = Folder::new("scripts");
    folder.write("npc/fresh.txt", &fresh("one"));
    let mut s = folder.server(OLD);
    s.enter(Server::person(1, "prontera", Pos::new(150, 146)));
    s.enter(Server::person(2, "gef_fild10", Pos::new(241, 199)));
    let old = s.npc("Old");
    s.click(1, old);
    s.wait_for(1, "a button", |p| command(p) == 0x00b5);
    assert!(!s.has_npc("Fresh"));

    s.does(1, "@reloadscript", "Scripts have been reloaded");
    assert!(s.has_npc("Fresh") && !s.has_npc("Old"));
    let fields = |s: &Server| s.world.handle().game().map_info("prontera", |m| m.monsters(None)).unwrap();
    s.until("the monsters", |s| fields(s) >= 3);
    // Nobody has to load the map again, the talk is over, and the NPC is gone.
    assert_eq!(s.drops_seen(1, NEW_MAP), 0);
    assert_eq!(s.drops_seen(2, NEW_MAP), 0);
    assert!(s.drops_seen(1, 0x00b6) == 1 && s.drops_seen(1, VANISH) > 0);
    let first = s.npc("Fresh");
    s.click(1, first);
    s.hears(1, "one 1 own one");
    assert!(s.world.handle().game().flags.of("prontera").contains_key("noteleport"));

    // One with a mistake changes nothing and says where it is.
    folder.write("npc/fresh.txt", &fresh("two").replace("end;\nOnInit", "if (;\nOnInit"));
    s.does(1, "@reloadscript", "Nothing changed");
    assert!(s.lines(1).iter().any(|l| l.contains("fresh.txt")), "{:?}", s.lines(1));
    s.click(1, first);
    s.hears(1, "one 1 own one");

    folder.write("npc/fresh.txt", &fresh("two").replace("mapflag\tnoteleport", "mapflag\tnowarp"));
    s.does(1, "@reload script", "Scripts have been reloaded");
    let second = s.npc("Fresh");
    assert_ne!(first, second);
    s.click(1, first);
    s.click(1, second);
    s.until("the new text", |s| s.lines(1).iter().any(|l| l == "two 2 own two"));
    assert!(!s.lines(1).iter().any(|l| l.starts_with("one")));
    s.until("the monsters again", |s| fields(s) >= 3);
    let flags = s.world.handle().game().flags.of("prontera");
    assert!(flags.contains_key("nowarp") && !flags.contains_key("noteleport"), "{flags:?}");
    s.check();
}

#[test]
fn tables() {
    let folder = Folder::new("tables");
    folder.write(
        "db/item_db.yml",
        "Header:\n  Type: ITEM_DB\n  Version: 3\nBody:\n  - Id: 501\n    AegisName: Red_Potion\n    Name: Rather Red\n    Type: Healing\n    Buy: 77\n",
    );
    folder.write("conf/battle/own.conf", "max_walk_path: 11\n");
    let mut s = folder.server(OLD);
    s.enter(Server::person(1, "prontera", Pos::new(150, 146)));
    s.does(1, "@iteminfo 501", "Buy:50z");
    s.does(1, "@item 501 5", "Item created");
    s.does(1, "@monster 1031 2", "All monster");
    let old = s.npc("Old");
    let monsters = |s: &Server| s.world.handle().game().map_info("prontera", |m| m.monsters(None)).unwrap();
    assert_eq!(monsters(&s), 2);

    s.does(1, "@reloaditemdb", "Item database has been reloaded");
    // The player comes back to the same place with everything.
    s.arrives(1);
    assert_eq!(s.world.handle().game().online(1).unwrap().map, "prontera");
    s.does(1, "@iteminfo 501", "Buy:77z");
    s.does(1, "@itemlist", "Red_Potion");
    assert_eq!((s.npc("Old"), monsters(&s)), (old, 2));
    s.click(1, old);
    s.wait_for(1, "a button", |p| command(p) == 0x00b5);
    s.ask(1, MapRequest::NpcNext { id: old });

    // Settings and texts need no pause.
    folder.write("conf/battle/own.conf", "max_walk_path: 9\n");
    s.does(1, "@reloadbattleconf", "Battle configuration has been reloaded");
    s.does(1, "@reloadmsgconf", "Message configuration has been reloaded");
    s.does(1, "@reloadmotd", "Reloaded the Message of the Day");
    assert_eq!(s.drops_seen(1, NEW_MAP), 0);
    let changed = s.world.handle().game().changed_settings();
    assert_eq!(changed.get("max_walk_path").map(|new| &*new.value), Some("9"), "{changed:?}");
    s.check();
}

/// The part that all maps share changes over too, or the answer says why not.
#[test]
fn the_hub() {
    let folder = Folder::new("the-hub");
    let mut s = folder.server(OLD);
    s.enter(Server::person(1, "prontera", Pos::new(150, 146)));
    s.enter(Server::person(2, "gef_fild10", Pos::new(241, 199)));
    s.party(1, 2);
    s.does(1, "@reloaditemdb", "Item database has been reloaded");
    s.arrives(1);
    s.arrives(2);
    let upstream = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../rules/char/int_party.cpp");
    let other = std::fs::read_to_string(upstream).unwrap().replace("min_lv", "least_lv");
    folder.write("rules/char/int_party.cpp", &other);
    s.does(1, "@reloaditemdb", "auctions keep their old rules until the server starts again");
    assert!(s.lines(1).iter().any(|l| l.contains("Item database has been reloaded")), "{:?}", s.lines(1));
    s.arrives(1);
    s.arrives(2);
    // The party is still one.
    s.send(1, Packet::new(0x0108).text("Player1 : still here", 21).sized());
    s.hears(2, "still here");
    s.check();
}

#[test]
fn single_files() {
    let folder = Folder::new("files");
    folder.write("npc/fresh.txt", &fresh("one"));
    let mut s = folder.server(OLD);
    s.enter(Server::person(1, "prontera", Pos::new(150, 146)));
    s.does(1, "@loadnpc npc/fresh.txt", "Script loaded");
    let first = s.npc("Fresh");
    s.wait_for(1, "the NPC", |p| p.windows(5).any(|w| w == b"Fresh"));
    // Its OnInit may come a moment later.
    s.until("the start", |s| {
        s.click(1, first);
        s.lines(1).iter().any(|l| l == "one 1 own one")
    });
    let monsters = |s: &Server| s.world.handle().game().map_info("prontera", |m| m.monsters(None)).unwrap();
    s.until("the monsters", |s| monsters(s) == 3);

    folder.write("npc/fresh.txt", "prontera,1,1,1\tscript\tFresh\t100,{ if (; }\n");
    s.does(1, "@reloadnpcfile npc/fresh.txt", "Nothing changed");
    assert_eq!(s.npc("Fresh"), first);
    folder.write("npc/fresh.txt", &fresh("two"));
    s.does(1, "@reloadnpcfile npc/fresh.txt", "Script loaded");
    let second = s.npc("Fresh");
    s.until("the second start", |s| {
        s.click(1, second);
        s.lines(1).iter().any(|l| l == "two 2 own two")
    });
    s.until("the new monsters", |s| monsters(s) == 3);

    s.does(1, "@unloadnpcfile npc/fresh.txt", "File unloaded");
    assert!(!s.has_npc("Fresh"));
    s.until("no monsters", |s| monsters(s) == 0);
    s.does(1, "@unloadnpcfile npc/fresh.txt", "File not found");
    s.does(1, "@loadnpc npc/nothing.txt", "Nothing changed");

    s.does(1, "@unloadnpc Old", "NPC Disabled");
    s.does(1, "@unloadnpc Old", "doesn't exist");
    s.does(1, "@addwarp gef_fild10 241 199 Gate", "New warp NPC 'Gate' created");
    s.check();
}

const RATER: &str = r#"prontera,150,150,4	script	Rater	100,{
	setbattleflag "base_exp_rate", 300, 1;
	setbattleflag "item_rate_common", 50, 1;
	setbattleflag "quest_exp_rate", 250;
	dispbottom "rates " + getbattleflag("base_exp_rate") + " " + getbattleflag("item_rate_common") + " " + getbattleflag("quest_exp_rate");
	end;
}
gef_fild10,241,197,4	script	Reader	100,{
	dispbottom "read " + getbattleflag("base_exp_rate") + " " + getbattleflag("item_rate_common") + " " + getbattleflag("quest_exp_rate") + " " + getbattleflag("max_aspd");
	end;
}
"#;

/// `setbattleflag` and `@reloadbattleconf` change single rates for all maps.
#[test]
fn rates() {
    let folder = Folder::new("rates");
    let conf = |lines: &str| folder.write("conf/battle/zz_own.conf", lines);

    let mut s = folder.server(RATER);
    s.enter(Server::person(1, "prontera", Pos::new(150, 146)));
    s.enter(Server::person(2, "gef_fild10", Pos::new(241, 199)));
    let [rater, reader] = ["Rater", "Reader"].map(|name| s.npc(name));
    let base = |s: &mut Server, id: u32| -> i64 {
        s.does(id, "@mobinfo 1002", "Base EXP:");
        let lines = s.lines(id);
        let line = lines.iter().find(|l| l.contains("Base EXP:")).unwrap();
        let after = line.split("Base EXP:").nth(1).unwrap();
        after.chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap()
    };
    // What a file says about speed becomes a delay between attacks.
    s.click(2, reader);
    s.hears(2, "read 100 100 100 200");
    let before = base(&mut s, 1);
    assert_eq!(base(&mut s, 2), before);

    s.forget();
    s.click(1, rater);
    s.hears(1, "rates 300 50 250");
    s.until("the new rates here", |s| {
        // Other maps hear of them a moment later.
        s.click(2, reader);
        s.lines(2).iter().any(|l| l == "read 300 50 250 200")
    });
    // Both changes come with one reload of the monsters.
    s.arrives(1);
    s.arrives(2);
    for id in [1, 2] {
        assert_eq!(base(&mut s, id), before * 3);
        s.does(id, "@mobinfo 1002", "  35.00%");
    }
    std::thread::sleep(std::time::Duration::from_millis(500));
    s.look();
    assert_eq!(s.drops_seen(1, NEW_MAP), 0);

    // Other tables keep what was set, and what the files say wins again.
    s.does(1, "@reloaditemdb", "Item database has been reloaded");
    s.arrives(1);
    s.arrives(2);
    assert_eq!(base(&mut s, 2), before * 3);
    conf("quest_exp_rate: 120\nmax_aspd: 195\n");
    s.does(1, "@reloadbattleconf", "Battle configuration has been reloaded");
    s.arrives(1);
    s.arrives(2);
    s.until("the rates of the file", |s| {
        // Other maps hear of them a moment later.
        s.click(2, reader);
        s.lines(2).iter().any(|l| l == "read 100 100 120 100")
    });
    assert_eq!([base(&mut s, 1), base(&mut s, 2)], [before; 2]);

    // Without a rate of the tables nobody has to load a map again.
    conf("quest_exp_rate: 130\nmax_aspd: 185\n");
    s.does(1, "@reloadbattleconf", "Battle configuration has been reloaded");
    s.click(2, reader);
    s.hears(2, "read 100 100 130 300");
    s.does(1, "@setbattleflag quest_exp_rate 90", "Set battle_config as requested");
    s.click(2, reader);
    s.hears(2, "read 100 100 90 300");
    assert_eq!(s.drops_seen(1, NEW_MAP), 0);
    s.check();
}

const CRIER: &str = r#"prontera,150,150,4	script	Crier	100,{
	mapannounce "prontera", "crier to all", 0;
	addrid(0);
	$@heard++;
	end;
}
"#;

/// Commands for everyone reach those who are between two maps, as in rAthena.
fn between_maps(ruleset: Ruleset) {
    let mut s = Server::with(ruleset, CRIER);
    s.enter(Server::person(1, "prontera", Pos::new(150, 146)));
    s.enter(Server::person(2, "gef_fild10", Pos::new(241, 199)));
    let leaves = |s: &mut Server, map: &str| {
        s.forget();
        s.ask(2, MapRequest::Chat(format!("Player2 : @warp {map} 155 180").into_bytes()));
        s.wait_for(2, "the way", |p| command(p) == NEW_MAP);
    };
    let life = |s: &Server| s.world.handle().game().online(2).map(|o| o.map);

    leaves(&mut s, "prontera");
    s.ask(1, MapRequest::Chat(b"Player1 : @localbroadcast hear all".to_vec()));
    s.hears(2, "hear all");
    let crier = s.npc("Crier");
    s.click(1, crier);
    s.hears(2, "crier to all");
    s.does(1, "@who", "Player2");
    // Judged on the way: dead on arrival, with the choice where to go.
    s.does(1, "@doommap", "Judgement has passed");
    s.hears(2, "The holy messenger has given judgement");
    s.look();
    s.clients.get_mut(&2).unwrap().seen.clear();
    s.ask(2, MapRequest::Loaded);
    s.wait_for(2, "the end", |p| command(p) == VANISH && p[2..7] == [2, 0, 0, 0, 1]);
    s.does(1, "@raise", "Mercy has been granted");
    s.hears(2, "Mercy has been shown");

    // Called while they load a map, players hear of it when they are done.
    leaves(&mut s, "gef_fild10");
    s.does(1, "@recallall", "All characters recalled");
    std::thread::sleep(std::time::Duration::from_millis(200));
    s.look();
    assert_eq!(s.drops_seen(2, NEW_MAP), 0);
    s.ask(2, MapRequest::Loaded);
    assert_eq!(s.arrives(2), "prontera");
    assert_eq!(life(&s).as_deref(), Some("prontera"));
    s.does(2, "@where Player2", "prontera 150 146");

    // One on the way, and one who has only just come in.
    leaves(&mut s, "gef_fild10");
    s.connect(Server::person(3, "prontera", Pos::new(150, 140)));
    s.wait_for(3, "the first map", |p| command(p) == NEW_MAP);
    s.does(1, "@kickall", "All players have been kicked");
    for id in [2, 3] {
        s.wait_for(id, "the end", |p| command(p) == 0x0081);
        let link = s.clients.remove(&id).unwrap().link;
        s.world.handle().disconnect(id, &link);
    }
    s.until("nobody else", |s| s.saved.contains_key(&2) && s.saved.contains_key(&3));
    assert_eq!((&*s.saved[&2].character.map, s.saved[&2].character.hp > 0), ("gef_fild10", true));
    // They come back as they were.
    for id in [2, 3] {
        let saved = s.saved.remove(&id).unwrap();
        s.enter(saved);
    }
    s.does(3, "@where Player2", "gef_fild10");
    s.check();
}

#[test]
fn between_maps_renewal() {
    between_maps(Ruleset::Renewal);
}

#[test]
fn between_maps_pre_renewal() {
    between_maps(Ruleset::PreRenewal);
}
