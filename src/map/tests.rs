//! Tests that drive one map directly, with a clock of their own.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use rusthena_data::{GameData, Item, ItemType, Mob, Ruleset, Source, mobs::Drop};
use rusthena_plugins::{Manifest, PluginSet};
use rusthena_protocol::client::MapRequest;
use rusthena_protocol::server::Character;
use rusthena_protocol::{Bytes, Pos};
use rusthena_script::{Symbol, Value, VarRef};

use crate::cells::Cells;
use crate::clif::{ClientLink, Outbox, Packets};
use crate::game::{Game, MapInfo, Rates};
use crate::map::{Effect, Map};
use crate::npc::Npcs;
use crate::path::PathFinder;
use crate::pc::{Player, Saved, Stack};

const WALK_OK: u16 = 0x0087;
const STOPPED: u16 = 0x0088;
const SAY: u16 = 0x00b4;
const NEXT: u16 = 0x00b5;
const CLOSE: u16 = 0x00b6;
const MENU: u16 = 0x00b7;

const APPLE: u32 = 512;
const POTION: u32 = 501;
const KNIFE: u32 = 1201;
const JELLOPY: u32 = 909;
const PORING: u32 = 1002;

fn game_data<'a>(npcs: &str, commands: impl Iterator<Item = &'a str>) -> GameData {
    let upstream = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut data = GameData::empty(Ruleset::PreRenewal);
    let mut names = Source::new(Ruleset::PreRenewal, &upstream).names().unwrap();
    names.commands.extend(commands.map(str::to_owned));
    data.names = names.into();
    let items = Arc::get_mut(&mut data.items).unwrap();
    let item = |id, name: &str, kind| Item {
        id,
        aegis: name.into(),
        name: name.into(),
        kind,
        buy: 100,
        sell: 50,
        weight: 10,
        level_max: 999,
        ..Item::default()
    };
    items.add(item(APPLE, "Apple", ItemType::Usable));
    items.add(item(JELLOPY, "Jellopy", ItemType::Etc));
    let mut potion = item(POTION, "Red_Potion", ItemType::Healing);
    potion.script = rusthena_data::items::LazyScript::new(Some("itemheal 45,0;"));
    items.add(potion);
    items.add(Item {
        attack: 500,
        locations: 2,
        weapon_level: 1,
        range: 1,
        view: 1,
        subtype: 1,
        ..item(KNIFE, "Knife", ItemType::Weapon)
    });
    Arc::get_mut(&mut data.mobs).unwrap().add(Mob {
        id: PORING,
        aegis: "PORING".into(),
        name: "Poring".into(),
        level: 1,
        hp: 50,
        base_exp: 5,
        job_exp: 4,
        attack: (1, 2),
        stats: [1; 6],
        attack_range: 1,
        chase_range: 12,
        speed: 400,
        attack_delay: 1000,
        attack_motion: 500,
        damage_motion: 300,
        element_level: 1,
        mode: 0x81,
        drops: vec![Drop { item: "Jellopy".into(), rate: 10_000 }],
        ..Mob::default()
    });
    let (entries, errors) = rusthena_script::file::parse("test.txt", npcs, &data.names);
    assert!(errors.is_empty(), "{errors:?}");
    let npcs = Arc::get_mut(&mut data.npcs).unwrap();
    for entry in entries {
        match entry {
            rusthena_script::file::Entry::Function { name, program } => {
                npcs.functions.insert(Symbol::new(&name), program);
            }
            other => npcs.entries.push(other),
        }
    }
    data
}

struct Scene {
    map: Map,
    paths: PathFinder,
    now: u64,
}

impl Scene {
    /// A 100x100 map with a wall at x = 30 from the south edge up to y = 55.
    fn new() -> Self {
        Self::with("")
    }

    fn with(npcs: &str) -> Self {
        Self::with_plugins(npcs, PluginSet::empty().unwrap())
    }

    fn with_plugins(npcs: &str, set: PluginSet) -> Self {
        let mut terrain = vec![0; 10_000];
        (0..=55).for_each(|y| terrain[y * 100 + 30] = 1);
        let cells = Cells::new(100, 100, terrain).unwrap();
        let data = game_data(npcs, set.script_commands());
        let (all, mut setups) = Npcs::build(&data, crate::npc::FIRST_ID, |map| map == "a" || map == "b");
        let maps = ["a", "b"].map(|name| (name.to_owned(), MapInfo::new(0)));
        let game = Arc::new(Game::new(data, Rates::default(), all, HashMap::from(maps), Default::default()));
        let setup = setups.remove("a").unwrap_or_default();
        crate::plugins::check(&set, &game).unwrap();
        let plugins = Arc::new(crate::plugins::Instances::new(Arc::new(set), &game));
        let mut map = Map::new("a".into(), Arc::new(cells), game, setup);
        map.plugins = plugins;
        Self { map, paths: PathFinder::default(), now: 1000 }
    }

    fn join(&mut self, id: u32, pos: Pos) -> Packets {
        let character = Character {
            id: id + 1000,
            account_id: id,
            name: format!("Player{id}").into_bytes(),
            hp: 40,
            sp: 10,
            zeny: 1000,
            base_level: 1,
            job_level: 1,
            stats: [5; 6],
            ..Character::default()
        };
        self.join_as(Saved { character, pos, home_map: "b".into(), home: Pos::new(7, 8), ..Saved::default() })
    }

    fn join_as(&mut self, saved: Saved) -> Packets {
        let id = saved.character.account_id;
        let (outbox, rx) = Outbox::new();
        self.map.enter(Player::new(saved, ClientLink::new(u64::from(id), outbox)), self.now);
        self.request(id, MapRequest::Loaded);
        rx
    }

    fn request(&mut self, id: u32, request: MapRequest) {
        self.map.request(id, request, self.now, &mut self.paths);
    }

    fn walk(&mut self, id: u32, x: u16, y: u16) {
        self.request(id, MapRequest::Walk(Pos::new(x, y)));
    }

    fn wait(&mut self, ms: u64) {
        for _ in 0..ms / 10 {
            self.now += 10;
            self.map.tick(self.now, &mut self.paths);
        }
    }

    fn player(&mut self, id: u32) -> &mut Player {
        self.map.players.get_mut(&id).unwrap()
    }

    fn pos(&self, id: u32) -> Pos {
        self.map.player(id).unwrap().pos()
    }

    fn npc(&self, name: &str) -> u32 {
        self.map.game.npcs.named(name).unwrap().id
    }

    fn talk(&mut self, id: u32, name: &str) -> u32 {
        let npc = self.npc(name);
        self.request(id, MapRequest::Npc { id: npc });
        npc
    }

    fn var(&mut self, id: u32, name: &str) -> i64 {
        self.player(id).saved.vars.get(VarRef::named(name, 0, 0)).as_int()
    }

