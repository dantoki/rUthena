//! Pets, homunculi, mercenaries, elementals and achievements: all of them live
//! only in the rules, and in the records of the hub while their owner is away.

use rusthena_cpp::Value;
use rusthena_data::Ruleset;
use rusthena_protocol::client::MapRequest;
use rusthena_protocol::{Bytes, Pos};

use super::realm::{Packet, Realm};
use super::tests::on_map_thread;
use crate::pc::{Skill, Stack};

const APPLE: u32 = 619;
const JUICE: u32 = 531;
const INCUBATOR: u32 = 643;
const EGG: u32 = 9001;
const BACKPACK: u32 = 10013;
const PORING: u32 = 1002;
const DROPS: u32 = 1113;
const POPORING: u32 = 1031;
const MARIN: u32 = 1242;
const LITTLE_PORING: u32 = 2398;
const EMBRYO: u32 = 7142;
const SEED: u32 = 7140;
const FOODS: [u32; 4] = [537, 910, 911, 912];
const SAGE_STONE: u32 = 12040;
const ALCHEMIST: u16 = 18;
/// Its script calls an archer for half an hour.
const SCROLL: u32 = 12153;
const HALF_AN_HOUR: u64 = 30 * 60_000;
const SORCERER: u16 = 4074;
const BLOODY_RED: u32 = 990;

/// The command of a packet.
fn command(packet: &Bytes) -> u16 {
    u16::from_le_bytes([packet[0], packet[1]])
}

fn number(packet: &Bytes, at: usize) -> u32 {
    u32::from_le_bytes(packet[at..at + 4].try_into().unwrap())
}

impl Realm {
    /// The slot of an item as clients count.
    fn slot(&mut self, id: u32, item: u32) -> u16 {
        let slots = &self.saved(id).inventory;
        slots.iter().position(|s| s.as_ref().is_some_and(|s| s.item == item)).expect("the item is there") as u16 + 2
    }

    fn use_item(&mut self, id: u32, item: u32) {
        let (slot, scene) = (self.slot(id, item) - 2, self.scene_of(id));
        self.scenes[scene].request(id, MapRequest::UseItem { slot });
        self.settle();
        // Items cannot be used too quickly.
        self.wait(600);
    }

    /// The number and place of what follows a player, if it is there.
    fn follower(&mut self, id: u32, field: &str) -> Option<(u32, Pos)> {
        let scene = self.scene_of(id);
        let map = &mut self.scenes[scene].map;
        let owner = map.unit(id)?;
        let unit = map.part(owner, field)?;
        let unit = map.int(unit, "id") as u32;
        Some((unit, map.engine.things.get(&unit)?.pos?))
    }

    /// Reads a number of what follows a player, like `pet.hungry`.
    fn about(&mut self, id: u32, path: &str) -> i64 {
        let scene = self.scene_of(id);
        let map = &mut self.scenes[scene].map;
        let mut at = map.unit(id).unwrap();
        let mut parts: Vec<&str> = path.split('.').collect();
        let last = parts.pop().unwrap();
        for part in parts {
            at = map.part(at, part).unwrap_or_else(|| panic!("{path}: no {part}"));
        }
        map.int(at, last)
    }

    /// Makes a pet this full and this fond of its owner.
    fn feel(&mut self, pet: u32, hunger: i64, intimacy: i64) {
        let map = &mut self.scenes[0].map;
        map.unit_rule("pet_set_intimate", pet, &[Value::Int(intimacy)]);
        let unit = map.engine.things[&pet].object;
        let record = map.part(unit, "pet").unwrap();
        map.set(record, "hungry", Value::Int(hunger));
    }

    fn walk(&mut self, id: u32, to: Pos) {
        let scene = self.scene_of(id);
        self.scenes[scene].request(id, MapRequest::Walk(to));
        self.wait(6000);
    }
}

impl Packet {
    /// A place as clients pack it.
    fn pos(self, to: Pos) -> Self {
        let [x, y] = [to.x, to.y].map(u32::from);
        self.b((x >> 2) as u8).b((x << 6 | y >> 4) as u8).b((y << 4) as u8)
    }
}

