//! Instances in a whole world with two workers and its own clock: the script
//! of Orc's Memory from rAthena, and one of ours for all else.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rusthena_data::{Extra, GameData, Ruleset, Source};
use rusthena_protocol::client::MapRequest;
use rusthena_protocol::{Bytes, Pos};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use super::realm::{Packet, Realm};
use super::tests::is_ours;
use crate::cells::load_caches;
use crate::clif::{ClientLink, Outbox, Packets};
use crate::game::Rates;
use crate::map::Order;
use crate::pc::Saved;
use crate::worker::{Command, Stored, World, WorldEvent};

const FIELD: &str = "gef_fild10";
const TOWN: &str = "prontera";
const MAPS: [&str; 5] = [FIELD, TOWN, "1@orcs", "2@orcs", "prt_fild08"];
const ORCS: &str = "Orc's Memory";

const CREATED: u16 = 0x02cb;
const TIMES: u16 = 0x02cd;
const CHANGED: u16 = 0x02ce;
const NEW_MAP: u16 = 0x0091;

/// `%MODE%` becomes one of the modes, and there is a keeper for each.
const KEEPER: &str = r#"prontera,150,150,4	script	Keeper %MODE%	100,{
	.@id = instance_create("Orc's Memory", %MODE%);
	dispbottom "made " + (.@id > 0) + " again " + instance_create("Orc's Memory", %MODE%);
	dispbottom "known " + (instance_id(%MODE%) == .@id) + " here " + instance_id();
	dispbottom instance_live_info(ILI_NAME, .@id) + " mode " + instance_live_info(ILI_MODE, .@id);
	setinstancevar('count, 7, .@id);
	dispbottom "count " + getinstancevar('count, .@id);
	.@map$ = instance_mapname("1@orcs", .@id);
	dispbottom "monsters " + mobcount(.@map$, "all") + " users " + getmapusers(.@map$);
	dispbottom "listed " + instance_list("2@orcs", %MODE%) + " " + (.@instance_list[0] == .@id);
	dispbottom "enters " + instance_enter("Orc's Memory", -1, -1, getcharid(0), .@id);
	end;
}
"#;
const OWN: &str = r#"prontera,152,150,4	script	Nobody	100,{
	dispbottom "enters " + instance_enter("Orc's Memory");
	dispbottom "unknown " + instance_create("Nothing", IM_CHAR);
	dispbottom "party " + instance_check_party(getcharid(1), 2, 30, 80) + instance_check_party(getcharid(1), 3) + instance_check_party(getcharid(1), 2, 60);
	end;
}
1@orcs,179,17,4	script	Guide	100,{
	'count++;
	dispbottom "guide " + 'count + " opened " + 'opened + " in " + (instance_id() > 0) + " " + (strcharinfo(3) == instance_mapname("1@orcs"));
	instance_announce 0, "all hear this", bc_map;
	end;
OnFetch:
	instance_warpall "2@orcs", 32, 171, instance_id();
	end;
OnInstanceInit:
	'opened = 1;
	end;
OnInstanceDestroy:
	$@closed = 'count;
	end;
}
2@orcs,32,173,4	script	Hermit	100,{
	dispbottom "hermit " + 'count;
	instance_destroy;
	end;
}
prontera,148,150,4	script	Envoy	100,{
	if (getcharid(5))
		dispbottom "left " + clan_leave();
	else
		dispbottom "joined " + clan_join(1);
	end;
}
prontera,156,150,4	script	Clerk	100,{
	if (instance_check_guild(getcharid(2), 1, 1)) dispbottom "IM_GUILD known";
	if (instance_check_party(getcharid(1), 1)) dispbottom "IM_PARTY known";
	end;
}
prontera,154,150,4	script	Herald	100,{
	dispbottom "closed " + $@closed;
	end;
}
"#;

pub(super) struct Client {
    pub(super) link: ClientLink,
    pub(super) packets: Packets,
    pub(super) seen: Vec<Bytes>,
}

pub(super) struct Server {
    pub(super) world: World,
    pub(super) events: UnboundedReceiver<WorldEvent>,
    pub(super) clients: BTreeMap<u32, Client>,
    pub(super) saved: HashMap<u32, Saved>,
    pub(super) connections: u64,
    /// What scripts asked the database, and where they wait.
    pub(super) questions: Vec<(crate::waiting::Address, String)>,
}

pub(super) fn command(packet: &Bytes) -> u16 {
    u16::from_le_bytes([packet[0], packet[1]])
}