    fn give(&mut self, id: u32, item: u32, amount: u16) {
        let game = self.map.game.clone();
        self.player(id).give(&game.data, Stack::new(item, amount)).unwrap();
    }

    fn effects(&mut self) -> Vec<Effect> {
        std::mem::take(&mut self.map.effects)
    }
}

fn all(rx: &mut Packets) -> Vec<Bytes> {
    std::iter::from_fn(|| rx.pop()).collect()
}

fn id_of(p: &Bytes) -> u16 {
    u16::from_le_bytes([p[0], p[1]])
}

fn received(rx: &mut Packets, id: u16) -> Vec<Bytes> {
    all(rx).into_iter().filter(|p| id_of(p) == id).collect()
}

/// The dialogue so far, one entry per packet.
fn dialogue(rx: &mut Packets) -> Vec<String> {
    let text = |p: &Bytes| String::from_utf8_lossy(&p[8..p.len() - 1]).into_owned();
    let line = |p: Bytes| match id_of(&p) {
        SAY => Some(text(&p)),
        MENU => Some(format!("[{}]", text(&p))),
        NEXT => Some("next".into()),
        CLOSE => Some("close".into()),
        _ => None,
    };
    all(rx).into_iter().filter_map(line).collect()
}

mod walking {
    use super::*;

    #[test]
    fn players_make_room_instead_of_sharing_a_cell() {
        let mut scene = Scene::new();
        let spot = Pos::new(60, 60);
        let mut rx: Vec<_> = (1..=9).map(|id| scene.join(id, Pos::new(60 + id as u16, 70))).collect();
        for id in 1..=9 {
            scene.walk(id, spot.x, spot.y);
            scene.wait(4000);
        }
        let taken: std::collections::HashSet<_> = (1..=9).map(|id| scene.pos(id)).collect();
        assert_eq!(taken.len(), 9, "two players ended on one cell");
        assert!(taken.iter().all(|p| p.x.abs_diff(spot.x) <= 1 && p.y.abs_diff(spot.y) <= 1));
        assert_eq!(received(&mut rx[0], WALK_OK).len(), 1);
        assert_eq!(received(&mut rx[1], WALK_OK).len(), 2);

        // With every neighbour taken, the tenth stays on the shared cell.
        scene.join(10, Pos::new(65, 65));
        scene.walk(10, spot.x, spot.y);
        scene.wait(4000);
        assert_eq!(scene.pos(10), spot);
    }

    #[test]
    fn a_step_west_onto_someone_is_ignored() {
        let mut scene = Scene::new();
        let _other = scene.join(1, Pos::new(60, 60));
        let mut rx = scene.join(2, Pos::new(61, 60));
        scene.walk(2, 60, 60);
        scene.wait(500);
        assert_eq!(scene.pos(2), Pos::new(61, 60));
        assert!(received(&mut rx, WALK_OK).is_empty());
    }

    #[test]
    fn a_step_past_the_corner_of_the_map_is_safe() {
        let mut scene = Scene::new();
        for id in 1..=5 {
            scene.join(id, Pos::new(4, 4));
            scene.walk(id, 0, 0);
            scene.wait(3000);
            assert!(scene.pos(id).x <= 1 && scene.pos(id).y <= 1);
        }
    }

    #[test]
    fn turning_back_to_the_farthest_cell_works() {
        let mut scene = Scene::new();
        scene.join(1, Pos::new(60, 60));
        scene.walk(1, 70, 60);
        scene.walk(1, 60 - 17, 60);
        scene.wait(6000);
        assert_eq!(scene.pos(1), Pos::new(43, 60));
    }

    #[test]
    fn a_destination_that_became_unreachable_stops_the_walk() {
        let mut scene = Scene::new();
        let mut rx = scene.join(1, Pos::new(29, 50));
        let mut watcher = scene.join(2, Pos::new(25, 50));
        scene.walk(1, 29, 45);
        // Fourteen cells around the wall now, fifteen after the next step.
        scene.walk(1, 31, 50);
        scene.wait(3000);
        assert_eq!(scene.pos(1), Pos::new(29, 49));
        let stop = [&STOPPED.to_le_bytes()[..], &[1, 0, 0, 0, 29, 0, 49, 0]].concat();
        assert_eq!(received(&mut rx, STOPPED), std::slice::from_ref(&stop));
        assert_eq!(received(&mut watcher, STOPPED), [stop]);
    }

    #[test]
    fn portals_lead_away() {
        let mut scene = Scene::with("a,50,50,0\twarp\tgate\t1,1,b,20,21\n");
        scene.join(1, Pos::new(46, 50));
        scene.walk(1, 50, 50);
        scene.wait(2000);
        let effects = scene.effects();
        assert!(matches!(&effects[..], [Effect::Warp { account_id: 1, map, pos }]
            if map == "b" && *pos == Pos::new(20, 21)));
        assert_eq!(scene.pos(1), Pos::new(49, 50));
    }
}

mod scripts {
    use super::*;

    const GUIDE: &str = "a,50,50,4\tscript\tGuide#1\t100,{
	mes \"[Guide]\";
	mes \"Hello \" + strcharinfo(0);
	next;
	switch (select(\"Yes\", \"\", \"No:Maybe\")) {
	case 1:
		mes \"one\";
		close;
	case 3:
		mes \"three\";
		close2;
		answered = 3;
		getitem 512, 2;
		end;
	case 4:
		input .@n, 1, 10;
		mes \"\" + .@n;
		close;
	}
}
";

    #[test]
    fn a_dialogue_runs_to_its_end() {
        let mut scene = Scene::with(GUIDE);
        let mut rx = scene.join(1, Pos::new(52, 50));
        let npc = scene.talk(1, "Guide#1");
        assert_eq!(dialogue(&mut rx), ["[Guide]", "Hello Player1", "next"]);

        // Answers that do not fit are ignored, and nobody walks while talking.
        scene.request(1, MapRequest::NpcMenu { id: npc, choice: 1 });
        scene.request(1, MapRequest::NpcClose { id: npc });
        scene.request(1, MapRequest::NpcNext { id: npc + 1 });
        scene.walk(1, 55, 50);
        assert_eq!(all(&mut rx).len(), 0);

        scene.request(1, MapRequest::NpcNext { id: npc });
        assert_eq!(dialogue(&mut rx), ["[Yes:No:Maybe]"]);
        scene.request(1, MapRequest::NpcMenu { id: npc, choice: 9 });
        scene.request(1, MapRequest::NpcMenu { id: npc, choice: 0 });
        assert_eq!(dialogue(&mut rx), [""; 0]);
        // The second choice the player sees is the third in the script.
        scene.request(1, MapRequest::NpcMenu { id: npc, choice: 2 });
        assert_eq!(dialogue(&mut rx), ["three", "close"]);
        assert_eq!(scene.var(1, "answered"), 0);
        scene.request(1, MapRequest::NpcClose { id: npc });
        assert_eq!(scene.var(1, "answered"), 3);
        assert_eq!(scene.player(1).count(APPLE), 2);
        scene.walk(1, 55, 50);
        assert_eq!(received(&mut rx, WALK_OK).len(), 1);
    }

