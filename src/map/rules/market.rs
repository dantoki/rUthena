//! Carts, shops of players and of NPCs, refining and guild storage: every way
//! items and zeny change hands. What is saved must always add up.

use std::future::Future;
use std::task::{Context, Waker};

use rusthena_cpp::Value;
use rusthena_data::Ruleset;
use rusthena_protocol::Bytes;
use rusthena_protocol::Pos;
use rusthena_protocol::client::MapRequest;

use super::realm::{Database, Packet, Realm};
use super::tests::{MAP, Scene, TOWN, game, on_map_thread};
use super::{Message, Person};
use crate::cells::Cells;
use crate::clif::{ClientLink, Outbox};
use crate::map::Map;
use crate::npc::Setup;
use crate::pc::{Player, Saved, Skill, Stack};
use crate::talk::Running;
use crate::worker::autotraders;

const MERCHANT: u16 = 5;
const POTION: u32 = 501;
const APPLE: u32 = 512;
const JELLOPY: u32 = 909;
const FLUFF: u32 = 914;
const SWORD: u32 = 1101;
/// Heavy enough to fill an inventory.
const ORE: u32 = 1010;
const RICH: u32 = 1_000_000;

const BASIC: u16 = 1;
const INCREASE_WEIGHT: u16 = 36;
const DISCOUNT: u16 = 37;
const OVERCHARGE: u16 = 38;
const PUSHCART: u16 = 39;
const IDENTIFY: u16 = 40;
const VENDING: u16 = 41;

fn number(packet: &Bytes, at: usize) -> u32 {
    u32::from_le_bytes(packet[at..at + 4].try_into().unwrap())
}

fn sum(list: &[Option<Stack>], item: u32) -> u32 {
    list.iter().flatten().filter(|s| s.item == item).map(|s| u32::from(s.amount)).sum()
}

impl Realm {
    /// A merchant with a cart that holds these.
    fn merchant(&mut self, id: u32, cart: &[(u32, u16)]) {
        self.enter(0, Self::new_merchant(id));
        self.script(id, "setcart;");
        self.check();
        for (item, amount) in cart {
            self.script(id, &format!("getitem {item},{amount};"));
            let slot = self.at(id, *item);
            self.send(id, Packet::new(0x0126).w(slot).l((*amount).into()));
            self.check();
            assert_eq!(self.carted(id, *item), u32::from(*amount), "{}", self.story(id));
        }
        self.screen(id);
    }

    fn new_merchant(id: u32) -> Saved {
        let mut saved = Self::new_player(id, &[]);
        saved.character.job = MERCHANT;
        let skill = |id, level| Skill { id, level, flag: 0 };
        saved.skills = [BASIC, INCREASE_WEIGHT, DISCOUNT, OVERCHARGE, IDENTIFY, PUSHCART, VENDING]
            .map(|id| {
                skill(
                    id,
                    match id {
                        BASIC => 9,
                        IDENTIFY => 1,
                        _ => 10,
                    },
                )
            })
            .into();
        saved
    }

    /// Runs these lines as if an NPC did.
    fn script(&mut self, id: u32, text: &str) {
        let scene = self.scene_of(id);
        let scene = &mut self.scenes[scene];
        let game = scene.map.game.clone();
        let program = rusthena_script::compile::compile("test", text, 1, &game.data.names).unwrap();
        let running = Running::new(program.into(), 0, game.npcs.system());
        scene.map.run_script(Some(id), running, scene.now);
        self.settle();
    }

    /// Where an item is, as clients count.
    fn at(&mut self, id: u32, item: u32) -> u16 {
        let slot = self.saved(id).inventory.iter().position(|s| s.as_ref().is_some_and(|s| s.item == item));
        slot.unwrap_or_else(|| panic!("{id} has no {item}")) as u16 + 2
    }

    fn carted(&mut self, id: u32, item: u32) -> u32 {
        let scene = self.scene_of(id);
        let map = &mut self.scenes[scene].map;
        // Only what is saved is up to date.
        let unit = map.unit(id).unwrap();
        map.export(id, unit);
        sum(&self.saved(id).cart, item)
    }

    fn zeny(&mut self, id: u32) -> u32 {
        self.saved(id).character.zeny
    }

    /// Requests that the server reads itself.
    fn want(&mut self, id: u32, request: MapRequest) {
        let scene = self.scene_of(id);
        self.scenes[scene].request(id, request);
        self.settle();
        self.check();
    }

    fn call_shop(&mut self, id: u32, name: &str, how: u8) {
        self.screen(id);
        self.script(id, &format!("callshop \"{name}\",{how};"));
        self.check();
    }

    /// The packets with this command since the last look.
    fn got(&mut self, id: u32, command: u16) -> Vec<Bytes> {
        self.screen(id).into_iter().filter(|p| p[..2] == command.to_le_bytes()).collect()
    }

    fn cast(&mut self, id: u32, skill: u16, level: u16) {
        self.send(id, Packet::new(0x0438).w(level).w(skill).l(id));
        self.wait(1000);
        self.check();
    }

    /// Opens a shop with these: slot of the cart, amount and price.
    fn open_shop(&mut self, id: u32, items: &[(u16, u16, u32)]) {
        self.screen(id);
        self.cast(id, VENDING, 10);
        assert_eq!(self.got(id, 0x012d).len(), 1, "the window to choose goods does not open");
        let packet = Packet::new(0x01b2).text("Cheap!", 80).b(1);
        let packet = items.iter().fold(packet, |p, (slot, amount, price)| p.w(slot + 2).w(*amount).l(*price));
        self.send(id, packet.sized());
        self.check();
    }

    /// The number of the shop, as its list tells.
    fn look(&mut self, id: u32, shop: u32) -> Option<u32> {
        self.screen(id);
        self.send(id, Packet::new(0x0130).l(shop));
        self.check();
        self.got(id, 0x0b3d).first().map(|p| number(p, 8))
    }

    fn buy(&mut self, id: u32, shop: u32, number: u32, items: &[(u16, u16)]) {
        let packet = Packet::new(0x0801).l(shop).l(number);
        let packet = items.iter().fold(packet, |p, (slot, amount)| p.w(*amount).w(slot + 2));
        self.send(id, packet.sized());
        self.check();
    }

    fn step_to(&mut self, id: u32, pos: Pos) {
        let scene = self.scene_of(id);
        let args = [Value::Int(0), Value::Int(pos.x.into()), Value::Int(pos.y.into()), Value::Int(0)];
        let map = &mut self.scenes[scene].map;
        let args = [Value::Int(map.number().unwrap().into()), args[1], args[2], args[3]];
        map.unit_rule("pc_setpos", id, &args);
        self.settle();
    }
}

fn carts(ruleset: Ruleset) {
    let mut r = Realm::new(ruleset);
    let mut saved = Realm::new_merchant(1);
    saved.inventory = [(POTION, 10), (SWORD, 1)].map(|(i, n)| Some(Stack::new(i, n))).into();
    r.enter(0, saved);
    // Nothing goes into a cart that is not there.
    r.send(1, Packet::new(0x0126).w(2).l(4));
    assert_eq!((r.amount(1, POTION), r.carted(1, POTION)), (10, 0));
    r.script(1, "setcart;");
    r.check();
    r.screen(1);
    r.send(1, Packet::new(0x0126).w(2).l(4));
    r.send(1, Packet::new(0x0126).w(3).l(1));
    r.check();
    assert_eq!(r.got(1, 0x0b45).len(), 2);
    assert_eq!((r.amount(1, POTION), r.carted(1, POTION)), (6, 4));
    assert_eq!((r.amount(1, SWORD), r.carted(1, SWORD)), (0, 1));
    // None, too many, negative and outside.
    for (slot, amount) in [(2, 0), (2, 7), (2, u32::MAX), (90, 1), (0, 1), (0xffff, 1)] {
        r.send(1, Packet::new(0x0126).w(slot).l(amount));
        r.send(1, Packet::new(0x0127).w(slot).l(amount));
        r.check();
        assert_eq!((r.amount(1, POTION), r.carted(1, POTION)), (6, 4), "{slot} {amount}");
    }
    r.send(1, Packet::new(0x0127).w(2).l(1));
    assert_eq!((r.amount(1, POTION), r.carted(1, POTION)), (7, 3));

    // Between cart and storage, only while it is open.
    r.send(1, Packet::new(0x0129).w(2).l(1));
    assert_eq!(r.carted(1, POTION), 3);
    r.scenes[0].map.unit_rule("storage_storageopen", 1, &[]);
    r.send(1, Packet::new(0x0129).w(2).l(3));
    r.send(1, Packet::new(0x0128).w(1).l(1));
    r.check();
    r.send(1, Packet::new(0x0193));
    assert_eq!(r.carted(1, POTION), 1);
    let saved = &r.database.players[&1001];
    assert_eq!([&saved.inventory, &saved.cart, &saved.storage].map(|l| sum(l, POTION)), [7, 1, 2]);

    // A cart holds 8000.0, and players what they are strong enough for.
    r.script(1, &format!("getitem {ORE},10;"));
    r.check();
    let mut r = r.restart(ruleset);
    r.back(0, 1);
    assert_eq!((r.carted(1, POTION), r.carted(1, SWORD)), (1, 1));
    // Without the cart its items stay where they are, but out of reach.
    r.send(1, Packet::new(0x012a));
    r.send(1, Packet::new(0x0127).w(2).l(1));
    r.check();
    assert_eq!(r.carted(1, SWORD), 1);
}