pub(super) fn long(packet: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(packet[at..at + 4].try_into().unwrap())
}

pub(super) fn holds(packet: &Bytes, text: &str) -> bool {
    packet.windows(text.len()).any(|w| w == text.as_bytes())
}

impl Server {
    pub(super) fn new(ruleset: Ruleset) -> Self {
        let modes = ["IM_CHAR", "IM_PARTY", "IM_GUILD", "IM_CLAN"];
        Self::with(ruleset, &(modes.map(|m| KEEPER.replace("%MODE%", m)).concat() + OWN))
    }

    /// A world with these scripts besides all of rAthena's.
    pub(super) fn with(ruleset: Ruleset, scripts: &str) -> Self {
        Self::beside(ruleset, scripts, Vec::new())
    }

    /// One that also reads the files of these folders, but only on a reload.
    pub(super) fn beside(ruleset: Ruleset, scripts: &str, folders: Vec<Extra>) -> Self {
        let upstream = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let source = Source::new(ruleset, &upstream);
        let (mut data, rules) = std::thread::scope(|s| {
            let data = s.spawn(|| GameData::load(&source).unwrap());
            let rules = s.spawn(|| super::load(&source, &source.names().unwrap(), Rates::default()).unwrap());
            (data.join().unwrap(), rules.join().unwrap())
        });
        let own = |name: &str| name.starts_with("host_") || name.contains("instance");
        let skipped: Vec<_> =
            rules.program.skipped().filter(|(name, _)| own(name)).map(|(n, e)| format!("{n}: {e}")).collect();
        assert!(skipped.is_empty(), "{skipped:#?}");
        let (own, errors) = rusthena_script::file::parse("own", scripts, &data.names);
        assert!(errors.is_empty(), "{errors:?}");
        let npcs = Arc::get_mut(&mut data.npcs).unwrap();
        npcs.entries.extend(own);
        // The orcs of the field would kill those who wait there.
        npcs.entries.retain(|e| !matches!(e, rusthena_script::file::Entry::Monster { .. }));
        let mut all = load_caches(&Source::new(ruleset, &upstream).map_caches()).unwrap();
        let cells = MAPS.iter().map(|n| ((*n).to_owned(), all.remove(*n).unwrap())).collect();
        let (to_events, events) = unbounded_channel();
        let loader: crate::Loader = Box::new(|| rusthena_plugins::PluginSet::load(Vec::new()));
        let folder = upstream.clone();
        let origin: crate::Origin =
            Box::new(move || Ok((Source::new(ruleset, &folder).with_extras(folders.clone()), Rates::default())));
        let loader = (loader, origin);
        let world =
            World::start(cells, data, Some(rules), Rates::default(), Stored::default(), 2, loader, to_events).unwrap();
        Self { world, events, clients: BTreeMap::new(), saved: HashMap::new(), connections: 0, questions: Vec::new() }
    }

    pub(super) fn person(id: u32, map: &str, pos: Pos) -> Saved {
        let mut saved = Realm::new_player(id, &[(EMPERIUM, 1)]);
        saved.character.base_level = 50;
        saved.character.map = map.into();
        saved.pos = pos;
        saved.home_map = TOWN.into();
        saved.home = Pos::new(156, 191);
        saved.group = crate::pc::ADMIN;
        saved
    }

    pub(super) fn enter(&mut self, saved: Saved) {
        let id = saved.character.account_id;
        self.connect(saved);
        self.arrives(id);
    }

    /// Comes in, but does not load the map yet.
    pub(super) fn connect(&mut self, saved: Saved) {
        let id = saved.character.account_id;
        let (outbox, packets) = Outbox::new();
        self.connections += 1;
        let link = ClientLink::new(self.connections, outbox);
        self.world.handle().enter(saved, link.clone()).unwrap();
        self.clients.insert(id, Client { link, packets, seen: Vec::new() });
    }

    /// Waits for the packet that names the next map, and loads it.
    #[track_caller]
    pub(super) fn arrives(&mut self, id: u32) -> String {
        let packet = self.wait_for(id, "a map", |p| command(p) == NEW_MAP);
        self.clients.get_mut(&id).unwrap().seen.clear();
        self.ask(id, MapRequest::Loaded);
        self.wait_for(id, "the map's kind", |p| [0x099b, 0x0199].contains(&command(p)));
        let end = packet[2..18].iter().position(|b| *b == 0).unwrap();
        String::from_utf8_lossy(&packet[2..2 + end]).trim_end_matches(".gat").to_owned()
    }