    #[test]
    fn typed_numbers_stay_in_range_and_cancel_ends_the_talk() {
        let mut scene = Scene::with(GUIDE);
        let mut rx = scene.join(1, Pos::new(52, 50));
        let npc = scene.talk(1, "Guide#1");
        scene.request(1, MapRequest::NpcNext { id: npc });
        scene.request(1, MapRequest::NpcMenu { id: npc, choice: 3 });
        all(&mut rx);
        scene.request(1, MapRequest::NpcNumber { id: npc, value: -5 });
        assert_eq!(dialogue(&mut rx), ["1", "close"]);
        scene.request(1, MapRequest::NpcClose { id: npc });

        scene.talk(1, "Guide#1");
        scene.request(1, MapRequest::NpcNext { id: npc });
        scene.request(1, MapRequest::NpcMenu { id: npc, choice: 255 });
        assert!(scene.player(1).script.is_none());
    }

    #[test]
    fn far_or_hidden_npcs_do_not_answer() {
        let mut scene = Scene::with(GUIDE);
        let mut rx = scene.join(1, Pos::new(80, 50));
        scene.talk(1, "Guide#1");
        assert_eq!(dialogue(&mut rx), [""; 0]);
        let mut scene =
            Scene::with("a,50,50,4\tscript\tGone\t100,{\n\tmes \"x\";\n\tclose;\nOnInit:\n\tdisablenpc \"Gone\";\n}\n");
        let npc = scene.map.game.npcs.named("Gone").unwrap().clone();
        let mut rx = scene.join(1, Pos::new(52, 50));
        let label = npc.label("OnInit").unwrap();
        scene.map.order(crate::map::Order::Event { npc: npc.id, label }, 0);
        scene.wait(20);
        scene.talk(1, "Gone");
        assert_eq!(dialogue(&mut rx), [""; 0]);
    }

    #[test]
    fn a_broken_script_ends_and_the_player_goes_on() {
        let text = "a,50,50,4\tscript\tBad\t100,{\n\tmes \"a\";\n\tdelitem 512, 1;\n\tzeny_got = 1;\n\tclose;\n}\n\
                    a,51,50,4\tscript\tLoop\t100,{\n\twhile (1) { .@i++; }\n}\n";
        let mut scene = Scene::with(text);
        let mut rx = scene.join(1, Pos::new(52, 50));
        let npc = scene.talk(1, "Bad");
        assert_eq!(dialogue(&mut rx), ["a", "close"]);
        assert_eq!(scene.var(1, "zeny_got"), 0);
        scene.request(1, MapRequest::NpcClose { id: npc });
        scene.talk(1, "Loop");
        assert!(scene.player(1).script.is_none());
        scene.walk(1, 55, 50);
        assert_eq!(received(&mut rx, WALK_OK).len(), 1);
    }

    #[test]
    fn touch_areas_timers_and_sleep() {
        let text = "a,50,50,4\tscript\tTrap\t-1,2,2,{\n\tend;\nOnTouch:\n\ttouched++;\n\tsleep2 500;\n\tslept++;\n\tend;\n}\n\
                    -\tscript\tClock\t-1,{\n\tend;\nOnInit:\n\tinitnpctimer;\n\tend;\nOnTimer1000:\n\t$@ticks++;\n\tinitnpctimer;\n\tend;\n}\n";
        let mut scene = Scene::with(text);
        scene.join(1, Pos::new(45, 50));
        scene.walk(1, 55, 50);
        scene.wait(2000);
        assert_eq!(scene.pos(1), Pos::new(48, 50), "touching stops the walk");
        assert_eq!((scene.var(1, "touched"), scene.var(1, "slept")), (1, 1));
        scene.walk(1, 49, 50);
        scene.wait(1000);
        assert_eq!(scene.var(1, "touched"), 1, "still inside");
        scene.walk(1, 45, 50);
        scene.wait(1500);
        scene.walk(1, 48, 50);
        scene.wait(1500);
        assert_eq!(scene.var(1, "touched"), 2);

        // The clock stands on no map; run it on one of its own.
        let game = scene.map.game.clone();
        let clock = game.npcs.named("Clock").unwrap().clone();
        let setup = crate::npc::Setup { npcs: vec![clock.clone()], ..Default::default() };
        let mut map = Map::new("-".into(), Arc::new(Cells::new(0, 0, vec![]).unwrap()), game.clone(), setup);
        assert!(!map.is_active());
        map.order(crate::map::Order::Event { npc: clock.id, label: clock.label("OnInit").unwrap() }, 0);
        (0..=350).for_each(|n| map.tick(n * 10, &mut scene.paths));
        assert!(map.is_active());
        assert_eq!(game.temp_vars().get(VarRef::named("$@ticks", 0, 0)), Value::Int(3));
    }

    /// As in rAthena, `sleep2` lets the player go on with everything else.
    #[test]
    fn a_sleeping_script_does_not_hold_the_player() {
        let text = "a,50,50,4\tscript\tSleeper\t100,{\n\tsleep2 3000;\n\tslept++;\n\tmes \"awake\";\n\tclose;\n}\n\
                    a,56,50,4\tscript\tTrap\t-1,1,1,{\n\tend;\nOnTouch:\n\ttouched++;\n\tend;\n}\n\
                    a,54,52,4\tscript\tTalker\t100,{\n\tmes \"one\";\n\tnext;\n\tmes \"two\";\n\tclose;\n}\n";
        let mut scene = Scene::with(text);
        let mut rx = scene.join(1, Pos::new(51, 50));
        let sleeper = scene.talk(1, "Sleeper");
        scene.walk(1, 55, 50);
        scene.wait(1500);
        assert_eq!(scene.pos(1), Pos::new(55, 50), "walks while the script sleeps");
        assert_eq!((scene.var(1, "touched"), scene.var(1, "slept")), (1, 0));
        // It wakes up in the middle of another conversation, which goes on after it.
        let talker = scene.talk(1, "Talker");
        assert_eq!(dialogue(&mut rx), ["one", "next"]);
        scene.wait(2000);
        assert_eq!(scene.var(1, "slept"), 1);
        assert_eq!(dialogue(&mut rx), ["awake", "close"]);
        scene.request(1, MapRequest::NpcClose { id: sleeper });
        scene.wait(100);
        scene.request(1, MapRequest::NpcNext { id: talker });
        assert_eq!(dialogue(&mut rx), ["two", "close"]);
        scene.request(1, MapRequest::NpcClose { id: talker });
        assert!(scene.player(1).script.is_none() && scene.player(1).asleep.is_empty());
    }

