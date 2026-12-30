//! Sieges with the real castle scripts on the real maps, and all else that
//! guilds, friends, clans and channels do across maps.

use std::collections::HashMap;
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};

use rusthena_cpp::Value;
use rusthena_data::{GameData, Ruleset, Source};
use rusthena_protocol::client::MapRequest;
use rusthena_protocol::server::Vanish;
use rusthena_protocol::{Bytes, Pos};

use super::Message;
use super::command::Online;
use super::realm::{Database, Packet, Realm};
use super::tests::{Scene, game, is_ours, on_map_thread};
use crate::cells::{Cells, load_caches};
use crate::game::{Game, MapInfo, Rates};
use crate::map::Map;
use crate::npc::{NOWHERE, Npcs, Setup};
use crate::pc::{Saved, Skill};
use crate::reload::Renewal;
use crate::talk::Running;

/// The maps of a siege by their place in `Realm::scenes`.
const CASTLE: usize = 0;
const FIELD: usize = 1;
const TOWN: usize = 2;
/// Castles of the second and third kind of siege.
const OTHERS: [usize; 2] = [3, 4];
const NAMES: [&str; 5] = ["prtg_cas01", "prt_gld", "prontera", "schg_cas01", "te_prtcas01"];
/// The castle's number in castle_db.yml.
const CASTLE_ID: u32 = 15;

const EMPERIUM: u32 = 1288;
const EMPERIUM_ITEM: u32 = 714;
const EMPERIUM_AT: Pos = Pos::new(197, 197);
const APPROVAL: u16 = 10_000;

/// Of our own, as no script of rAthena listens to whispers.
const ORACLE: &str = "prontera,150,150,4\tscript\tOracle\t100,{\n end;\nOnWhisperGlobal:\n dispbottom @whispervar0$ + \" and \" + @whispervar1$;\n end;\n}\n";

/// A game with the scripts of these maps, and what is on each.
pub(super) struct Land {
    names: Vec<&'static str>,
    pub(super) game: Arc<Game>,
    cells: HashMap<String, Arc<Cells>>,
    setups: HashMap<String, Setup>,
}

/// Scripts share variables, so only one test at a time may use a land.
fn land(ruleset: Ruleset) -> MutexGuard<'static, Option<Land>> {
    static RE: LazyLock<Mutex<Option<Land>>> = LazyLock::new(Default::default);
    static PRE: LazyLock<Mutex<Option<Land>>> = LazyLock::new(Default::default);
    let place = if ruleset == Ruleset::Renewal { &RE } else { &PRE };
    let mut place = place.lock().unwrap_or_else(PoisonError::into_inner);
    place.get_or_insert_with(|| Land::of(ruleset, &NAMES, ORACLE));
    place
}

impl Land {
    /// These maps, with a script of our own besides those of rAthena.
    pub(super) fn of(ruleset: Ruleset, names: &[&'static str], own: &str) -> Self {
        let upstream = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut data = GameData::load(&Source::new(ruleset, &upstream)).unwrap();
        let (own, errors) = rusthena_script::file::parse("own", own, &data.names);
        assert!(errors.is_empty(), "{errors:?}");
        Arc::get_mut(&mut data.npcs).unwrap().entries.extend(own);
        let mut cells = load_caches(&Source::new(ruleset, &upstream).map_caches()).unwrap();
        let mut cells: HashMap<_, _> =
            names.iter().map(|n| ((*n).to_owned(), Arc::new(cells.remove(*n).unwrap()))).collect();
        cells.insert(NOWHERE.to_owned(), Arc::new(Cells::new(0, 0, vec![]).unwrap()));
        let (npcs, setups) = Npcs::build(&data, crate::npc::FIRST_ID, |map| names.contains(&map));
        let maps: Vec<_> = names.iter().map(|name| ((*name).to_owned(), MapInfo::new(0))).collect();
        let mut land = Game::new(data, Rates::default(), npcs, maps.into_iter().collect(), Default::default());
        land.rules = game(ruleset).rules.clone();
        Self { names: names.to_vec(), game: Arc::new(land), cells, setups }
    }

    /// A server that finds this database and has just started.
    pub(super) fn open(&mut self, database: Database) -> Realm {
        let game = Arc::get_mut(&mut self.game).expect("the last server has ended");
        let common = Arc::get_mut(&mut game.common).expect("only this game uses it");
        common.maps.values_mut().for_each(|m| *m = MapInfo::new(0));
        self.game.flags.begin(self.setups.iter().map(|(map, setup)| (map.clone(), setup.flags.clone())));
        let scene = |name: &str| {
            let setup = self.setups.get(name).cloned().unwrap_or_default();
            Scene::of(Map::new(name.into(), self.cells[name].clone(), self.game.clone(), setup))
        };
        let mut realm = Realm::with(self.names.iter().copied().chain([NOWHERE]).map(scene).collect(), database);
        for label in ["OnInit", "OnInterIfInit", "OnInterIfInitOnce", "OnAgitInit"] {
            realm.event_all(label);
            realm.settle();
        }
        realm.wait(1000);
        realm
    }
}

fn command(packet: &Bytes) -> u16 {
    u16::from_le_bytes([packet[0], packet[1]])
}

fn long(packet: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(packet[at..at + 4].try_into().unwrap())
}

impl Realm {
    /// Runs these lines as if an NPC did.
    pub(super) fn run(&mut self, id: u32, text: &str) {
        let scene = self.scene_of(id);
        let scene = &mut self.scenes[scene];
        let game = scene.map.game.clone();
        let program = rusthena_script::compile::compile("test", text, 1, &game.data.names).unwrap();
        let running = Running::new(program.into(), 0, game.npcs.system());
        scene.map.run_script(Some(id), running, scene.now);
        self.settle();
    }

    pub(super) fn sound(&self) {
        let problems = self.scenes[0].map.game.problems();
        let bad: Vec<_> = problems.iter().filter(|(p, _)| is_ours(p)).collect();
        assert!(bad.is_empty() && self.hub.problems.is_empty(), "{bad:#?} {:#?}", self.hub.problems);
    }

    /// The packets with this command since the last look.
    pub(super) fn heard(&mut self, id: u32, wanted: u16) -> Vec<Bytes> {
        self.screen(id).into_iter().filter(|p| command(p) == wanted).collect()
    }

    /// Brings what is saved of a player up to date.
    fn keep(&mut self, id: u32) {
        let scene = self.scene_of(id);
        let map = &mut self.scenes[scene].map;
        let unit = map.unit(id).unwrap();
        map.export(id, unit);
    }

    fn is_on(&self, scene: usize, id: u32) -> bool {
        self.scenes[scene].map.players.contains_key(&id)
    }

    /// The field of the castle's record.
    fn castle(&self, field: &str) -> i64 {
        let record = self.database.records.get(&("castle".to_owned(), CASTLE_ID));
        let data = record.and_then(|r| r.data.as_deref()).unwrap_or("{}");
        let data: serde_json::Value = serde_json::from_str(data).unwrap();
        data.get(field).and_then(serde_json::Value::as_i64).unwrap_or(0)
    }