    pub(super) fn ask(&self, id: u32, request: MapRequest) {
        self.world.handle().request(id, &self.clients[&id].link, request);
    }

    pub(super) fn send(&self, id: u32, packet: Packet) {
        self.ask(id, MapRequest::Other(packet.0));
    }

    pub(super) fn look(&mut self) {
        for client in self.clients.values_mut() {
            while let Some(packet) = client.packets.pop() {
                client.seen.push(packet);
            }
        }
        while let Ok(event) = self.events.try_recv() {
            match event {
                WorldEvent::Left(left) => drop(self.saved.insert(left.saved.character.account_id, left.saved)),
                WorldEvent::Query(to, text) => self.questions.push((to, text)),
                _ => {}
            }
        }
    }

    pub(super) fn story(&self, id: u32) -> String {
        let show = |p: &Bytes| {
            let text: String = p[2..].iter().filter(|b| (32..127).contains(*b)).map(|b| char::from(*b)).collect();
            format!("{:04x} {} {text}", command(p), p.len())
        };
        self.clients[&id].seen.iter().map(show).collect::<Vec<_>>().join("\n")
    }

    /// Waits until this is true.
    #[track_caller]
    pub(super) fn until(&mut self, what: &str, mut done: impl FnMut(&mut Self) -> bool) {
        let start = Instant::now();
        loop {
            self.look();
            if done(self) {
                return;
            }
            let stories: Vec<_> = self.clients.keys().map(|id| self.story(*id)).collect();
            let problems = self.world.handle().game().problems();
            let problems: Vec<_> = problems.iter().filter(|(p, _)| is_ours(p)).collect();
            assert!(start.elapsed() < Duration::from_secs(25), "{what}: {problems:#?} {}", stories.join("\n---\n"));
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Takes the first such packet that was not taken yet.
    #[track_caller]
    pub(super) fn wait_for(&mut self, id: u32, what: &str, wanted: impl Fn(&Bytes) -> bool) -> Bytes {
        let mut found = None;
        self.until(&format!("{what} for {id}"), |s| {
            let seen = &mut s.clients.get_mut(&id).unwrap().seen;
            found = seen.iter().position(&wanted).map(|at| seen.remove(at));
            found.is_some()
        });
        found.unwrap()
    }

    #[track_caller]
    pub(super) fn hears(&mut self, id: u32, text: &str) {
        self.wait_for(id, text, |p| holds(p, text));
    }

    /// Forgets all that was seen so far.
    pub(super) fn forget(&mut self) {
        self.look();
        self.clients.values_mut().for_each(|c| c.seen.clear());
    }

    pub(super) fn npc(&self, name: &str) -> u32 {
        self.world.handle().game().npc_named(name).unwrap_or_else(|| panic!("no {name}")).id
    }

    /// The number of the copy of an NPC.
    pub(super) fn copy(&self, instance: u32, name: &str) -> u32 {
        self.npc(&crate::dungeon::copy_name(instance, self.npc(name)))
    }

    pub(super) fn click(&mut self, id: u32, npc: u32) {
        self.ask(id, MapRequest::Npc { id: npc });
    }

    /// Chooses from the next menu.
    #[track_caller]
    pub(super) fn choose(&mut self, id: u32, npc: u32, choice: u8) {
        self.wait_for(id, "a menu", |p| command(p) == 0x00b7);
        self.ask(id, MapRequest::NpcMenu { id: npc, choice });
    }

    #[track_caller]
    pub(super) fn warp(&mut self, id: u32, map: &str, x: u16, y: u16) -> String {
        self.forget();
        let name = format!("Player{id}");
        self.ask(id, MapRequest::Chat(format!("{name} : @warp {map} {x} {y}").into_bytes()));
        self.arrives(id)
    }

    /// Runs a label of an NPC.
    pub(super) fn event(&self, npc: &str, label: &str) {
        let shared = self.world.handle();
        let npc = shared.game().npc_named(npc).unwrap();
        let label = npc.label(label).unwrap();
        let worker = shared.worker_of(&npc.map).unwrap();
        let order = Order::Event { npc: npc.id, label };
        shared.command(worker, Command::Order { map: npc.map.clone(), order });
    }

    pub(super) fn party(&mut self, leader: u32, member: u32) -> u32 {
        self.send(leader, Packet::new(0x00f9).text("Friends", 24));
        self.wait_for(leader, "a party", |p| command(p) == 0x00fa && p[2] == 0);
        self.send(leader, Packet::new(0x02c4).text(&format!("Player{member}"), 24));
        let invitation = self.wait_for(member, "an invitation", |p| command(p) == 0x02c6);
        let party = long(&invitation, 2);
        self.send(member, Packet::new(0x02c7).l(party).b(1));
        let name = format!("Player{member}");
        self.wait_for(leader, "the member", |p| {
            [0x02c5, 0x0ae5, 0x0ae4, 0x0a43].contains(&command(p)) && holds(p, &name)
        });
        party
    }

    pub(super) fn instances(&self) -> Vec<u32> {
        self.world.handle().game().dungeons.all().iter().map(|d| d.id).collect()
    }

    pub(super) fn check(&self) {
        let problems = self.world.handle().game().problems();
        let bad: Vec<_> = problems.iter().filter(|(p, _)| is_ours(p)).collect();
        assert!(bad.is_empty(), "{bad:#?}");
    }
}

const EMPERIUM: u32 = 714;

/// Two players in a party do what players of rAthena do in Orc's Memory.
fn orcs_memory(s: &mut Server, ruleset: Ruleset) {
    s.enter(Server::person(1, FIELD, Pos::new(241, 199)));
    s.enter(Server::person(2, FIELD, Pos::new(243, 199)));
    s.party(1, 2);
    s.forget();
    let gate = s.npc("Dimensional Gorge Piece");
    s.click(1, gate);
    s.wait_for(1, "a button", |p| command(p) == 0x00b5);
    s.ask(1, MapRequest::NpcNext { id: gate });
    s.choose(1, gate, 1);
    // Both see the window of the instance.
    for id in [1, 2] {
        let packet = s.wait_for(id, "the window", |p| command(p) == CREATED);
        assert!(holds(&packet, ORCS));
        let times = s.wait_for(id, "the times", |p| command(p) == TIMES);
        let left = i64::from(long(&times, 63)) - chrono::Utc::now().timestamp();
        assert!(holds(&times, ORCS) && (3590..=3600).contains(&left), "{left}");
        assert!(long(&times, 67) > 0);
    }
    s.wait_for(1, "the end", |p| command(p) == 0x00b6);
    s.ask(1, MapRequest::NpcClose { id: gate });
    let [instance] = s.instances()[..] else { panic!("{:?}", s.instances()) };
    let first = s.world.handle().game().dungeons.get(instance).unwrap().places[0].name.clone();
    let game_has = |s: &Server| s.world.handle().game().has_map(&first);
    assert!(game_has(s));

    // The members of its party cannot leave now.
    s.send(2, Packet::new(0x0100));

    // Its leader enters with the other choice.
    s.click(1, gate);
    s.wait_for(1, "a button", |p| command(p) == 0x00b5);
    s.ask(1, MapRequest::NpcNext { id: gate });
    s.choose(1, gate, 2);
    assert_eq!(s.arrives(1), "1@orcs");
    s.wait_for(1, "the times", |p| command(p) == TIMES && long(p, 67) != 0);
    // Someone is inside, so only the long time counts.
    let entered = |p: &Bytes| command(p) == CHANGED && p[2..10] == [0; 8];
    s.wait_for(2, "the news", entered);
    let monsters = |s: &Server| s.world.handle().game().map_info(&first, |m| m.monsters(None)).unwrap();
    assert_eq!(monsters(s), 10);

    // The other one has another menu.
    s.click(2, gate);
    s.choose(2, gate, 1);
    assert_eq!(s.arrives(2), "1@orcs");
    s.until("two inside", |s| s.world.handle().game().players_on(&first) == Some(2));

    // Its scripts run: one NPC takes the place of another and talks by timer.
    let kruger = s.copy(instance, "Kruger#1-1");
    s.click(2, kruger);
    s.hears(1, "What took you so long");
    s.hears(2, "What took you so long");
    let guide = s.copy(instance, "Guide");
    s.click(1, guide);
    s.hears(1, "guide 1 opened 1 in 1 1");
    s.hears(2, "all hear this");

    // The portal at the end leads to the second map of the same instance.
    s.event(&crate::dungeon::copy_name(instance, s.npc("B1 Area 4")), "OnEnable");
    s.warp(1, &first, 21, 185);
    s.ask(1, MapRequest::Walk(Pos::new(21, 189)));
    assert_eq!(s.arrives(1), "2@orcs");
    s.event(&crate::dungeon::copy_name(instance, s.npc("Guide")), "OnFetch");
    assert_eq!((s.arrives(2), s.arrives(1)), ("2@orcs".into(), "2@orcs".into()));

    // Logging out inside: back in it in Renewal, at home otherwise.
    let link = s.clients.remove(&2).unwrap().link;
    s.world.handle().disconnect(2, &link);
    s.until("two is saved", |s| s.saved.contains_key(&2));
    let saved = s.saved.remove(&2).unwrap();
    assert_ne!(saved.character.party, 0);
    let returns = s.world.handle().may_return(&saved);
    assert_eq!(returns, ruleset == Ruleset::Renewal, "{}", saved.character.map);
    assert_eq!(s.world.handle().has_map(&saved.character.map), !returns);
    let stranger = Saved { character: Default::default(), ..saved.clone() };
    assert!(!s.world.handle().may_return(&stranger));
    s.enter(saved);
    if !returns {
        s.warp(2, &first, 0, 0);
    }
    s.forget();

    // The leader ends it from outside with the button of the window.
    assert_eq!(s.warp(1, TOWN, 155, 150), TOWN);
    s.wait_for(1, "the window", |p| command(p) == TIMES);
    // Only the leader can.
    s.send(2, Packet::new(0x02cf).l(3));
    s.send(1, Packet::new(0x02cf).l(3));
    assert_eq!(s.arrives(2), TOWN);
    s.wait_for(1, "the end", |p| command(p) == CHANGED && long(p, 2) == 3);
    s.until("no map", |s| !game_has(s));
    assert!(s.instances().is_empty());
    assert!(s.world.handle().game().dungeons.find(instance).is_none());
    s.check();
    let herald = s.npc("Herald");
    s.click(1, herald);
    s.hears(1, "closed 1");
}

/// Asks the keeper of a mode, who tells what the commands say, and enters.
fn keeps(s: &mut Server, mode: &str, number: u32) -> u32 {
    s.warp(1, TOWN, 151, 148);
    if ["IM_GUILD", "IM_PARTY"].contains(&mode) {
        // The map has to hear of them from the hub first.
        let clerk = s.npc("Clerk");
        s.until("the group", |s| {
            s.click(1, clerk);
            s.clients[&1].seen.iter().any(|p| holds(p, &format!("{mode} known")))
        });
    }
    let keeper = s.npc(&format!("Keeper {mode}"));
    s.click(1, keeper);
    s.hears(1, "made 1 again -3");
    s.hears(1, "known 1 here 0");
    s.hears(1, &format!("{ORCS} mode {number}"));
    s.hears(1, "count 7");
    s.hears(1, "users 0");
    s.hears(1, "listed 1 1");
    s.hears(1, "enters 0");
    assert_eq!(s.arrives(1), "1@orcs");
    let all = s.instances();
    let instance = *all.iter().max().unwrap();
    let guide = s.copy(instance, "Guide");
    s.click(1, guide);
    s.hears(1, "guide 8 opened 1 in 1 1");
    instance
}

fn own_modes(s: &mut Server) {
    s.warp(1, TOWN, 151, 148);
    let nobody = s.npc("Nobody");
    s.click(1, nobody);
    s.hears(1, "enters 2");
    s.hears(1, "unknown -1");
    s.hears(1, "party 100");

    let own = keeps(s, "IM_CHAR", 1);
    // An NPC inside ends it from another of its maps, and all are sent home.
    s.event(&crate::dungeon::copy_name(own, s.npc("Guide")), "OnFetch");
    // The instance is that of one player, so the other stays where they are.
    assert_eq!(s.arrives(1), "2@orcs");
    let hermit = s.copy(own, "Hermit");
    s.click(1, hermit);
    s.hears(1, "hermit 8");
    assert_eq!(s.arrives(1), TOWN);
    s.until("no instance", |s| s.instances().is_empty());

    // One that everybody leaves ends when its time is up.
    let own = keeps(s, "IM_CHAR", 1);
    s.warp(1, TOWN, 151, 148);
    s.wait_for(1, "the countdown", |p| command(p) == TIMES && long(p, 67) != 0);
    s.world.handle().game().dungeons.find(own).unwrap().hurry();
    s.wait_for(1, "the end", |p| command(p) == CHANGED && long(p, 2) == 2);
    s.until("no instance", |s| s.instances().is_empty());

    // A clan, which nobody can be in together with a guild.
    let envoy = s.npc("Envoy");
    s.click(1, envoy);
    s.hears(1, "joined 1");
    let clan = keeps(s, "IM_CLAN", 4);
    s.warp(1, TOWN, 151, 148);
    s.click(1, envoy);
    // Not while the clan has an instance.
    s.hears(1, "left 0");
    s.world.handle().game().dungeons.find(clan).unwrap().hurry();
    s.until("no instance", |s| s.instances().is_empty());
    s.click(1, envoy);
    s.hears(1, "left 1");

    // A guild, and at the same time a party.
    s.send(1, Packet::new(0x0165).l(1001).text("Knights", 24));
    s.wait_for(1, "a guild", |p| command(p) == 0x0167 && p[2] == 0);
    let guild = keeps(s, "IM_GUILD", 3);
    let party = keeps(s, "IM_PARTY", 2);
    assert_eq!(s.instances().len(), 2);
    let game = s.world.handle();
    let places = |id| game.game().dungeons.find(id).unwrap().places.iter().map(|p| p.number).collect::<Vec<_>>();
    assert!(places(guild).iter().all(|n| !places(party).contains(n)));
    s.check();
}

fn all(ruleset: Ruleset) {
    let mut s = Server::new(ruleset);
    orcs_memory(&mut s, ruleset);
    own_modes(&mut s);
    // Players inside are saved when the server stops.
    s.world.stop();
    let mut left = Vec::new();
    while let Ok(event) = s.events.try_recv() {
        if let WorldEvent::Left(player) = event {
            left.push(player.saved.character.account_id);
        }
    }
    left.sort_unstable();
    assert_eq!(left, [1, 2]);
}

#[test]
fn instances_renewal() {
    all(Ruleset::Renewal);
}

#[test]
fn instances_pre_renewal() {
    all(Ruleset::PreRenewal);
}

const BUILDER: &str = r#"prontera,150,150,4	script	Builder	100,{
	for (.@i = 0; .@i < 4; .@i++) {
		.@id = instance_create("Orc's Memory", IM_CHAR);
		.@map$ = instance_mapname("1@orcs", .@id);
		setmapflag .@map$, mf_nowarp;
		duplicate "Extra", .@map$, 32, 171;
		sleep2 60;
		duplicate "Extra", "prontera", 140, 140;
		instance_destroy .@id;
	}
	dispbottom "built " + .@id;
	end;
}
1@orcs,179,17,4	script	Inside	100,{
	end;
OnInstanceInit:
	duplicate "Extra", instance_mapname("2@orcs"), 32, 171, "Second";
	$@made++;
	end;
OnInstanceDestroy:
	duplicate "Extra", strnpcinfo(4), 178, 17, "Last";
	$@made++;
	end;
}
prontera,152,150,4	script	Extra	100,{
	end;
OnExtraEvent:
	end;
}
"#;

/// NPCs that scripts put into an instance end with it.
#[test]
fn copies_end_with_their_instance() {
    let mut s = Server::with(Ruleset::PreRenewal, BUILDER);
    s.enter(Server::person(1, TOWN, Pos::new(150, 146)));
    let builder = s.npc("Builder");
    let game = s.world.handle().game().clone();
    // Scripts of rAthena may unload some of theirs meanwhile.
    let before: std::collections::HashSet<u32> = game.npcs.all(|_| true).iter().map(|npc| npc.id).collect();
    let listening = game.npcs.listeners("OnExtraEvent").len();
    for round in 1..=3 {
        s.click(1, builder);
        s.hears(1, &format!("built {}", round * 4));
        s.until("no instance", |_| game.dungeons.find(round * 4).is_none());
        // Only those in town are left.
        s.until("no copies", |_| game.npcs.all(|npc| npc.map.contains('#') || npc.instance != 0).is_empty());
        let town = 4 * round as usize;
        let now = game.npcs.all(|_| true);
        let new: Vec<_> = now.iter().filter(|n| !before.contains(&n.id)).map(|n| (&n.name, &n.map)).collect();
        assert_eq!(new.len(), town, "{new:?}");
        assert_eq!(game.npcs.listeners("OnExtraEvent").len(), listening + town);
        assert_eq!(game.flags.instances(), 0);
    }
    assert_eq!(game.temp_vars().get(rusthena_script::VarRef::named("$@made", 0, 0)).as_int(), 24);
    let extra = s.npc("Extra");
    game.npcs.all(|npc| npc.source == extra).iter().for_each(|npc| game.npcs.remove(npc.id));
    assert_eq!(game.npcs.count_late(), (0, 0));
    s.check();
}
