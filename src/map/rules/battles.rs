//! A whole battle of Tierra Gorge with the scripts of rAthena: teams whose
//! players are on many maps, through the queue and through waiting rooms.

use rusthena_data::Ruleset;
use rusthena_protocol::Pos;

use super::guard::Land;
use super::realm::{Packet, Realm};

const NAMES: [&str; 3] = ["bat_a01", "bat_room", "prontera"];
const BATTLE: usize = 0;
const ROOM: usize = 1;
const TOWN: usize = 2;
const TIERRA: &str = "Tierra Gorge";

const APPLY: u16 = 0x08d7;
const RESULT: u16 = 0x08d8;
const NOTIFY: u16 = 0x08d9;
const CANCEL: u16 = 0x08da;
const LOBBY: u16 = 0x08df;
const REPLY: u16 = 0x08e0;
const START: u16 = 0x090e;
const CHAT: u16 = 0x02dc;

/// `EFST_ENTRY_QUEUE_*` are what these leave behind.
const OWN: &str = "bat_room,100,100,4\tscript\tAsker\t100,{\n end;\nOnAsk:\n getmapunits(BL_PC, \"prontera\", $@found);\n $@walls = checkwall(\"bat_a01_c1\") + checkwall(\"none\") * 10;\n $@number = getareaunits(BL_PC, \"prontera\", 0, 0, 400, 400);\n $@order$ = \"a\";\n donpcevent \"Helper::OnHelp\";\n $@order$ = $@order$ + \"c\";\n end;\n}\nprontera,10,10,4\tscript\tHelper\t-1,{\n end;\nOnHelp:\n $@order$ = $@order$ + \"b\";\n end;\n}\n";

fn land(ruleset: Ruleset) -> Land {
    Land::of(ruleset, &NAMES, OWN)
}

fn apply(r: &mut Realm, id: u32, kind: u16) {
    r.send(id, Packet::new(APPLY).w(kind).text(TIERRA, 24));
}

fn accept(r: &mut Realm, id: u32) {
    r.send(id, Packet::new(REPLY).b(1).text(TIERRA, 24).text(TIERRA, 24));
}

fn count(r: &mut Realm, id: u32, what: &str) -> i64 {
    r.run(id, &format!("$@told = {what};"));
    r.number("$@told")
}

fn side_of(r: &Realm, id: u32) -> i64 {
    let all = &r.scenes[0].map.exits.as_ref().unwrap().battlegrounds;
    [1, 2].into_iter().find(|t| all.members(*t).is_some_and(|m| m.contains(&id))).unwrap_or(0)
}

/// The numbers of status effects a player has.
fn has_effect(r: &mut Realm, id: u32, effect: &str) -> bool {
    r.run(id, &format!("$@has = getstatus({effect});"));
    r.number("$@has") != 0
}

