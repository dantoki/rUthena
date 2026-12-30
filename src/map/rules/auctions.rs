//! Auctions: whatever happens to them, no item and no zeny may get lost or
//! come twice.

use rusthena_data::Ruleset;
use rusthena_protocol::Pos;
use rusthena_protocol::client::MapRequest;
use serde_json::Value as Json;

use super::realm::{Database, Packet, Realm};
use super::tests::on_map_thread;

const SWORD: u32 = 1101;
const POTION: u32 = 501;
/// Nobody may trade this one.
const BOUND: u32 = 6000;
const FEE: u32 = 12_000;

const SHOW: u16 = 0x024c;
const ADD: u16 = 0x024d;
const CANCEL: u16 = 0x024e;
const BID: u16 = 0x024f;
const SEARCH: u16 = 0x0251;
const MINE: u16 = 0x025c;
const CLOSE: u16 = 0x025d;
const RESULT: u16 = 0x0250;
const LIST: u16 = 0x0252;
const SHOWN: u16 = 0x0256;

const FAILED: u8 = 0;
const DONE: u8 = 1;
const CANCELED: u8 = 2;
const TOO_MANY: u8 = 4;
const WON: u8 = 6;
const LOST: u8 = 7;

fn records<'a>(all: &'a Database, kind: &'a str) -> impl Iterator<Item = Json> + 'a {
    let texts = all.records.values().filter(move |r| r.kind == kind).filter_map(|r| r.data.as_deref());
    texts.map(|text| serde_json::from_str(text).unwrap())
}

/// All zeny there is: of players, in letters and what was bid.
fn zeny(all: &Database) -> i64 {
    let own: i64 = all.players.values().map(|p| i64::from(p.character.zeny)).sum();
    let letters: i64 = records(all, "mail").filter_map(|m| m["zeny"].as_i64()).sum();
    let bids = records(all, "auction").filter(|a| a["buyer_id"].as_i64().unwrap_or(0) > 0);
    own + letters + bids.map(|a| a["price"].as_i64().unwrap()).sum::<i64>()
}

fn auctions(r: &Realm) -> usize {
    records(&r.database, "auction").count()
}

fn letters(r: &Realm, to: i64) -> Vec<(i64, i64)> {
    let mine = records(&r.database, "mail").filter(|m| m["dest_id"] == to);
    mine.map(|m| (m["zeny"].as_i64().unwrap_or(0), m["item"][0]["nameid"].as_i64().unwrap_or(0))).collect()
}

fn open(r: &mut Realm) {
    // Everyone is in the database from the start.
    for id in r.screens.keys().copied().collect::<Vec<_>>() {
        let saved = r.saved(id).clone();
        r.database.players.insert(saved.character.id, saved);
    }
    r.run(1, "setbattleflag \"feature.auction\",1;");
    r.check();
}

fn show(r: &mut Realm, id: u32, item: u32) -> bool {
    let slot = r.saved(id).inventory.iter().position(|s| s.as_ref().is_some_and(|s| s.item == item)).unwrap();
    r.send(id, Packet::new(SHOW).w(slot as u16 + 2).l(1));
    r.heard(id, SHOWN)[0][4] == 0
}

fn offer(r: &mut Realm, id: u32, price: i32, most: i32) -> Vec<u8> {
    r.send(id, Packet::new(ADD).l(price as u32).l(most as u32).w(1));
    results(r, id)
}

fn bid(r: &mut Realm, id: u32, auction: u32, zeny: i32) -> Vec<u8> {
    r.send(id, Packet::new(BID).l(auction).l(zeny as u32));
    results(r, id)
}

fn results(r: &mut Realm, id: u32) -> Vec<u8> {
    r.heard(id, RESULT).iter().map(|p| p[2]).collect()
}

/// The numbers of the auctions a player has, or bids for.
fn mine(r: &mut Realm, id: u32, bids: bool) -> Vec<u32> {
    r.send(id, Packet::new(MINE).w(bids.into()));
    listed(r, id)
}

fn listed(r: &mut Realm, id: u32) -> Vec<u32> {
    let list = r.heard(id, LIST).pop().unwrap();
    list[12..].chunks(83).map(|a| u32::from_le_bytes(a[..4].try_into().unwrap())).collect()
}