fn vendings(ruleset: Ruleset) {
    let mut r = Realm::new(ruleset);
    r.merchant(1, &[(POTION, 100), (SWORD, 1), (APPLE, 10)]);
    r.join(0, 2, &[]);
    // Without the skill nobody opens a shop.
    r.send(1, Packet::new(0x01b2).text("Early", 80).b(1).w(2).w(1).l(1).sized());
    assert_eq!(r.look(2, 1), None);
    r.screen(2);
    r.open_shop(1, &[(0, 50, 100), (1, 1, 5000), (2, 10, 7)]);
    let story = r.story(1);
    assert!(r.sees(2, "Cheap!"), "{story}");
    let shop = r.look(2, 1).expect("a list");
    // While the shop is open the cart is locked.
    r.send(1, Packet::new(0x0127).w(2).l(1));
    assert_eq!(r.carted(1, POTION), 100);

    r.saves.clear();
    r.buy(2, 1, shop, &[(0, 20), (1, 1)]);
    let story = r.story(1) + "\n---\n" + &r.story(2);
    assert_eq!((r.amount(2, POTION), r.amount(2, SWORD), r.carted(1, POTION)), (20, 1, 80), "{story}");
    assert_eq!((r.zeny(1), r.zeny(2)), (RICH + 7000, RICH - 7000));
    // Both are in one transaction.
    assert_eq!(r.saves, [[1001, 1002]]);
    assert_eq!(sum(&r.database.players[&1001].cart, POTION), 80);
    assert_eq!(sum(&r.database.players[&1002].inventory, POTION), 20);

    // Cheating changes nothing: no items, too many (also in two parts), what
    // is not for sale, a wrong number, one's own shop.
    let tries: [&[(u16, u16)]; 7] =
        [&[], &[(0, 0)], &[(0, 31)], &[(0, 20), (0, 20)], &[(1, 1)], &[(9, 1)], &[(0, 0xffff)]];
    for items in tries {
        r.buy(2, 1, shop, items);
        assert_eq!((r.zeny(1), r.zeny(2)), (RICH + 7000, RICH - 7000), "{items:?}");
        assert_eq!((r.amount(2, POTION), r.carted(1, POTION)), (20, 80), "{items:?}");
    }
    r.buy(2, 1, shop + 1, &[(0, 1)]);
    r.buy(1, 1, shop, &[(0, 1)]);
    r.buy(2, 2, shop, &[(0, 1)]);
    assert_eq!((r.carted(1, POTION), r.zeny(1)), (80, RICH + 7000));
    // Too far away.
    r.step_to(2, Pos::new(90, 90));
    r.buy(2, 1, shop, &[(0, 1)]);
    assert_eq!(r.amount(2, POTION), 20);
    r.step_to(2, Pos::new(51, 51));

    // Sold out.
    r.look(2, 1).unwrap();
    r.buy(2, 1, shop, &[(0, 30), (2, 10)]);
    assert_eq!((r.amount(2, POTION), r.amount(2, APPLE)), (50, 10));
    r.buy(2, 1, shop, &[(0, 1)]);
    assert_eq!((r.amount(2, POTION), r.carted(1, POTION)), (50, 50));
    r.send(1, Packet::new(0x012e));
    r.check();
    assert_eq!(r.look(2, 1), None);

    // Not enough zeny, and a shop with a new price.
    r.open_shop(1, &[(0, 50, 900_000)]);
    let expensive = r.look(2, 1).expect("a list");
    assert_ne!(shop, expensive);
    r.buy(2, 1, expensive, &[(0, 2)]);
    r.buy(2, 1, shop, &[(0, 1)]);
    assert_eq!((r.amount(2, POTION), r.carted(1, POTION)), (50, 50));
    // The shop closes when its owner leaves.
    r.quit(1);
    r.buy(2, 1, expensive, &[(0, 1)]);
    assert_eq!(r.amount(2, POTION), 50);
    r.check();
}

fn heavy_vendings(ruleset: Ruleset) {
    let mut r = Realm::new(ruleset);
    r.merchant(1, &[(ORE, 350)]);
    r.join(0, 2, &[]);
    r.open_shop(1, &[(0, 350, 1)]);
    let shop = r.look(2, 1).unwrap();
    let map = &mut r.scenes[0].map;
    let buyer = map.unit(2).unwrap();
    let most = map.int(buyer, "max_weight");
    let ore = map.game.data.items.get(ORE).unwrap().weight;
    // One piece less than what does not fit any more.
    let fits = u16::try_from(most / i64::from(ore)).unwrap();
    r.buy(2, 1, shop, &[(0, fits + 1)]);
    let story = r.story(2);
    assert_eq!((r.amount(2, ORE), r.zeny(2)), (0, RICH), "{story}");
    r.buy(2, 1, shop, &[(0, fits)]);
    let story = r.story(2);
    assert_eq!((r.amount(2, ORE), r.zeny(2)), (fits.into(), RICH - u32::from(fits)), "{story}");
}

fn buying_stores(ruleset: Ruleset) {
    let mut r = Realm::new(ruleset);
    r.join(0, 1, &[(JELLOPY, 1), (FLUFF, 1)]);
    r.join(0, 2, &[(JELLOPY, 60), (FLUFF, 5), (SWORD, 1)]);
    r.screen(1);
    // The skill that opens the window needs an item, a script does not.
    let open = |r: &mut Realm, limit: u32, items: &[(u32, u16, u32)]| {
        r.script(1, "buyingstore 3;");
        r.check();
        let packet = Packet::new(0x0811).l(limit).b(1).text("I buy", 80);
        let packet = items.iter().fold(packet, |p, (item, amount, price)| p.l(*item).w(*amount).l(*price));
        r.screen(1);
        r.send(1, packet.sized());
        r.check();
    };
    let look = |r: &mut Realm| {
        r.screen(2);
        r.send(2, Packet::new(0x0817).l(1));
        r.check();
        r.got(2, 0x0818).first().map(|p| number(p, 8))
    };
    let sell = |r: &mut Realm, store: u32, items: &[(u32, u16)]| {
        let mut packet = Packet::new(0x0819).l(1).l(store);
        for (item, amount) in items {
            packet = packet.w(r.at(2, *item)).l(*item).w(*amount);
        }
        r.send(2, packet.sized());
        r.check();
    };
    // More zeny than there is, and what this player does not have.
    open(&mut r, RICH + 1, &[(JELLOPY, 5, 5)]);
    open(&mut r, 1000, &[(SWORD, 1, 5)]);
    assert_eq!(look(&mut r), None);
    open(&mut r, 5000, &[(JELLOPY, 50, 100), (FLUFF, 3, 300)]);
    let store = look(&mut r).unwrap_or_else(|| panic!("{}", r.story(1)));
    r.saves.clear();
    sell(&mut r, store, &[(JELLOPY, 30), (FLUFF, 1)]);
    let story = r.story(1) + "\n---\n" + &r.story(2);
    assert_eq!([1, 2].map(|id| r.amount(id, JELLOPY)), [31, 30], "{story}");
    assert_eq!([1, 2].map(|id| r.amount(id, FLUFF)), [2, 4]);
    assert_eq!([1, 2].map(|id| r.zeny(id)), [RICH - 3300, RICH + 3300]);
    assert_eq!(r.saves, [[1001, 1002]]);
    // Too many, none, over the limit, twice the same, what is not wanted.
    let tries: [&[(u32, u16)]; 5] =
        [&[(JELLOPY, 21)], &[(JELLOPY, 0)], &[(JELLOPY, 18)], &[(JELLOPY, 1), (JELLOPY, 1)], &[(SWORD, 1)]];
    for items in tries {
        sell(&mut r, store, items);
        assert_eq!([1, 2].map(|id| r.amount(id, JELLOPY)), [31, 30], "{items:?}");
        assert_eq!([1, 2].map(|id| r.zeny(id)), [RICH - 3300, RICH + 3300], "{items:?}");
    }
    sell(&mut r, store + 1, &[(JELLOPY, 1)]);
    r.step_to(2, Pos::new(90, 90));
    sell(&mut r, store, &[(JELLOPY, 1)]);
    assert_eq!(r.amount(2, JELLOPY), 30);
    r.step_to(2, Pos::new(51, 51));
    // The limit ends the store.
    sell(&mut r, store, &[(JELLOPY, 17)]);
    assert_eq!([1, 2].map(|id| r.zeny(id)), [RICH - 5000, RICH + 5000]);
    assert_eq!(look(&mut r), None);
    r.send(1, Packet::new(0x0815));
    r.check();
}

/// The universal catalogue finds shops and opens them from afar.
fn searches(ruleset: Ruleset) {
    let mut r = Realm::new(ruleset);
    r.merchant(1, &[(POTION, 10)]);
    r.join(0, 2, &[]);
    r.open_shop(1, &[(0, 10, 300)]);
    r.step_to(2, Pos::new(90, 90));
    r.script(2, "searchstores 10,1;");
    r.check();
    r.screen(2);
    let search = |least: u32, most: u32| Packet::new(0x0835).b(0).l(most).l(least).b(2).b(0).l(SWORD).l(POTION).sized();
    r.send(2, search(1, 299));
    r.check();
    assert!(!r.sees(2, "Cheap!"));
    // Only every few seconds, by the clock on the wall.
    let scene = &mut r.scenes[0].map;
    let sd = scene.unit(2).unwrap();
    let window = scene.part(sd, "searchstore").unwrap();
    scene.set(window, "nextquerytime", Value::Int(0));
    r.send(2, search(1, 300));
    r.check();
    let found = r.got(2, 0x0b64);
    assert_eq!(found.len(), 1);
    let shop = number(&found[0], 7);
    r.send(2, Packet::new(0x083c).l(1).l(shop).l(POTION));
    r.check();
    assert_eq!(r.got(2, 0x0b3d).len(), 1);
    r.buy(2, 1, shop, &[(0, 10)]);
    assert_eq!((r.amount(2, POTION), r.zeny(1)), (10, RICH + 3000));
}

/// Shops on other maps, which only the catalogs reach.
impl Realm {
    /// Everyone is in the database from the start.
    fn in_database(&mut self) {
        for id in self.screens.keys().copied().collect::<Vec<_>>() {
            let map = self.scene_of(id);
            let map = &mut self.scenes[map].map;
            let unit = map.unit(id).unwrap();
            map.export(id, unit);
            let saved = self.saved(id).clone();
            self.database.players.insert(saved.character.id, saved);
        }
    }

    /// The shops found, of which there is one at most: account and number.
    fn search(&mut self, id: u32, kind: u8, item: u32) -> Vec<(u32, u32)> {
        let scene = self.scene_of(id);
        let map = &mut self.scenes[scene].map;
        let sd = map.unit(id).unwrap();
        let window = map.part(sd, "searchstore").unwrap();
        map.set(window, "nextquerytime", Value::Int(0));
        self.screen(id);
        self.send(id, Packet::new(0x0835).b(kind).l(0).l(0).b(1).b(0).l(item).sized());
        self.check();
        let found = self.got(id, 0x0b64);
        assert!(found.len() <= 1);
        found.iter().filter(|p| p.len() > 7).map(|p| (number(p, 11), number(p, 7))).collect()
    }

    fn click(&mut self, id: u32, account: u32, shop: u32, item: u32) -> Vec<Bytes> {
        self.screen(id);
        self.send(id, Packet::new(0x083c).l(account).l(shop).l(item));
        self.check();
        self.screen(id)
    }

    /// All zeny of these players and in letters.
    fn all_zeny(&self) -> i64 {
        let own: i64 = self.database.players.values().map(|p| i64::from(p.character.zeny)).sum();
        own + self.letters().iter().map(|l| l.1).sum::<i64>()
    }