    /// What this map thinks of the castle.
    fn believes(&mut self, scene: usize, field: i64) -> i64 {
        self.ask(scene, "host_castle_value", &[CASTLE_ID.into(), field])
    }

    fn ask(&mut self, scene: usize, rule: &str, args: &[i64]) -> i64 {
        let mut args: Vec<_> = args.iter().map(|a| Value::Int(*a)).collect();
        self.scenes[scene].map.with_rules(|map| map.rule(rule, &mut args)).int().unwrap()
    }

    fn monsters(&self, scene: usize, mob: u32) -> Vec<u32> {
        let monsters = self.scenes[scene].map.monsters.iter();
        monsters.filter(|(_, m)| m.mob.id == mob).map(|(id, _)| *id).collect()
    }

    /// Whether the scene's own map has a flag.
    fn flag(&mut self, scene: usize, flag: &str) -> i64 {
        let Scene { map, .. } = &self.scenes[scene];
        let number = map.game.map_number(NAMES[scene]).unwrap();
        let wanted = map.game.data.constant(&format!("mf_{flag}")).unwrap();
        self.ask(scene, "map_getmapflag_sub", &[number.into(), wanted, 0])
    }

    /// Removes the castle's monsters but these.
    fn clear(&mut self, but: &[u32]) {
        let Scene { map, now, .. } = &mut self.scenes[CASTLE];
        let others: Vec<u32> = map.monsters.keys().copied().filter(|id| !but.contains(id)).collect();
        for id in others {
            map.remove_monster(id, Vanish::Died, *now);
        }
    }

    fn hit(&mut self, id: u32, target: u32) {
        let scene = self.scene_of(id);
        self.scenes[scene].request(id, MapRequest::Attack { target, repeat: true });
        self.wait(1500);
    }

    /// Reads the tables of a scene again, as `@reloadmobdb` does.
    fn renew_tables(&mut self, scene: usize) {
        let Scene { map, now, .. } = &mut self.scenes[scene];
        let renewal = Renewal::of_tables(&map.game);
        let mut players = Vec::new();
        map.renew(&renewal, map.plugins.clone(), *now, &mut players);
        for player in players {
            let id = player.id();
            let there = &mut self.scenes[scene];
            there.map.enter(player, there.now);
            there.request(id, MapRequest::Loaded);
        }
        self.wait(200);
    }

    /// Talks to an NPC: "next" where it waits for it, and these choices.
    fn talk(&mut self, id: u32, name: &str, choices: &[u8]) -> String {
        let scene = self.scene_of(id);
        let npc = self.scenes[scene].map.game.npcs.named(name).unwrap().id;
        let mut choices = choices.iter();
        let mut story = String::new();
        self.screen(id);
        let mut request = MapRequest::Npc { id: npc };
        loop {
            self.scenes[scene].request(id, request);
            self.wait(200);
            let got = self.screen(id);
            for packet in got.iter().filter(|p| command(p) == 0x00b4) {
                story += &String::from_utf8_lossy(&packet[8..]);
                story += "\n";
            }
            request = match got.iter().map(command).filter(|c| [0x00b5, 0x00b6, 0x00b7].contains(c)).last() {
                Some(0x00b5) => MapRequest::NpcNext { id: npc },
                Some(0x00b7) => MapRequest::NpcMenu { id: npc, choice: *choices.next().expect(&story) },
                Some(_) => {
                    self.scenes[scene].request(id, MapRequest::NpcClose { id: npc });
                    self.wait(200);
                    return story;
                }
                None => return story,
            };
        }
    }

    /// Makes a guild with one member more for each other id.
    fn guild(&mut self, name: &str, ids: &[u32]) -> u32 {
        let leader = ids[0];
        self.send(leader, Packet::new(0x0165).l(leader + 1000).text(name, 24));
        let guild = self.saved(leader).character.guild;
        assert_ne!(guild, 0, "{}", self.story(leader));
        ids[1..].iter().for_each(|id| self.join_guild(guild, leader, *id));
        guild
    }

    fn join_guild(&mut self, guild: u32, leader: u32, id: u32) {
        self.send(leader, Packet::new(0x0168).l(id).l(leader).l(leader + 1000));
        self.send(id, Packet::new(0x016b).l(guild).l(1));
        let story = self.story(id);
        assert_eq!(self.saved(id).character.guild, guild, "{story}");
    }

