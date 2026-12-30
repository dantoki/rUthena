//! Two maps and the hub in one thread: what players of different maps share.

use std::collections::BTreeMap;
use std::sync::mpsc::{Receiver as Inbox, channel};
use std::sync::{Arc, Mutex};

use rusthena_cpp::Value;
use rusthena_data::Ruleset;
use rusthena_protocol::client::MapRequest;
use rusthena_protocol::server::{Character, Vanish};
use rusthena_protocol::{Bytes, Pos};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use super::command::Goal;
use super::tests::{MAP, SWORDMAN, Scene, TOWN, all, game, on_map_thread};
use super::{Castles, Hub, Message, Outside, Person, Sales, Stocks, To};
use crate::Packets;
use crate::map::{Effect, Order};
use crate::pc::{Saved, Skill, Stack};
use crate::worker::{Changes, Exits, Record, WorldEvent};

/// What a client would send.
pub(super) struct Packet(pub Vec<u8>);

impl Packet {
    pub fn new(command: u16) -> Self {
        Self(command.to_le_bytes().to_vec())
    }

    pub fn b(mut self, value: u8) -> Self {
        self.0.push(value);
        self
    }

    pub fn w(mut self, value: u16) -> Self {
        self.0.extend(value.to_le_bytes());
        self
    }

    pub fn l(mut self, value: u32) -> Self {
        self.0.extend(value.to_le_bytes());
        self
    }

    pub fn text(mut self, text: &str, length: usize) -> Self {
        let end = self.0.len() + length;
        self.0.extend(text.bytes());
        self.0.resize(end, 0);
        self
    }

    /// Writes the length behind the command.
    pub fn sized(mut self) -> Self {
        let length = self.0.len() as u16 + 2;
        self.0.splice(2..2, length.to_le_bytes());
        self
    }
}

type Said = Arc<Mutex<(Vec<(To, Bytes)>, Vec<Record>)>>;

struct Notes(Said);

impl Outside for Notes {
    fn answer(&self, to: To, packet: Bytes) {
        self.0.lock().unwrap().0.push((to, packet));
    }

    fn save(&self, changes: Changes) {
        self.0.lock().unwrap().1.extend(changes.records);
    }
}

fn count_in(data: &serde_json::Value, item: u32) -> u32 {
    match data {
        serde_json::Value::Array(list) => list.iter().map(|v| count_in(v, item)).sum(),
        serde_json::Value::Object(fields) if fields.get("nameid").is_some_and(|id| *id == item) => {
            fields["amount"].as_u64().unwrap() as u32
        }
        serde_json::Value::Object(fields) => fields.values().map(|v| count_in(v, item)).sum(),
        _ => 0,
    }
}

/// What the database would hold.
#[derive(Default)]
pub(super) struct Database {
    pub players: BTreeMap<u32, Saved>,
    pub records: BTreeMap<(String, u32), Record>,
}

impl Database {
    pub fn count(&self, item: u32) -> u32 {
        let own = self.players.values().flat_map(|p| [&p.inventory, &p.cart, &p.storage]).flatten().flatten();
        let own: u32 = own.filter(|s| s.item == item).map(|s| u32::from(s.amount)).sum();
        let kinds = ["guild_storage", "mail", "auction"];
        let others =
            self.records.values().filter(|r| kinds.contains(&r.kind.as_str())).filter_map(|r| r.data.as_deref());
        own + others.map(|text| count_in(&serde_json::from_str(text).unwrap(), item)).sum::<u32>()
    }

    fn keep(&mut self, record: Record) {
        let key = (record.kind.clone(), record.id);
        if record.data.is_some() {
            self.records.insert(key, record)
        } else {
            self.records.remove(&key)
        };
    }
}

pub(super) struct Realm {
    pub scenes: Vec<Scene>,
    pub hub: Hub,
    inbox: Inbox<Message>,
    pub events: UnboundedReceiver<WorldEvent>,
    said: Said,
    pub database: Database,
    /// The characters of each transaction so far.
    pub saves: Vec<Vec<u32>>,
    /// Counts all items of a kind after each transaction, wherever they are.
    pub watched: Option<(u32, Vec<u32>)>,
    pub screens: BTreeMap<u32, Packets>,
}

