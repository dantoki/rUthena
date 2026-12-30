//! New rules for the hub while the server runs: what is on its way arrives.

use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::channel;

use rusthena_data::{Extra, Ruleset, Source};
use rusthena_protocol::Pos;
use serde_json::Value as Json;

use super::hub::Renewed;
use super::realm::{Packet, Realm};
use super::reload::Folder;
use super::tests::on_map_thread;
use super::{Message, Rules, Settings, Texts};

const SWORD: u32 = 1101;
const EMPERIUM: u32 = 714;
const POTION: u32 = 501;

/// The rules as they are with the files of a folder on top.
fn read(ruleset: Ruleset, folder: &Folder) -> Arc<Rules> {
    let upstream = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let extra = Extra { folder: folder.0.clone(), ..Extra::default() };
    let source = Source::new(ruleset, &upstream).with_extras(vec![extra]);
    Arc::new(super::load_with(&source, &source.names().unwrap(), Settings::new(), &Settings::new()).unwrap())
}

fn renew(r: &mut Realm, rules: &Arc<Rules>) -> Renewed {
    let (to, answer) = channel();
    r.hub.handle(Message::Renew(rules.clone(), to));
    answer.recv().unwrap()
}

/// A packet that the hub handles, and whose answer the maps do not have yet.
fn ask(r: &mut Realm, scene: usize, packet: Packet) {
    let from = r.scenes[scene].map.number().unwrap();
    r.hub.handle(Message::Packet { from, bytes: packet.0 });
}

fn letters(r: &Realm) -> Vec<(u32, Json)> {
    let all = r.database.records.values().filter(|record| record.kind == "mail");
    all.map(|record| (record.id, serde_json::from_str(record.data.as_deref().unwrap()).unwrap())).collect()
}

/// A party, a guild whose storage is open, an auction, and a letter and a
/// whisper on their way.
fn much_under_way(ruleset: Ruleset) -> Realm {
    let mut r = Realm::new(ruleset);
    r.join(0, 1, &[(POTION, 10), (EMPERIUM, 1), (SWORD, 1)]);
    r.join(1, 2, &[]);
    r.send(1, Packet::new(0x00f9).text("Friends", 24));
    r.send(1, Packet::new(0x0165).l(1001).text("Knights", 24));
    let guild = r.saved(1).character.guild;
    assert!(guild != 0 && r.saved(1).character.party != 0, "{}", r.story(1));

    // A guild has a level once a member moves.
    r.go(1, 1, Pos::new(60, 60));
    r.settle();
    r.go(1, 0, Pos::new(50, 51));
    r.wait(100);

    r.run(1, "setbattleflag \"feature.auction\",1;");
    let slot = r.saved(1).inventory.iter().position(|s| s.as_ref().is_some_and(|s| s.item == SWORD)).unwrap();
    r.send(1, Packet::new(0x024c).w(slot as u16 + 2).l(1));
    r.send(1, Packet::new(0x024d).l(1000).l(5000).w(1));
    assert_eq!(r.amount(1, SWORD), 0, "{}", r.story(1));

    r.send(1, Packet::new(0x0a08).text("Player2", 24));
    r.send(1, Packet::new(0x0a04).w(2).w(3));
    r.wait(1500);
    let letter = Packet::new(0x0a6e).text("Player2", 24).text("Player1", 24).l(1000).l(0).w(3).w(6).l(1002);
    r.send(1, letter.text("Hey", 3).text("howdy", 6).sized());
    r.wait(500);
    r.check();
    let mail = letters(&r)[0].0;
    r.screen(1);
    r.screen(2);

    ask(&mut r, 0, Packet::new(0x3018).l(1).l(guild));
    ask(&mut r, 1, Packet::new(0x304a).l(1002).l(mail).b(7));
    let whisper = Packet::new(0x3001).l(0).text("Player1", 24).text("Player2", 24).text("psst", 5);
    ask(&mut r, 0, whisper.sized());
    r
}