    /// Gives a guild levels, and spends the points on these skills.
    fn train(&mut self, leader: u32, skills: &[(u16, u8)]) {
        const LEVEL: u16 = 2;
        const LEVELS: u16 = 20;
        let guild = self.saved(leader).character.guild;
        let up = Packet::new(0x3039).l(guild).w(LEVEL).w(LEVELS).sized();
        self.scenes[0].map.exits.as_ref().unwrap().hub(Message::Packet { from: 0, bytes: up.0 });
        self.settle();
        for (skill, level) in skills {
            for _ in 0..*level {
                self.send(leader, Packet::new(0x0112).w(*skill));
            }
        }
    }
}

fn warrior(id: u32, items: &[(u32, u16)]) -> Saved {
    let mut saved = Realm::new_player(id, items);
    saved.character.stats = [99, 99, 99, 1, 99, 1];
    saved.pos = Pos::new(150, 180 + id as u16);
    saved.home_map = NAMES[TOWN].to_owned();
    saved.home = Pos::new(156, 191);
    saved.skills.push(Skill { id: 2, level: 10, flag: 0 });
    saved
}

fn siege(ruleset: Ruleset) {
    let mut land = land(ruleset);
    let land = land.as_mut().unwrap();
    let mut r = land.open(Database::default());
    r.sound();
    // Nobody's castle has monsters, and an Emperium that waits for the first.
    let [emperium] = r.monsters(CASTLE, EMPERIUM)[..] else { panic!("no Emperium") };
    assert!(r.scenes[CASTLE].map.monsters.len() > 30);
    for id in 1..=5 {
        r.enter(TOWN, warrior(id, &[(EMPERIUM_ITEM, 1)]));
    }
    let knights = r.guild("Knights", &[1, 2]);
    let rogues = r.guild("Rogues", &[3, 4]);
    r.sound();
    r.train(1, &[(APPROVAL, 1)]);
    r.sound();
    for id in 1..=5 {
        r.go(id, CASTLE, Pos::new(196, 195 + id as u16));
    }
    let health = |r: &Realm| r.scenes[CASTLE].map.monsters.get(&emperium).map(|m| m.hp);
    let full = health(&r).unwrap();

    // The siege is started elsewhere, and all maps know it.
    r.enter(TOWN, warrior(6, &[]));
    r.run(6, "atcommand \"@agitstart\";");
    r.wait(500);
    r.sound();
    for scene in [CASTLE, FIELD, TOWN] {
        assert_eq!(r.ask(scene, "host_castle_value", &[-1, 1]), 1, "{scene}");
    }
    assert_eq!(r.monsters(CASTLE, EMPERIUM), [emperium]);
    // It begins outside for all.
    assert!((1..=5).all(|id| r.is_on(TOWN, id)));
    r.clear(&[emperium]);
    for id in 1..=5 {
        r.go(id, CASTLE, Pos::new(196, 195 + id as u16));
        r.wait(100);
    }
    // Those of no guild and of one without approval cannot hurt it, and no
    // skill does.
    for id in [5, 3] {
        r.hit(id, emperium);
        assert_eq!(health(&r), Some(full), "{id}");
    }
    let bash = |target: u32| Packet::new(0x0438).w(10).w(5).l(target);
    r.send(1, bash(emperium));
    r.wait(1000);
    assert_eq!(health(&r), Some(full), "{}", r.story(1));
    r.hit(1, emperium);
    r.sound();
    let hurt = health(&r).unwrap();
    assert!(hurt < full, "{}", r.story(1));
    // Members fight others, not each other.
    let life = |r: &Realm, id: u32| r.scenes[CASTLE].map.players[&id].saved.character.hp;
    let before = [life(&r, 2), life(&r, 3)];
    r.hit(1, 2);
    assert!(life(&r, 2) >= before[0]);
    r.hit(1, 3);
    assert!(life(&r, 3) < before[1], "{}", r.story(1));
    r.sound();

    // It breaks: the castle is theirs, and only they stay.
    let version = |r: &Realm| r.scenes[0].map.exits.as_ref().unwrap().castles.version();
    let before = version(&r);
    r.scenes[CASTLE].map.monsters.get_mut(&emperium).unwrap().hp = 1;
    r.scenes[CASTLE].map.unit_rule("status_set_hp", emperium, &[Value::Int(1), Value::Int(0)]);
    r.hit(1, emperium);
    r.wait(1000);
    r.sound();
    assert!(version(&r) > before);
    assert_eq!(r.castle("guild_id"), i64::from(knights), "{}", r.story(1));
    for scene in [CASTLE, FIELD, TOWN] {
        assert_eq!(r.believes(scene, 1), i64::from(knights), "{scene}");
    }
    let inside: Vec<_> = (1..=5).filter(|id| r.is_on(CASTLE, *id)).collect();
    assert_eq!(inside, [1, 2]);
    // The next one stands, and is theirs.
    let [emperium] = r.monsters(CASTLE, EMPERIUM)[..] else { panic!("no new Emperium") };
    assert_eq!(r.scenes[CASTLE].map.monsters[&emperium].guild.0, knights);
    r.screen(1);
    r.hit(1, emperium);
    let full = r.scenes[CASTLE].map.monsters[&emperium].hp;
    assert_eq!(full, r.scenes[CASTLE].map.monsters[&emperium].max_hp);
    r.screen(6);
    r.wait(8000);
    assert!(r.sees(6, "conquered by the [Knights] guild"));
    r.sound();
    let _ = (rogues, EMPERIUM_AT);
}

/// What the owners of a castle do with it, between and during sieges.
fn lords(ruleset: Ruleset) {
    const STEWARD: &str = "Ahvray#prtg_cas01";
    const GUARDIAN: u32 = 1287;
    const TREASURES: [u32; 2] = [1354, 1355];
    const ECONOMY: i64 = 2;
    const DEFENCE: i64 = 3;
    const INVESTED_ECONOMY: i64 = 4;
    const INVESTED_DEFENCE: i64 = 5;
    const KAFRA: i64 = 9;
    let mut land = land(ruleset);
    let land = land.as_mut().unwrap();
    let mut r = land.open(Database::default());
    for id in 1..=3 {
        r.enter(TOWN, warrior(id, &[(EMPERIUM_ITEM, 1)]));
    }
    let knights = r.guild("Knights", &[1, 2]);
    r.guild("Rogues", &[3]);
    // Approval, contract, guardians, extension, orders, regeneration, call.
    r.train(1, &[(APPROVAL, 1), (10_001, 1), (10_002, 1), (10_004, 5), (10_010, 1), (10_011, 1), (10_013, 1)]);
    r.send(1, Packet::new(0x0b46).l(knights).l(7));
    r.sound();

    // A script on another map gives them the castle.
    r.run(3, &format!("setcastledata \"prtg_cas01\",1,{knights}; donpcevent \"Agit#prtg_cas01::OnRecvCastle\";"));
    r.wait(500);
    r.sound();
    assert_eq!(r.castle("guild_id"), i64::from(knights));
    // Their flags in the field have the emblem, also when it changes.
    let mut looker = warrior(4, &[]);
    looker.pos = Pos::new(134, 64);
    r.enter(FIELD, looker);
    let flag = r.scenes[FIELD].map.game.npcs.named("Kriemhild#2").unwrap().id;
    let shown = r.screen(4);
    let shown = shown.iter().find(|p| command(p) == 0x09ff && long(p, 5) == flag).expect("a flag");
    assert_eq!((long(shown, 49), shown[53]), (knights, 7), "{shown:?}");
    r.send(1, Packet::new(0x0b46).l(knights).l(8));
    r.sound();
    let changed = r.heard(4, 0x0b47);
    assert!(changed.iter().any(|p| [2, 6, 10].map(|at| long(p, at)) == [knights, 8, flag]), "{changed:?}");

    // Nobody is expelled from a guild while they are in its castle.
    let game = r.scenes[0].map.game.clone();
    for map in [CASTLE, FIELD] {
        r.go(2, map, Pos::new(112, 179));
        r.wait(200);
        let online = Online { map: NAMES[map].into(), character: 1002, name: "Player2".into() };
        game.note_online(2, Some(online));
        r.send(1, Packet::new(0x015b).l(knights).l(2).l(1002).text("Out", 40));
        assert_eq!(r.saved(2).character.guild, if map == CASTLE { knights } else { 0 });
        game.note_online(2, None);
    }
    drop(game);
    r.go(2, TOWN, Pos::new(52, 50));
    r.wait(200);
    r.join_guild(knights, 1, 2);

    // The steward serves the leader only. No monster may cut the talks short.
    r.clear(&[]);
    for id in 1..=3 {
        r.go(id, CASTLE, Pos::new(111 + id as u16, 179));
    }
    r.wait(500);
    for id in [2, 3] {
        let story = r.talk(id, STEWARD, &[]);
        assert!(!story.is_empty() && !story.contains("invest"), "{story}");
    }
    let zeny = r.saved(1).character.zeny;
    let story = r.talk(1, STEWARD, &[2, 1]);
    assert!(story.contains("safely"), "{story}");
    r.talk(1, STEWARD, &[3, 1]);
    assert_eq!(zeny - r.saved(1).character.zeny, 15_000);
    let story = r.talk(1, STEWARD, &[4, 1, 1]);
    assert!(story.contains("completed"), "{story}");
    r.talk(1, STEWARD, &[5, 1]);
    r.sound();
    for scene in [CASTLE, TOWN] {
        let believed = [INVESTED_ECONOMY, INVESTED_DEFENCE, KAFRA, 10].map(|field| r.believes(scene, field));
        assert_eq!(believed, [1; 4], "{scene}");
    }
    let [guardian] = r.monsters(CASTLE, GUARDIAN)[..] else { panic!("no guardian") };
    assert_eq!(r.scenes[CASTLE].map.monsters[&guardian].guild, (knights, 8));
    // Tables that are read again leave it at its post, hurt as it is.
    let guards = |r: &mut Realm| {
        r.run(3, "$@life = guardianinfo(\"prtg_cas01\",0,2); $@most = guardianinfo(\"prtg_cas01\",0,1);");
        let map = &mut r.scenes[CASTLE].map;
        let post = map.unit_rule("host_role", guardian, &[]).int().unwrap();
        let life = map.monsters[&guardian].hp;
        (post, map.monsters[&guardian].guild, life, r.number("$@life"), r.number("$@most"))
    };
    let whole = guards(&mut r).4;
    r.scenes[CASTLE].map.unit_rule("status_set_hp", guardian, &[Value::Int(whole / 2), Value::Int(0)]);
    let before = guards(&mut r);
    assert_eq!((before.0, i64::from(before.2), before.3), (0, whole / 2, whole / 2));
    r.renew_tables(CASTLE);
    assert_eq!(guards(&mut r), before);
    assert_eq!(r.monsters(CASTLE, GUARDIAN), [guardian]);
    assert_eq!(r.believes(CASTLE, 1), i64::from(knights));
    // It does not mind those of its guild, but others.
    r.hit(1, guardian);
    assert_eq!(guards(&mut r).2, before.2, "{}", r.story(1));
    r.sound();
    r.go(2, CASTLE, Pos::new(97, 171));
    let story = r.talk(2, "Kafra Staff#prtg_cas01", &[4]);
    assert!(story.contains("Knights"), "{story}");
    r.talk(1, STEWARD, &[6, 1]);
    r.wait(500);
    assert_eq!(r.saved(1).pos, Pos::new(15, 209));

    // The next day the investments are there, and four boxes.
    r.event_all("OnClock0001");
    r.wait(500);
    r.sound();
    let believed = [ECONOMY, DEFENCE, INVESTED_ECONOMY, INVESTED_DEFENCE].map(|field| r.believes(TOWN, field));
    assert_eq!(believed, [1, 1, 0, 0]);
    let boxes = |r: &Realm| TREASURES.map(|mob| r.monsters(CASTLE, mob).len());
    assert_eq!(boxes(&r), [2, 2]);
    let treasure = r.monsters(CASTLE, TREASURES[0])[0];
    let place = r.scenes[CASTLE].map.monsters[&treasure].pos;
    r.go(1, CASTLE, Pos::new(place.x + 1, place.y));
    r.hit(1, treasure);
    r.wait(20_000);
    r.sound();
    assert_eq!(boxes(&r), [1, 2], "{}", r.story(1));

    // It is all there after a restart.
    (1..=4).for_each(|id| r.quit(id));
    r.hub.save();
    r.settle();
    let database = std::mem::take(&mut r.database);
    drop(r);
    let mut r = land.open(database);
    r.sound();
    let believed = [1, ECONOMY, DEFENCE, KAFRA, 10].map(|field| r.believes(FIELD, field));
    assert_eq!(believed, [i64::from(knights), 1, 1, 1, 1]);
    let [guardian] = r.monsters(CASTLE, GUARDIAN)[..] else { panic!("no guardian") };
    assert_eq!(r.scenes[CASTLE].map.monsters[&guardian].guild, (knights, 8));
    assert!(r.monsters(CASTLE, EMPERIUM).is_empty());
    for id in 1..=4 {
        r.back(TOWN, id);
    }

    // The other kinds of siege, and the one of this castle.
    r.run(4, "agitstart2; agitstart3; atcommand \"@agitstart\";");
    r.wait(500);
    r.sound();
    for scene in [CASTLE, FIELD, TOWN] {
        assert_eq!([1, 2, 3].map(|kind| r.ask(scene, "host_castle_value", &[-1, kind])), [1; 3], "{scene}");
    }
    let [emperium] = r.monsters(CASTLE, EMPERIUM)[..] else { panic!("no Emperium") };
    assert_eq!(r.scenes[CASTLE].map.monsters[&emperium].guild, (knights, 8));
    // Only Renewal has scripts for the third kind.
    let others = &OTHERS[..if ruleset == Ruleset::Renewal { 2 } else { 1 }];
    for scene in others {
        assert_eq!(r.monsters(*scene, EMPERIUM).len(), 1, "{scene}");
        let flag = if *scene == OTHERS[0] { "gvg" } else { "gvg_te" };
        assert_eq!(r.flag(*scene, flag), 1, "{flag}");
    }
    // Guardians fight strangers, not members.
    let at = r.scenes[CASTLE].map.monsters[&guardian].pos;
    r.go(2, CASTLE, Pos::new(at.x + 1, at.y));
    r.go(3, CASTLE, Pos::new(at.x, at.y + 1));
    let life = |r: &Realm, id: u32| r.scenes[CASTLE].map.players.get(&id).map(|p| p.saved.character.hp);
    let before = [life(&r, 2), life(&r, 3)];
    // It misses now and then, and wounds heal.
    let hurt = (0..60).find(|_| {
        r.wait(1000);
        life(&r, 3).is_some_and(|hp| Some(hp) < before[1])
    });
    r.sound();
    assert!(life(&r, 2) >= before[0]);
    assert!(hurt.is_some(), "{before:?} {}", r.story(3));

    // The leader's call reaches members on other maps, and them only.
    r.go(2, FIELD, Pos::new(134, 64));
    r.go(3, FIELD, Pos::new(134, 65));
    r.go(1, CASTLE, Pos::new(96, 173));
    // New leaders have to wait before they use guild skills.
    r.wait(300_000);
    r.screen(1);
    r.send(1, Packet::new(0x0438).w(1).w(10_013).l(1));
    r.wait(8000);
    r.sound();
    assert_eq!((r.is_on(CASTLE, 2), r.is_on(FIELD, 3)), (true, true), "{}\n---{}", r.story(1), r.story(3));
    // Orders are for members on the screen. Before Renewal each of these skills
    // makes all of them wait.
    r.wait(300_000);
    r.screen(2);
    r.send(1, Packet::new(0x0438).w(1).w(10_010).l(1));
    r.wait(5000);
    r.sound();
    let icons = |r: &mut Realm, id: u32| r.screen(id).iter().filter(|p| [0x0983, 0x0984].contains(&command(p))).count();
    assert!(icons(&mut r, 2) > 0, "{}", r.story(1));

    // The end: no fights, no Emperium, on all maps.
    r.run(4, "agitend2; agitend3; atcommand \"@agitend\";");
    r.wait(500);
    r.sound();
    for scene in [CASTLE, FIELD, TOWN] {
        assert_eq!([1, 2, 3].map(|kind| r.ask(scene, "host_castle_value", &[-1, kind])), [0; 3], "{scene}");
    }
    assert!(r.monsters(CASTLE, EMPERIUM).is_empty());
    r.go(3, CASTLE, Pos::new(97, 173));
    let before = life(&r, 3);
    r.hit(1, 3);
    assert!(life(&r, 3) >= before);

    // A guild that ends leaves its castle.
    r.go(1, TOWN, Pos::new(150, 181));
    r.go(2, TOWN, Pos::new(150, 182));
    r.send(1, Packet::new(0x015b).l(knights).l(2).l(1002).text("The end", 40));
    let end = |name: &str| Packet::new(0x015d).text(name, 40);
    r.send(3, end("Knights"));
    r.send(1, end("Wrong"));
    assert_eq!(r.saved(1).character.guild, knights);
    r.screen(4);
    r.send(1, end("Knights"));
    r.wait(9000);
    r.sound();
    let story = r.story(1);
    assert_eq!(r.saved(1).character.guild, 0, "{story}");
    assert_eq!(r.castle("guild_id"), 0);
    assert_eq!([CASTLE, FIELD, TOWN].map(|scene| r.believes(scene, 1)), [0; 3]);
    assert!(r.monsters(CASTLE, GUARDIAN).is_empty());
    let told = r.screen(4).iter().filter(|p| p.windows(9).any(|w| w == b"abandoned")).count();
    assert_eq!(told, 1);
}

fn friends(ruleset: Ruleset) {
    const ADD: u16 = 0x0202;
    const ANSWER: u16 = 0x0208;
    const REMOVE: u16 = 0x0203;
    const ASKED: u16 = 0x0207;
    const RESULT: u16 = 0x0209;
    const GONE: u16 = 0x020a;
    const STATE: u16 = 0x0206;
    let mut r = Realm::new(ruleset);
    r.join(0, 1, &[]);
    r.join(1, 2, &[]);
    r.join(1, 3, &[]);
    let list = |r: &mut Realm, id: u32| -> Vec<i64> {
        r.keep(id);
        let friends = r.saved(id).status["character"]["friends"].clone();
        friends.as_array().into_iter().flatten().filter_map(|f| f.get("char_id")?.as_i64()).collect()
    };
    // Nobody of that name, oneself, and an answer nobody asked for.
    r.screen(1);
    r.send(1, Packet::new(ADD).text("Nobody", 24));
    r.send(1, Packet::new(ADD).text("Player1", 24));
    assert!(r.heard(1, 0x008e).len() == 1);
    r.send(2, Packet::new(ANSWER).l(1).l(1001).l(1));
    r.check();
    assert_eq!((list(&mut r, 1), list(&mut r, 2)), (vec![], vec![]));
    // Refused.
    r.screen(2);
    r.send(1, Packet::new(ADD).text("Player2", 24));
    let asked = r.heard(2, ASKED);
    assert_eq!((long(&asked[0], 2), long(&asked[0], 6)), (1, 1001));
    r.screen(1);
    r.send(2, Packet::new(ANSWER).l(1).l(1001).l(0));
    assert_eq!(r.heard(1, RESULT)[0][2], 1);
    assert_eq!((list(&mut r, 1), list(&mut r, 2)), (vec![], vec![]));
    // Accepted, by one on another map and one on the same.
    r.send(1, Packet::new(ADD).text("Player2", 24));
    r.send(2, Packet::new(ANSWER).l(1).l(1001).l(1));
    r.check();
    assert_eq!(r.heard(1, RESULT)[0][2], 0);
    r.send(2, Packet::new(ADD).text("Player3", 24));
    r.send(3, Packet::new(ANSWER).l(2).l(1002).l(1));
    r.check();
    assert_eq!((list(&mut r, 1), list(&mut r, 2)), (vec![1002], vec![1001, 1003]));
    assert_eq!(list(&mut r, 3), [1002]);

    // They hear when one goes and comes back; so does who comes back.
    r.screen(1);
    r.quit(2);
    let state =
        |r: &mut Realm, id: u32| -> Vec<(u32, u8)> { r.heard(id, STATE).iter().map(|p| (long(p, 6), p[10])).collect() };
    assert_eq!(state(&mut r, 1), [(1002, 1)]);
    r.back(0, 2);
    r.check();
    assert_eq!(state(&mut r, 1), [(1002, 0)]);
    let mut there = state(&mut r, 2);
    there.sort_unstable();
    there.dedup();
    assert_eq!(there, [(1001, 0), (1003, 0)]);
    // A walk to another map is no news.
    r.travel(2);
    assert_eq!(state(&mut r, 1), []);

    // Removed on both sides, also of one who is offline.
    r.screen(2);
    r.send(1, Packet::new(REMOVE).l(2).l(1002));
    r.check();
    assert_eq!(r.heard(2, GONE).len(), 1);
    assert_eq!((list(&mut r, 1), list(&mut r, 2)), (vec![], vec![1003]));
    r.quit(3);
    r.send(2, Packet::new(REMOVE).l(3).l(1003));
    let mut r = r.restart(ruleset);
    r.back(0, 3);
    r.back(0, 2);
    r.check();
    assert_eq!((list(&mut r, 2), list(&mut r, 3)), (vec![], vec![]));
}

/// Oppositions, alliances, the notice, positions and the emblem.
fn councils(ruleset: Ruleset) {
    const RELATIONS: u16 = 0x014c;
    let mut r = Realm::new(ruleset);
    for id in 1..=4 {
        r.join(0, id, &[(EMPERIUM_ITEM, 1)]);
    }
    r.join(1, 5, &[]);
    let knights = r.guild("Knights", &[1, 2]);
    let rogues = r.guild("Rogues", &[3, 4]);
    // The members are elsewhere, each alone among strangers.
    r.travel(2);
    r.travel(4);
    r.check();
    let relations = |r: &Realm, guild: u32| -> Vec<(i64, i64)> {
        let record = &r.database.records[&("guild".to_owned(), guild)];
        let data: serde_json::Value = serde_json::from_str(record.data.as_deref().unwrap()).unwrap();
        let all = data["alliance"].as_array().into_iter().flatten();
        let of = |a: &serde_json::Value| {
            Some((a.get("guild_id")?.as_i64()?, a.get("opposition").and_then(serde_json::Value::as_i64).unwrap_or(0)))
        };
        all.filter_map(of).filter(|(id, _)| *id != 0).collect()
    };
    let shown = |r: &mut Realm, id: u32| -> Vec<(u32, u32)> {
        let last = r.heard(id, RELATIONS).pop();
        last.map(|p| p[4..].chunks(32).map(|c| (long(c, 0), long(c, 4))).collect()).unwrap_or_default()
    };
    // Only leaders ask, and only leaders answer.
    r.travel(4);
    r.send(4, Packet::new(0x0170).l(1).l(4).l(1004));
    assert!(r.heard(1, 0x0171).is_empty());
    r.travel(4);
    // Refused, then accepted.
    let ask = || Packet::new(0x0170).l(3).l(1).l(1001);
    r.send(1, ask());
    assert_eq!(long(&r.heard(3, 0x0171)[0], 2), 1);
    r.send(3, Packet::new(0x0172).l(1).l(0));
    assert_eq!(r.heard(1, 0x0173)[0][2], 3);
    r.send(1, ask());
    [2, 4].iter().for_each(|id| drop(r.screen(*id)));
    r.send(3, Packet::new(0x0172).l(1).l(1));
    r.check();
    assert_eq!(r.heard(1, 0x0173)[0][2], 2);
    assert_eq!((shown(&mut r, 2), shown(&mut r, 4)), (vec![(0, rogues)], vec![(0, knights)]));
    // Allies hear each other across maps, once they use the channel.
    let ally = |text: &str| Packet::new(0x0096).text("#ally", 24).text(text, text.len()).sized();
    r.send(4, ally("hello"));
    [1, 2, 3, 4].iter().for_each(|id| drop(r.screen(*id)));
    r.send(1, ally("friends"));
    r.check();
    let heard = r.heard(4, 0x02c1);
    assert!(heard.len() == 1 && heard[0].windows(7).any(|w| w == b"friends"), "{}", r.story(1));
    assert!(!r.sees(2, "friends"));
    // An end to it, by leaders only.
    r.send(2, Packet::new(0x0183).l(rogues).l(0));
    assert_eq!(shown(&mut r, 2), []);
    r.send(1, Packet::new(0x0183).l(rogues).l(0));
    r.check();
    assert_eq!(r.heard(2, RELATIONS).last().map(Bytes::len), Some(4), "{}", r.story(1));
    // An enemy needs not agree.
    r.send(1, Packet::new(0x0180).l(3));
    r.check();
    assert_eq!(shown(&mut r, 2), [(1, rogues)]);
    assert_eq!(shown(&mut r, 4), []);

    // The notice, which only the leader writes.
    let notice = |text: &str| Packet::new(0x016e).l(knights).text("Tonight", 60).text(text, 120);
    r.screen(2);
    r.send(2, notice("we lose"));
    r.send(3, notice("we lose"));
    assert!(!r.sees(2, "we lose"));
    r.send(1, notice("we win"));
    r.check();
    assert!(r.heard(2, 0x016f)[0].windows(6).any(|w| w == b"we win"));
    // A position of the leader's making, with the right to invite.
    let position = |mode: u32| Packet::new(0x0161).l(5).l(mode).l(5).l(10).text("Herald", 24).sized();
    let place = |at: u32| Packet::new(0x0155).l(2).l(1002).l(at).sized();
    let invite = |id: u32| Packet::new(0x0916).text(&format!("Player{id}"), 24);
    r.send(2, position(0x11));
    r.send(2, place(5));
    r.send(2, invite(5));
    assert!(r.heard(5, 0x016a).is_empty());
    r.send(1, position(0x11));
    r.send(1, place(5));
    r.check();
    assert!(r.sees(2, "Herald"));
    r.send(2, invite(5));
    r.check();
    assert_eq!(long(&r.heard(5, 0x016a)[0], 2), knights);
    r.send(5, Packet::new(0x016b).l(knights).l(1));
    r.check();
    assert_eq!(r.saved(5).character.guild, knights);

    // A picture of 24 by 24, which only the leader may change.
    let mut bitmap = b"BM".to_vec();
    bitmap
        .extend([1782_u32, 0, 54, 40, 24, 24, 24 << 16 | 1, 0, 1728, 0, 0, 0, 0].iter().flat_map(|n| n.to_le_bytes()));
    bitmap.resize(1782, 0x55);
    let mut packed = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    packed.write_all(&bitmap).unwrap();
    let packed = packed.finish().unwrap();
    let emblem = |data: &[u8]| {
        let mut packet = Packet::new(0x0153);
        packet.0.extend(data);
        packet.sized()
    };
    // A stranger next to the member sees it, and so does who arrives later.
    r.travel(3);
    [2, 3].iter().for_each(|id| drop(r.screen(*id)));
    r.send(2, emblem(&packed));
    r.send(1, emblem(b"no picture at all"));
    r.check();
    assert_eq!(r.saved(2).character.emblem, 0);
    r.send(1, emblem(&packed));
    r.check();
    let got = r.heard(2, 0x0152);
    assert!(got[0].ends_with(&packed) && long(&got[0], 4) == knights);
    assert_eq!([1, 2, 5].map(|id| r.saved(id).character.emblem), [1; 3]);
    let changed = |r: &mut Realm, id: u32| -> Vec<(u32, u32, u32)> {
        let mut all: Vec<_> = r.heard(id, 0x0b47).iter().map(|p| (long(p, 10), long(p, 2), long(p, 6))).collect();
        all.sort_unstable();
        all
    };
    let seen = changed(&mut r, 3);
    assert!(seen.contains(&(2, knights, 1)) && seen.contains(&(5, knights, 1)), "{seen:?}");
    r.send(3, Packet::new(0x0151).l(knights));
    r.check();
    assert!(r.heard(3, 0x0152)[0].ends_with(&packed));
    // Newer clients keep the picture elsewhere and only tell its version.
    r.send(2, Packet::new(0x0b46).l(knights).l(9));
    r.send(3, Packet::new(0x0b46).l(knights).l(9));
    r.check();
    assert_eq!(changed(&mut r, 3), []);
    r.send(1, Packet::new(0x0b46).l(knights).l(7));
    r.check();
    let seen = changed(&mut r, 3);
    assert!(seen.contains(&(2, knights, 7)), "{seen:?}");
    assert_eq!(r.saved(2).character.emblem, 7);

    // Who has the right expels; nobody expels the leader.
    let expel = |id: u32| Packet::new(0x015b).l(knights).l(id).l(id + 1000).text("Traitor", 40);
    r.send(5, expel(2));
    r.send(2, expel(1));
    r.check();
    assert_eq!([1, 2].map(|id| r.saved(id).character.guild), [knights; 2]);
    r.send(2, expel(5));
    r.check();
    assert_eq!(r.saved(5).character.guild, 0);
    assert!(r.sees(5, "Traitor"));
    // One who is offline.
    r.quit(2);
    r.send(1, expel(2));
    let mut r = r.restart(ruleset);
    assert_eq!((relations(&r, knights), relations(&r, rogues)), (vec![(i64::from(rogues), 1)], vec![]));
    for id in [1, 2, 3] {
        r.back(0, id);
    }
    r.check();
    assert_eq!([1, 2].map(|id| r.saved(id).character.guild), [knights, 0]);
    assert_eq!(r.saved(1).character.emblem, 7);
    assert!(r.sees(1, "we win"));
}

/// Emblems are bytes of all kinds, which must stay as they are on the way
/// through all maps and the database.
fn emblems(ruleset: Ruleset) {
    let mut r = Realm::new(ruleset);
    r.join(0, 1, &[(EMPERIUM_ITEM, 1)]);
    r.join(1, 2, &[]);
    let knights = r.guild("Knights", &[1]);
    let mut bitmap = b"BM".to_vec();
    bitmap
        .extend([1782_u32, 0, 54, 40, 24, 24, 24 << 16 | 1, 0, 1728, 0, 0, 0, 0].iter().flat_map(|n| n.to_le_bytes()));
    bitmap.extend((0..1728_u32).map(|n| (n * n % 251) as u8));
    // Without compression the zeros of the picture are in the packet.
    let mut packed = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::none());
    packed.write_all(&bitmap).unwrap();
    let packed = packed.finish().unwrap();
    assert!(packed.iter().filter(|b| **b == 0).count() > 20);
    let mut upload = Packet::new(0x0153);
    upload.0.extend(&packed);
    r.screen(1);
    r.send(1, upload.sized());
    r.check();
    let picture = |r: &mut Realm, id: u32| r.heard(id, 0x0152).pop().map(|p| p[12..].to_vec());
    assert!(picture(&mut r, 1).unwrap() == packed, "after the upload");
    let ask = || Packet::new(0x0151).l(knights);
    // To a member on another map that did not know the guild.
    r.send(1, Packet::new(0x0916).text("Player2", 24));
    r.send(2, Packet::new(0x016b).l(knights).l(1));
    r.screen(2);
    r.send(2, ask());
    assert!(picture(&mut r, 2).unwrap() == packed, "on another map");
    let mut r = r.restart(ruleset);
    r.back(1, 1);
    r.screen(1);
    r.send(1, ask());
    r.check();
    assert!(picture(&mut r, 1).unwrap() == packed, "after a restart");