impl Realm {
    pub fn new(ruleset: Ruleset) -> Self {
        Self::restarted(ruleset, Database::default())
    }

    /// A server that finds this database.
    pub fn restarted(ruleset: Ruleset, database: Database) -> Self {
        Self::with(vec![Scene::on(MAP, ruleset, &[]), Scene::on(TOWN, ruleset, &[])], database)
    }

    pub fn with(mut scenes: Vec<Scene>, database: Database) -> Self {
        let (to_hub, inbox) = channel();
        let (to_events, events) = unbounded_channel();
        let records: Vec<Record> = database.records.values().cloned().collect();
        let exits = Arc::new(Exits {
            events: crate::metrics::Events::new(to_events),
            hub: Some(to_hub),
            castles: Castles::of(&records),
            stocks: Stocks::of(&records),
            battlegrounds: Default::default(),
            vendors: Default::default(),
            sales: Sales::of(&records),
        });
        scenes.iter_mut().for_each(|s| s.map.exits = Some(exits.clone()));
        let said = Said::default();
        let rules = scenes[0].map.game.rules.clone().unwrap();
        let people = database.players.values().map(|p| Person::of(&p.character)).collect();
        let hub = Hub::new(&rules, records, people, Box::new(Notes(said.clone())));
        let mut realm = Self {
            scenes,
            hub,
            inbox,
            events,
            said,
            database,
            saves: Vec::new(),
            watched: None,
            screens: BTreeMap::new(),
        };
        realm.settle();
        realm
    }

    /// Lets the messages between maps, hub and database arrive.
    pub fn settle(&mut self) {
        loop {
            let mut quiet = true;
            let effects: Vec<Effect> =
                self.scenes.iter_mut().flat_map(|s| std::mem::take(&mut s.map.effects)).collect();
            for effect in effects {
                match effect {
                    Effect::Everywhere { rule, numbers, text } => {
                        self.scenes.iter_mut().for_each(|s| s.map.run_everywhere(&rule, numbers, &text, s.now));
                    }
                    Effect::Group { kind, group, from, packet } => {
                        let others = self.scenes.iter().filter(|s| s.map.name != from);
                        others.flat_map(|s| s.map.members(kind, group)).for_each(|p| p.send(packet.clone()));
                    }
                    Effect::Everyone(packet) => {
                        self.scenes.iter().flat_map(|s| s.map.players()).for_each(|p| p.send(packet.clone()));
                    }
                    Effect::Order { map, order } => self.order(&map, order),
                    Effect::EventAll(label) => self.event_all(&label),
                    Effect::Errand(errand) => {
                        for scene in &mut self.scenes {
                            let here = match &errand.goal {
                                Goal::Everywhere => scene.map.name != errand.from,
                                Goal::Map(map) => scene.map.name == *map,
                                Goal::Player(id) => scene.map.players.contains_key(id),
                            };
                            if here {
                                scene.map.run_errand((*errand).clone(), scene.now);
                            }
                        }
                    }
                    Effect::Answer(to, reply) => {
                        for scene in &mut self.scenes {
                            let wanted = to.player.is_some_and(|id| scene.map.players.contains_key(&id))
                                || scene.map.name == to.map;
                            if wanted && scene.map.answered(to.ticket, reply.clone()).is_none() {
                                scene.map.run_events(scene.now);
                                break;
                            }
                        }
                    }
                    Effect::Warp { account_id, map, pos } => {
                        if let Some(to) = self.scenes.iter().position(|s| s.map.name == map) {
                            self.go(account_id, to, pos);
                        }
                    }
                    _ => continue,
                }
                quiet = false;
            }
            while let Ok(message) = self.inbox.try_recv() {
                self.hub.handle(message);
                quiet = false;
            }
            self.hub.finish();
            let (answers, records) = std::mem::take(&mut *self.said.lock().unwrap());
            records.into_iter().for_each(|r| self.database.keep(r));
            for (to, packet) in answers {
                quiet = false;
                if let To::Map(map) = to
                    && self.scenes.iter().all(|s| s.map.number() != Some(map))
                {
                    self.hub.handle(Message::Missed(packet));
                    continue;
                }
                for scene in &mut self.scenes {
                    let number = scene.map.number().unwrap();
                    match to {
                        To::Map(map) if map == number => scene.map.hub_answer(&packet, true, scene.now),
                        To::AllBut(map) if map != number => scene.map.hub_answer(&packet, false, scene.now),
                        _ => {}
                    }
                }
            }
            while let Ok(event) = self.events.try_recv() {
                let WorldEvent::Save(changes) = event else { continue };
                changes.records.into_iter().for_each(|r| self.database.keep(r));
                self.saves.push(changes.players.iter().map(|p| p.character.id).collect());
                for player in changes.players {
                    self.database.players.insert(player.character.id, player);
                }
                if let Some((item, counts)) = &mut self.watched {
                    counts.push(self.database.count(*item));
                }
            }
            if quiet {
                return;
            }
        }
    }

