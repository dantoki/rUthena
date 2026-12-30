//! Scripts about monsters, NPCs and other units on maps where they do not run.

use rusthena_cpp::Value;
use rusthena_data::Ruleset;
use rusthena_protocol::{Bytes, Pos};

use super::instances::{Server, command, holds, long};
use super::realm::Realm;
use super::tests::on_map_thread;
use crate::map::Order;
use crate::npc::{Setup, Spawn};

const FAR: &str = r#"prontera,150,150,4	script	Teller	100,{
	.@map$ = select("a:b") == 1 ? "gef_fild10" : "prt_fild08";
	monster .@map$, 241, 199, "Pupil", 1002, 1, "Teller::OnGone";
	.@id = $@mobid[0];
	// Before anybody there had time to look.
	dispbottom "type " + getunittype(.@id) + " " + (getunittype(.@id) == BL_MOB) + unitexists(.@id);
	dispbottom "name " + getunitname(.@id) + " " + rid2name(.@id);
	setunitname .@id, "Scholar";
	setunittitle .@id, "of far";
	setunitdata .@id, UMOB_LEVEL, 42;
	setunitdata .@id, UMOB_MAXHP, 5000;
	setunitdata .@id, UMOB_HP, 4321;
	dispbottom "now " + getunitname(.@id) + " " + getunittitle(.@id) + " " + rid2name(.@id);
	getunitdata .@id, .@data;
	dispbottom "data " + .@data[UMOB_LEVEL] + " " + .@data[UMOB_HP] + " " + .@data[UMOB_MAXHP];
	getunitdata .@id, @mine;
	dispbottom "mine " + @mine[UMOB_LEVEL] + " " + (@mine[UMOB_MAPID] == mapname2id(.@map$));
	dispbottom "warp " + unitwarp(.@id, "this", 245, 203);
	getunitdata .@id, .@data;
	dispbottom "at " + .@data[UMOB_X] + " " + .@data[UMOB_Y];
	dispbottom "walk " + unitwalk(.@id, 246, 203) + unitwalk(.@id, 246, 203);
	unitstopwalk .@id, USW_FORCE_STOP;
	// Of units on two maps, neither reaches the other.
	dispbottom "attack " + unitattack(.@id, getcharid(3)) + unitwalkto(.@id, getcharid(3));
	unitstopattack .@id;
	unitskilluseid .@id, "NPC_EMOTION", 1;
	unitskillusepos .@id, "AL_PNEUMA", 1, 245, 203;
	unittalk .@id, "far words";
	emotion ET_SMILE, .@id;
	unitblockmove .@id, 1;
	sc_start SC_BLESSING, 60000, 5, 10000, SCSTART_NOAVOID, .@id;
	dispbottom "rate " + (getscrate(SC_STUN, 10000, .@id) > 0);
	unitkill .@id;
	dispbottom "dead " + unitexists(.@id) + " " + getunitname(.@id) + " " + getunittype(.@id);
	dispbottom "never " + unitexists(4000000000) + " " + getunitname(1999999999) + " " + getunittype(1999999999) + " [" + rid2name(1999999999) + "]";
	unitkill 1999999999;
	.@other = getcharid(3, "Player2");
	dispbottom "other " + getunitname(.@other) + " " + (getunittype(.@other) == BL_PC) + unitexists(.@other);
	.@npc = getnpcid(0, "Pal");
	dispbottom "npc " + getunitname(.@npc) + " " + (getunittype(.@npc) == BL_NPC) + unitexists(.@npc);
	setunittitle .@npc, "afar";
	getunitdata .@npc, .@npc;
	dispbottom "npc title " + getunittitle(getnpcid(0, "Pal")) + " at " + .@npc[UNPC_X] + " " + .@npc[UNPC_Y];
	end;
OnGone:
	$@gone++;
	end;
}
gef_fild10,240,200,4	script	Pal	100,{
	end;
}
"#;

fn far_units(ruleset: Ruleset) {
    let mut s = Server::with(ruleset, FAR);
    s.enter(Server::person(1, "prontera", Pos::new(150, 146)));
    s.enter(Server::person(2, "gef_fild10", Pos::new(241, 199)));
    let teller = s.npc("Teller");
    // One of the maps is on another worker, or both are.
    for (choice, watcher) in [(1, true), (2, false)] {
        s.forget();
        s.click(1, teller);
        s.choose(1, teller, choice);
        for said in [
            "type 2 11",
            "name Pupil Pupil",
            "now Scholar of far Scholar",
            "data 42 4321 5000",
            "mine 42 1",
            "warp 0",
            "at 245 203",
            "walk 10",
            "attack 00",
            "rate 1",
            "dead 0 Unknown -1",
            "never 0 Unknown -1 [(null)]",
            "other Player2 11",
            "npc Pal 11",
            "npc title afar at 240 200",
        ] {
            s.hears(1, said);
        }
        if watcher {
            s.hears(2, "Scholar");
            s.hears(2, "far words");
            s.wait_for(2, "a smile", |p| command(p) == 0x00c0);
            s.wait_for(2, "its end", |p| command(p) == 0x0080 && long(p, 2) != 2);
        }
    }
    let looks = |(p, _): &(String, u32)| p.contains("Invalid view data");
    assert!(!s.world.handle().game().problems().iter().any(looks), "the rules do not know how an NPC looks");
    s.check();
}