fn queue(ruleset: Ruleset) {
    super::tests::on_map_thread(move || {
        let mut land = land(ruleset);
        let mut r = land.open(Default::default());
        // Twelve players on two maps, and one whom nobody needs.
        for id in 1..=13 {
            r.join(if id % 2 == 0 { ROOM } else { TOWN }, id, &[]);
        }
        apply(&mut r, 1, 1);
        assert_eq!(r.heard(1, RESULT)[0][2], 1, "{}", r.story(1));
        r.send(1, Packet::new(CANCEL).text(TIERRA, 24));
        assert!(has_effect(&mut r, 1, "SC_ENTRY_QUEUE_APPLY_DELAY"));
        apply(&mut r, 1, 1);
        assert_eq!(r.heard(1, RESULT)[0][2], 0);
        r.run(1, "sc_end SC_ENTRY_QUEUE_APPLY_DELAY;");
        for id in 1..=12 {
            assert!(r.heard(id, LOBBY).is_empty());
            apply(&mut r, id, 1);
        }
        let last = r.screen(12);
        let of = |wanted: u16| last.iter().filter(|p| p[..2] == wanted.to_le_bytes()).collect::<Vec<_>>();
        assert_eq!((of(NOTIFY)[0][26], of(LOBBY).len()), (12, 1));
        for id in 1..=11 {
            assert_eq!(r.heard(id, LOBBY).len(), 1, "{id}");
        }
        apply(&mut r, 13, 1);
        assert_eq!(r.heard(13, RESULT)[0][2], 8);
        // One who does not travel in time misses nothing.
        (1..=11).for_each(|id| accept(&mut r, id));
        r.go(3, ROOM, Pos::new(100, 100));
        assert_eq!(side_of(&r, 1), 0);
        accept(&mut r, 12);
        r.wait(2500);
        for id in 1..=12 {
            assert_eq!(r.scene_of(id), BATTLE, "{id} {}", r.story(id));
            assert_eq!(r.heard(id, START).len(), 1);
        }
        r.sound();
        let sides: Vec<i64> = (1..=12).map(|id| side_of(&r, id)).collect();
        assert_eq!([1, 2].map(|side| sides.iter().filter(|s| **s == side).count()), [6, 6]);
        assert_eq!(count(&mut r, 13, "bg_get_data($@TierraBG1_id1, 0)"), 6);
        assert_eq!(count(&mut r, 13, "bg_getareausers($@TierraBG1_id1, \"bat_a01\", 340, 330, 360, 360)"), 6);
        assert_eq!(count(&mut r, 13, "bg_get_data($@TierraBG1_id2, 1) + $@arenamemberscount"), 12);

        // Friends and foes.
        let friend = (2..=12).find(|id| sides[*id as usize - 1] == sides[0]).unwrap();
        let foe = (2..=12).find(|id| sides[*id as usize - 1] != sides[0]).unwrap();
        r.screen(friend);
        r.screen(foe);
        r.send(1, Packet::new(0x02db).text("Player1 : charge", 17).sized());
        assert_eq!((r.heard(friend, CHAT).len(), r.heard(foe, CHAT).len()), (1, 0));

        // The dead come back at the camp of their team.
        r.run(1, "unitkill getcharid(3);");
        r.wait(2500);
        assert_eq!(r.scene_of(1), BATTLE);
        let camp = if sides[0] == 1 { Pos::new(50, 374) } else { Pos::new(42, 16) };
        assert_eq!((r.saved(1).pos, r.saved(1).character.hp > 1), (camp, true));

        // Somebody who joins late.
        apply(&mut r, 13, 1);
        assert_eq!(r.heard(13, LOBBY).len(), 1, "{}", r.story(13));
        accept(&mut r, 13);
        r.wait(500);
        assert_eq!((r.scene_of(13), side_of(&r, 13) > 0), (BATTLE, true), "{}", r.story(13));

        // Who leaves is back where it began, and is a deserter.
        r.run(friend, "bg_desert;");
        r.wait(300);
        assert_ne!(r.scene_of(friend), BATTLE);
        assert_eq!(side_of(&r, friend), 0);
        assert!(has_effect(&mut r, friend, "SC_ENTRY_QUEUE_NOTIFY_ADMISSION_TIME_OUT"));
        // A warp away is the same, but goes where it should.
        r.run(foe, "warp \"prontera\", 100, 100;");
        r.wait(300);
        assert_eq!((r.scene_of(foe), r.saved(foe).pos), (TOWN, Pos::new(100, 100)));
        assert!(has_effect(&mut r, foe, "SC_ENTRY_QUEUE_NOTIFY_ADMISSION_TIME_OUT"));
        // Quitting too.
        r.quit(1);
        assert_eq!(r.database.players[&1001].character.map, "prontera");
        assert_eq!(side_of(&r, 1), 0);

        // The end: everyone leaves, and the map is free again.
        r.run(
            friend,
            "bg_destroy $@TierraBG1_id1; bg_destroy $@TierraBG1_id2; donpcevent \"#bat_a01_timer::OnEnable\";",
        );
        r.wait(2000);
        assert_eq!(count(&mut r, foe, "bg_get_data($@TierraBG1_id1, 0) + $@TierraBG1"), 0);
        r.run(foe, "sc_end SC_ENTRY_QUEUE_NOTIFY_ADMISSION_TIME_OUT;");
        r.screen(foe);
        apply(&mut r, foe, 1);
        assert_eq!(r.heard(foe, RESULT)[0][2], 1, "{}", r.story(foe));
        r.sound();
    });
}