    /// Somebody moved into a touch area in the middle of a conversation gets
    /// the event after it, if still there.
    #[test]
    fn touching_waits_for_the_conversation() {
        let text = "a,50,50,4\tscript\tTalker\t100,{\n\tmes \"one\";\n\tclose;\n}\n\
                    a,56,50,4\tscript\tTrap\t-1,1,1,{\n\tend;\nOnTouch:\n\ttouched++;\n\tend;\n}\n";
        for (stays, touched) in [(true, 1), (false, 0)] {
            let mut scene = Scene::with(text);
            scene.join(1, Pos::new(51, 50));
            let talker = scene.talk(1, "Talker");
            scene.player(1).saved.pos = Pos::new(56, 50);
            scene.map.touch(1);
            scene.wait(100);
            assert_eq!(scene.var(1, "touched"), 0, "not in the middle of it");
            if !stays {
                scene.player(1).saved.pos = Pos::new(51, 50);
            }
            scene.request(1, MapRequest::NpcClose { id: talker });
            scene.wait(100);
            assert_eq!(scene.var(1, "touched"), touched);
        }
    }

    #[test]
    fn a_copy_for_one_player_leaves_when_nobody_uses_it() {
        let text = "a,50,50,4\tscript\tMaker\t100,{\n\t@copy$ = duplicate_dynamic(\"Model\");\n\tend;\n}\n\
                    a,60,60,4\tscript\tModel\t100,{\n\tmes \"x\";\n\tclose;\n}\n";
        let mut scene = Scene::with(text);
        scene.join(1, Pos::new(52, 50));
        scene.talk(1, "Maker");
        let copy = |s: &Scene| s.map.game.npcs.all(|n| n.owner != 0).pop();
        let id = copy(&scene).unwrap().id;
        scene.wait(700);
        scene.talk(1, &copy(&scene).unwrap().name);
        scene.wait(3000);
        assert!(copy(&scene).is_some(), "still talking");
        scene.request(1, MapRequest::NpcClose { id });
        scene.wait(700);
        assert!(copy(&scene).is_some());
        scene.wait(500);
        assert!(copy(&scene).is_none() && !scene.map.npcs.contains_key(&id));
    }

    /// As in the monster race: no brackets, and the value counts.
    #[test]
    fn functions_need_no_brackets_before_the_end_of_a_statement() {
        let text = r#"
a,50,50,4	script	Counter	100,{
function	Three	{
	return 3;
}
	three = Three;
	.@sum = 4 + Three;
	sum = .@sum;
	end;
}
"#;
        let mut scene = Scene::with(text);
        let _rx = scene.join(1, Pos::new(52, 50));
        scene.talk(1, "Counter");
        assert_eq!(["three", "sum"].map(|name| scene.var(1, name)), [3, 7]);
    }

    /// `callfunc` gives the function the array itself, not its first value.
    #[test]
    fn functions_change_the_arrays_of_the_npc_that_calls_them() {
        let text = r#"
function	script	F_Fill	{
	.list = 77;
	setarray getarg(0), 5, 6, 7;
	next;
	callfunc "F_Add", getarg(0), 8;
	.@sum = 0;
	for (.@i = 0; .@i < getarraysize(getarg(0)); .@i++)
		.@sum += getelementofarray(getarg(0), .@i);
	return .@sum;
}
function	script	F_Add	{
	set getelementofarray(getarg(0), getarraysize(getarg(0))), getarg(1);
	copyarray .own, getarg(0), 2;
	return .own;
}
a,50,50,4	script	Lister	100,{
	sum = callfunc("F_Fill", .list);
	size = getarraysize(.list);
	last = .list[3];
	callsub L_Clear, .list, .names$;
	left = getarraysize(.list);
	word = .names$[1] == "two";
	callfunc "F_Fill", getvariableofnpc(.shared, "Other");
	theirs = getarraysize(getvariableofnpc(.shared, "Other"));
	mine = getarraysize(.shared);
	setarray .own, 9;
	given = getarraysize(callfunc("F_Add", .list, 3));
	end;
L_Clear:
	deletearray getarg(0), 3;
	setarray getarg(1), "one", "two";
	return;
}
a,51,50,4	script	Other	100,{
	end;
}
"#;
        let mut scene = Scene::with(text);
        let _rx = scene.join(1, Pos::new(52, 50));
        let npc = scene.talk(1, "Lister");
        scene.request(1, MapRequest::NpcNext { id: npc });
        scene.request(1, MapRequest::NpcNext { id: npc });
        let found = ["sum", "size", "last", "left", "word", "theirs", "mine", "given"].map(|name| scene.var(1, name));
        assert_eq!(found, [26, 4, 8, 1, 1, 4, 0, 2]);
    }

    #[test]
    fn functions_shops_and_character_properties() {
        let text = "function\tscript\tF_Double\t{\n\treturn getarg(0) * 2;\n}\n\
                    a,50,50,4\tscript\tMaster\t100,{\n\tZeny -= 100;\n\tBaseLevel = callfunc(\"F_Double\", 4);\n\tlevel = BaseLevel;\n\tstats_left = StatusPoint;\n\twarp \"SavePoint\", 0, 0;\n\tend;\n}\n\
                    a,51,50,4\tshop\tTool Dealer\t83,512:20,501:-1\n";
        let mut scene = Scene::with(text);
        let mut rx = scene.join(1, Pos::new(52, 50));
        scene.talk(1, "Master");
        assert_eq!(scene.player(1).saved.character.zeny, 900);
        assert_eq!(scene.var(1, "level"), 8);
        assert!(matches!(&scene.effects()[..], [Effect::Warp { map, pos, .. }] if map == "b" && pos.x == 7));

        let shop = scene.talk(1, "Tool Dealer");
        assert_eq!(received(&mut rx, 0x00c4).len(), 1);
        scene.request(1, MapRequest::ShopOpen { id: shop, sell: false });
        scene.request(1, MapRequest::ShopBuy(vec![(APPLE, 3), (POTION, 1)]));
        assert_eq!(scene.player(1).saved.character.zeny, 900 - 60 - 100);
        assert_eq!((scene.player(1).count(APPLE), scene.player(1).count(POTION)), (3, 1));
        // Too expensive, not on sale, or so many that the price overflows.
        scene.request(1, MapRequest::ShopOpen { id: shop, sell: false });
        scene.request(1, MapRequest::ShopBuy(vec![(APPLE, 1000)]));
        scene.request(1, MapRequest::ShopBuy(vec![(KNIFE, 1)]));
        scene.request(1, MapRequest::ShopBuy(vec![(APPLE, 60_000); 4000]));
        assert_eq!(scene.player(1).saved.character.zeny, 740);
        scene.request(1, MapRequest::ShopOpen { id: shop, sell: true });
        scene.request(1, MapRequest::ShopSell(vec![(0, 2)]));
        assert_eq!(scene.player(1).saved.character.zeny, 840);
        // The same slot twice, for more than it holds.
        scene.request(1, MapRequest::ShopOpen { id: shop, sell: true });
        scene.request(1, MapRequest::ShopSell(vec![(0, 1), (0, 1)]));
        assert_eq!(scene.player(1).saved.character.zeny, 840);
        assert_eq!(scene.player(1).count(APPLE), 1);
    }
}