const MOVERS: &str = r#"prontera,150,150,4	script	Mover	100,{
	.@what = select("send:fetch:copy:far copy:other copy:ends:kill:line");
	.@id = $@sent;
	switch (.@what) {
	case 1:
		monster "prontera", 152, 150, "Wanderer", 1002, 1, "Mover::OnGone";
		.@id = $@mobid[0];
		$@sent = .@id;
		setunitname .@id, "Nomad";
		setunittitle .@id, "on foot";
		setunitdata .@id, UMOB_MAXHP, 7000;
		setunitdata .@id, UMOB_HP, 6543;
		setunitdata .@id, UMOB_STR, 77;
		sc_start SC_BLESSING, 60000, 5, 10000, SCSTART_NOAVOID, .@id;
		dispbottom "went " + unitwarp(.@id, "gef_fild10", 241, 200) + " " + unitexists(.@id);
		getunitdata .@id, .@data;
		dispbottom "there " + (.@data[UMOB_MAPID] == mapname2id("gef_fild10")) + " " + .@data[UMOB_X] + " " + .@data[UMOB_HP] + " " + .@data[UMOB_MAXHP] + " " + .@data[UMOB_STR];
		dispbottom "still " + getunitname(.@id) + " " + getunittitle(.@id) + " " + mobcount("prontera", "Mover::OnGone") + mobcount("gef_fild10", "Mover::OnGone");
		break;
	case 2:
		dispbottom "back " + unitwarp(.@id, "prontera", 153, 150) + unitwarp(.@id, "nowhere", 1, 1);
		getunitdata .@id, .@data;
		dispbottom "here " + (.@data[UMOB_MAPID] == mapname2id("prontera")) + " " + .@data[UMOB_X] + " " + .@data[UMOB_HP] + " " + mobcount("prontera", "Mover::OnGone") + mobcount("gef_fild10", "Mover::OnGone");
		unitkill .@id;
		sleep2 100;
		dispbottom "gone " + unitexists(.@id) + " " + $@gone;
		break;
	case 3:
	case 4:
	case 5:
		.@map$ = .@what == 4 ? "gef_fild10" : "prontera";
		.@who = .@what == 5 ? 2 : 1;
		.@id = clone(.@map$, .@what == 4 ? 241 : 152, .@what == 4 ? 201 : 148, "Mover::OnGone", getcharid(0, "Player" + .@who), 0, 0, 0, 600);
		$@sent = .@id;
		getunitdata .@id, .@data;
		dispbottom "clone " + .@what + " " + (.@id > 0) + " " + getunitname(.@id) + " " + .@data[UMOB_LEVEL] + " " + (.@data[UMOB_MAPID] == mapname2id(.@map$)) + " " + .@data[UMOB_CLASS];
		break;
	case 6:
		dispbottom "none " + clone("gef_fild10", 241, 201, "Mover::OnGone", 999) + clone("prontera", 152, 148, "Mover::OnGone", 999);
		break;
	case 7:
		unitkill .@id;
		dispbottom "killed " + unitexists(.@id);
		break;
	}
	end;
OnGone:
	$@gone++;
	end;
}
"#;