    // Bytes that came from rAthena's database are kept as a text.
    r.quit(1);
    let record = r.database.records.get_mut(&("guild".to_owned(), knights)).unwrap();
    let mut data: serde_json::Value = serde_json::from_str(record.data.as_deref().unwrap()).unwrap();
    data["emblem_data"] = "x\u{9c}\0\u{ff}\0A".into();
    data["emblem_len"] = 6.into();
    record.data = Some(data.to_string().into());
    let mut r = Realm::restarted(ruleset, std::mem::take(&mut r.database));
    r.back(0, 1);
    r.screen(1);
    r.send(1, ask());
    r.check();
    assert_eq!(picture(&mut r, 1).unwrap(), [0x78, 0x9c, 0, 0xff, 0, 0x41]);
}

/// Invitations by name to players on other maps.
fn invitations(ruleset: Ruleset) {
    let mut r = Realm::new(ruleset);
    r.join(0, 1, &[(EMPERIUM_ITEM, 1)]);
    for id in 2..=4 {
        r.join(1, id, &[]);
    }
    let party = |id: u32| Packet::new(0x02c4).text(&format!("Player{id}"), 24);
    let answer = |r: &mut Realm| -> Vec<u32> { r.heard(1, 0x02c5).iter().map(|p| long(p, 26)).collect() };
    r.send(1, Packet::new(0x00f9).text("Friends", 24));
    let friends = r.saved(1).character.party;
    r.send(1, party(2));
    r.check();
    let asked = r.heard(2, 0x02c6);
    assert!(long(&asked[0], 2) == friends && asked[0][6..].starts_with(b"Friends"));
    // Another cannot ask in between, and an answer to nobody is none.
    r.send(3, Packet::new(0x02c7).l(friends).b(1));
    assert_eq!(r.saved(3).character.party, 0);
    r.send(2, Packet::new(0x02c7).l(friends).b(0));
    r.check();
    assert_eq!((answer(&mut r), r.saved(2).character.party), (vec![1], 0));
    r.send(1, party(2));
    r.send(2, Packet::new(0x02c7).l(friends).b(1));
    r.check();
    assert_eq!(r.saved(2).character.party, friends);
    assert_eq!(answer(&mut r), [2]);
    // One who has a party, one who is not there, and one who may not ask.
    r.send(1, party(2));
    r.send(1, party(9));
    r.check();
    assert_eq!(answer(&mut r), [0, 7]);
    r.screen(1);
    r.travel(3);
    r.send(2, party(3));
    assert!(r.heard(3, 0x02c6).is_empty());
    r.travel(3);

    let guild = |id: u32| Packet::new(0x0916).text(&format!("Player{id}"), 24);
    let answer = |r: &mut Realm| -> Vec<u8> { r.heard(1, 0x0169).iter().map(|p| p[2]).collect() };
    let knights = r.guild("Knights", &[1]);
    r.send(1, guild(3));
    r.check();
    assert_eq!(long(&r.heard(3, 0x016a)[0], 2), knights);
    r.send(3, Packet::new(0x016b).l(knights).l(0));
    assert_eq!((answer(&mut r), r.saved(3).character.guild), (vec![1], 0));
    r.send(1, guild(3));
    r.send(3, Packet::new(0x016b).l(knights).l(1));
    r.check();
    assert_eq!((answer(&mut r), r.saved(3).character.guild), (vec![2], knights));
    r.send(1, guild(3));
    r.check();
    assert_eq!(answer(&mut r), [0]);
    r.send(2, guild(4));
    assert!(r.heard(4, 0x016a).is_empty());
}