mod fighting {
    use super::*;

    const PORINGS: &str = "a,0,0,0,0\tmonster\tPoring\t1002,30,1000,0\n";

    #[test]
    fn a_monster_is_killed_rewarded_and_comes_back() {
        let mut scene = Scene::with(PORINGS);
        let mut rx = scene.join(1, Pos::new(60, 60));
        assert_eq!(scene.map.monsters.len(), 30);
        scene.give(1, KNIFE, 1);
        scene.request(1, MapRequest::Equip { slot: 0, location: 2 });
        assert_eq!(scene.player(1).stack(0).unwrap().worn, 2);
        scene.player(1).saved.character.stats[4] = 90; // hits almost always
        scene.map.dress(1);

        let target = scene.map.monsters.values().next().map(|m| (m.id, m.pos)).unwrap();
        // Out of reach nothing happens.
        scene.map.monsters.retain(|id, _| *id == target.0);
        let player = scene.player(1);
        let near = Pos::new(target.1.x + 1, target.1.y);
        let old = std::mem::replace(&mut player.saved.pos, near);
        scene.map.player_grid.shift(1, old, near);
        scene.request(1, MapRequest::Attack { target: target.0, repeat: true });
        scene.wait(5000);
        assert!(!scene.map.monsters.contains_key(&target.0), "it survived");
        let packets = all(&mut rx);
        assert!(packets.iter().any(|p| id_of(p) == 0x08c8), "nobody saw the fight");
        assert_eq!(packets.iter().filter(|p| id_of(p) == 0x0acc).count(), 2, "base and job experience");
        let (item, pos) = scene.map.items.values().map(|i| (i.id, i.pos)).next().expect("no drop");
        assert!(pos.x.abs_diff(target.1.x) <= 12);
        let player = scene.player(1);
        let old = std::mem::replace(&mut player.saved.pos, pos);
        scene.map.player_grid.shift(1, old, pos);
        scene.request(1, MapRequest::PickUp { id: item });
        scene.wait(100);
        assert_eq!(scene.player(1).count(JELLOPY), 1);
        assert!(scene.map.items.is_empty());
        scene.wait(10_000);
        assert_eq!(scene.map.monsters.len(), 1, "one killed, one back");
    }

    #[test]
    fn players_die_and_return_home() {
        let mut scene = Scene::with("a,60,61,0\tmonster\tPoring\t1002,1,1000,0\n");
        let mut rx = scene.join(1, Pos::new(60, 60));
        let monster = *scene.map.monsters.keys().next().unwrap();
        scene.request(1, MapRequest::Attack { target: monster, repeat: false });
        scene.player(1).saved.character.hp = 1;
        scene.wait(20_000);
        assert!(scene.player(1).is_dead(), "the monster never fought back");
        // The dead do nothing.
        all(&mut rx);
        scene.walk(1, 65, 60);
        scene.request(1, MapRequest::Attack { target: monster, repeat: true });
        assert_eq!(received(&mut rx, WALK_OK).len(), 0);
        scene.request(1, MapRequest::Respawn);
        assert!(matches!(&scene.effects()[..], [Effect::Warp { map, .. }] if map == "b"));
        assert!(!scene.player(1).is_dead());
    }

    #[test]
    fn stat_points_are_checked() {
        let mut scene = Scene::new();
        scene.join(1, Pos::new(60, 60));
        scene.player(1).saved.character.status_points = 5;
        scene.request(1, MapRequest::RaiseStat { stat: 13, by: 1 });
        assert_eq!(scene.player(1).saved.character.stats[0], 6);
        let left = scene.player(1).saved.character.status_points;
        assert!(left < 5);
        scene.request(1, MapRequest::RaiseStat { stat: 99, by: 1 });
        assert_eq!(scene.player(1).saved.character.status_points, left);
        // More than the points allow: as far as they go.
        scene.request(1, MapRequest::RaiseStat { stat: 13, by: 200 });
        let c = &scene.player(1).saved.character;
        assert_eq!((c.stats[0], c.status_points), (7, 1));
    }
}

mod items {
    use super::*;

    #[test]
    fn using_dropping_and_picking_up() {
        let mut scene = Scene::new();
        let mut rx = scene.join(1, Pos::new(60, 60));
        scene.give(1, POTION, 5);
        scene.player(1).saved.character.hp = 1;
        scene.request(1, MapRequest::UseItem { slot: 0 });
        assert!(scene.player(1).saved.character.hp > 1);
        assert_eq!(scene.player(1).count(POTION), 4);
        // Not again at once, not from an empty slot, not from beyond the end.
        scene.request(1, MapRequest::UseItem { slot: 0 });
        scene.request(1, MapRequest::UseItem { slot: 3 });
        scene.request(1, MapRequest::UseItem { slot: 60_000 });
        assert_eq!(scene.player(1).count(POTION), 4);

        for (slot, amount) in [(0, 5), (0, 0), (9, 1), (60_000, 1)] {
            scene.request(1, MapRequest::Drop { slot, amount });
        }
        assert_eq!(scene.player(1).count(POTION), 4);
        scene.request(1, MapRequest::Drop { slot: 0, amount: 4 });
        assert_eq!(scene.player(1).count(POTION), 0);
        assert_eq!(scene.map.items.len(), 1);

        // Two players grab it at the same time; one gets it.
        let _other = scene.join(2, Pos::new(60, 61));
        let item = *scene.map.items.keys().next().unwrap();
        for id in [1, 2] {
            scene.request(id, MapRequest::PickUp { id: item });
        }
        scene.wait(100);
        assert_eq!(scene.player(1).count(POTION) + scene.player(2).count(POTION), 4);
        assert!(!all(&mut rx).is_empty());
    }

    #[test]
    fn items_on_the_floor_vanish() {
        let mut scene = Scene::new();
        scene.join(1, Pos::new(60, 60));
        scene.give(1, JELLOPY, 1);
        scene.request(1, MapRequest::Drop { slot: 0, amount: 1 });
        scene.wait(59_000);
        assert_eq!(scene.map.items.len(), 1);
        scene.wait(2000);
        assert!(scene.map.items.is_empty());
    }