    /// To whom, zeny and how many kinds of items.
    fn letters(&self) -> Vec<(i64, i64, usize)> {
        let mail = self.database.records.values().filter(|r| r.kind == "mail").filter_map(|r| r.data.as_deref());
        mail.map(|text| {
            let m: serde_json::Value = serde_json::from_str(text).unwrap();
            let items = m["item"].as_array().into_iter().flatten().filter(|i| i["nameid"].as_i64().unwrap_or(0) > 0);
            (m["dest_id"].as_i64().unwrap(), m["zeny"].as_i64().unwrap_or(0), items.count())
        })
        .collect()
    }

    /// Sends without waiting for what others make of it.
    fn begin(&mut self, id: u32, packet: Packet) {
        let scene = self.scene_of(id);
        self.scenes[scene].request(id, MapRequest::Other(packet.0));
    }
}

fn has(packets: &[Bytes], command: u16) -> bool {
    packets.iter().any(|p| p[..2] == command.to_le_bytes())
}

fn purchase(owner: u32, shop: u32, items: &[(u16, u16)]) -> Packet {
    let packet = Packet::new(0x0801).l(owner).l(shop);
    items.iter().fold(packet, |p, (slot, amount)| p.w(*amount).w(slot + 2)).sized()
}

fn far_vendings(ruleset: Ruleset) {
    let mut r = Realm::new(ruleset);
    let goods = [POTION, APPLE, JELLOPY, FLUFF, 502, 503, 504];
    r.merchant(1, &goods.map(|item| (item, 20)));
    r.join(1, 2, &[]);
    r.join(1, 3, &[]);
    r.in_database();
    r.watched = Some((POTION, vec![]));
    let wares: Vec<_> = (0..7).map(|slot| (slot, 20, 100)).collect();
    r.open_shop(1, &wares);
    // The usual catalog says where a shop is, which works only on its map.
    r.script(2, "searchstores 20,0,\"all\";");
    r.check();
    let (owner, shop) = r.search(2, 0, POTION).first().copied().unwrap_or_else(|| panic!("{}", r.story(2)));
    assert_eq!(owner, 1);
    let seen = r.click(2, owner, shop, POTION);
    assert!(has(&seen, 0x083d) && !has(&seen, 0x0b3d));
    r.buy(2, owner, shop, &[(0, 1)]);
    assert_eq!((r.amount(2, POTION), r.zeny(2)), (0, RICH));
    r.send(2, Packet::new(0x083b));

    // The other one opens it.
    r.script(2, "searchstores 20,1,\"all\";");
    r.check();
    assert_eq!(r.search(2, 0, SWORD), []);
    assert_eq!(r.search(2, 1, POTION), []);
    let found = r.search(2, 0, POTION);
    assert_eq!(found, [(owner, shop)]);
    assert!(!has(&r.click(2, owner, shop + 1, POTION), 0x0b3d));
    // Only with a look at the list before.
    r.buy(2, owner, shop, &[(0, 1)]);
    assert_eq!(r.zeny(2), RICH);
    let open = |r: &mut Realm, id: u32| assert!(has(&r.click(id, owner, shop, POTION), 0x0b3d), "{}", r.story(id));
    // Too many, twice the same, none, what is not there.
    let bad: [&[(u16, u16)]; 5] = [&[(0, 21)], &[(0, 15), (0, 15)], &[(0, 0)], &[(9, 1)], &[(0, 0x8001)]];
    for items in bad {
        open(&mut r, 2);
        r.buy(2, owner, shop, items);
        assert_eq!((r.zeny(1), r.zeny(2), r.carted(1, POTION)), (RICH, RICH, 20), "{items:?}");
    }
    open(&mut r, 2);
    r.buy(2, owner, shop, &[(0, 5), (1, 2)]);
    assert_eq!((r.amount(2, POTION), r.amount(2, APPLE), r.zeny(2)), (5, 2, RICH - 700), "{}", r.story(2));
    assert_eq!((r.carted(1, POTION), r.carted(1, APPLE), r.zeny(1)), (15, 18, RICH + 700), "{}", r.story(1));
    let all = i64::from(RICH) * 3;
    assert_eq!(r.all_zeny(), all);

    // Someone else was faster: the zeny comes back.
    r.script(3, "searchstores 20,1,\"all\";");
    r.check();
    r.search(3, 0, POTION);
    open(&mut r, 2);
    open(&mut r, 3);
    r.begin(2, purchase(owner, shop, &[(0, 10)]));
    r.begin(3, purchase(owner, shop, &[(0, 10)]));
    r.settle();
    r.check();
    assert_eq!((r.amount(2, POTION), r.amount(3, POTION), r.carted(1, POTION)), (15, 0, 5));
    assert_eq!((r.zeny(1), r.zeny(2), r.zeny(3)), (RICH + 1700, RICH - 1700, RICH));

    // A shop on another map never has the same number: customers would see the
    // prices of one and pay those of the other.
    r.enter(1, Realm::new_merchant(4));
    r.script(4, "setcart; getitem 512,1;");
    let slot = r.at(4, APPLE);
    r.send(4, Packet::new(0x0126).w(slot).l(1));
    r.cast(4, VENDING, 1);
    r.send(4, Packet::new(0x01b2).text("Junk", 80).b(1).w(2).w(1).l(500_000).sized());
    r.check();
    let other = r.look(3, 4).unwrap_or_else(|| panic!("{}", r.story(4)));
    assert_ne!(other, shop);
    r.quit(4);
    r.database.players.remove(&1004);
    // The request of old clients.
    open(&mut r, 3);
    r.send(3, Packet::new(0x0134).l(owner).w(1).w(2).sized());
    r.check();
    assert_eq!((r.zeny(3), r.amount(3, POTION)), (RICH, 0));

    // The customer leaves meanwhile: more than a letter holds comes in two.
    open(&mut r, 3);
    let one_each: Vec<_> = (0..7).map(|slot| (slot, 1)).collect();
    r.begin(3, purchase(owner, shop, &one_each));
    r.quit(3);
    r.settle();
    r.check();
    let mut letters = r.letters();
    letters.sort();
    assert_eq!(letters, [(1003, 0, 2), (1003, 0, 5)]);
    assert_eq!((r.zeny(1), r.carted(1, POTION), r.all_zeny()), (RICH + 2400, 4, all));

    // The map the customer was on has ended, such as an instance.
    open(&mut r, 2);
    let (person, before) = (Person::of(&r.saved(2).character), r.zeny(2));
    let exits = r.scenes[1].map.exits.clone().unwrap();
    exits.hub(Message::Arrived { person: person.clone(), map: 999 });
    r.buy(2, owner, shop, &[(1, 1)]);
    assert_eq!((r.zeny(2), r.amount(2, APPLE)), (before - 100, 2));
    assert_eq!(r.letters().into_iter().filter(|l| l.0 == 1002).collect::<Vec<_>>(), [(1002, 0, 1)]);
    exits.hub(Message::Arrived { person, map: r.scenes[1].map.number().unwrap() });
    r.settle();

    // The shop is gone meanwhile.
    open(&mut r, 2);
    let before = r.zeny(2);
    r.send(1, Packet::new(0x012e));
    r.buy(2, owner, shop, &[(0, 1)]);
    assert_eq!(r.zeny(2), before);
    assert_eq!(r.search(2, 0, POTION), []);
    r.open_shop(1, &[(0, 4, 100)]);
    let found = r.search(2, 0, POTION);
    assert_eq!(found.len(), 1);
    assert!(has(&r.click(2, owner, found[0].1, POTION), 0x0b3d));
    r.begin(2, purchase(owner, found[0].1, &[(0, 1)]));
    r.quit(1);
    r.settle();
    r.check();
    assert_eq!((r.zeny(2), r.amount(2, POTION)), (before, 15));
    assert_eq!(r.search(2, 0, POTION), []);
    r.quit(2);
    assert_eq!((r.database.count(POTION), r.all_zeny()), (20, all));
    let counts = &r.watched.as_ref().unwrap().1;
    assert!(!counts.is_empty() && counts.iter().all(|n| *n <= 20), "{counts:?}");
}

fn far_buying_stores(ruleset: Ruleset) {
    let mut r = Realm::new(ruleset);
    r.join(0, 1, &[(JELLOPY, 1), (FLUFF, 1)]);
    r.join(1, 2, &[(JELLOPY, 60), (FLUFF, 5), (SWORD, 1)]);
    r.in_database();
    r.watched = Some((JELLOPY, vec![]));
    let store = |r: &mut Realm| {
        r.script(1, "buyingstore 3;");
        r.check();
        let packet = Packet::new(0x0811).l(5000).b(1).text("I buy", 80);
        r.send(1, packet.l(JELLOPY).w(50).l(100).l(FLUFF).w(3).l(300).sized());
        r.check();
    };
    store(&mut r);
    r.script(2, "searchstores 20,1,\"all\";");
    r.check();
    let offer = |r: &mut Realm, shop: u32, items: &[(u32, u16)]| {
        let packet = Packet::new(0x0819).l(1).l(shop);
        let slots: Vec<_> = items.iter().map(|(item, _)| r.at(2, *item)).collect();
        let lines = items.iter().zip(slots);
        lines.fold(packet, |p, ((item, amount), slot)| p.w(slot).l(*item).w(*amount)).sized()
    };
    assert_eq!(r.search(2, 1, SWORD), []);
    let shop = r.search(2, 1, JELLOPY).first().copied().unwrap_or_else(|| panic!("{}", r.story(1))).1;
    let open = |r: &mut Realm, shop: u32| assert!(has(&r.click(2, 1, shop, JELLOPY), 0x0818), "{}", r.story(2));
    let tries: [&[(u32, u16)]; 5] =
        [&[(JELLOPY, 51)], &[(JELLOPY, 0)], &[(JELLOPY, 1), (JELLOPY, 1)], &[(SWORD, 1)], &[(FLUFF, 4)]];
    for items in tries {
        open(&mut r, shop);
        let packet = offer(&mut r, shop, items);
        r.send(2, packet);
        r.check();
        assert_eq!((r.amount(2, JELLOPY), r.zeny(1), r.zeny(2)), (60, RICH, RICH), "{items:?}");
    }
    open(&mut r, shop);
    let packet = offer(&mut r, shop, &[(JELLOPY, 30), (FLUFF, 1)]);
    r.send(2, packet);
    r.check();
    assert_eq!([1, 2].map(|id| r.amount(id, JELLOPY)), [31, 30], "{}\n{}", r.story(1), r.story(2));
    assert_eq!([1, 2].map(|id| r.amount(id, FLUFF)), [2, 4]);
    assert_eq!([1, 2].map(|id| r.zeny(id)), [RICH - 3300, RICH + 3300]);
    // Closed on the way: the items come back.
    open(&mut r, shop);
    let packet = offer(&mut r, shop, &[(JELLOPY, 10)]);
    r.begin(1, Packet::new(0x0815));
    r.begin(2, packet);
    r.settle();
    r.check();
    assert_eq!([1, 2].map(|id| r.amount(id, JELLOPY)), [31, 30]);
    // The seller leaves on the way: the zeny comes by letter.
    store(&mut r);
    let shop = r.search(2, 1, JELLOPY)[0].1;
    open(&mut r, shop);
    let packet = offer(&mut r, shop, &[(JELLOPY, 10)]);
    r.begin(2, packet);
    r.quit(2);
    r.settle();
    r.check();
    assert_eq!((r.amount(1, JELLOPY), r.zeny(1)), (41, RICH - 4300));
    assert_eq!(r.letters(), [(1002, 1000, 0)]);
    r.quit(1);
    assert_eq!((r.database.count(JELLOPY), r.all_zeny()), (61, i64::from(RICH) * 2));
    let counts = &r.watched.as_ref().unwrap().1;
    assert!(!counts.is_empty() && counts.iter().all(|n| *n <= 61), "{counts:?}");
}