/// Uses a skill on a unit.
fn cast(skill: u16, level: u16, target: u32) -> Packet {
    Packet::new(0x0438).w(level).w(skill).l(target)
}

fn far(a: Pos, b: Pos) -> u16 {
    a.x.abs_diff(b.x).max(a.y.abs_diff(b.y))
}

fn pets(ruleset: Ruleset) {
    let mut r = Realm::new(ruleset);
    r.join(0, 1, &[(APPLE, 100), (INCUBATOR, 3), (JUICE, 10), (BACKPACK, 1)]);
    r.join(0, 2, &[]);
    r.check();
    // Catching works now and then.
    let mut tries = 0;
    while r.amount(1, EGG) == 0 {
        tries += 1;
        assert!(tries < 90, "{}", r.story(1));
        let mut porings = r.scenes[0].map.monsters.keys().copied();
        let poring = porings.next().unwrap_or_else(|| r.scenes[0].monster(PORING, Pos::new(51, 51)));
        // It wanders, and those too far away cannot be caught.
        r.scenes[0].map.relocate(poring, Pos::new(51, 51));
        r.screen(1);
        r.use_item(1, APPLE);
        r.check();
        let got = r.screen(1);
        assert!(got.iter().any(|p| command(p) == 0x019e), "{got:?}");
        r.send(1, Packet::new(0x019f).l(poring));
        r.check();
        let got = r.screen(1);
        assert!(got.iter().any(|p| command(p) == 0x01a0), "{got:?}");
    }
    // Hatching it.
    r.screen(1);
    r.screen(2);
    r.use_item(1, INCUBATOR);
    let got = r.screen(1);
    let list = got.iter().find(|p| command(p) == 0x01a6).expect("a list of eggs");
    let egg = u16::from_le_bytes([list[4], list[5]]);
    assert_eq!(egg, r.slot(1, EGG));
    r.send(1, Packet::new(0x01a7).w(egg));
    r.check();
    let (pet, at) = r.follower(1, "pd").expect("a pet");
    // It hatches two cells behind its owner, not under them.
    assert_eq!(far(at, r.saved(1).pos), 2, "{at:?}");
    // Others see it, too.
    let shown = |packets: &[Bytes]| packets.iter().any(|p| command(p) == 0x09fe && number(p, 5) == pet);
    assert!(shown(&r.screen(2)));

    // Clients ask for names, and it can get one of its own, once.
    r.send(1, Packet::new(0x01a5).text("Bubbles", 24));
    r.screen(2);
    r.scenes[0].request(2, MapRequest::Name { id: pet });
    r.check();
    assert!(r.sees(2, "Bubbles"));

    // It walks behind its owner, and clients are told so.
    r.walk(1, Pos::new(65, 60));
    r.check();
    let (_, at) = r.follower(1, "pd").unwrap();
    let owner = r.saved(1).pos;
    assert_eq!(owner, Pos::new(65, 60));
    assert!(far(at, owner) <= 3, "{at:?}");
    let walks = |p: &Bytes| command(p) == 0x09fd && number(p, 5) == pet;
    assert!(r.screen(2).iter().any(walks) && r.screen(1).iter().any(walks));

    // Its hunger grows, and food helps.
    r.screen(1);
    r.wait(61_000);
    r.check();
    let hungry = r.about(1, "pd.pet.hungry");
    assert_eq!(hungry, 97);
    r.feel(pet, 50, 500);
    r.send(1, Packet::new(0x01a1).b(1));
    r.check();
    assert_eq!(r.amount(1, JUICE), 9);
    assert!(r.about(1, "pd.pet.hungry") > 50 && r.about(1, "pd.pet.intimate") > 500);
    assert!(r.screen(1).iter().any(|p| command(p) == 0x01a3 && p[2] == 1));

    // It dances for everyone.
    r.screen(2);
    r.send(1, Packet::new(0x01a1).b(2));
    assert!(r.screen(2).iter().any(|p| command(p) == 0x01a4 && p[2] == 4 && number(p, 3) == pet));

    // Whoever likes its owner a lot helps.
    let luck = r.about(1, "battle_status.luk");
    r.feel(pet, 90, 950);
    r.check();
    assert!(r.about(1, "battle_status.luk") > luck);

    // It wears a backpack.
    let slot = r.slot(1, BACKPACK) - 2;
    r.scenes[0].request(1, MapRequest::Equip { slot, location: 0 });
    r.check();
    assert_eq!((r.amount(1, BACKPACK), r.about(1, "pd.pet.equip")), (0, i64::from(BACKPACK)));

    // It comes along to another map and is there after a new login.
    r.travel(1);
    r.check();
    let (_, at) = r.follower(1, "pd").expect("it comes along");
    assert!(far(at, r.saved(1).pos) <= 3);
    assert_eq!(r.about(1, "pd.pet.intimate"), 950);
    r.quit(1);
    r.check();
    let mut r = r.restart(ruleset);
    r.back(1, 1);
    r.check();
    assert!(r.follower(1, "pd").is_some());
    assert_eq!([r.about(1, "pd.pet.intimate"), r.about(1, "pd.pet.equip")], [950, BACKPACK.into()]);
    assert!(r.about(1, "battle_status.luk") > luck);

    r.send(1, Packet::new(0x01a1).b(4));
    r.check();
    assert_eq!((r.amount(1, BACKPACK), r.about(1, "pd.pet.equip")), (1, 0));
    // Back into the egg and out again.
    let (pet, _) = r.follower(1, "pd").unwrap();
    r.screen(1);
    r.send(1, Packet::new(0x01a1).b(3));
    r.check();
    assert!(r.follower(1, "pd").is_none());
    assert!(r.screen(1).iter().any(|p| command(p) == 0x0080 && number(p, 2) == pet));
    assert_eq!(r.about(1, "battle_status.luk"), luck);
    let mut r = r.restart(ruleset);
    r.back(0, 1);
    assert!(r.follower(1, "pd").is_none());
    r.use_item(1, INCUBATOR);
    let egg = r.slot(1, EGG);
    r.send(1, Packet::new(0x01a7).w(egg));
    r.check();
    assert_eq!(r.about(1, "pd.pet.intimate"), 950);
}