    #[test]
    fn only_game_masters_have_commands() {
        let mut scene = Scene::new();
        scene.join(1, Pos::new(60, 60));
        let line = |text: &str| MapRequest::Chat(format!("Player1 : {text}").into_bytes());
        scene.request(1, line("@item 512 5"));
        assert_eq!(scene.player(1).count(APPLE), 0);
        scene.player(1).saved.group = crate::pc::ADMIN;
        scene.request(1, line("@item 512 5"));
        scene.request(1, line("@item nonsense"));
        scene.request(1, line("@zeny 500"));
        scene.request(1, line("@level 4"));
        scene.request(1, line("@warp b 10 10"));
        assert_eq!(scene.player(1).count(APPLE), 5);
        let c = &scene.player(1).saved.character;
        assert_eq!((c.zeny, c.base_level), (1500, 5));
        assert!(matches!(&scene.effects()[..], [Effect::Warp { map, .. }] if map == "b"));
    }
}

mod plugins {
    use super::*;

    const RIGHTS: &str = "permissions = [\"chat\", \"combat\", \"drops\", \"store\", \"player.read\", \"player.message\", \
        \"player.change\", \"player.items\", \"player.warp\", \"world.announce\", \"world.items\", \"world.monsters\"]\n";

    /// A plugin in WebAssembly text; `extra` goes into its manifest.
    fn part(name: &str, extra: &str, code: &str) -> (Manifest, Option<Vec<u8>>) {
        let manifest = format!("name = \"{name}\"\nversion = \"1\"\napi = 1\n{RIGHTS}{extra}");
        let imports = r#"
            (import "rusthena" "text" (func $text (param i32 i32) (result i32)))
            (import "rusthena" "set_text" (func $set_text (param i32 i32)))
            (import "rusthena" "arg_int" (func $arg_int (param i32) (result i64)))
            (import "rusthena" "store_get" (func $store_get (param i32 i32 i32 i32 i32) (result i32)))
            (import "rusthena" "store_set" (func $store_set (param i32 i32 i32 i32 i32) (result i32)))
            (import "rusthena" "player_set" (func $player_set (param i32 i32 i64) (result i32)))
            (import "rusthena" "player_get" (func $player_get (param i32 i32) (result i64)))
            (import "rusthena" "give_item" (func $give_item (param i32 i32 i32) (result i32)))
            (import "rusthena" "take_item" (func $take_item (param i32 i32 i32) (result i32)))
            (import "rusthena" "drop_item" (func $drop_item (param i32 i32 i32) (result i32)))
            (import "rusthena" "spawn_monster" (func $spawn (param i32 i32 i32) (result i32)))
            (import "rusthena" "announce" (func $announce (param i32 i32)))
            (import "rusthena" "warp" (func $warp (param i32 i32 i32 i32 i32) (result i32)))
            (memory (export "memory") 1)
            (data (i32.const 0) "key b") "#;
        let code = wat::parse_str(format!("(module {imports} {code})")).unwrap();
        (Manifest::read(&manifest).unwrap(), Some(code))
    }

    fn scene(npcs: &str, parts: Vec<(Manifest, Option<Vec<u8>>)>) -> Scene {
        Scene::with_plugins(npcs, PluginSet::build(parts).unwrap())
    }

    fn command(name: &str, who: &str) -> String {
        format!("[[commands]]\nname = \"{name}\"\nwho = \"{who}\"\n")
    }

    impl Scene {
        fn say(&mut self, id: u32, text: &str) {
            self.now += 1000;
            self.request(id, MapRequest::Chat(format!("Player{id} : {text}").into_bytes()));
        }
    }

    fn heard(rx: &mut Packets) -> Vec<String> {
        let own = received(rx, 0x008e);
        own.iter().map(|p| String::from_utf8_lossy(&p[4..]).trim_end_matches('\0').to_owned()).collect()
    }