fn movers(ruleset: Ruleset) {
    let mut s = Server::with(ruleset, MOVERS);
    s.enter(Server::person(1, "prontera", Pos::new(150, 146)));
    s.enter(Server::person(2, "gef_fild10", Pos::new(241, 199)));
    let mover = s.npc("Mover");
    let ask = |s: &mut Server, choice: u8, said: &[&str]| {
        s.click(1, mover);
        s.choose(1, mover, choice);
        said.iter().for_each(|said| s.hears(1, said));
    };
    let appears = |p: &Bytes, name: &str| command(p) == 0x09fe && holds(p, name);
    // The blessing adds five to the strength.
    ask(&mut s, 1, &["went 0 1", "there 1 241 6543 7000 82", "still Nomad on foot 01"]);
    s.wait_for(2, "the nomad", |p| appears(p, "Nomad"));
    ask(&mut s, 2, &["back 00", "here 1 153 6543 10", "gone 0 1"]);
    s.forget();
    ask(&mut s, 3, &["clone 3 1 Player1 50 1 1"]);
    s.wait_for(1, "the clone", |p| appears(p, "Player1"));
    ask(&mut s, 7, &["killed 0"]);
    ask(&mut s, 4, &["clone 4 1 Player1 50 1 1"]);
    s.wait_for(2, "the clone", |p| appears(p, "Player1"));
    ask(&mut s, 7, &["killed 0"]);
    // The player it copies did not come along.
    let shared = s.world.handle();
    let game = shared.game();
    assert_eq!((game.players_on("gef_fild10"), game.players_on("prontera")), (Some(1), Some(1)));
    ask(&mut s, 5, &["clone 5 1 Player2 50 1 1"]);
    s.wait_for(1, "the clone", |p| appears(p, "Player2"));
    ask(&mut s, 7, &["killed 0"]);
    ask(&mut s, 6, &["none 00"]);
    s.check();
}

/// A monster with a spawn line comes back where that is, and a master takes
/// its slaves along.
fn homes(ruleset: Ruleset) {
    const PORING: u32 = 1002;
    let mut r = Realm::new(ruleset);
    r.join(0, 1, &[]);
    r.join(1, 2, &[]);
    let mob = r.scenes[0].map.game.data.mobs.get(PORING).unwrap().clone();
    let spawn = Spawn {
        name: mob.name.clone(),
        level: mob.level,
        mob,
        pos: Pos::new(20, 20),
        span: (0, 0),
        count: 1,
        delay_ms: 1000,
        random_ms: 0,
        event: None,
        file: None,
    };
    let now = r.scenes[0].now;
    r.scenes[0].map.order(Order::Add(Box::new(Setup { spawns: vec![spawn], ..Setup::default() }), false), now);
    r.wait(500);
    let master = *r.scenes[0].map.monsters.keys().next().unwrap();
    let slave = r.scenes[0].monster(PORING, Pos::new(21, 20));
    let stranger = r.scenes[0].monster(PORING, Pos::new(22, 20));
    let unit = r.scenes[0].map.unit(slave).unwrap();
    r.scenes[0].map.set(unit, "master_id", Value::Int(master.into()));
    let there = Value::Int(r.scenes[1].map.number().unwrap().into());
    let program = r.scenes[0].map.program().unwrap();
    let how = Value::Int(program.constant("CLR_TELEPORT").unwrap());
    let args = [there, Value::Int(30), Value::Int(30), how];
    assert_eq!(r.scenes[0].map.unit_rule("unit_warp", master, &args).int().unwrap(), 0);
    let whereabouts = |r: &Realm, id: u32| r.scenes[0].map.game.whereabouts.of(id);
    // Known to be there before it arrives.
    assert_eq!(whereabouts(&r, master).map(i64::from), there.int().ok());
    assert!(!r.scenes[0].map.has_unit(master));
    r.settle();
    let on = |r: &Realm, at: usize, id: u32| r.scenes[at].map.monsters.contains_key(&id);
    assert_eq!([master, slave, stranger].map(|id| on(&r, 0, id)), [false, false, true]);
    assert_eq!([master, slave, stranger].map(|id| on(&r, 1, id)), [true, true, false]);
    let unit = r.scenes[1].map.unit(slave).unwrap();
    assert_eq!(r.scenes[1].map.int(unit, "master_id"), i64::from(master));
    r.wait(1500);
    assert_eq!(r.scenes[0].map.monsters.len(), 1);

    r.scenes[1].map.unit_rule("status_kill", master, &[]);
    r.settle();
    assert!(!on(&r, 1, master) && whereabouts(&r, master).is_none());
    r.wait(1500);
    let home = &r.scenes[0].map.monsters;
    assert_eq!(home.len(), 2);
    assert!(home.values().any(|m| m.spawn.is_some() && m.home.is_none()));
    // Other tests share the list, and in some of them monsters use skills that
    // read fields only players have.
    r.scenes[0].check();
    assert!(r.hub.problems.is_empty(), "{:#?}", r.hub.problems);
}

macro_rules! in_both {
    ($($name:ident: $renewal:ident $pre:ident,)*) => { $(
        #[test] fn $renewal() { on_map_thread(|| $name(Ruleset::Renewal)); }
        #[test] fn $pre() { on_map_thread(|| $name(Ruleset::PreRenewal)); }
    )* };
}
in_both! {
    far_units: far_units_renewal far_units_pre_renewal,
    homes: homes_renewal homes_pre_renewal,
    movers: movers_renewal movers_pre_renewal,
}