fn homunculi(ruleset: Ruleset) {
    const CALL: u16 = 243;
    const REST: u16 = 244;
    const REVIVE: u16 = 247;
    let mut r = Realm::new(ruleset);
    let mut me = Realm::new_player(1, &[(EMBRYO, 3), (SEED, 3), (SAGE_STONE, 1)]);
    me.character.job = ALCHEMIST;
    // Porings give nothing to those far above them.
    me.character.base_level = 20;
    me.inventory.extend(FOODS.map(|food| Some(Stack::new(food, 10))));
    // The skills of the first job have to be complete.
    let skills = [(36, 10), (37, 10), (38, 10), (39, 10), (41, 10), (238, 1), (CALL, 1), (REST, 1), (REVIVE, 5)];
    me.skills.extend(skills.map(|(id, level)| Skill { id, level, flag: 0 }));
    r.enter(0, me);
    r.join(0, 2, &[]);

    r.screen(2);
    r.send(1, cast(CALL, 1, 1));
    r.wait(2000);
    r.check();
    assert_eq!(r.amount(1, EMBRYO), 2, "{}", r.story(1));
    let (hom, _) = r.follower(1, "hd").expect("a homunculus");
    assert!(r.screen(2).iter().any(|p| command(p) == 0x09fe && number(p, 5) == hom));
    let got = r.screen(1);
    assert!(got.iter().any(|p| [0x09f7, 0x0ba4, 0x0bab].contains(&command(p))), "{got:?}");
    assert!(got.iter().any(|p| command(p) == 0x0235), "no list of skills");
    r.send(1, Packet::new(0x0231).text("Servant", 24));
    r.screen(2);
    r.scenes[0].request(2, MapRequest::Name { id: hom });
    r.check();
    assert!(r.sees(2, "Servant"));

    // The client says where it goes and whom it attacks.
    r.send(1, Packet::new(0x0232).l(hom).pos(Pos::new(56, 51)));
    r.wait(3000);
    assert_eq!(r.follower(1, "hd").unwrap().1, Pos::new(56, 51));
    assert!(r.screen(2).iter().any(|p| command(p) == 0x09fd && number(p, 5) == hom));
    r.send(1, Packet::new(0x0234).l(hom));
    r.wait(3000);
    r.check();
    let at = r.follower(1, "hd").unwrap().1;
    assert!(far(at, r.saved(1).pos) <= 3);
    let poring = r.scenes[0].monster(PORING, Pos::new(53, 53));
    r.screen(2);
    let mut seconds = 0;
    while r.scenes[0].map.monsters.contains_key(&poring) {
        r.send(1, Packet::new(0x0233).l(hom).l(poring).b(1));
        r.wait(1000);
        r.check();
        seconds += 1;
        assert!(seconds < 60, "{}", r.story(2));
    }
    assert!(r.screen(2).iter().any(|p| command(p) == 0x08c8 && number(p, 2) == hom));
    assert!(r.about(1, "hd.homunculus.exp") > 0);

    // It grows, eats and gets hungry.
    r.scenes[0].map.unit_rule("hom_gainexp", hom, &[Value::Int(5000)]);
    r.check();
    let level = r.about(1, "hd.homunculus.level");
    assert!(level > 3 && r.about(1, "hd.homunculus.skillpts") > 0, "{level}");
    let hunger = r.about(1, "hd.homunculus.hunger");
    let food = r.about(1, "hd.homunculusDB.foodID") as u32;
    r.send(1, Packet::new(0x022d).w(0).b(1));
    r.check();
    assert_eq!((r.amount(1, food), r.about(1, "hd.homunculus.hunger")), (9, hunger + 10));
    assert!(r.screen(1).iter().any(|p| command(p) == 0x022f && p[2] == 1));
    r.wait(61_000);
    r.check();
    assert_eq!(r.about(1, "hd.homunculus.hunger"), hunger + 9);

    // It rests and comes back without another embryo.
    r.screen(2);
    r.send(1, cast(REST, 1, 1));
    r.wait(1000);
    r.check();
    assert!(r.follower(1, "hd").is_none(), "{}", r.story(1));
    assert!(r.screen(2).iter().any(|p| command(p) == 0x0080 && number(p, 2) == hom));
    r.send(1, cast(CALL, 1, 1));
    r.wait(1000);
    r.check();
    assert_eq!((r.follower(1, "hd").is_some(), r.about(1, "hd.homunculus.level")), (true, level));

    r.travel(1);
    r.check();
    let (_, at) = r.follower(1, "hd").expect("it comes along");
    assert!(far(at, r.saved(1).pos) <= 3);
    r.travel(1);
    let mut r = r.restart(ruleset);
    r.back(0, 1);
    r.join(0, 2, &[]);
    r.check();
    let (hom, _) = r.follower(1, "hd").expect("it is there after a restart");
    assert_eq!((r.about(1, "hd.homunculus.level"), r.about(1, "hd.homunculus.hunger")), (level, hunger + 9));

    // It dies, stays dead after another login, and is brought back.
    r.scenes[0].map.unit_rule("status_kill", hom, &[]);
    r.wait(1000);
    r.check();
    assert!(r.follower(1, "hd").is_none());
    r.quit(1);
    r.back(0, 1);
    r.check();
    assert!(r.follower(1, "hd").is_none());
    r.send(1, cast(REVIVE, 5, 1));
    r.wait(4000);
    r.check();
    let (hom, _) = r.follower(1, "hd").unwrap_or_else(|| panic!("{}", r.story(1)));
    assert!(r.about(1, "hd.battle_status.hp") > 0);

    // It evolves when it is very fond of its owner.
    let class = r.about(1, "hd.homunculus.class_");
    r.scenes[0].map.unit_rule("hom_increase_intimacy", hom, &[Value::Int(95_000)]);
    r.screen(2);
    r.use_item(1, SAGE_STONE);
    r.check();
    assert_eq!(r.about(1, "hd.homunculus.class_"), class + 8);
    assert!(r.screen(2).iter().any(|p| [0x01b0, 0x0ab9].contains(&command(p)) && number(p, 2) == hom));

    // Dismissed for good.
    r.send(1, Packet::new(0x022d).w(0).b(2));
    r.wait(100);
    r.check();
    let mut r = r.restart(ruleset);
    r.back(0, 1);
    assert!(r.follower(1, "hd").is_none());
    r.send(1, cast(CALL, 1, 1));
    r.wait(2000);
    r.check();
    assert_eq!((r.amount(1, EMBRYO), r.about(1, "hd.homunculus.level")), (1, 1));
}