    #[test]
    fn commands_reach_the_right_people() {
        let give = r#"(func (export "command") (param $p i32) (param $n i32)
            (drop (call $give_item (local.get $p) (i32.const 512) (i32.add (local.get $n) (i32.const 1)))))"#;
        let extra = command("gift", "everyone") + &command("gift2", "game-master");
        let mut scene = scene("", vec![part("gifts", &extra, give)]);
        let mut rx = scene.join(1, Pos::new(50, 50));
        scene.say(1, "@gift");
        assert_eq!(scene.player(1).count(APPLE), 1);
        assert!(heard(&mut rx).is_empty(), "a command is not chat");
        // Others look like chat to players who may not use them.
        scene.say(1, "@gift2");
        assert_eq!((scene.player(1).count(APPLE), heard(&mut rx).len()), (1, 1));
        scene.player(1).saved.group = crate::pc::ADMIN;
        scene.say(1, "@GIFT2 now");
        assert_eq!(scene.player(1).count(APPLE), 3);
        scene.say(1, "@plugins");
        assert_eq!(heard(&mut rx), ["gifts 1"]);
    }

    #[test]
    fn hooks_change_and_stop_things_in_order() {
        let chat = r#"(func (export "before_chat") (param i32) (result i32)
            (if (i32.eq (call $text (i32.const 100) (i32.const 50)) (i32.const 4))
                (then (return (i32.const 1))))
            (call $set_text (i32.const 0) (i32.const 3)) (i32.const 0))
            (func (export "before_item_use") (param $p i32) (param $i i32) (result i32)
                (i32.eq (local.get $i) (i32.const 501)))"#;
        let add = r#"(func (export "before_damage") (param i32 i32 i32) (result i32) (i32.const 5))"#;
        let double = r#"(func (export "before_damage") (param i32 i32 i32) (result i32)
            (i32.mul (local.get 2) (i32.const 3)))
            (func (export "before_drop") (param i32 i32 i32 i32) (result i32) (i32.const 0))"#;
        let parts = vec![part("a", "", chat), part("b", "", add), part("c", "", double)];
        let mut scene = scene("a,60,61,0\tmonster\tPoring\t1002,1,1000,0\n", parts);
        let mut rx = scene.join(1, Pos::new(50, 50));
        scene.say(1, "hello");
        scene.say(1, "evil");
        assert_eq!(heard(&mut rx), ["Player1 : key"]);

        scene.give(1, POTION, 2);
        scene.request(1, MapRequest::UseItem { slot: 0 });
        assert_eq!(scene.player(1).count(POTION), 2);

        let monster = *scene.map.monsters.keys().next().unwrap();
        scene.map.monsters.get_mut(&monster).unwrap().hp = 15;
        let now = scene.now;
        scene.map.swing(1, monster, now);
        scene.map.land_impacts(now + 10_000);
        assert!(scene.map.monsters.is_empty(), "5 x 3 damage");
        assert!(scene.map.items.is_empty(), "it always drops otherwise");
    }

    #[test]
    fn scripts_use_commands_of_plugins_and_data_is_kept() {
        let code = r#"(func (export "script_command") (param $p i32) (param $n i32) (result i64)
            (if (local.get $n) (then (call $set_text (i32.const 0) (i32.const 3))))
            (drop (call $store_set (local.get $p) (i32.const 0) (i32.const 3) (i32.const 4) (i32.const 1)))
            (drop (call $store_set (i32.const 0) (i32.const 0) (i32.const 3) (i32.const 4) (i32.const 1)))
            (if (i32.ne (call $store_get (local.get $p) (i32.const 0) (i32.const 3) (i32.const 50) (i32.const 9))
                        (i32.const 1)) (then unreachable))
            ;; Bad keys are refused.
            (if (call $store_set (i32.const 0) (i32.const 3) (i32.const 2) (i32.const 4) (i32.const 1)) (then unreachable))
            (i64.mul (call $arg_int (i32.const 0)) (i64.const 2)))"#;
        let npc = "a,50,51,4\tscript\tUser\t100,{\n\t.@n = 21;\n\tanswer = twice(.@n);\n\tword$ = named(\"5\");\n}\n";
        let mut scene = scene(npc, vec![part("p", "script_commands = [\"twice\", \"named\"]", code)]);
        scene.join(1, Pos::new(50, 50));
        scene.talk(1, "User");
        assert_eq!(scene.map.game.problems(), []);
        assert_eq!(scene.var(1, "answer"), 42);
        let own = VarRef::named("plugin.p.key$", 0, 0);
        assert_eq!(scene.player(1).saved.vars.get(own), Value::text("b"));
        assert_eq!(scene.map.game.server_vars().get(VarRef::named("$plugin.p.key$", 0, 0)), Value::text("b"));
        assert!(scene.map.game.changed_vars().is_some());
    }

    /// Whatever a plugin does, the map goes on.
    #[test]
    fn bad_plugins_harm_nobody() {
        let extra = ["forever", "outside", "greedy", "costly", "suicide"].map(|c| command(c, "everyone")).concat();
        let code = r#"(func (export "command") (param $p i32) (param $n i32)
            (if (i32.eq (local.get $n) (i32.const 0)) (then (loop $again (br $again))))
            (if (i32.eq (local.get $n) (i32.const 1)) (then (call $set_text (i32.const -8) (i32.const 100))))
            (if (i32.eq (local.get $n) (i32.const 2)) (then
                (if (i32.ne (memory.grow (i32.const 60000)) (i32.const -1)) (then unreachable))
                (drop (call $give_item (local.get $p) (i32.const 512) (i32.const 1)))))
            (if (i32.eq (local.get $n) (i32.const 3)) (then
                (loop $again (drop (call $spawn (local.get $p) (i32.const 1002) (i32.const 1000000))) (br $again))))
            (if (i32.eq (local.get $n) (i32.const 4)) (then
                (drop (call $player_set (local.get $p) (i32.const 5) (i64.const 0))))))
            (func (export "after_death") (param i32 i32) unreachable)"#;
        let died = r#"(func (export "after_death") (param $who i32) (param i32)
            (drop (call $store_set (local.get $who) (i32.const 0) (i32.const 3) (i32.const 4) (i32.const 1))))"#;
        let mut scene = scene("", vec![part("bad", &extra, code), part("good", "", died)]);
        scene.join(1, Pos::new(50, 50));

        let started = std::time::Instant::now();
        scene.say(1, "@forever");
        assert!(started.elapsed().as_secs() < 5, "an endless loop took {:?}", started.elapsed());
        scene.say(1, "@outside");
        scene.say(1, "@greedy");
        assert_eq!(scene.player(1).count(APPLE), 1, "it works again after failing");
        scene.say(1, "@costly");
        assert!((1..=1000).contains(&scene.map.monsters.len()), "{}", scene.map.monsters.len());
        scene.map.monsters.clear();
        // Its own hook does not run inside its command; that of the other does.
        scene.say(1, "@suicide");
        assert!(scene.player(1).is_dead());
        let mark = VarRef::named("plugin.good.key$", 0, 0);
        assert_eq!(scene.player(1).saved.vars.get(mark), Value::text("b"));

        // Three failures so far; after five it is off.
        scene.say(1, "@forever");
        scene.say(1, "@forever");
        scene.say(1, "@greedy");
        assert_eq!(scene.player(1).count(APPLE), 1);
        assert_eq!((scene.map.name.as_str(), scene.map.players.len()), ("a", 1));
    }

    /// Strange arguments to every function that changes something.
    #[test]
    fn numbers_are_checked() {
        let calls = [
            "(drop (call $give_item (local.get 0) (i32.const 512) (i32.const -1)))",
            "(drop (call $give_item (local.get 0) (i32.const 1201) (i32.const 30000)))",
            "(drop (call $give_item (local.get 0) (i32.const 512) (i32.const 0)))",
            "(drop (call $give_item (local.get 0) (i32.const 99) (i32.const 1)))",
            "(drop (call $give_item (i32.const 77) (i32.const 512) (i32.const 1)))",
            "(drop (call $take_item (local.get 0) (i32.const 512) (i32.const -1)))",
            "(drop (call $drop_item (local.get 0) (i32.const 512) (i32.const 0)))",
            "(drop (call $drop_item (local.get 0) (i32.const 512) (i32.const 70000)))",
            "(drop (call $spawn (i32.const 9) (i32.const 1002) (i32.const 5)))",
            "(drop (call $player_set (local.get 0) (i32.const 12345) (i64.const 5)))",
            "(drop (call $warp (local.get 0) (i32.const 0) (i32.const 3) (i32.const 1) (i32.const 1)))",
            "(drop (call $warp (local.get 0) (i32.const 4) (i32.const 1) (i32.const 70000) (i32.const 1)))",
        ];
        let code = format!("(func (export \"command\") (param i32 i32) {})", calls.concat());
        let mut scene = scene("", vec![part("odd", &command("odd", "everyone"), &code)]);
        scene.join(1, Pos::new(50, 50));
        scene.say(1, "@odd");
        assert!(scene.effects().is_empty() && scene.map.items.is_empty() && scene.map.monsters.is_empty());
        assert_eq!(scene.player(1).saved.inventory.iter().flatten().count(), 0);

        let rich = "(func (export \"command\") (param i32 i32) \
            (drop (call $player_set (local.get 0) (i32.const 20) (i64.const 9223372036854775807))))";
        let mut scene = self::scene("", vec![part("rich", &command("rich", "everyone"), rich)]);
        scene.join(1, Pos::new(50, 50));
        scene.say(1, "@rich");
        assert_eq!(scene.player(1).saved.character.zeny, crate::pc::MAX_ZENY);
    }

    #[test]
    fn names_of_the_server_are_taken() {
        let code = r#"(func (export "command") (param i32 i32))
            (func (export "script_command") (param i32 i32) (result i64) (i64.const 0))"#;
        let game = Scene::new().map.game.clone();
        for (extra, expected) in [
            (command("warp", "everyone"), "@warp is a command"),
            ("script_commands = [\"getitem\"]".to_owned(), "getitem is a script command"),
            ("script_commands = [\"brand_new\"]".to_owned(), "needs a restart"),
        ] {
            let set = PluginSet::build(vec![part("x", &extra, code)]).unwrap();
            let refused = crate::plugins::check(&set, &game).unwrap_err().to_string();
            assert!(refused.contains(expected), "{refused}");
        }
    }

    /// The goal of milestone 3: the sample as it is delivered.
    #[test]
    fn the_sample_changes_every_tenth_drop() {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/lucky-drops");
        let manifest = Manifest::read(&std::fs::read_to_string(folder.join("plugin.toml")).unwrap()).unwrap();
        let code = std::fs::read(folder.join("plugin.wasm")).unwrap();
        let mut scene = scene("", vec![(manifest, Some(code))]);
        let mut rx = scene.join(1, Pos::new(50, 50));
        let mut poring = (**scene.map.game.data.mobs.get(PORING).unwrap()).clone();
        // So rare that only the plugin can make it fall.
        poring.drops[0].rate = 1;
        let poring = Arc::new(poring);
        let mut dropped = Vec::new();
        for _ in 0..20 {
            let area = (Pos::new(50, 50), Pos::new(55, 55));
            let wave = crate::mob::Wave {
                name: String::new(),
                mob: poring.clone(),
                count: 1,
                area,
                event: None,
                first_id: None,
            };
            let id = scene.map.add_wave(&wave, scene.now)[0];
            scene.map.hurt_monster(id, 1, 1000, scene.now);
            dropped.push(scene.map.items.len());
            scene.map.items.clear();
        }
        let expected: Vec<_> = (1..=20).map(|n| usize::from(n % 10 == 0)).collect();
        assert_eq!(dropped, expected);
        scene.say(1, "@luck");
        assert_eq!(heard(&mut rx), ["Player1, level 1: 20 kills, 10 until a lucky one."]);
    }
}