fn all_goes_on(ruleset: Ruleset) {
    let mut r = much_under_way(ruleset);
    let guild = r.saved(1).character.guild.to_string();
    let party = r.saved(1).character.party.to_string();
    let before = r.hub.packed().unwrap();
    assert_eq!(before["on_the_way"][0]["items"][0]["nameid"], POTION);
    assert_eq!(before["on_the_way"][0]["zeny"], 1000);
    assert_eq!(before["storage_users"][&guild], 1);
    assert_eq!(before["whispers"].as_object().unwrap().len(), 1);
    assert_eq!(before["parties"][&party]["party"]["member"][0]["online"], 1);
    let next = before["guilds"][&guild]["guild"]["next_exp"].clone();
    assert!(next.as_i64().unwrap() > 0);

    let folder = Folder::new(&format!("hub-{ruleset:?}"));
    folder
        .write("db/exp_guild.yml", "Header:\n  Type: GUILD_EXP_DB\n  Version: 1\nBody:\n  - Level: 1\n    Exp: 4321\n");
    let mut rules = Rules::clone(&read(ruleset, &folder));
    let mut shared = rules.texts.shared.clone();
    shared.insert(205, "Taken back.".into());
    let texts = Texts { shared, messages: rules.texts.messages.clone(), files: rules.texts.files.clone() };
    rules.texts = Arc::new(texts);
    assert_eq!(renew(&mut r, &Arc::new(rules)), Ok(()));
    r.hub.finish();

    let mut after = r.hub.packed().unwrap();
    assert_eq!(after["guilds"][&guild]["guild"]["next_exp"], 4321);
    after["guilds"][&guild]["guild"]["next_exp"] = next;
    assert_eq!(after, before);

    // The maps get what was on its way, and answer the new rules.
    r.settle();
    r.wait(500);
    r.check();
    assert_eq!((r.amount(2, POTION), r.saved(2).character.zeny), (3, 1_001_000), "{}", r.story(2));
    assert!(r.sees(2, "psst"));
    let told = r.screen(1);
    assert!(told.iter().any(|p| p[..2] == [0xdf, 0x09] && p[2] == 0), "{told:?}");
    let left = r.hub.packed().unwrap();
    assert!(left.get("on_the_way").is_none() && left.get("whispers").is_none(), "{left}");
    // The seller takes the auction back and has a letter with the new text.
    r.send(1, Packet::new(0x024e).l(1));
    r.wait(500);
    r.check();
    let letters = letters(&r);
    let back = letters.iter().find(|(_, letter)| letter["item"][0]["nameid"] == SWORD);
    assert_eq!(back.expect("the sword").1["body"], "Taken back.");
}

/// Rules that do not work, or that know less, change nothing.
fn refused(ruleset: Ruleset) {
    let mut r = much_under_way(ruleset);
    let before = r.hub.packed().unwrap();
    let now = r.scenes[0].map.game.rules.clone().unwrap();
    // Those of the maps know nothing of what the hub does.
    let wrong = Rules { hub: now.program.clone(), ..(*now).clone() };
    let problem = renew(&mut r, &Arc::new(wrong)).unwrap_err();
    assert!(problem.contains("host_pack") || problem.contains("host_start"), "{problem}");
    assert_eq!(r.hub.packed().unwrap(), before);

    let folder = Folder::new(&format!("hub-less-{ruleset:?}"));
    let upstream = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../rules/char/int_party.cpp");
    let other = std::fs::read_to_string(upstream).unwrap().replace("min_lv", "least_lv");
    folder.write("rules/char/int_party.cpp", &other);
    let problem = renew(&mut r, &read(ruleset, &folder)).unwrap_err();
    assert!(problem.contains("lose"), "{problem}");
    assert_eq!(r.hub.packed().unwrap(), before);

    r.settle();
    r.wait(500);
    r.check();
    assert_eq!(r.amount(2, POTION), 3);
    assert!(r.sees(2, "psst"));
}

macro_rules! in_both {
    ($($name:ident: $renewal:ident $pre:ident,)*) => { $(
        #[test] fn $renewal() { on_map_thread(|| $name(Ruleset::Renewal)); }
        #[test] fn $pre() { on_map_thread(|| $name(Ruleset::PreRenewal)); }
    )* };
}
in_both! {
    all_goes_on: all_goes_on_renewal all_goes_on_pre_renewal,
    refused: refused_renewal refused_pre_renewal,
}