impl Realm {
    /// The only item of its kind.
    fn item(&mut self, id: u32, item: u32) -> Option<Stack> {
        self.saved(id).inventory.iter().flatten().find(|s| s.item == item).cloned()
    }

    /// The numbers of a list of slots, which start behind the length.
    fn choices(&mut self, id: u32, command: u16) -> Vec<u16> {
        let packets = self.got(id, command);
        let list = packets.last().unwrap_or_else(|| panic!("no list {command:04x}"));
        list[4..].chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect()
    }
}

/// Refining, through the window and by the smith's script commands.
fn refining(ruleset: Ruleset) {
    let mut r = Realm::new(ruleset);
    r.join(0, 1, &[(ORE, 200), (SWORD, 1)]);
    let slot = r.at(1, SWORD);
    let refine = |r: &mut Realm, slot: u16| {
        r.send(1, Packet::new(0x0aa1).w(slot));
        r.send(1, Packet::new(0x0aa3).w(slot).l(ORE).b(0));
        r.check();
    };
    // Nothing happens while the window is closed.
    refine(&mut r, slot);
    assert_eq!((r.item(1, SWORD).unwrap().refine, r.amount(1, ORE)), (0, 200));
    r.script(1, "refineui;");
    r.check();
    assert_eq!(r.got(1, 0x0aa0).len(), 1);
    r.send(1, Packet::new(0x0aa1).w(slot));
    r.check();
    assert_eq!(r.got(1, 0x0aa2).len(), 1);
    // Up to seven it is safe.
    for level in 1..=7 {
        refine(&mut r, slot);
        assert_eq!((r.item(1, SWORD).unwrap().refine, r.amount(1, ORE)), (level, 200 - u32::from(level)));
    }
    assert_eq!(r.zeny(1), RICH - 7 * 50);
    // Neither the ore itself nor an empty slot, nor what is not an ore for it.
    let ore = r.at(1, ORE);
    refine(&mut r, ore);
    refine(&mut r, 60);
    refine(&mut r, u16::MAX);
    r.send(1, Packet::new(0x0aa3).w(slot).l(SWORD).b(0));
    assert_eq!((r.item(1, SWORD).unwrap().refine, r.amount(1, ORE), r.zeny(1)), (7, 193, RICH - 350));
    // From here on it can break.
    let (mut better, mut broken) = (0, 0);
    while better == 0 || broken == 0 {
        // At ten there is nothing left to try.
        if r.item(1, SWORD).is_none_or(|sword| sword.refine == 10) {
            r.script(1, "delitem 1101,countitem(1101); getitem2 1101,1,1,7,0,0,0,0,0;");
        }
        let slot = r.at(1, SWORD);
        let (before, ore) = (r.item(1, SWORD).unwrap().refine, r.amount(1, ORE));
        refine(&mut r, slot);
        assert_eq!(r.amount(1, ORE), ore - 1);
        match r.item(1, SWORD) {
            Some(sword) if sword.refine > before => better += 1,
            Some(sword) => assert!(sword.refine <= before),
            None => broken += 1,
        }
    }
    println!("{better} better, {broken} broken");
    r.send(1, Packet::new(0x0aa4));
    r.check();

    // What the scripts of smiths do.
    r.script(1, "delitem 1101,countitem(1101); getitem2 1101,1,1,4,0,0,0,0,0; equip 1101;");
    r.check();
    assert_ne!(r.item(1, SWORD).unwrap().worn, 0, "{}", r.story(1));
    r.script(1, "@chance = getequippercentrefinery(EQI_HAND_R); successrefitem EQI_HAND_R;");
    r.check();
    assert_eq!(r.item(1, SWORD).unwrap().refine, 5);
    r.script(1, "downrefitem EQI_HAND_R,2;");
    r.check();
    assert_eq!(r.item(1, SWORD).unwrap().refine, 3);
    assert_ne!(r.item(1, SWORD).unwrap().worn, 0);
    r.script(1, "failedrefitem EQI_HAND_R;");
    r.check();
    assert_eq!(r.item(1, SWORD), None);
}

fn grades() {
    const CLAYMORE: u32 = 21063;
    const DUST: u32 = 1_000_337;
    const JEWEL: u32 = 1_000_325;
    let mut r = Realm::new(Ruleset::Renewal);
    r.join(0, 1, &[(JEWEL, 100), (DUST, 100)]);
    r.script(1, "Zeny = 1000000000; enchantgradeui;");
    r.check();
    assert_eq!(r.got(1, 0x0ae2).len(), 1, "{}", r.story(1));
    let (mut better, mut broken) = (0, 0);
    while better == 0 || broken == 0 {
        r.script(1, "delitem 21063,countitem(21063); getitem2 21063,1,1,11,0,0,0,0,0;");
        let slot = r.at(1, CLAYMORE);
        r.send(1, Packet::new(0x0b59).w(slot));
        let jewels = r.amount(1, JEWEL);
        r.send(1, Packet::new(0x0b5b).w(slot).l(0).b(1).l(1).b(0));
        r.check();
        assert_eq!(r.amount(1, JEWEL), jewels - 1, "{}", r.story(1));
        match r.item(1, CLAYMORE) {
            Some(sword) => {
                assert_eq!((sword.grade, sword.refine), (1, 0));
                better += 1;
            }
            None => broken += 1,
        }
    }
    r.send(1, Packet::new(0x0b5c));
    r.check();
}

/// Cards, unknown items and broken ones.
fn repairs(ruleset: Ruleset) {
    const CARD: u32 = 4043;
    const IRON_ORE: u32 = 1002;
    let mut r = Realm::new(ruleset);
    let mut smith = Realm::new_merchant(1);
    smith.character.job = 10;
    smith.skills.extend((94..=114).map(|id| Skill { id, level: 10, flag: 0 }));
    r.enter(0, smith);
    r.join(0, 2, &[(CARD, 2)]);
    r.script(2, "getitem2 1101,1,1,0,1,0,0,0,0;");
    r.check();

    // A broken sword takes a card, but not two of them into one place.
    let (card, sword) = (r.at(2, CARD), r.at(2, SWORD));
    r.screen(2);
    r.send(2, Packet::new(0x017a).w(card));
    r.check();
    assert_eq!(r.choices(2, 0x017b), [sword]);
    r.send(2, Packet::new(0x017c).w(card).w(sword));
    r.check();
    assert_eq!(r.item(2, SWORD).unwrap().cards, [CARD, 0, 0, 0]);
    assert_eq!(r.amount(2, CARD), 1);
    r.send(2, Packet::new(0x017c).w(card).w(card));
    r.send(2, Packet::new(0x017c).w(sword).w(sword));
    r.send(2, Packet::new(0x017c).w(card).w(90));
    r.check();
    assert_eq!(r.amount(2, CARD), 1);

    // The smith needs iron ore for it.
    r.screen(1);
    r.send(1, Packet::new(0x0438).w(1).w(108).l(2));
    r.wait(10_000);
    r.check();
    let list = r.got(1, 0x0b65);
    assert_eq!(list.len(), 1, "{}", r.story(1));
    let slot = u16::from_le_bytes([list[0][4], list[0][5]]);
    let repair = |slot: u16| Packet::new(0x0b66).w(slot).l(SWORD).text("", 18);
    r.send(1, repair(slot));
    r.check();
    assert!(r.item(2, SWORD).unwrap().damaged);
    r.script(1, "getitem 1002,3;");
    r.send(1, Packet::new(0x0438).w(1).w(108).l(2));
    r.wait(10_000);
    r.send(1, repair(slot));
    r.check();
    assert!(!r.item(2, SWORD).unwrap().damaged, "{}", r.story(1));
    assert_eq!(r.amount(1, IRON_ORE), 2);
    r.send(1, repair(slot));
    assert_eq!(r.amount(1, IRON_ORE), 2);

    // Nobody knows what this is.
    r.script(1, "getitem2 1101,1,0,0,0,0,0,0,0;");
    r.cast(1, IDENTIFY, 1);
    let sword = r.at(1, SWORD);
    assert_eq!(r.choices(1, 0x0177), [sword]);
    r.send(1, Packet::new(0x0178).w(sword));
    r.check();
    assert!(r.item(1, SWORD).unwrap().identified);
    // An NPC repairs everything.
    r.script(1, "getitem2 1101,1,1,0,1,0,0,0,0; repairall;");
    r.check();
    assert!(r.saved(1).inventory.iter().flatten().all(|s| !s.damaged));
}