/// The first skill of each kind of homunculus.
fn homunculus_skills(ruleset: Ruleset) {
    let mut r = Realm::new(ruleset);
    for (class, skill) in [(6001, 8001), (6002, 8005), (6003, 8009), (6004, 8013)] {
        let id = class as u32 - 6000;
        r.join(0, id, &[(545, 50)]);
        r.scenes[0].map.unit_rule("hom_create_request", id, &[Value::Int(class)]);
        r.settle();
        r.wait(200);
        r.check();
        let (hom, _) = r.follower(id, "hd").expect("a homunculus");
        r.scenes[0].map.unit_rule("hom_gainexp", hom, &[Value::Int(50_000)]);
        r.send(id, Packet::new(0x0112).w(skill));
        r.check();
        let got = r.screen(id);
        assert!(got.iter().any(|p| command(p) == 0x0239), "{class} {got:?}");
        let sp = r.about(id, "hd.battle_status.sp");
        let enemy = r.scenes[0].monster(PORING, Pos::new(52, 52));
        let target = if class > 6002 { enemy } else { hom };
        r.send(id, cast(skill, 1, target));
        r.wait(1500);
        r.check();
        assert!(r.about(id, "hd.battle_status.sp") < sp, "{class} {}", r.story(id));
        r.quit(id);
    }
}