fn clans(ruleset: Ruleset) {
    const CLAN: u16 = 0x098a;
    const COUNT: u16 = 0x0988;
    const LEFT: u16 = 0x0989;
    let mut r = Realm::new(ruleset);
    r.join(0, 1, &[]);
    r.join(1, 2, &[]);
    r.join(1, 3, &[]);
    let count = |r: &mut Realm, id: u32| r.heard(id, COUNT).last().map(|p| p[2]);
    let say = |id: u32, text: &str| {
        let text = format!("Player{id} : {text}");
        Packet::new(0x098d).text(&text, text.len()).sized()
    };
    let strength = |r: &mut Realm, id: u32| r.saved(id).character.max_hp;
    let before = strength(&mut r, 1);
    r.screen(1);
    r.run(1, "clan_join(1); sc_start2 SC_SWORDCLAN, INFINITE_TICK, 0, 1;");
    r.check();
    let got = r.screen(1);
    assert!(got.iter().any(|p| command(p) == CLAN && p.windows(5).any(|w| w == b"Sword")), "{got:?}");
    assert!(got.iter().any(|p| command(p) == COUNT && p[2] == 1));
    assert!(strength(&mut r, 1) > before);
    r.run(2, "clan_join(1);");
    r.check();
    assert_eq!((count(&mut r, 1), count(&mut r, 2)), (Some(2), Some(2)));
    // One clan at a time, and none next to a guild.
    r.run(2, "clan_join(2);");
    assert!(r.heard(2, CLAN).is_empty());

    // They talk across maps, others hear nothing.
    r.screen(3);
    r.send(1, say(1, "for glory"));
    r.send(3, say(3, "me too"));
    r.check();
    let heard = r.heard(2, 0x098e);
    assert_eq!(heard.len(), 1, "{} {:?}", r.story(1), r.scenes[0].map.game.problems());
    assert!(heard[0].windows(9).any(|w| w == b"for glory"));
    assert!(!r.sees(3, "for glory") && !r.sees(1, "me too"));
    // A walk to another map changes no count.
    r.travel(2);
    r.travel(2);
    r.check();

    assert_eq!(count(&mut r, 2), Some(2));
    r.screen(1);
    r.quit(2);
    assert_eq!(count(&mut r, 1), Some(1));

    // Both are still in it after a restart, until one leaves.
    let mut r = r.restart(ruleset);
    r.back(0, 1);
    r.back(1, 2);
    r.check();
    assert_eq!(count(&mut r, 1), Some(2));
    r.run(2, "clan_leave();");
    r.check();
    assert_eq!(r.heard(2, LEFT).len(), 1);
    assert_eq!(count(&mut r, 1), Some(1));
    r.run(2, "clan_join(2);");
    r.check();
    assert_eq!((count(&mut r, 1), count(&mut r, 2)), (None, Some(1)));

    // Who stays away for two weeks is a member no longer.
    let mut r = r.restart(ruleset);
    let record = r.database.records.get_mut(&("clan_member".to_owned(), 1001)).unwrap();
    let mut data: serde_json::Value = serde_json::from_str(record.data.as_deref().unwrap()).unwrap();
    data["seen"] = (data["seen"].as_i64().unwrap() - 15 * 24 * 3600).into();
    record.data = Some(data.to_string().into());
    let mut r = Realm::restarted(ruleset, std::mem::take(&mut r.database));
    r.back(0, 1);
    r.back(0, 2);
    r.check();
    assert_eq!(r.heard(1, LEFT).len(), 1);
    assert_eq!(strength(&mut r, 1), before);
    r.send(1, say(1, "hello"));
    assert!(r.heard(1, 0x098e).is_empty());
    let got = r.screen(2);
    assert!(got.iter().any(|p| command(p) == COUNT && p[2] == 1) && got.iter().all(|p| command(p) != LEFT));
}