    fn order(&mut self, map: &str, order: Order) {
        if let Some(scene) = self.scenes.iter_mut().find(|s| s.map.name == map) {
            scene.map.order(order, scene.now);
        }
    }

    /// Runs a label on every NPC that has it.
    pub fn event_all(&mut self, label: &str) {
        let game = self.scenes[0].map.game.clone();
        for (npc, label) in game.npcs.listeners(label) {
            self.order(&npc.map, Order::Event { npc: npc.id, label });
        }
    }

    pub fn wait(&mut self, ms: u64) {
        for _ in 0..ms.div_ceil(100) {
            self.scenes.iter_mut().for_each(|s| s.wait(100));
            self.settle();
        }
    }

    pub fn new_player(id: u32, items: &[(u32, u16)]) -> Saved {
        let character = Character {
            id: id + 1000,
            account_id: id,
            name: format!("Player{id}").into_bytes(),
            hp: 5000,
            sp: 500,
            job: SWORDMAN,
            base_level: 90,
            job_level: 50,
            zeny: 1_000_000,
            stats: [90, 50, 50, 50, 50, 20],
            ..Character::default()
        };
        let items = items.iter().map(|(id, amount)| Some(Stack::new(*id, *amount)));
        // Basic skill, which allows trades and parties.
        let skills = vec![Skill { id: 1, level: 9, flag: 0 }];
        // With `@autotrade` and `@channel`.
        let group = 1;
        let pos = Pos::new(50, 50 + id as u16);
        Saved { character, pos, group, inventory: items.collect(), skills, ..Saved::default() }
    }

    pub fn enter(&mut self, scene: usize, saved: Saved) {
        let id = saved.character.account_id;
        let person = Person::of(&saved.character);
        let screen = self.scenes[scene].join_as(saved);
        self.arrived(scene, person);
        self.screens.insert(id, screen);
        self.wait(100);
    }

    fn arrived(&self, scene: usize, person: Person) {
        let map = &self.scenes[scene].map;
        map.exits.as_ref().unwrap().hub(Message::Arrived { person, map: map.number().unwrap() });
    }

    /// Takes a player to a place on any map.
    pub fn go(&mut self, id: u32, to: usize, pos: Pos) {
        let scene = self.scene_of(id);
        let mut player = self.scenes[scene].map.leave(id, Vanish::Teleported).unwrap();
        player.saved.pos = pos;
        let person = Person::of(&player.saved.character);
        let there = &mut self.scenes[to];
        there.map.enter(player, there.now);
        there.request(id, MapRequest::Loaded);
        self.arrived(to, person);
    }

    pub fn join(&mut self, scene: usize, id: u32, items: &[(u32, u16)]) {
        self.enter(scene, Self::new_player(id, items));
    }

    /// What a variable of all maps holds.
    pub fn number(&self, name: &str) -> i64 {
        let var = rusthena_script::VarRef::named(name, 0, 0);
        self.scenes[0].map.game.temp_vars().get(var).as_int()
    }

    pub fn text(&self, name: &str) -> String {
        let var = rusthena_script::VarRef::named(name, 0, 0);
        self.scenes[0].map.game.temp_vars().get(var).as_text().to_string()
    }

    pub fn scene_of(&self, id: u32) -> usize {
        self.scenes.iter().position(|s| s.map.players.contains_key(&id)).unwrap()
    }