/// Talks to every NPC of rAthena, always taking other choices. Scripts may
/// stop at commands that do not exist yet, but nothing may crash or hang.
mod everyone {
    use super::*;
    use crate::cells::load_caches;
    use crate::npc::Kind;
    use crate::talk::Wait;

    fn talk_to_all(ruleset: Ruleset) {
        let upstream = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let source = Source::new(ruleset, &upstream);
        let cells = load_caches(&source.map_caches()).unwrap();
        let data = GameData::load(&source).unwrap();
        let (npcs, mut setups) = Npcs::build(&data, crate::npc::FIRST_ID, |map| cells.contains_key(map));
        let infos = cells.keys().map(|name| (name.clone(), MapInfo::new(0))).collect();
        let game = Arc::new(Game::new(data, Rates::default(), npcs, infos, Default::default()));
        let (mut talks, mut finished, mut answers) = (0, 0, 0u32);
        let mut paths = PathFinder::default();
        for (name, cells) in cells {
            let setup = setups.remove(&name).unwrap_or_default();
            // Monsters are not needed here and take their time.
            let setup = crate::npc::Setup { spawns: vec![], ..setup };
            let ids: Vec<_> = setup.npcs.iter().filter(|n| matches!(n.kind, Kind::Script(_))).cloned().collect();
            if ids.is_empty() {
                continue;
            }
            let mut map = Map::new(name.clone(), Arc::new(cells), game.clone(), setup);
            let mut now = 1000;
            for npc in &ids {
                if let Some(label) = npc.label("OnInit") {
                    map.order(crate::map::Order::Event { npc: npc.id, label }, now);
                }
            }
            map.tick(now, &mut paths);
            for npc in ids.iter().filter(|n| n.sprite.is_some()) {
                let (outbox, _rx) = Outbox::new();
                let character = Character {
                    id: 1001,
                    account_id: 1,
                    name: b"Curious".to_vec(),
                    hp: 5000,
                    zeny: 1_000_000,
                    base_level: 90,
                    job_level: 40,
                    job: 7,
                    stats: [50; 6],
                    ..Character::default()
                };
                let saved = Saved { character, pos: npc.pos, home_map: name.clone(), ..Saved::default() };
                map.enter(Player::new(saved, ClientLink::new(1, outbox)), now);
                map.request(1, MapRequest::Loaded, now, &mut paths);
                now += 20;
                map.tick(now, &mut paths);
                map.players.get_mut(&1).unwrap().script = None;
                map.click(1, npc.id, now);
                talks += 1;
                for _ in 0..60 {
                    answers = answers.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                    let dice = (answers >> 16) as u8;
                    let Some(running) = map.players.get(&1).and_then(|p| p.script.as_ref()) else {
                        finished += 1;
                        break;
                    };
                    let id = running.npc.id;
                    let request = match &running.wait {
                        Wait::Next => MapRequest::NpcNext { id },
                        Wait::Close | Wait::CloseThenGo => MapRequest::NpcClose { id },
                        Wait::Menu(menu) => {
                            MapRequest::NpcMenu { id, choice: dice % menu.choices.len().min(200) as u8 + 1 }
                        }
                        Wait::Input { var, .. } if var.text => MapRequest::NpcText { id, text: b"word".to_vec() },
                        Wait::Input { .. } => MapRequest::NpcNumber { id, value: dice.into() },
                        _ => MapRequest::ProgressDone,
                    };
                    map.request(1, request, now, &mut paths);
                    now += 5000;
                    map.run_events(now);
                }
                map.farewell(1, now);
                map.leave(1, rusthena_protocol::server::Vanish::LoggedOut);
                map.effects.clear();
            }
        }
        let problems = game.problems();
        let total: u32 = problems.iter().map(|(_, n)| n).sum();
        if std::env::var_os("RUSTHENA_ALL_PROBLEMS").is_some() {
            problems.iter().for_each(|(p, n)| println!("{n}x {p}"));
        }
        let mut kinds: HashMap<String, u32> = HashMap::new();
        for (problem, count) in &problems {
            let message = problem.split_once(": ").map_or(problem.as_str(), |(_, m)| m);
            *kinds.entry(message.to_owned()).or_default() += count;
        }
        let mut kinds: Vec<_> = kinds.into_iter().collect();
        kinds.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        println!("{ruleset:?}: {talks} talks, {finished} came to an end, {total} problems");
        kinds.iter().take(70).for_each(|(k, n)| println!("{n:5} {k}"));
        assert!(talks > 3000 && finished * 10 > talks * 9);
        assert!(!problems.iter().any(|(p, _)| p.contains("a value is missing") || p.contains("endless loop")));
    }

    #[test]
    fn renewal_npcs_talk() {
        talk_to_all(Ruleset::Renewal);
    }

    #[test]
    fn pre_renewal_npcs_talk() {
        talk_to_all(Ruleset::PreRenewal);
    }
}

#[test]
fn times_and_crashes_are_counted() {
    use crate::metrics::{Times, caught};
    assert_eq!(caught(|| 5), Some(5));
    assert_eq!(caught(|| panic!("a test")), None::<()>);
    let times = Times::default();
    for ms in [3, 60, 4] {
        times.note(std::time::Duration::from_millis(ms));
    }
    assert_eq!(times.seen(), (3, 67, 60, 1));
}