/// Clients play the effect of a new level whenever they are told their level.
fn levels(ruleset: Ruleset) {
    const LEVELS: [u16; 2] = [11, 55];
    let mut r = Realm::new(ruleset);
    r.join(0, 1, &[]);
    let told = |r: &mut Realm| -> Vec<(u16, u32)> {
        let all = r.heard(1, 0x00b0);
        let all = all.iter().map(|p| (u16::from_le_bytes([p[2], p[3]]), long(p, 4)));
        all.filter(|(what, _)| LEVELS.contains(what)).collect()
    };
    assert_eq!(told(&mut r), []);
    r.travel(1);
    assert!(!r.heard(1, 0x0091).is_empty() || r.scene_of(1) == 1);
    r.travel(1);
    assert_eq!(told(&mut r), []);
    r.run(1, "BaseLevel += 1;");
    assert_eq!(told(&mut r).len(), 1);
    r.check();
}

/// Owners of channels on one map rule over those on another.
fn owners(ruleset: Ruleset) {
    let mut r = Realm::new(ruleset);
    // Only those who may do more can delete a channel.
    let saved = Saved { group: crate::pc::ADMIN, ..Realm::new_player(1, &[]) };
    r.enter(0, saved);
    r.join(1, 2, &[]);
    r.join(0, 3, &[]);
    let say = |text: &str| Packet::new(0x0096).text("#mine", 24).text(text, text.len() + 1).sized();
    let at = |r: &mut Realm, id: u32, text: &str| {
        let line = format!("Player{id} : @channel {text}");
        r.send(id, Packet::new(0x00f3).text(&line, line.len() + 1).sized());
        r.check();
    };
    at(&mut r, 1, "create #mine");
    r.send(2, say("one"));
    r.wait(5000);
    let story = r.story(1);
    assert!(story.contains("one"), "{story}");
    r.send(3, say("two"));
    r.wait(5000);
    // Who does not own it can do nothing.
    at(&mut r, 2, "ban #mine Player3");
    at(&mut r, 2, "kick #mine Player1");
    r.screen(1);
    r.send(3, say("three"));
    r.wait(5000);
    assert!(r.sees(1, "three"));
    // A kick lets one come back, a ban does not.
    r.screen(2);
    at(&mut r, 1, "kick #mine Player2");
    r.screen(2);
    r.send(3, say("four"));
    r.wait(5000);
    assert!(!r.sees(2, "four"));
    r.send(2, say("five"));
    r.wait(5000);
    assert!(r.sees(1, "five"));
    at(&mut r, 1, "ban #mine Player2");
    assert!(r.sees(1, "is banned"));
    r.screen(3);
    r.send(2, say("six"));
    r.wait(5000);
    // Not even from another map.
    r.travel(2);
    r.send(2, say("seven"));
    r.wait(5000);
    let story = r.story(3);
    assert!(!story.contains("six") && !story.contains("seven"), "{story}");
    r.travel(2);
    at(&mut r, 1, "unban #mine Player2");
    r.send(2, say("eight"));
    r.wait(5000);
    assert!(r.sees(3, "eight"));
    // Colours and options are the same on all maps.
    at(&mut r, 1, "setcolor #mine Red");
    let colors = |r: &mut Realm, id: u32| -> Vec<u32> { r.heard(id, 0x02c1).iter().map(|p| long(p, 8)).collect() };
    r.send(2, say("nine"));
    r.wait(5000);
    let (here, there) = (colors(&mut r, 1), colors(&mut r, 2));
    assert!(!here.is_empty() && here.last() == there.last(), "{here:?} {there:?}");
    // The end of it is the end everywhere.
    at(&mut r, 1, "delete #mine");
    r.send(2, say("ten"));
    r.check();
    assert!(!r.sees(1, "ten") && !r.sees(3, "ten"));
}