fn mercenaries(ruleset: Ruleset) {
    const DOUBLE_STRAFE: u16 = 8207;
    let mut r = Realm::new(ruleset);
    let mut me = Realm::new_player(1, &[(SCROLL, 2)]);
    // Only monsters of at least half the owner's level count.
    me.character.base_level = 2;
    r.enter(0, me);
    r.join(0, 2, &[]);
    r.screen(1);
    r.screen(2);
    r.use_item(1, SCROLL);
    r.check();
    let (hired, _) = r.follower(1, "md").unwrap_or_else(|| panic!("{}", r.story(1)));
    assert!(r.screen(2).iter().any(|p| command(p) == 0x09fe && number(p, 5) == hired));
    let got = r.screen(1);
    // What it is like, and its skills.
    assert!(got.iter().any(|p| command(p) == 0x029b) && got.iter().any(|p| command(p) == 0x029d), "{got:?}");
    r.scenes[0].request(2, MapRequest::Name { id: hired });
    assert!(r.screen(2).iter().any(|p| command(p) == 0x0adf && number(p, 2) == hired));

    r.send(1, Packet::new(0x0232).l(hired).pos(Pos::new(56, 51)));
    r.wait(3000);
    assert_eq!(r.follower(1, "md").unwrap().1, Pos::new(56, 51));
    r.send(1, Packet::new(0x0234).l(hired));
    r.wait(3000);
    let at = r.follower(1, "md").unwrap().1;
    assert!(far(at, r.saved(1).pos) <= 3);
    r.check();

    let sp = r.about(1, "md.battle_status.sp");
    for skill in [false, true] {
        let poring = r.scenes[0].monster(PORING, Pos::new(53, 53));
        r.screen(2);
        let mut seconds = 0;
        while r.scenes[0].map.monsters.contains_key(&poring) {
            let attack = Packet::new(0x0233).l(hired).l(poring).b(1);
            r.send(1, if skill { cast(DOUBLE_STRAFE, 2, poring) } else { attack });
            r.wait(1000);
            r.check();
            seconds += 1;
            assert!(seconds < 60, "{}", r.story(2));
        }
        let blow = if skill { 0x01de } else { 0x08c8 };
        assert!(r.screen(2).iter().any(|p| command(p) == blow), "{skill}");
    }
    assert!(r.about(1, "md.battle_status.sp") < sp);
    assert_eq!(r.about(1, "md.mercenary.kill_count"), 2);

    // Its contract goes on elsewhere, but not while its owner is away.
    r.travel(1);
    r.check();
    assert!(r.follower(1, "md").is_some());
    r.travel(1);
    r.wait(10 * 60_000);
    let mut r = r.restart(ruleset);
    r.back(0, 1);
    r.join(0, 2, &[]);
    r.check();
    assert!(r.follower(1, "md").is_some());
    assert_eq!(r.about(1, "md.mercenary.kill_count"), 2);
    r.wait(HALF_AN_HOUR - 11 * 60_000);
    assert!(r.follower(1, "md").is_some());
    r.screen(2);
    r.wait(2 * 60_000);
    r.check();
    assert!(r.follower(1, "md").is_none());
    assert!(r.screen(2).iter().any(|p| command(p) == 0x0080));
    assert_eq!(r.about(1, "status.mer_id"), 0);
    assert_eq!(r.about(1, "status.arch_faith"), 1);

    // The owner can send one away.
    r.use_item(1, SCROLL);
    r.check();
    assert!(r.follower(1, "md").is_some());
    r.send(1, Packet::new(0x029f).b(2));
    r.check();
    assert!(r.follower(1, "md").is_none());
    let mut r = r.restart(ruleset);
    r.back(0, 1);
    r.check();
    assert!(r.follower(1, "md").is_none());
    assert_eq!(r.about(1, "status.arch_faith"), 1);
}