/// A guild whose leader and member share what is in its storage.
fn guild_storages(ruleset: Ruleset) {
    const EMPERIUM: u32 = 714;
    let mut r = Realm::new(ruleset);
    r.join(0, 1, &[(EMPERIUM, 1), (POTION, 100)]);
    r.join(0, 2, &[]);
    r.join(0, 3, &[]);
    r.script(1, "guildopenstorage;");
    r.check();
    r.send(1, Packet::new(0x0165).l(1001).text("Knights", 24));
    let guild = r.saved(1).character.guild;
    for id in [2, 3] {
        r.send(1, Packet::new(0x0168).l(id).l(1).l(1001));
        r.send(id, Packet::new(0x016b).l(guild).l(1));
        assert_eq!(r.saved(id).character.guild, guild);
    }
    r.check();
    let open = |r: &mut Realm, id: u32| {
        r.screen(id);
        r.script(id, "guildopenstorage;");
        r.wait(200);
        r.check();
        r.sees(id, "Guild Storage")
    };
    let put = |r: &mut Realm, id: u32, amount: u32| {
        let slot = r.at(id, POTION);
        r.send(id, Packet::new(0x0364).w(slot).l(amount));
        r.check();
    };
    let take = |r: &mut Realm, id: u32, amount: u32| {
        r.send(id, Packet::new(0x0365).w(1).l(amount));
        r.check();
    };
    let close = |r: &mut Realm, id: u32| {
        r.send(id, Packet::new(0x0193));
        r.check();
    };
    let stored = |r: &Realm| {
        let (own, all) = (r.database.players.values(), r.database.count(POTION));
        all - own.map(|p| sum(&p.inventory, POTION)).sum::<u32>()
    };
    // The guild has to learn it first.
    assert!(!open(&mut r, 1));
    let mut r = r.restart(ruleset);
    let record = r.database.records.get_mut(&("guild".to_owned(), guild)).unwrap();
    let mut data: serde_json::Value = serde_json::from_str(record.data.as_deref().unwrap()).unwrap();
    let skills = data["skill"].as_array_mut().unwrap();
    skills.resize(skills.len().max(17), serde_json::Value::Null);
    skills[16] = serde_json::json!({ "id": 10016, "lv": 1 });
    record.data = Some(data.to_string().into());
    let mut r = Realm::restarted(ruleset, std::mem::take(&mut r.database));
    r.back(0, 1);
    r.back(0, 2);

    // Members may look into it only if the leader says so.
    assert!(!open(&mut r, 2));
    let rookies = |mode: u32| Packet::new(0x0161).l(19).l(mode).l(19).l(0).text("Rookie", 24).sized();
    r.send(1, rookies(0x100));
    assert!(open(&mut r, 1), "{}", r.story(1));
    put(&mut r, 1, 60);
    // Only one can look into it at a time, on whichever map.
    assert!(!open(&mut r, 2));
    r.travel(2);
    assert!(!open(&mut r, 2));
    take(&mut r, 2, 10);
    assert_eq!((r.amount(1, POTION), r.amount(2, POTION)), (40, 0));
    close(&mut r, 1);
    assert_eq!(stored(&r), 60);

    // From here on nothing appears or disappears, whatever is saved when.
    r.watched = Some((POTION, Vec::new()));
    take(&mut r, 1, 10);
    assert_eq!(r.amount(1, POTION), 40);
    // Leaves with the storage open.
    assert!(open(&mut r, 2), "{}", r.story(2));
    take(&mut r, 2, 25);
    r.travel(2);
    assert_eq!((r.amount(2, POTION), stored(&r)), (25, 35));
    assert!(open(&mut r, 1));
    take(&mut r, 1, 5);
    r.quit(1);
    assert_eq!(stored(&r), 30);
    // Saved while it is open, as every few minutes and for a letter.
    assert!(open(&mut r, 2));
    put(&mut r, 2, 5);
    r.scenes.iter_mut().for_each(|s| s.map.save_ruled());
    r.settle();
    assert_eq!(stored(&r), 35);
    put(&mut r, 2, 5);
    r.scenes[0].map.with_rules(|map| map.engine.saves.push(2));
    r.settle();
    assert_eq!(stored(&r), 40);
    // Too much, nothing, and what is not there.
    for (slot, amount) in [(1, 41), (1, 0), (1, u32::MAX), (2, 1), (0, 1), (900, 1)] {
        r.send(2, Packet::new(0x0365).w(slot).l(amount));
    }
    r.check();
    close(&mut r, 2);
    assert_eq!((r.amount(2, POTION), stored(&r)), (15, 40));
    let counts = r.watched.take().unwrap().1;
    assert!(counts.len() > 4 && counts.iter().all(|n| *n == 100), "{counts:?}");

    // Who did what.
    r.screen(2);
    r.script(2, "guildopenstorage_log;");
    r.check();
    let log = r.got(2, 0x09da);
    assert_eq!(log.len(), 1, "{}", r.story(2));
    assert_eq!(u16::from_le_bytes([log[0][6], log[0][7]]), 5);
    assert!(["Player1", "Player2"].iter().all(|n| log[0].windows(7).any(|w| w == n.as_bytes())));

    r.back(0, 1);
    r.send(1, rookies(0));
    r.check();
    assert!(!open(&mut r, 2));
    // What belongs to the guild stays with it when a member leaves, whether
    // they are here or not.
    r.script(2, &format!("getitembound {APPLE},3,Bound_Guild;"));
    r.back(0, 3);
    r.script(3, &format!("getitembound {APPLE},4,Bound_Guild;"));
    r.quit(3);
    r.send(2, Packet::new(0x0159).l(guild).l(2).l(1002).text("bye", 40));
    r.send(1, Packet::new(0x015b).l(guild).l(3).l(1003).text("bye", 40));
    r.check();
    assert_eq!((r.saved(2).character.guild, r.amount(2, APPLE)), (0, 0));
    r.back(0, 3);
    r.wait(200);
    assert_eq!((r.saved(3).character.guild, r.amount(3, APPLE)), (0, 0), "{}", r.story(3));
    assert!(open(&mut r, 1));
    close(&mut r, 1);
    assert_eq!(r.database.count(APPLE), 7);
    // It is all there after a restart, and gone with the guild.
    let mut r = r.restart(ruleset);
    r.back(0, 1);
    assert!(open(&mut r, 1));
    take(&mut r, 1, 40);
    close(&mut r, 1);
    assert_eq!(stored(&r), 0);
    r.check();
}

/// A letter whose items arrive when the player has just gone to another map,
/// or logged out, or cannot carry them.
fn letters_that_miss_their_reader(ruleset: Ruleset) {
    let mut r = Realm::new(ruleset);
    r.join(0, 1, &[(POTION, 10)]);
    r.join(1, 2, &[]);
    r.send(1, Packet::new(0x0a08).text("Player2", 24));
    r.send(1, Packet::new(0x0a04).w(2).w(3));
    r.wait(1500);
    let letter = Packet::new(0x0a6e).text("Player2", 24).text("Player1", 24).l(1000).l(0).w(3).w(6).l(1002);
    r.send(1, letter.text("Hey", 3).text("howdy", 6).sized());
    r.wait(500);
    let ask = || MapRequest::Other(Packet::new(0x09f3).l(1).l(0).b(0).0);
    let zeny = |r: &mut Realm| {
        let packet = MapRequest::Other(Packet::new(0x09f1).l(1).l(0).b(0).0);
        let scene = r.scene_of(2);
        r.scenes[scene].request(2, packet);
    };
    let look = |r: &mut Realm| {
        r.send(2, Packet::new(0x09e8).b(0).l(0).l(0));
        r.wait(1500);
    };
    look(&mut r);
    let before = r.zeny(2);
    for step in 0..2 {
        let scene = r.scene_of(2);
        r.scenes[scene].request(2, ask());
        if step == 0 {
            zeny(&mut r);
        }
        // The answer has not come yet.
        r.go(2, 1 - scene, Pos::new(50, 50));
        r.wait(1500);
        r.check();
        assert_eq!((r.amount(2, POTION), r.zeny(2)), (0, before), "{}", r.story(2));
        look(&mut r);
    }
    r.send(2, Packet::new(0x09f3).l(1).l(0).b(0));
    r.wait(1500);
    zeny(&mut r);
    r.wait(1500);
    r.check();
    assert_eq!((r.amount(2, POTION), r.zeny(2)), (3, before + 1000), "{}", r.story(2));
    // Only once.
    r.wait(1500);
    look(&mut r);
    r.send(2, Packet::new(0x09f3).l(1).l(0).b(0));
    r.wait(1500);
    assert_eq!(r.amount(2, POTION), 3);
}

/// An inventory with places that were bought.
fn more_places(ruleset: Ruleset) {
    let mut r = Realm::new(ruleset);
    // Light, and each needs a place of its own.
    const FLOWER: u32 = 2207;
    let flowers: Vec<(u32, u16)> = (0..120).map(|_| (FLOWER, 1)).collect();
    let mut saved = Realm::new_player(1, &flowers);
    saved.character.stats[0] = 99;
    saved.status = serde_json::json!({ "character": { "inventory_slots": 122 } });
    r.enter(0, saved);
    r.check();
    // Everything is still there when something changes.
    r.script(1, "getitem 501,2;");
    r.script(1, "consumeitem 501;");
    assert_eq!((r.amount(1, FLOWER), r.amount(1, POTION)), (120, 2), "{}", r.story(1));
    r.travel(1);
    r.script(1, "getitem 512,1; getitem 909,1;");
    assert_eq!((r.amount(1, FLOWER), r.amount(1, APPLE), r.amount(1, JELLOPY)), (120, 1, 0));
}

/// Whoever talks to an NPC cannot trade: the script counts on what they have.
fn no_trades_in_dialogues(ruleset: Ruleset) {
    let mut r = Realm::new(ruleset);
    r.join(0, 1, &[(POTION, 10)]);
    r.join(0, 2, &[]);
    r.screen(2);
    let asked = |r: &mut Realm, from: u32, to: u32| {
        r.screen(to);
        r.send(from, Packet::new(0x00e4).l(to));
        r.check();
        !r.got(to, 0x01f4).is_empty()
    };
    r.script(1, "mes \"Wait\"; next; mes \"Done\"; close;");
    assert!(!asked(&mut r, 1, 2) && !asked(&mut r, 2, 1));
    // The question may be older than the dialogue.
    let npc = r.scenes[0].map.game.npcs.system().id;
    r.want(1, MapRequest::NpcNext { id: npc });
    assert!(!asked(&mut r, 2, 1));
    r.want(1, MapRequest::NpcClose { id: npc });
    assert!(asked(&mut r, 2, 1), "{}", r.story(1));
    r.script(1, "mes \"Wait\"; next; close;");
    r.send(1, Packet::new(0x00e6).b(3));
    r.send(1, Packet::new(0x00e8).w(2).l(4));
    r.send(1, Packet::new(0x00eb));
    r.send(2, Packet::new(0x00eb));
    r.send(1, Packet::new(0x00ef));
    r.send(2, Packet::new(0x00ef));
    assert_eq!((r.amount(1, POTION), r.amount(2, POTION)), (10, 0));
    // Nor does one that only sleeps keep them.
    r.want(1, MapRequest::NpcNext { id: npc });
    r.want(1, MapRequest::NpcClose { id: npc });
    r.script(1, "sleep2 60000;");
    assert!(asked(&mut r, 2, 1), "{}", r.story(1));
}