    pub fn quit(&mut self, id: u32) {
        let scene = self.scene_of(id);
        let Scene { map, now, .. } = &mut self.scenes[scene];
        map.farewell(id, *now);
        let player = map.leave(id, Vanish::LoggedOut).unwrap();
        map.exits.as_ref().unwrap().hub(Message::Left(Person::of(&player.saved.character)));
        self.settle();
        self.database.players.insert(player.saved.character.id, player.saved);
    }

    pub fn travel(&mut self, id: u32) {
        let scene = self.scene_of(id);
        let pos = self.saved(id).pos;
        self.go(id, 1 - scene, pos);
        self.wait(100);
    }

    pub fn back(&mut self, scene: usize, id: u32) {
        let mut saved = self.database.players[&(id + 1000)].clone();
        // The database does not have it, and it tells a login from a new map.
        saved.session = Default::default();
        self.enter(scene, saved);
    }

    /// Ends the server and starts it with what it saved.
    pub fn restart(mut self, ruleset: Ruleset) -> Self {
        let ids: Vec<u32> = self.screens.keys().copied().collect();
        for id in ids {
            if self.scenes.iter().any(|s| s.map.players.contains_key(&id)) {
                self.quit(id);
            }
        }
        self.hub.save();
        self.settle();
        self.check();
        Self::restarted(ruleset, self.database)
    }

    pub fn send(&mut self, id: u32, packet: Packet) {
        let scene = self.scene_of(id);
        self.scenes[scene].request(id, MapRequest::Other(packet.0));
        self.settle();
        self.wait(100);
    }

    pub fn saved(&mut self, id: u32) -> &Saved {
        let scene = self.scene_of(id);
        &self.scenes[scene].player(id).saved
    }

    pub fn amount(&mut self, id: u32, item: u32) -> u32 {
        self.saved(id).inventory.iter().flatten().filter(|s| s.item == item).map(|s| u32::from(s.amount)).sum()
    }

    /// All that arrived since the last look.
    pub fn screen(&mut self, id: u32) -> Vec<Bytes> {
        all(self.screens.get_mut(&id).unwrap())
    }

    /// What a player got, for a failed test to show.
    pub fn story(&mut self, id: u32) -> String {
        let show = |p: &Bytes| {
            let text: String = p[2..].iter().filter(|b| (32..127).contains(*b)).map(|b| char::from(*b)).collect();
            format!("{:04x} {} {text}", u16::from_le_bytes([p[0], p[1]]), p.len())
        };
        self.screen(id).iter().map(show).collect::<Vec<_>>().join("\n")
    }

    pub fn sees(&mut self, id: u32, text: &str) -> bool {
        let packets = self.screen(id);
        packets.iter().any(|p| p.windows(text.len()).any(|w| w == text.as_bytes()))
    }

    pub fn check(&self) {
        let problems = self.scenes[0].map.game.problems();
        let bad: Vec<_> =
            problems.iter().filter(|(p, _)| !p.contains("does not exist") && !p.contains("rules say:")).collect();
        assert!(bad.is_empty() && self.hub.problems.is_empty(), "{bad:#?} {:#?}", self.hub.problems);
    }
}

#[test]
fn the_hub_knows_all_it_calls() {
    let game = game(Ruleset::Renewal);
    let program = &game.rules.as_ref().unwrap().hub;
    let skipped: Vec<_> = program.skipped().map(|(name, error)| format!("{name}: {error}")).collect();
    assert!(skipped.is_empty(), "{skipped:#?}");
}

fn party_of_two(ruleset: Ruleset) -> Realm {
    let mut r = Realm::new(ruleset);
    r.join(0, 1, &[]);
    r.join(0, 2, &[]);
    r.check();
    r.send(1, Packet::new(0x00f9).text("Friends", 24));
    r.check();
    let party = r.saved(1).character.party;
    assert_ne!(party, 0);
    r.screen(1);
    r.screen(2);
    r.send(1, Packet::new(0x02c4).text("Player2", 24));
    r.send(2, Packet::new(0x02c7).l(party).b(1));
    r.check();
    let stories = r.story(1) + "\n---\n" + &r.story(2);
    assert_eq!(r.saved(2).character.party, party, "{stories}");
    r
}