/// A request whose answer finds the player elsewhere.
fn start(r: &mut Realm, id: u32, packet: Packet) {
    let scene = r.scene_of(id);
    r.scenes[scene].request(id, MapRequest::Other(packet.0));
}

/// All hours pass.
fn let_end(r: Realm, ruleset: Ruleset) -> Realm {
    let mut r = r.restart(ruleset);
    for record in r.database.records.values_mut().filter(|r| r.kind == "auction") {
        let mut data: Json = serde_json::from_str(record.data.as_deref().unwrap()).unwrap();
        data["timestamp"] = 1.into();
        record.data = Some(data.to_string().into());
    }
    let mut r = Realm::restarted(ruleset, r.database);
    r.hub.rule("host_auctions_end", &mut []);
    r.settle();
    r
}

fn sold(ruleset: Ruleset) {
    let mut r = Realm::new(ruleset);
    r.join(0, 1, &[(SWORD, 1), (SWORD, 1), (POTION, 5)]);
    r.join(1, 2, &[]);
    r.join(0, 3, &[]);
    open(&mut r);
    r.watched = Some((SWORD, vec![]));
    let all = 3_000_000 - i64::from(FEE) * 2;
    assert!(!show(&mut r, 1, POTION));
    assert!(show(&mut r, 1, SWORD));
    assert_eq!(offer(&mut r, 1, 1000, 5000), [DONE], "{}", r.story(1));
    assert!(show(&mut r, 1, SWORD));
    assert_eq!(offer(&mut r, 1, 1000, 5000), [DONE]);
    r.check();
    assert_eq!((r.amount(1, SWORD), r.saved(1).character.zeny), (0, 1_000_000 - 2 * FEE));
    let ids = mine(&mut r, 1, false);
    assert_eq!(ids.len(), 2);
    // Found by its name and by its kind.
    r.send(2, Packet::new(SEARCH).w(4).l(0).text("Sword", 24).w(1));
    assert_eq!(listed(&mut r, 2).len(), 2);
    r.send(2, Packet::new(SEARCH).w(2).l(0).text("", 24).w(1));
    assert_eq!(listed(&mut r, 2).len(), 0);

    // Too little, one's own, nothing at all and less than that.
    assert_eq!(bid(&mut r, 2, ids[0], 1000), [FAILED]);
    assert_eq!(bid(&mut r, 1, ids[0], 2000), [FAILED]);
    assert_eq!(bid(&mut r, 2, 77, 2000), [FAILED]);
    assert_eq!(bid(&mut r, 2, ids[0], -5), [FAILED]);
    r.check();
    assert_eq!((r.saved(2).character.zeny, zeny(&r.database)), (1_000_000, all));
    // Someone bids more, and the first gets everything back.
    assert_eq!(bid(&mut r, 2, ids[0], 2000), [DONE]);
    assert_eq!(mine(&mut r, 2, true), [ids[0]]);
    assert_eq!(bid(&mut r, 3, ids[0], 3000), [DONE]);
    assert_eq!(results(&mut r, 2), [LOST]);
    assert_eq!(letters(&r, 1002), [(2000, 0)]);
    assert_eq!(zeny(&r.database), all);
    // Nobody can take back what others want.
    r.send(1, Packet::new(CANCEL).l(ids[0]));
    assert_eq!(results(&mut r, 1), [3]);
    // More than the seller wants: it is over, and what is too much comes back.
    assert_eq!(bid(&mut r, 2, ids[1], 9000), [DONE, WON], "{}", r.story(2));
    r.check();
    assert_eq!(r.saved(2).character.zeny, 1_000_000 - 2000 - 5000);
    assert_eq!(letters(&r, 1001), [(5000, 0)]);
    assert_eq!(letters(&r, 1002), [(2000, 0), (0, SWORD.into())]);
    assert_eq!((auctions(&r), zeny(&r.database)), (1, all));
    let counts = &r.watched.as_ref().unwrap().1;
    assert!(!counts.is_empty() && counts.iter().all(|n| *n <= 2), "{counts:?}");
    // The other one ends by itself, while the server was down.
    let r = let_end(r, ruleset);
    assert_eq!(auctions(&r), 0);
    assert_eq!(letters(&r, 1001), [(5000, 0), (3000, 0)]);
    assert_eq!(letters(&r, 1003), [(0, SWORD.into())]);
    assert_eq!((r.database.count(SWORD), zeny(&r.database)), (2, all));
}