#[test]
fn the_queue_leads_to_a_battle() {
    queue(Ruleset::PreRenewal);
}

#[test]
fn the_queue_leads_to_a_battle_in_renewal() {
    queue(Ruleset::Renewal);
}

#[test]
fn a_party_applies_together_from_everywhere() {
    super::tests::on_map_thread(|| {
        let mut land = land(Ruleset::PreRenewal);
        let mut r = land.open(Default::default());
        for id in 1..=3 {
            r.join(if id == 2 { ROOM } else { TOWN }, id, &[]);
        }
        r.send(1, Packet::new(0x00f9).text("Six", 24));
        let party = r.saved(1).character.party;
        for id in [2, 3] {
            r.send(1, Packet::new(0x02c4).text(&format!("Player{id}"), 24));
            r.send(id, Packet::new(0x02c7).l(party).b(1));
        }
        assert_eq!((r.saved(2).character.party, r.saved(3).character.party != 0), (r.saved(1).character.party, true));
        apply(&mut r, 2, 2);
        assert_eq!(r.heard(2, RESULT)[0][2], 9, "{}", r.story(2));
        apply(&mut r, 1, 2);
        for id in 1..=3 {
            assert_eq!(r.heard(id, RESULT)[0][2], 1, "{id} {}", r.story(id));
        }
        // All on the same side.
        let all = &r.scenes[0].map.exits.as_ref().unwrap().battlegrounds;
        assert_eq!(all.state(1).unwrap().1, 3);
        assert_eq!(all.side(1), all.side(2));
        assert_eq!(all.side(1), all.side(3));
        r.quit(2);
        let all = &r.scenes[0].map.exits.as_ref().unwrap().battlegrounds;
        assert_eq!(all.state(1).unwrap().1, 2);
        r.sound();
    });
}

#[test]
fn waiting_rooms_lead_to_a_battle_as_well() {
    super::tests::on_map_thread(|| {
        let mut land = land(Ruleset::PreRenewal);
        land.game.change_setting("feature.bgqueue", "0");
        let mut r = land.open(Default::default());
        r.join(TOWN, 30, &[]);
        let rooms = ["Lieutenant Kalos", "Lieutenant Eyor"];
        let chats = rooms.map(|name| {
            let map = &mut r.scenes[ROOM].map;
            let npc = map.game.npcs.named(name).unwrap().id;
            map.with_rules(|map| {
                let npc = map.rule("map_id2nd", &mut [rusthena_cpp::Value::Int(npc.into())]).obj().unwrap();
                map.int(npc, "chat_id") as u32
            })
        });
        for id in 1..=20 {
            let mut saved = Realm::new_player(id, &[]);
            saved.pos = Pos::new(57, if id % 2 == 0 { 226 } else { 205 });
            r.enter(ROOM, saved);
            r.send(id, Packet::new(0x00d9).l(chats[(id % 2) as usize]).text("", 8));
        }
        r.wait(2000);
        for id in 1..=20 {
            assert_eq!(r.scene_of(id), BATTLE, "{id} {}", r.story(id));
            assert!(side_of(&r, id) > 0);
        }
        assert_eq!(count(&mut r, 30, "bg_get_data($@TierraBG1_id1, 0) * 100 + bg_get_data($@TierraBG1_id2, 0)"), 1010);

        // Scripts ask other maps, and wait for each other.
        r.run(30, "donpcevent \"Asker::OnAsk\";");
        r.wait(200);
        assert_eq!((r.number("$@found"), r.number("$@walls"), r.number("$@number")), (30, 1, 1));
        assert_eq!(r.text("$@order$"), "abc");
        r.sound();
    });
}