/// Two maps, on the first of which these NPCs stand.
fn with_npcs(ruleset: Ruleset, names: &[&str]) -> Realm {
    let game = game(ruleset);
    let npcs = names.iter().map(|n| game.npcs.named(n).unwrap().clone()).collect();
    let cells = Cells::new(100, 100, vec![0; 10_000]).unwrap();
    let field = Map::new(MAP.into(), cells.into(), game, Setup { npcs, ..Setup::default() });
    Realm::with(vec![Scene::of(field), Scene::on(TOWN, ruleset, &[])], Database::default())
}

fn npc_shops(ruleset: Ruleset) {
    let mut r = with_npcs(ruleset, &["TestNear"]);
    r.join(0, 1, &[(SWORD, 1)]);
    r.enter(0, Realm::new_merchant(2));
    let buy = |r: &mut Realm, id: u32, list: &[(u32, u16)]| {
        r.screen(id);
        r.want(id, MapRequest::ShopBuy(list.to_vec()));
        r.got(id, 0x00ca).first().map(|p| p[2])
    };
    // Without an open shop, and one that nobody opened.
    assert_ne!(buy(&mut r, 1, &[(POTION, 1)]), Some(0));
    r.call_shop(1, "TestZeny", 1);
    assert_eq!(r.got(1, 0x0b77).len(), 1, "{}", r.story(1));
    assert_eq!(buy(&mut r, 1, &[(POTION, 10), (SWORD, 1)]), Some(0));
    let sword = r.scenes[0].map.game.data.items.get(SWORD).unwrap().buy;
    assert_eq!((r.zeny(1), r.amount(1, POTION), r.amount(1, SWORD)), (RICH - 1000 - sword, 10, 2));
    // The shop is closed now.
    assert_ne!(buy(&mut r, 1, &[(POTION, 1)]), Some(0));
    for list in [&[(APPLE, 1)][..], &[(POTION, 0)], &[(POTION, 30_001)], &[(POTION, 20_000)], &[]] {
        r.call_shop(1, "TestZeny", 1);
        buy(&mut r, 1, list);
        assert_eq!((r.zeny(1), r.amount(1, POTION)), (RICH - 1000 - sword, 10), "{list:?}");
    }
    // Merchants pay less and get more, where the shop allows it.
    let near = r.scenes[0].map.game.npcs.named("TestNear").unwrap().id;
    r.step_to(2, Pos::new(58, 60));
    r.want(2, MapRequest::Npc { id: near });
    assert_eq!(r.got(2, 0x00c4).len(), 1, "{}", r.story(2));
    r.want(2, MapRequest::ShopOpen { id: near, sell: false });
    assert_eq!(buy(&mut r, 2, &[(POTION, 10)]), Some(0));
    assert_eq!((r.zeny(2), r.amount(2, POTION)), (RICH - 760, 10));
    r.want(2, MapRequest::ShopOpen { id: near, sell: true });
    assert_eq!(r.got(2, 0x00c7).len(), 1);
    r.want(2, MapRequest::ShopSell(vec![(0, 4), (0, 7)]));
    assert_eq!(r.zeny(2), RICH - 760);
    let slot = r.at(2, POTION) - 2;
    r.want(2, MapRequest::ShopOpen { id: near, sell: true });
    r.want(2, MapRequest::ShopSell(vec![(slot, 100)]));
    assert_eq!(r.zeny(2), RICH - 760);
    let (had, before) = (r.amount(2, POTION), r.zeny(2));
    let price = r.scenes[0].map.game.data.items.get(POTION).unwrap().sell;
    r.want(2, MapRequest::ShopOpen { id: near, sell: true });
    r.want(2, MapRequest::ShopSell(vec![(slot, 4)]));
    assert_eq!((r.amount(2, POTION), r.zeny(2)), (had - 4, before + 4 * (price * 124 / 100)));
    // Too far away.
    r.step_to(2, Pos::new(10, 10));
    r.want(2, MapRequest::ShopOpen { id: near, sell: false });
    assert_ne!(buy(&mut r, 2, &[(POTION, 1)]), Some(0));

    // Scripts change what shops have, on all maps.
    r.travel(2);
    r.call_shop(2, "TestZeny", 1);
    r.script(1, "npcshopadditem \"TestZeny\",512,7; npcshopdelitem \"TestZeny\",501;");
    r.check();
    r.call_shop(2, "TestZeny", 1);
    assert_eq!(buy(&mut r, 2, &[(APPLE, 1)]), Some(0));
    r.call_shop(2, "TestZeny", 1);
    assert_ne!(buy(&mut r, 2, &[(POTION, 1)]), Some(0));
}

fn other_shops(ruleset: Ruleset) {
    let mut r = Realm::new(ruleset);
    r.join(0, 1, &[(JELLOPY, 10)]);
    let buy = |r: &mut Realm, shop: &str, item: u32, amount: u16, points: u32| {
        r.call_shop(1, shop, 0);
        assert_eq!(r.got(1, 0x0287).len(), 1, "{}", r.story(1));
        r.send(1, Packet::new(0x0288).l(points).w(1).w(amount).l(item).sized());
        r.check();
        let result = r.got(1, 0x0289);
        u16::from_le_bytes([result[0][10], result[0][11]])
    };
    // Items for items.
    assert_eq!(buy(&mut r, "TestItems", POTION, 4, 0), 0);
    assert_eq!((r.amount(1, JELLOPY), r.amount(1, POTION)), (2, 4));
    for (item, amount) in [(POTION, 2), (POTION, 0), (APPLE, 1), (POTION, 0xffff), (SWORD, 1)] {
        assert_ne!(buy(&mut r, "TestItems", item, amount, 0), 0);
        assert_eq!((r.amount(1, JELLOPY), r.amount(1, POTION)), (2, 4), "{item} {amount}");
    }
    // Points and cash.
    for (shop, variable, price) in [("TestPoints", "#TESTPOINTS", 5), ("TestCash", "#CASHPOINTS", 20)] {
        let had = r.amount(1, POTION);
        assert_ne!(buy(&mut r, shop, POTION, 1, 0), 0);
        r.script(1, &format!("{variable} = {};", price * 3));
        assert_ne!(buy(&mut r, shop, POTION, 4, 0), 0);
        assert_ne!(buy(&mut r, shop, POTION, 1, u32::MAX), 0);
        assert_eq!(r.amount(1, POTION), had);
        assert_eq!(buy(&mut r, shop, POTION, 2, 0), 0, "{shop}");
        assert_eq!(r.amount(1, POTION), had + 2);
        r.screen(1);
        r.script(1, &format!("dispbottom \"left \" + {variable};"));
        assert!(r.sees(1, &format!("left {price}")), "{shop}: {}", r.story(1));
    }
    r.quit(1);
    assert_eq!(r.database.count(JELLOPY), 2);
}

/// Shops with a limited stock, which outlives a restart.
fn market_shops(ruleset: Ruleset) {
    let mut r = Realm::new(ruleset);
    r.join(0, 1, &[]);
    r.join(1, 2, &[]);
    let open = |r: &mut Realm, id: u32| {
        r.call_shop(id, "TestMarket", 0);
        r.got(id, 0x0b7a).len()
    };
    let buy = |r: &mut Realm, id: u32, item: u32, amount: u32| {
        r.screen(id);
        r.send(id, Packet::new(0x09d6).l(item).l(amount).sized());
        r.check();
        let result = r.got(id, 0x0b4e)[0][4..6] == [0, 0];
        r.send(id, Packet::new(0x09d8));
        result
    };
    assert_eq!(open(&mut r, 1), 1, "{}", r.story(1));
    r.saves.clear();
    assert!(buy(&mut r, 1, POTION, 4));
    assert_eq!((r.zeny(1), r.amount(1, POTION)), (RICH - 400, 4));
    // What was sold is written with the one who bought it.
    assert_eq!(r.saves, [[1001]]);
    // The other map knows what is left.
    open(&mut r, 2);
    assert!(!buy(&mut r, 2, POTION, 7));
    open(&mut r, 2);
    assert!(buy(&mut r, 2, POTION, 5));
    for amount in [2, 0xffff, 0x1_0001, u32::MAX] {
        open(&mut r, 1);
        buy(&mut r, 1, POTION, amount);
        assert_eq!((r.zeny(1), r.amount(1, POTION)), (RICH - 400, 4), "{amount}");
    }
    let mut r = r.restart(ruleset);
    r.back(0, 1);
    open(&mut r, 1);
    assert!(!buy(&mut r, 1, POTION, 2));
    open(&mut r, 1);
    assert!(buy(&mut r, 1, POTION, 1));
    r.script(1, "npcshopupdate \"TestMarket\",501,0,3;");
    r.check();
    open(&mut r, 1);
    assert!(buy(&mut r, 1, POTION, 3));
}

fn barters(ruleset: Ruleset) {
    let mut r = with_npcs(ruleset, &["TestExtended"]);
    let mut saved = Realm::new_player(1, &[(JELLOPY, 20), (SWORD, 1), (SWORD, 1)]);
    saved.inventory[1].as_mut().unwrap().refine = 1;
    r.enter(0, saved);
    r.join(1, 2, &[(JELLOPY, 20)]);
    let barter = |r: &mut Realm, id: u32, item: u32, index: u32, amount: u32| {
        r.call_shop(id, "TestBarter", 0);
        assert_eq!(r.got(id, 0x0b78).len(), 1, "{}", r.story(id));
        r.send(id, Packet::new(0x0b0f).l(item).l(amount).w(0).l(index).sized());
        r.check();
        let result = r.got(id, 0x00ca).first().map(|p| p[2]);
        r.send(id, Packet::new(0x0b12));
        result
    };
    assert_eq!(barter(&mut r, 1, POTION, 0, 2), Some(0));
    assert_eq!((r.amount(1, JELLOPY), r.amount(1, POTION)), (14, 2));
    // 2^31 times two of something needs nothing at all, says rAthena.
    for (index, amount) in [(0, 5), (0, 0), (1, 1 << 31), (0, u32::MAX), (1, 65_536), (7, 1)] {
        assert_ne!(barter(&mut r, 1, POTION, index, amount), Some(0), "{index} {amount}");
        assert_eq!((r.amount(1, JELLOPY), r.amount(1, POTION), r.amount(1, SWORD)), (14, 2, 2), "{index} {amount}");
    }
    // There are two of these, for all maps and after a restart.
    r.saves.clear();
    assert_eq!(barter(&mut r, 1, SWORD, 1, 1), Some(0));
    assert_eq!(r.saves, [[1001]]);
    assert_eq!((r.amount(1, JELLOPY), r.amount(1, SWORD)), (12, 3));
    assert_ne!(barter(&mut r, 2, SWORD, 1, 2), Some(0));
    assert_eq!(barter(&mut r, 2, SWORD, 1, 1), Some(0));
    assert_ne!(barter(&mut r, 1, SWORD, 1, 1), Some(0));

    // The larger window: zeny and several items, for a refined one.
    let npc = r.scenes[0].map.game.npcs.named("TestExtended").unwrap().id;
    r.screen(1);
    r.want(1, MapRequest::Npc { id: npc });
    assert_eq!(r.got(1, 0x0b79).len(), 1, "{}", r.story(1));
    let deal = |r: &mut Realm| {
        r.screen(1);
        r.send(1, Packet::new(0x0b57).l(SWORD).l(0).l(1).sized());
        r.check();
        r.got(1, 0x00ca).first().map(|p| p[2])
    };
    assert_eq!(deal(&mut r), Some(0));
    assert_eq!((r.zeny(1), r.amount(1, JELLOPY)), (RICH - 100, 10));
    let mut refines: Vec<_> =
        r.saved(1).inventory.iter().flatten().filter(|s| s.item == SWORD).map(|s| s.refine).collect();
    refines.sort_unstable();
    assert_eq!(refines, [0, 0, 3]);
}

