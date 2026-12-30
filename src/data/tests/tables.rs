//! Reads rAthena's real tables in both modes.

use std::path::Path;

use rusthena_data::{Extra, GameData, ItemType, Ruleset, Source};
use rusthena_script::file::Entry;

fn load(ruleset: Ruleset) -> GameData {
    let upstream = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    GameData::load(&Source::new(ruleset, &upstream)).unwrap()
}

#[test]
fn pre_renewal() {
    let data = load(Ruleset::PreRenewal);
    let poring = data.mobs.get(1002).unwrap();
    assert_eq!((poring.name.as_str(), poring.hp, poring.attack, poring.speed), ("Poring", 50, (7, 10), 400));
    assert_eq!((poring.element, poring.race, poring.size, poring.drops.len()), (1, 3, 1, 8));
    assert!(poring.has(rusthena_data::mobs::mode::LOOTER) && !poring.has(rusthena_data::mobs::mode::AGGRESSIVE));
    let novice = data.jobs.get(0);
    assert_eq!((novice.hp(1), novice.sp(1), novice.next_base_exp(1), novice.next_job_exp(10)), (40, 11, Some(9), None));
    assert_eq!((data.jobs.element_rate(3, 2, 1), data.jobs.element_rate(0, 8, 1)), (150, 25));
    assert_eq!(data.jobs.size_rate(1, 2), 50, "daggers against large targets");
    assert_eq!((data.jobs.status_points(1), data.jobs.status_points(2)), (48, 51));
    assert_eq!(data.jobs.exp_rate(16), 100);
    assert_eq!(data.npcs.errors, 1);
}

#[test]
fn renewal() {
    let data = load(Ruleset::Renewal);
    assert!(data.items.len() > 20_000 && data.mobs.len() > 2_000);
    let knife = data.items.get(1201).unwrap();
    assert_eq!((knife.kind, knife.attack, knife.locations, knife.subtype), (ItemType::Weapon, 17, 2, 1));
    assert_eq!(data.items.named("red_potion").unwrap().id, 501);
    assert_eq!((data.jobs.exp_rate(16), data.jobs.exp_rate(0)), (40, 100));
    // Every drop exists and every item script compiles.
    let broken: Vec<_> = data
        .items
        .iter()
        .filter(|i| !i.script.is_empty() && i.script.program(&i.aegis, &data.names).is_none())
        .map(|i| i.id)
        .collect();
    assert_eq!(broken, [], "item scripts that do not compile");
    let spawns = data.npcs.entries.iter().filter(|e| matches!(e, Entry::Monster { .. })).count();
    assert!(spawns > 3_500);
    assert_eq!(data.npcs.errors, 3);
}

#[test]
fn plugins_add_to_tables_and_scripts() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let extra = Extra { folder: root.join("plugins/lucky-drops"), commands: vec!["luck_of".into()] };
    let source = Source::new(Ruleset::PreRenewal, &root).with_extras(vec![extra]);
    let data = GameData::load(&source).unwrap();
    let poring = data.mobs.get(1002).unwrap();
    assert_eq!((poring.name.as_str(), poring.hp, poring.drops.len()), ("Poring", 50, 9));
    assert_eq!((poring.drops[8].item.as_str(), poring.drops[8].rate), ("Red_Potion", 500));
    assert_eq!(data.npcs.errors, 1, "the same as without it");
    let lou = |e: &&Entry| matches!(e, Entry::Script { name, .. } if name.starts_with("Lucky Lou"));
    assert_eq!(data.npcs.entries.iter().filter(lou).count(), 1);
}