fn parties(ruleset: Ruleset) {
    let mut r = party_of_two(ruleset);
    let party = r.saved(1).character.party;
    // They hear each other on different maps.
    r.travel(2);
    r.check();
    assert_eq!(r.saved(2).character.party, party);
    r.screen(2);
    r.send(1, Packet::new(0x0108).text("Player1 : hello there", 22).sized());
    r.check();
    assert!(r.sees(2, "hello there"));

    // It is still there after a restart.
    let mut r = r.restart(ruleset);
    r.back(0, 1);
    r.back(1, 2);
    r.screen(2);
    r.send(1, Packet::new(0x0108).text("Player1 : again", 16).sized());
    r.check();
    assert!(r.sees(2, "again"));
    // One leaves it, then the other, which ends it.
    r.send(2, Packet::new(0x0100));
    assert_eq!(r.saved(2).character.party, 0);
    r.send(1, Packet::new(0x0100));
    assert_eq!(r.saved(1).character.party, 0);
    r.check();
    assert!(!r.database.records.keys().any(|(kind, _)| kind == "party"));
}

fn guilds(ruleset: Ruleset) {
    const EMPERIUM: u32 = 714;
    let mut r = Realm::new(ruleset);
    r.join(0, 1, &[(EMPERIUM, 1)]);
    r.join(0, 2, &[]);
    r.send(1, Packet::new(0x0165).l(1001).text("Knights", 24));
    r.check();
    let guild = r.saved(1).character.guild;
    assert_ne!(guild, 0);
    r.screen(1);
    r.screen(2);
    assert_eq!(r.amount(1, EMPERIUM), 0);
    r.send(1, Packet::new(0x0168).l(2).l(1).l(1001));
    r.send(2, Packet::new(0x016b).l(guild).l(1));
    r.check();
    let stories = r.story(1) + "\n---\n" + &r.story(2);
    assert_eq!(r.saved(2).character.guild, guild, "{stories}");

    // Before the other map has heard about the guild, its members count there.
    r.go(2, 1, Pos::new(50, 50));
    let made = |r: &mut Realm, guild: u32| {
        r.scenes[1].map.with_rules(|map| {
            let program = map.program().unwrap();
            let name = program.new_text(map, "Orc's Memory".into());
            let mode = program.constant("IM_GUILD").unwrap();
            map.rule("instance_create", &mut [Value::Int(guild.into()), name, Value::Int(mode)]).int().unwrap()
        })
    };
    assert_eq!(made(&mut r, guild + 1), -2);
    assert_ne!(made(&mut r, guild), -2);
    r.wait(100);
    r.screen(2);
    r.send(1, Packet::new(0x017e).text("Player1 : to arms", 18).sized());
    assert!(r.sees(2, "to arms"));
    let mut r = r.restart(ruleset);
    r.back(0, 1);
    r.back(1, 2);
    assert_eq!(r.saved(2).character.guild, guild);
    let story = r.story(2);
    assert!(story.contains("Knights"), "{story} {:?}", r.database.records.keys());
    // `@changesex` for one who is not there: all see it at once.
    let sexes = |r: &mut Realm| {
        r.screen(1);
        r.send(1, Packet::new(0x014f).l(1));
        let packets = r.screen(1);
        let list = packets.iter().find(|p| p[..2] == [0x7d, 0x0b]).expect("the members");
        list[4..].chunks(58).map(|member| (member[4..8].to_vec(), member[12])).collect::<BTreeMap<_, _>>()
    };
    let key = 1002u32.to_le_bytes().to_vec();
    assert_eq!(sexes(&mut r)[&key], 0);
    r.quit(2);
    let player = r.database.players.get_mut(&1002).unwrap();
    player.character.male = true;
    let person = Person::of(&player.character);
    r.hub.handle(Message::Created(person));
    r.settle();
    assert_eq!(sexes(&mut r)[&key], 1);
    r.hub.save();
    r.settle();
    let kept = r.database.records[&("guild".to_owned(), guild)].data.clone().unwrap();
    let kept: serde_json::Value = serde_json::from_str(&kept).unwrap();
    let members = kept["member"].as_array().unwrap();
    assert_eq!(members.iter().find(|m| m["char_id"] == 1002).unwrap()["gender"], 1, "{kept}");
    r.back(1, 2);
    r.check();
    // The member leaves.
    r.send(2, Packet::new(0x0159).l(guild).l(2).l(1002).text("bye", 40));
    r.check();
    assert_eq!(r.saved(2).character.guild, 0);
}