fn elementals(ruleset: Ruleset) {
    const CONTROL: u16 = 2456;
    const SUMMON: u16 = 2457;
    const GRANTED: u8 = 3;
    let mut r = Realm::new(ruleset);
    let mut me = Realm::new_player(1, &[(BLOODY_RED, 20)]);
    me.character.job = SORCERER;
    me.character.base_level = 150;
    me.character.stats = [50, 50, 50, 120, 50, 20];
    me.skills.extend([(CONTROL, 4), (SUMMON, 1)].map(|(id, level)| Skill { id, level, flag: GRANTED }));
    r.enter(0, me);
    r.join(0, 2, &[]);
    r.screen(2);
    r.send(1, cast(SUMMON, 1, 1));
    r.wait(5000);
    r.check();
    let got = r.screen(1);
    let (spirit, _) = r.follower(1, "ed").expect("an elemental");
    assert_eq!(r.amount(1, BLOODY_RED), 17);
    assert!(r.screen(2).iter().any(|p| command(p) == 0x09fe && number(p, 5) == spirit));
    assert!(got.iter().any(|p| command(p) == 0x081d));

    // It follows on its own, also through maps.
    r.walk(1, Pos::new(65, 60));
    r.check();
    let at = r.follower(1, "ed").unwrap().1;
    assert!(far(at, Pos::new(65, 60)) <= 4, "{at:?}");
    r.travel(1);
    r.check();
    assert!(r.follower(1, "ed").is_some());
    r.travel(1);
    let mut r = r.restart(ruleset);
    r.back(0, 1);
    r.join(0, 2, &[]);
    r.check();
    let at = r.follower(1, "ed").expect("it is there after a restart").1;

    // It attacks when it is told to.
    let near = Pos::new(at.x + 2, at.y);
    r.scenes[0].monster(PORING, near);
    r.wait(3000);
    assert_eq!(r.scenes[0].map.monsters.len(), 1);
    r.send(1, cast(CONTROL, 3, 1));
    r.wait(3000);
    let mut count = 1;
    while r.scenes[0].map.monsters.len() == count {
        assert!(count < 20, "{}", r.story(2));
        // The others may have wandered off.
        r.scenes[0].monster(PORING, near);
        count += 1;
        r.wait(3000);
        r.check();
    }
    let (spirit, _) = r.follower(1, "ed").unwrap();
    // With blows or with a skill.
    let strikes = |p: &Bytes| {
        p.len() >= 8
            && matches!((command(p), number(p, 2), number(p, 4)), (0x08c8 | 0x0b1a, id, _) | (0x01de, _, id) if id == spirit)
    };
    assert!(r.screen(1).iter().any(strikes));
    // In defence it strengthens its owner.
    r.wait(5000);
    r.screen(1);
    r.send(1, cast(CONTROL, 2, 1));
    r.wait(4000);
    r.check();
    let got = r.screen(1);
    assert!(got.iter().any(|p| [0x0983, 0x0984].contains(&command(p)) && number(p, 4) == 1), "{got:?}");
    r.wait(4000);

    r.send(1, cast(CONTROL, 4, 1));
    r.wait(3000);
    r.check();
    assert!(r.follower(1, "ed").is_none(), "{}", r.story(1));
    let mut r = r.restart(ruleset);
    r.back(0, 1);
    r.check();
    assert!(r.follower(1, "ed").is_none());
}