/// The shop behind a button of the client.
fn cash_shops(ruleset: Ruleset) {
    let mut r = Realm::new(ruleset);
    r.join(0, 1, &[]);
    r.script(1, "#CASHPOINTS = 50; #KAFRAPOINTS = 1000;");
    let buy = |r: &mut Realm, amount: u32, free: u32, times: u16| {
        let packet = Packet::new(0x0848).w(times).l(free);
        let packet = (0..times).fold(packet, |p, _| p.l(POTION).l(amount).w(0));
        r.screen(1);
        r.send(1, packet.sized());
        r.check();
        r.amount(1, POTION)
    };
    assert_eq!(buy(&mut r, 1, 0, 1), 0, "the window is not open");
    r.screen(1);
    r.send(1, Packet::new(0x0b6d).l(0));
    r.check();
    assert!(!r.screen(1).is_empty());
    r.saves.clear();
    assert_eq!(buy(&mut r, 2, 0, 1), 2, "{}", r.story(1));
    assert_eq!(r.saves, [[1001]]);
    assert_eq!(buy(&mut r, 2, 15, 1), 4);
    // Too much, nothing, more free points than it costs, and long lists.
    for (amount, free, times) in
        [(3, 0, 1), (100, 0, 1), (u32::MAX, 0, 1), (1, 500, 1), (1, u32::MAX, 1), (99, 0, 4000)]
    {
        assert_eq!(buy(&mut r, amount, free, times), 4, "{amount} {free} {times}");
    }
    r.screen(1);
    r.script(1, "dispbottom \"left \" + #CASHPOINTS + \" \" + #KAFRAPOINTS;");
    assert!(r.sees(1, "left 25 985"));
    // Clients ask for the goods on every map and get them once, after each login.
    let goods = |r: &mut Realm| {
        r.screen(1);
        r.send(1, Packet::new(0x08c9));
        r.check();
        let lists = r.got(1, 0x08ca);
        // Number, price, sprite and place of each.
        assert!(lists.iter().all(|p| p.len() == 8 + 14 * usize::from(p[4])), "{lists:?}");
        !lists.is_empty()
    };
    assert!(goods(&mut r));
    assert!(!goods(&mut r));
    r.quit(1);
    r.back(0, 1);
    assert!(goods(&mut r));
    r.travel(1);
    assert!(!goods(&mut r));
}

/// Few of each, for a while, and the same ones on all maps.
fn sales(ruleset: Ruleset) {
    const SALE: u16 = 8;
    let mut r = Realm::new(ruleset);
    r.join(0, 1, &[]);
    r.join(1, 2, &[]);
    r.in_database();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as u32;
    let add = |r: &mut Realm, item: u32, amount: u32, start: u32| {
        r.screen(1);
        r.send(1, Packet::new(0x0a3d).l(1).l(item).l(amount).l(start).w(2));
        r.check();
        r.got(1, 0x09af).first().map(|p| p[2])
    };
    // The window is for game masters.
    assert_eq!(add(&mut r, APPLE, 10, now + 5), None);
    r.script(1, "atcommand \"@limitedsale\";");
    r.check();
    assert!(has(&r.screen(1), 0x09b5));
    let start = now + 600;
    let bad = [(POTION, 5, start), (APPLE, 0, start), (APPLE, u32::MAX, start), (APPLE, 5, now - 100)];
    for (item, amount, start) in bad {
        assert_eq!(add(&mut r, item, amount, start), Some(1), "{item} {amount} {start}");
    }
    assert_eq!(add(&mut r, SWORD, 5, start), Some(0), "{}", r.story(1));
    assert_eq!(add(&mut r, SWORD, 5, start), Some(2));
    // One that runs already.
    let exits = r.scenes[0].map.exits.clone().unwrap();
    assert!(exits.sales.add(APPLE, [i64::from(now) - 5, i64::from(now) + 600, 10], |r| exits.save_record(r)));
    r.screen(2);
    r.wait(300);
    for id in [1, 2] {
        let seen = r.screen(id);
        assert!(has(&seen, 0x09b2) && has(&seen, 0x09c4), "{}", r.story(id));
    }
    let buy = |id: u32, items: &[(u32, u32)], r: &mut Realm| {
        let packet = Packet::new(0x0848).w(items.len() as u16).l(0);
        let packet = items.iter().fold(packet, |p, (item, amount)| p.l(*item).l(*amount).w(SALE));
        r.screen(id);
        r.send(id, packet.sized());
        r.check();
    };
    for id in [1, 2] {
        r.script(id, "#CASHPOINTS = 100;");
        r.send(id, Packet::new(0x0b6d).l(0));
        r.check();
    }
    let stored = |r: &Realm| {
        let sale = r.database.records.values().find(|r| r.kind == "sale" && r.id == APPLE)?;
        let sale: serde_json::Value = serde_json::from_str(sale.data.as_deref()?).unwrap();
        sale["amount"].as_i64()
    };
    r.screen(2);
    buy(1, &[(APPLE, 3)], &mut r);
    assert_eq!((r.amount(1, APPLE), stored(&r)), (3, Some(7)), "{}", r.story(1));
    // Everyone hears how many are left.
    r.wait(300);
    let left = r.got(2, 0x09c4);
    assert_eq!(left.last().map(|p| number(p, 6)), Some(7), "{}", r.story(2));
    // More than there are, also in parts, and one whose time has not come.
    for items in [&[(APPLE, 8)][..], &[(APPLE, 4), (APPLE, 4)], &[(APPLE, 1), (SWORD, 1)], &[(APPLE, u32::MAX)]] {
        buy(2, items, &mut r);
        assert_eq!((r.amount(2, APPLE), stored(&r)), (0, Some(7)), "{items:?}");
    }
    // Too expensive for them: nothing is gone.
    r.script(2, "#CASHPOINTS = 10;");
    buy(2, &[(APPLE, 5)], &mut r);
    assert_eq!((r.amount(2, APPLE), stored(&r)), (0, Some(7)));
    r.script(2, "#CASHPOINTS = 100;");
    buy(2, &[(APPLE, 3), (APPLE, 4)], &mut r);
    assert_eq!((r.amount(2, APPLE), stored(&r)), (7, None), "{}", r.story(2));
    r.wait(300);
    assert!(has(&r.screen(1), 0x09b3));
    buy(1, &[(APPLE, 1)], &mut r);
    assert_eq!(r.amount(1, APPLE), 3);
    // It is still planned after a restart, until someone removes it.
    let mut r = r.restart(ruleset);
    r.back(0, 1);
    assert!(r.scenes[0].map.exits.as_ref().unwrap().sales.get(SWORD).is_some_and(|s| s.amount == 5));
    r.send(1, Packet::new(0x09b0).l(1).l(SWORD));
    assert!(r.database.records.values().any(|r| r.kind == "sale"));
    r.script(1, "atcommand \"@limitedsale\";");
    r.send(1, Packet::new(0x09b0).l(1).l(SWORD));
    r.check();
    assert!(!r.database.records.values().any(|r| r.kind == "sale" && r.data.is_some()));
}

/// New hair, and a hat that comes with a letter.
fn stylists() {
    let mut r = Realm::new(Ruleset::Renewal);
    r.join(0, 1, &[]);
    let hair = |r: &mut Realm| r.saved(1).character.hair_style;
    let style = |color: u16, top: u16| Packet::new(0x0afc).w(color).w(0).w(0).w(top).w(0).w(0).w(0);
    // Nobody is here to do it.
    r.send(1, style(1, 1));
    r.check();
    assert_eq!(r.zeny(1), RICH);
    r.script(1, "openstylist;");
    r.check();
    let before = hair(&mut r);
    r.saves.clear();
    r.send(1, style(1, 1));
    r.check();
    assert_eq!(r.zeny(1), RICH - 101_000, "{}", r.story(1));
    assert_eq!((hair(&mut r), r.saved(1).character.hair_color), (before, 1));
    assert_eq!(r.saves[0], [1001]);
    assert_eq!(r.database.players[&1001].character.zeny, RICH - 101_000);
    assert_eq!(r.database.records.keys().filter(|(kind, _)| kind == "mail").count(), 1);
    r.send(1, style(999, 0));
    assert_eq!(r.zeny(1), RICH - 101_000);
    r.send(1, Packet::new(0x0a48));
    r.send(1, style(2, 0));
    assert_eq!(r.zeny(1), RICH - 101_000);
}

/// An item on the floor belongs to nobody any more, also after a crash.
fn floors(ruleset: Ruleset) {
    let mut r = Realm::new(ruleset);
    r.join(0, 1, &[(POTION, 10)]);
    r.join(0, 2, &[]);
    r.scenes[0].map.with_rules(|map| map.engine.saves.extend([1, 2]));
    r.settle();
    r.watched = Some((POTION, Vec::new()));
    r.want(1, MapRequest::Drop { slot: 0, amount: 4 });
    let item = *r.scenes[0].map.items.keys().next().unwrap();
    r.want(2, MapRequest::PickUp { id: item });
    r.scenes[0].map.with_rules(|map| map.engine.saves.push(2));
    r.settle();
    let story = r.story(2);
    assert_eq!((r.amount(1, POTION), r.amount(2, POTION)), (6, 4), "{story}");
    assert_eq!(r.watched.take().unwrap().1, [6, 10]);
}