/// The hub tells about a guild while a member still loads the map.
fn guild_on_the_way(ruleset: Ruleset) {
    const EMPERIUM: u32 = 714;
    let mut r = Realm::new(ruleset);
    r.join(0, 1, &[(EMPERIUM, 1)]);
    r.send(1, Packet::new(0x0165).l(1001).text("Knights", 24));
    let guild = r.saved(1).character.guild;
    assert_ne!(guild, 0);
    let mut player = r.scenes[0].map.leave(1, Vanish::Teleported).unwrap();
    player.saved.pos = Pos::new(50, 50);
    let there = &mut r.scenes[1];
    there.map.enter(player, there.now);
    let from = there.map.number().unwrap();
    r.hub.handle(Message::Packet { from, bytes: Packet::new(0x3031).l(guild).0 });
    r.settle();
    assert_eq!(r.saved(1).character.guild, guild);
    r.scenes[1].request(1, MapRequest::Loaded);
    r.wait(200);
    r.check();
    assert_eq!(r.saved(1).character.guild, guild);
    assert!(r.story(1).contains("Knights"));
}

fn whispers(ruleset: Ruleset) {
    let mut r = Realm::new(ruleset);
    r.join(0, 1, &[]);
    r.join(1, 2, &[]);
    r.screen(1);
    r.send(1, Packet::new(0x0096).text("Player2", 24).text("psst", 5).sized());
    r.check();
    assert!(r.sees(2, "psst"));
    // Nobody of that name.
    r.screen(1);
    r.send(1, Packet::new(0x0096).text("Nobody", 24).text("psst", 5).sized());
    r.check();
    let told = r.screen(1);
    assert!(told.iter().any(|p| p[..2] == [0xdf, 0x09] && p[2] == 1), "{told:?}");
}

fn channels(ruleset: Ruleset) {
    let mut r = Realm::new(ruleset);
    r.join(0, 1, &[]);
    r.join(1, 2, &[]);
    let say = |text: &str| Packet::new(0x0096).text("#trade", 24).text(text, text.len() + 1).sized();
    r.send(2, say("first"));
    r.screen(2);
    r.send(1, say("selling"));
    r.check();
    assert!(r.sees(2, "selling"));
    // One stays in it on the way to another map.
    r.travel(2);
    r.screen(2);
    r.wait(2000);
    r.send(1, say("cheap"));
    r.check();
    assert!(r.sees(2, "cheap"));
}

const POTION: u32 = 501;
const SWORD: u32 = 1101;

fn trades(ruleset: Ruleset) {
    let mut r = Realm::new(ruleset);
    r.join(0, 1, &[(POTION, 10), (SWORD, 1)]);
    r.join(0, 2, &[]);
    r.send(1, Packet::new(0x00e4).l(2));
    r.send(2, Packet::new(0x00e6).b(3));
    r.check();
    // Four potions and the sword for 500 zeny.
    r.send(1, Packet::new(0x00e8).w(2).l(4));
    r.send(1, Packet::new(0x00e8).w(3).l(1));
    r.send(2, Packet::new(0x00e8).w(0).l(500));
    r.send(1, Packet::new(0x00eb));
    r.send(2, Packet::new(0x00eb));
    r.check();
    assert_eq!(r.amount(1, POTION), 10);
    r.send(1, Packet::new(0x00ef));
    r.send(2, Packet::new(0x00ef));
    r.check();
    let stories = r.story(1) + "\n---\n" + &r.story(2);
    assert_eq!([1, 2].map(|id| r.amount(id, POTION)), [6, 4], "{stories}");
    assert_eq!([1, 2].map(|id| r.amount(id, SWORD)), [0, 1]);
    assert_eq!([1, 2].map(|id| r.saved(id).character.zeny), [1_000_500, 999_500]);
    // Both were written, and together.
    let players = &r.database.players;
    assert_eq!([1001, 1002].map(|id| players[&id].character.zeny), [1_000_500, 999_500]);
}