/// Words to "NPC:name" start its `OnWhisperGlobal`.
fn oracles(ruleset: Ruleset) {
    let mut land = land(ruleset);
    let mut r = land.as_mut().unwrap().open(Database::default());
    r.enter(TOWN, warrior(1, &[]));
    r.enter(FIELD, warrior(2, &[]));
    let whisper = |to: &str, text: &str| Packet::new(0x0096).text(to, 24).text(text, text.len() + 1).sized();
    for id in [1, 2] {
        r.screen(id);
        r.send(id, whisper("NPC:Oracle", "red#blue"));
        r.sound();
        let story = r.story(id);
        let p: Vec<_> = r.scenes[0].map.game.problems().into_iter().filter(|p| p.0.contains("racle")).collect();
        assert!(story.contains("red and blue"), "{story} {p:?}");
    }
    // Others only tell that nobody is there.
    r.send(1, whisper("NPC:Nobody", "red"));
    r.sound();
    assert_eq!(r.heard(1, 0x09df)[0][2], 1);
}

macro_rules! in_both {
    ($($name:ident: $renewal:ident $pre:ident,)*) => { $(
        #[test] fn $renewal() { on_map_thread(|| $name(Ruleset::Renewal)); }
        #[test] fn $pre() { on_map_thread(|| $name(Ruleset::PreRenewal)); }
    )* };
}
in_both! {
    siege: siege_renewal siege_pre_renewal,
    lords: lords_renewal lords_pre_renewal,
    friends: friends_renewal friends_pre_renewal,
    councils: councils_renewal councils_pre_renewal,
    emblems: emblems_renewal emblems_pre_renewal,
    invitations: invitations_renewal invitations_pre_renewal,
    clans: clans_renewal clans_pre_renewal,
    levels: levels_renewal levels_pre_renewal,
    owners: owners_renewal owners_pre_renewal,
    oracles: oracles_renewal oracles_pre_renewal,
}