/// An item with a new name and weight still does what it did, and one with
/// a new script does that.
fn changed_items(ruleset: Ruleset) {
    const OWN: u32 = 503;
    let mut r = Realm::new(ruleset);
    r.join(0, 1, &[(OWN, 2)]);
    r.script(1, "percentheal -90,0;");
    let before = r.saved(1).character.hp;
    r.want(1, MapRequest::UseItem { slot: 0 });
    r.check();
    let scene = r.scene_of(1);
    let player = &r.scenes[scene].map.players[&1];
    let (hp, weight) = (player.saved.character.hp, player.weight);
    assert!(hp > before, "{before} {}", r.story(1));
    assert_eq!((r.amount(1, OWN), weight), (1, 10));

    r.join(0, 2, &[(504, 1)]);
    r.script(2, "percentheal -90,0;");
    r.want(2, MapRequest::UseItem { slot: 0 });
    r.check();
    let scene = r.scene_of(2);
    let player = &r.scenes[scene].map.players[&2];
    assert_eq!(player.saved.character.hp, player.stats.max_hp);
}

/// Each piece of equipment has a number of its own, whoever made it.
fn serials(ruleset: Ruleset) {
    let mut r = Realm::new(ruleset);
    r.join(0, 1, &[]);
    for script in ["getitem 1101,2;", "getitem2 1101,1,1,0,0,0,0,0,0;", "getitembound 1101,1,1;", "getitem 501,3;"] {
        r.script(1, script);
    }
    r.check();
    let (swords, other): (Vec<_>, Vec<_>) =
        r.saved(1).inventory.iter().flatten().cloned().partition(|s| s.item == SWORD);
    let numbers: std::collections::HashSet<u64> = swords.iter().map(|s| s.unique).filter(|n| *n != 0).collect();
    assert_eq!((swords.len(), numbers.len(), other.len(), other[0].unique), (4, 4, 1, 0), "{swords:?}");
}

impl Realm {
    /// Comes back without a client, as after a restart of the server.
    fn resume(&mut self, id: u32) {
        let mut saved = self.database.players[&(id + 1000)].clone();
        saved.session = Default::default();
        let (outbox, screen) = Outbox::new();
        let link = ClientLink::new(u64::from(id), outbox);
        link.stay();
        let scene = &mut self.scenes[0];
        scene.map.enter(Player::new(saved, link), scene.now);
        scene.request(id, MapRequest::Loaded);
        self.screens.insert(id, screen);
        self.wait(100);
        self.check();
    }

    fn say(&mut self, id: u32, text: &str) {
        self.want(id, MapRequest::Chat(format!("Player{id} : {text}").into_bytes()));
    }

    fn stays(&mut self, id: u32) -> bool {
        self.scenes[0].player(id).link.stays()
    }

    fn traders(&self) -> Vec<(u32, u32)> {
        autotraders(&self.database.records.values().cloned().collect::<Vec<_>>())
    }

    /// Whether the server was told to take this player out.
    fn is_sent_away(&mut self, id: u32) -> bool {
        let outbox = self.scenes[0].player(id).link.outbox.clone();
        let gone = std::pin::pin!(outbox.disconnected());
        gone.poll(&mut Context::from_waker(Waker::noop())).is_ready()
    }

    fn stop(mut self, ruleset: Ruleset) -> Self {
        self.scenes.iter_mut().for_each(|s| s.map.engine.stopping = true);
        self.restart(ruleset)
    }
}

/// A shop goes on without its owner, also after a restart of the server.
fn autotrades(ruleset: Ruleset) {
    let mut r = Realm::new(ruleset);
    r.merchant(1, &[(POTION, 100), (APPLE, 10)]);
    r.join(0, 2, &[]);
    r.say(1, "@autotrade");
    assert!(!r.stays(1), "without a shop");
    r.open_shop(1, &[(0, 50, 100), (1, 10, 7)]);
    assert_eq!(r.traders(), []);
    r.screen(1);
    r.say(1, "@autotrade");
    assert!(r.stays(1), "{}", r.story(1));
    assert_eq!(r.got(1, 0x0081).len(), 1);
    assert_eq!(r.traders(), [(1, 1001)]);

    r.watched = Some((POTION, Vec::new()));
    let shop = r.look(2, 1).expect("a list");
    r.saves.clear();
    r.buy(2, 1, shop, &[(0, 20)]);
    assert_eq!((r.amount(2, POTION), r.carted(1, POTION)), (20, 80));
    assert_eq!((r.zeny(1), r.zeny(2)), (RICH + 2000, RICH - 2000));
    assert_eq!(r.saves, [[1001, 1002]]);

    let mut r = r.stop(ruleset);
    assert_eq!(r.traders(), [(1, 1001)]);
    r.resume(1);
    // Someone who comes later sees it too.
    r.back(0, 2);
    assert!(r.sees(2, "Cheap!"));
    let shop = r.look(2, 1).expect("a list");
    r.watched = Some((POTION, Vec::new()));
    // What was sold before is not for sale again.
    r.buy(2, 1, shop, &[(0, 31)]);
    assert_eq!((r.amount(2, POTION), r.carted(1, POTION)), (20, 80));
    r.buy(2, 1, shop, &[(0, 10)]);
    assert_eq!((r.amount(2, POTION), r.carted(1, POTION)), (30, 70));
    assert_eq!((r.zeny(1), r.zeny(2)), (RICH + 3000, RICH - 3000));
    assert!(!r.is_sent_away(1));
    r.buy(2, 1, shop, &[(0, 20), (1, 10)]);
    // Sold out: there is nothing left to stay for.
    assert_eq!((r.amount(2, POTION), r.carted(1, POTION)), (50, 50));
    assert!(r.is_sent_away(1));
    r.quit(1);
    assert_eq!(r.traders(), []);
    let counts = r.watched.take().unwrap().1;
    assert!(!counts.is_empty() && counts.iter().all(|n| *n == 100), "{counts:?}");
    r.check();
}

/// Whoever logs in again has no shop any more, now or after a restart.
fn autotrades_end(ruleset: Ruleset) {
    let mut r = Realm::new(ruleset);
    r.merchant(1, &[(POTION, 100)]);
    r.open_shop(1, &[(0, 50, 100)]);
    r.say(1, "@at");
    assert_eq!(r.traders(), [(1, 1001)]);
    r.quit(1);
    assert_eq!(r.traders(), []);
    r.back(0, 1);
    r.open_shop(1, &[(0, 50, 100)]);
    r.say(1, "@at");
    let mut r = r.stop(ruleset);
    assert_eq!(r.traders(), [(1, 1001)]);
    r.back(0, 1);
    r.check();
    assert_eq!(r.traders(), []);
    r.join(0, 2, &[]);
    assert_eq!(r.look(2, 1), None);
    assert_eq!(r.carted(1, POTION), 100);

    // A shop that buys.
    r.join(0, 3, &[(JELLOPY, 1)]);
    r.script(2, "getitem 909,5;");
    r.script(3, "buyingstore 3;");
    r.send(3, Packet::new(0x0811).l(5000).b(1).text("I buy", 80).l(JELLOPY).w(50).l(100).sized());
    r.say(3, "@at");
    assert_eq!(r.traders(), [(3, 1003)]);
    let sell = |r: &mut Realm, amount: u16| {
        r.screen(2);
        r.send(2, Packet::new(0x0817).l(3));
        let list = r.got(2, 0x0818).first().map(|p| number(p, 8)).expect("a list");
        let slot = r.at(2, JELLOPY);
        r.send(2, Packet::new(0x0819).l(3).l(list).w(slot).l(JELLOPY).w(amount).sized());
        r.check();
    };
    sell(&mut r, 2);
    assert_eq!((r.amount(3, JELLOPY), r.zeny(3)), (3, RICH - 200));
    let mut r = r.stop(ruleset);
    r.resume(3);
    r.back(0, 2);
    sell(&mut r, 3);
    assert_eq!((r.amount(3, JELLOPY), r.amount(2, JELLOPY)), (6, 0));
    assert_eq!((r.zeny(3), r.zeny(2)), (RICH - 500, RICH + 500));
}

/// Players who trade or have a shop cannot use their items in other ways.
fn busy_players(ruleset: Ruleset) {
    let mut r = Realm::new(ruleset);
    r.merchant(1, &[(APPLE, 10)]);
    r.script(1, "getitem 501,5;");
    let slot = r.at(1, POTION) - 2;
    r.open_shop(1, &[(0, 5, 100)]);
    r.screen(1);
    r.want(1, MapRequest::Drop { slot, amount: 1 });
    assert_eq!((r.amount(1, POTION), r.scenes[0].map.items.len()), (5, 0));
    r.send(1, Packet::new(0x012e));
    r.want(1, MapRequest::Drop { slot, amount: 1 });
    assert_eq!((r.amount(1, POTION), r.scenes[0].map.items.len()), (4, 1));
}

macro_rules! in_both {
    ($($name:ident: $renewal:ident $pre:ident,)*) => { $(
        #[test] fn $renewal() { on_map_thread(|| $name(Ruleset::Renewal)); }
        #[test] fn $pre() { on_map_thread(|| $name(Ruleset::PreRenewal)); }
    )* };
}
#[test]
fn grades_renewal() {
    on_map_thread(grades);
}
#[test]
fn guild_storages_renewal() {
    on_map_thread(|| guild_storages(Ruleset::Renewal));
}
#[test]
fn stylists_renewal() {
    on_map_thread(stylists);
}
in_both! {
    cash_shops: cash_shops_renewal cash_shops_pre_renewal,
    sales: sales_renewal sales_pre_renewal,
    letters_that_miss_their_reader: missed_letters_renewal missed_letters_pre_renewal,
    more_places: more_places_renewal more_places_pre_renewal,
    no_trades_in_dialogues: no_trades_renewal no_trades_pre_renewal,
    floors: floors_renewal floors_pre_renewal,
    changed_items: changed_items_renewal changed_items_pre_renewal,
    serials: serials_renewal serials_pre_renewal,
    autotrades: autotrades_renewal autotrades_pre_renewal,
    autotrades_end: autotrades_end_renewal autotrades_end_pre_renewal,
    npc_shops: npc_shops_renewal npc_shops_pre_renewal,
    other_shops: other_shops_renewal other_shops_pre_renewal,
    market_shops: market_shops_renewal market_shops_pre_renewal,
    barters: barters_renewal barters_pre_renewal,
    busy_players: busy_players_renewal busy_players_pre_renewal,
    refining: refining_renewal refining_pre_renewal,
    repairs: repairs_renewal repairs_pre_renewal,
    carts: carts_renewal carts_pre_renewal,
    vendings: vendings_renewal vendings_pre_renewal,
    buying_stores: buying_stores_renewal buying_stores_pre_renewal,
    searches: searches_renewal searches_pre_renewal,
    far_vendings: far_vendings_renewal far_vendings_pre_renewal,
    far_buying_stores: far_buying_stores_renewal far_buying_stores_pre_renewal,
    heavy_vendings: heavy_vendings_renewal heavy_vendings_pre_renewal,
}