fn storages(ruleset: Ruleset) {
    let mut r = Realm::new(ruleset);
    r.join(0, 1, &[(POTION, 10), (SWORD, 1)]);
    r.scenes[0].map.unit_rule("storage_storageopen", 1, &[]);
    r.send(1, Packet::new(0x0364).w(2).l(4));
    r.check();
    assert_eq!(r.amount(1, POTION), 6);
    r.send(1, Packet::new(0x0364).w(3).l(1));
    // More than there is.
    r.send(1, Packet::new(0x0365).w(1).l(500));
    r.send(1, Packet::new(0x0193));
    r.check();
    let stored =
        |saved: &Saved| -> Vec<(u32, u16)> { saved.storage.iter().flatten().map(|s| (s.item, s.amount)).collect() };
    assert_eq!(stored(&r.database.players[&1001]), [(POTION, 4), (SWORD, 1)]);
    // On another map and after a restart it is still there.
    r.travel(1);
    r.scenes[1].map.unit_rule("storage_storageopen", 1, &[]);
    r.send(1, Packet::new(0x0365).w(1).l(1));
    r.check();
    assert_eq!(r.amount(1, POTION), 7);
    let mut r = r.restart(ruleset);
    r.back(0, 1);
    r.quit(1);
    r.check();
    assert_eq!(stored(&r.database.players[&1001]), [(POTION, 3), (SWORD, 1)]);
}

fn letters(ruleset: Ruleset) {
    let mut r = Realm::new(ruleset);
    r.join(0, 1, &[(POTION, 10)]);
    r.join(1, 2, &[]);
    r.send(1, Packet::new(0x0a08).text("Player2", 24));
    r.send(1, Packet::new(0x0a04).w(2).w(3));
    r.check();
    // A request of one second must pass.
    r.wait(1500);
    let letter = Packet::new(0x0a6e).text("Player2", 24).text("Player1", 24).l(1000).l(0).w(3).w(6).l(1002);
    r.send(1, letter.text("Hey", 3).text("howdy", 6).sized());
    r.wait(500);
    r.check();
    let story = r.story(1);
    assert_eq!(r.amount(1, POTION), 7, "{story}");
    assert!(r.saved(1).character.zeny < 999_000);
    assert_eq!(r.database.records.keys().filter(|(kind, _)| kind == "mail").count(), 1);

    let mut r = r.restart(ruleset);
    r.back(0, 2);
    r.send(2, Packet::new(0x09e8).b(0).l(0).l(0));
    r.wait(1500);
    // The text and the potions are behind the struct of the packet.
    r.screen(2);
    r.send(2, Packet::new(0x09ea).b(0).l(1).l(0));
    r.wait(500);
    r.check();
    let read = r.screen(2).into_iter().find(|p| p[..2] == [0x63, 0x0b]).expect("the letter is not shown");
    let words = read.windows(6).position(|w| w == b"howdy\0").expect("the letter has no text");
    assert_eq!(read[words - 1], 1, "one kind of items");
    assert_eq!(read[words + 6..words + 12], [3, 0, 0xf5, 1, 0, 0], "three potions");
    assert_eq!(usize::from(u16::from_le_bytes([read[2], read[3]])), read.len());
    // Both take the items at once only once.
    r.send(2, Packet::new(0x09f3).l(1).l(0).b(0));
    r.wait(1500);
    r.send(2, Packet::new(0x09f3).l(1).l(0).b(0));
    r.wait(1500);
    r.send(2, Packet::new(0x09f1).l(1).l(0).b(0));
    r.wait(1500);
    r.check();
    let story = r.story(2);
    assert_eq!(r.amount(2, POTION), 3, "{story}");
    assert_eq!(r.saved(2).character.zeny, 1_001_000);
}

macro_rules! in_both {
    ($($name:ident: $renewal:ident $pre:ident,)*) => { $(
        #[test] fn $renewal() { on_map_thread(|| $name(Ruleset::Renewal)); }
        #[test] fn $pre() { on_map_thread(|| $name(Ruleset::PreRenewal)); }
    )* };
}
in_both! {
    parties: parties_renewal parties_pre_renewal,
    guilds: guilds_renewal guilds_pre_renewal,
    guild_on_the_way: guild_on_the_way_renewal guild_on_the_way_pre_renewal,
    channels: channels_renewal channels_pre_renewal,
    letters: letters_renewal letters_pre_renewal,
    storages: storages_renewal storages_pre_renewal,
    trades: trades_renewal trades_pre_renewal,
    whispers: whispers_renewal whispers_pre_renewal,
}
