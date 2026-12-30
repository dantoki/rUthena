//! Compares our packets byte for byte with a session recorded from rAthena
//! 1c33058 built for client 20250716 (`reference.txt`).

use std::collections::HashMap;
use std::net::Ipv4Addr;

use rusthena_protocol::play;
use rusthena_protocol::server::{self, Character, Look, Vanish, WorldEntry};
use rusthena_protocol::{Bytes, Pos};

fn reference() -> HashMap<&'static str, Vec<u8>> {
    include_str!("reference.txt")
        .lines()
        .map(|l| {
            let (name, hex) = l.split_once(' ').unwrap();
            let bytes = (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect();
            (name, bytes)
        })
        .collect()
}

#[track_caller]
fn same(name: &str, ours: &Bytes) {
    assert_eq!(reference()[name], ours.as_ref(), "{name} differs from rAthena");
}

fn alpha() -> Character {
    Character {
        id: 150_000,
        account_id: 2_000_001,
        name: b"RefAlpha".to_vec(),
        male: true,
        base_level: 1,
        job_level: 1,
        hp: 40,
        max_hp: 40,
        sp: 11,
        max_sp: 11,
        status_points: 48,
        stats: [1; 6],
        hair_style: 2,
        hair_color: 1,
        map: "prontera".into(),
        speed: 150,
        ..Character::default()
    }
}

fn beta() -> Character {
    Character { id: 150_001, account_id: 2_000_002, name: b"RefBeta".to_vec(), male: false, ..alpha() }
}

/// In the world they hold the starter knife.
fn armed(c: Character) -> Character {
    Character { weapon: 1201, ..c }
}

fn tick_at(name: &str, offset: usize) -> u32 {
    u32::from_le_bytes(reference()[name][offset..offset + 4].try_into().unwrap())
}

#[test]
fn login_and_character_packets() {
    let accepted = &reference()["raw_c40a"];
    let u32_at = |o: usize| u32::from_le_bytes(accepted[o..o + 4].try_into().unwrap());
    let token = String::from_utf8(accepted[47..63].to_vec()).unwrap();
    let world = WorldEntry {
        ip: Ipv4Addr::LOCALHOST,
        port: 16121,
        name: "rAthena",
        players: u16::from_le_bytes([accepted[90], accepted[91]]),
    };
    same("raw_c40a", &server::login_accepted(u32_at(8), (u32_at(4), u32_at(12)), accepted[46] == 1, &token, &world));

    let seed = tick_at("raw_b908", 2);
    let enter = server::char_enter(2_000_001, 15, server::Pin::Passed, seed);
    assert_eq!(enter[0].as_ref(), 2_000_001u32.to_le_bytes());
    for (packet, name) in enter[1..].iter().zip(["raw_2d08", "raw_6b00", "raw_a009", "raw_0d02", "raw_b908"]) {
        same(name, packet);
    }
    same("raw_720b", &server::char_list(&[])[0]);
    same("raw_c50a", &server::map_server(150_000, "prontera", Ipv4Addr::LOCALHOST, 15121));
}

#[test]
fn created_character() {
    let ours = server::char_created(&alpha());
    same("created", &ours);
}

#[test]
fn map_entry_packets() {
    same("account", &server::map_account(2_000_001));
    same("expansion", &server::inventory_expansion(0));
    same("accepted", &server::map_accepted(tick_at("accepted", 2), Pos::new(112, 215), 0));
    same("friends", &server::friends_empty());
    same("change_map", &server::change_map("prontera", Pos::new(112, 215)));
    same("couple", &server::base_stat(13, 1, 0));
    same("range", &server::attack_range(1));
    let empty = play::inventory(&[], &[]);
    same("inv_start", &empty[0]);
    same("inv_end", &empty[1]);
    same("property", &server::map_property_normal());
    same("hotkeys0", &server::hotkeys_empty(0));
    same("hotkeys1", &server::hotkeys_empty(1));
    same("long", &server::param_long(server::param::BASE_EXP, 0));
}

#[test]
fn movement_and_chat_packets() {
    let (from, to) = (Pos::new(112, 215), Pos::new(110, 217));
    same("walk_ok", &server::walk_accepted(tick_at("walk_ok", 2), from, to));
    let walk = Look::Walk { from, to, tick: tick_at("walking", 37) };
    same("walking", &server::player(&armed(alpha()), 0, false, walk));
    let spawn = Look::Spawn { pos: Pos::new(114, 214), dir: 0 };
    same("spawn", &server::player(&armed(beta()), 0, false, spawn));
    let idle = Look::Idle { pos: Pos::new(112, 215), dir: 0 };
    same("idle", &server::player(&armed(alpha()), 0, false, idle));

    same("turned", &server::turned(2_000_001, 1, 3));
    same("chat_other", &server::chat_from(2_000_001, b"RefAlpha : hello"));
    same("chat_own", &server::chat_own(b"RefAlpha : hello"));
    same("name", &server::player_name(2_000_002, b"RefBeta"));
    same("vanish", &server::vanish(2_000_001, Vanish::OutOfSight));
    same("tick", &server::tick(tick_at("tick", 2)));
    same("select", &server::back_to_char_select());
    same("quit", &server::quit_accepted());
}

#[test]
fn warp_portal() {
    let theirs = &reference()["warp"];
    let name = &theirs[theirs.len() - 24..];
    let id = tick_at("warp", 5);
    same("warp", &server::warp_portal(id, name, Pos::new(107, 215)));
}