fn not_sold(ruleset: Ruleset) {
    let mut r = Realm::new(ruleset);
    r.join(0, 1, &[(SWORD, 1), (SWORD, 1), (SWORD, 1), (SWORD, 1), (SWORD, 1), (SWORD, 1), (BOUND, 1)]);
    r.join(1, 2, &[]);
    open(&mut r);
    // Prices that would make zeny, and something else in the place of what was shown.
    assert!(!show(&mut r, 1, BOUND));
    assert!(show(&mut r, 1, SWORD));
    assert_eq!(offer(&mut r, 1, -10, -5), [CANCELED]);
    assert!(show(&mut r, 1, SWORD));
    r.run(1, &format!("delitem {BOUND},1; delitem {SWORD},1; getitem {BOUND},1; getitem {SWORD},1;"));
    assert_eq!(offer(&mut r, 1, 10, 50), [CANCELED], "{}", r.story(1));
    assert_eq!((r.amount(1, SWORD), auctions(&r)), (6, 0));
    r.run(1, &format!("delitem {BOUND},1;"));
    for _ in 0..5 {
        assert!(show(&mut r, 1, SWORD));
        assert_eq!(offer(&mut r, 1, 10, 50), [DONE]);
    }
    // One too many: item and fee come back.
    let before = r.saved(1).character.zeny;
    assert!(show(&mut r, 1, SWORD));
    assert_eq!(offer(&mut r, 1, 10, 50), [TOO_MANY]);
    r.check();
    assert_eq!((r.amount(1, SWORD), r.saved(1).character.zeny), (1, before));
    // The same when the seller has gone: by letter.
    for how in 0..2 {
        assert!(show(&mut r, 1, SWORD));
        start(&mut r, 1, Packet::new(ADD).l(10).l(50).w(1));
        if how == 0 {
            r.go(1, 1, Pos::new(50, 50));
            r.settle();
            assert_eq!(letters(&r, 1001), [(FEE.into(), SWORD.into())]);
            assert_eq!(r.amount(1, SWORD), 0);
            r.run(1, &format!("getitem {SWORD},1;"));
        } else {
            r.quit(1);
        }
        assert_eq!(letters(&r, 1001).len(), how + 1);
        let zeny = if how == 0 { r.saved(1).character.zeny } else { r.database.players[&1001].character.zeny };
        assert_eq!(zeny, before - FEE * (how as u32 + 1));
    }
    r.back(0, 1);
    let ids = mine(&mut r, 1, false);
    assert_eq!(ids.len(), 5);
    // Whoever bids too little and leaves loses nothing either.
    start(&mut r, 2, Packet::new(BID).l(ids[0]).l(5));
    r.go(2, 0, Pos::new(50, 50));
    r.settle();
    assert_eq!(letters(&r, 1002), [(5, 0)]);
    // Taken back, and ended early.
    r.send(2, Packet::new(CANCEL).l(ids[1]));
    r.send(1, Packet::new(CANCEL).l(ids[1]));
    assert_eq!(results(&mut r, 1), [CANCELED]);
    assert_eq!(bid(&mut r, 2, ids[0], 20), [DONE]);
    r.send(1, Packet::new(CLOSE).l(ids[2]));
    r.send(1, Packet::new(CLOSE).l(ids[0]));
    assert_eq!((auctions(&r), letters(&r, 1002).len()), (3, 2));
    r.check();
    let r = let_end(r, ruleset);
    assert_eq!(auctions(&r), 0);
    assert_eq!(r.database.count(SWORD), 7);
    assert_eq!(zeny(&r.database), 2_000_000 - i64::from(FEE) * 5);
}

macro_rules! in_both {
    ($($name:ident: $renewal:ident $pre:ident,)*) => { $(
        #[test] fn $renewal() { on_map_thread(|| $name(Ruleset::Renewal)); }
        #[test] fn $pre() { on_map_thread(|| $name(Ruleset::PreRenewal)); }
    )* };
}
in_both! {
    sold: sold_renewal sold_pre_renewal,
    not_sold: not_sold_renewal not_sold_pre_renewal,
}