/// What lists and updates say of achievements: the number, whether it is done,
/// the first count and whether the reward was taken.
fn progress(packets: &[Bytes]) -> Vec<(u32, bool, u32, bool)> {
    let entries = packets.iter().filter_map(|p| match command(p) {
        0x0a23 => Some(&p[22..]),
        0x0a24 => Some(&p[16..]),
        _ => None,
    });
    let entry = |e: &[u8]| {
        let number = |at: usize| u32::from_le_bytes(e[at..at + 4].try_into().unwrap());
        (number(0), e[4] != 0, number(5), e[49] != 0)
    };
    entries.flat_map(|p| p.chunks_exact(50)).map(entry).collect()
}

fn achievements(ruleset: Ruleset) {
    const AURA: u32 = 200_000;
    const AURA_TITLE: u32 = 1000;
    const PORING_LIFE: u32 = 230_201;
    let mut r = Realm::new(ruleset);
    let mut me = Realm::new_player(1, &[]);
    me.character.base_level = 98;
    r.enter(0, me);
    r.join(0, 2, &[]);
    r.screen(1);

    // Reaching a level.
    r.scenes[0].map.unit_rule("pc_gainexp", 1, &[Value::Null, Value::Int(1 << 40), Value::Int(0), Value::Int(0)]);
    r.wait(100);
    r.check();
    assert_eq!(r.saved(1).character.base_level, 99);
    let got = progress(&r.screen(1));
    assert!(got.contains(&(AURA, true, 0, false)), "{got:?}");
    // Titles have to be earned, and rewards come once, by mail.
    r.send(1, Packet::new(0x0a2e).l(AURA_TITLE));
    let refused = |p: &Bytes| command(p) == 0x0a2f && p[2] == 1;
    assert!(r.screen(1).iter().any(refused));
    r.send(1, Packet::new(0x0a25).l(AURA));
    r.check();
    let got = r.screen(1);
    assert!(got.iter().any(|p| command(p) == 0x09e7), "no mail {got:?}");
    assert!(progress(&got).contains(&(AURA, true, 0, true)), "{:?}", progress(&got));
    r.send(1, Packet::new(0x0a25).l(AURA));
    r.check();
    let got = r.screen(1);
    assert!(got.iter().all(|p| command(p) != 0x09e7));
    assert!(got.iter().any(|p| command(p) == 0x0a26 && p[2] == 0));
    let wears = |r: &mut Realm, title: u32| {
        r.screen(2);
        let scene = r.scene_of(2);
        r.scenes[scene].request(2, MapRequest::Name { id: 1 });
        r.screen(2).iter().any(|p| command(p) == 0x0a30 && number(p, 2) == 1 && number(p, 102) == title)
    };
    r.send(1, Packet::new(0x0a2e).l(AURA_TITLE));
    r.check();
    assert!(r.screen(1).iter().any(|p| command(p) == 0x0a2f && p[2] == 0));
    assert!(wears(&mut r, AURA_TITLE));

    // Both stay on another map.
    r.travel(1);
    r.travel(2);
    r.check();
    assert!(wears(&mut r, AURA_TITLE));
    r.send(1, Packet::new(0x0a2e).l(0));
    assert!(wears(&mut r, 0));
    r.screen(1);
    r.send(1, Packet::new(0x0a2e).l(AURA_TITLE));
    assert!(!r.screen(1).iter().any(refused));
    r.travel(1);
    r.travel(2);

    // Killing monsters, with a restart before the end.
    let hunt = |r: &mut Realm, mob: u32, count: u32| {
        for _ in 0..count {
            let at = r.saved(1).pos;
            let target = r.scenes[0].monster(mob, Pos::new(at.x + 1, at.y));
            let mut seconds = 0;
            while r.scenes[0].map.monsters.contains_key(&target) {
                // The client has to follow a target that steps away.
                if seconds % 5 == 0 {
                    r.scenes[0].request(1, MapRequest::Attack { target, repeat: true });
                }
                r.wait(1000);
                seconds += 1;
                // Someone without a weapon needs a while.
                assert!(seconds < 600);
            }
        }
        r.check();
    };
    r.screen(1);
    hunt(&mut r, PORING, 7);
    let got = progress(&r.screen(1));
    assert!(got.contains(&(PORING_LIFE, false, 7, false)), "{got:?}");
    let mut r = r.restart(ruleset);
    r.back(0, 1);
    r.join(0, 2, &[]);
    r.check();
    let got = progress(&r.screen(1));
    assert!(got.contains(&(AURA, true, 0, true)) && got.contains(&(PORING_LIFE, false, 7, false)), "{got:?}");
    assert!(wears(&mut r, AURA_TITLE));
    hunt(&mut r, PORING, 3);
    hunt(&mut r, DROPS, 10);
    hunt(&mut r, POPORING, 10);
    if ruleset == Ruleset::Renewal {
        hunt(&mut r, LITTLE_PORING, 10);
    }
    assert!(!progress(&r.screen(1)).iter().any(|a| a.0 == PORING_LIFE && a.1));
    hunt(&mut r, MARIN, 10);
    let got = progress(&r.screen(1));
    assert!(got.contains(&(PORING_LIFE, true, 10, false)), "{got:?}");
}

#[test]
fn achievements_work() {
    on_map_thread(|| {
        achievements(Ruleset::Renewal);
        achievements(Ruleset::PreRenewal);
    });
}

#[test]
fn mercenaries_work() {
    on_map_thread(|| {
        mercenaries(Ruleset::Renewal);
        mercenaries(Ruleset::PreRenewal);
    });
}

#[test]
fn elementals_work() {
    // The tables of pre-Renewal have no Sorcerer.
    on_map_thread(|| elementals(Ruleset::Renewal));
}

#[test]
fn homunculi_renewal() {
    on_map_thread(|| homunculi(Ruleset::Renewal));
}

#[test]
fn homunculi_pre_renewal() {
    on_map_thread(|| homunculi(Ruleset::PreRenewal));
}

#[test]
fn homunculus_skills_work() {
    on_map_thread(|| {
        homunculus_skills(Ruleset::Renewal);
        homunculus_skills(Ruleset::PreRenewal);
    });
}

#[test]
fn pets_renewal() {
    on_map_thread(|| pets(Ruleset::Renewal));
}

#[test]
fn pets_pre_renewal() {
    on_map_thread(|| pets(Ruleset::PreRenewal));
}
