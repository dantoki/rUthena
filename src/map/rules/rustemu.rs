//! The settings of `conf/battle/rustemu.conf`: where they change rAthena's
//! rules. What needs more than a line is in `rustemu.hpp`.

/// Name and highest value. All are off without the file, as rAthena plays.
const SETTINGS: [(&str, i64); 12] = [
    ("hide_map_change_notices", 1),
    ("sacrifice_ignores_perfect_dodge", 1),
    ("perfect_hit_ignores_perfect_dodge", 1),
    ("player_def_never_negative", 1),
    ("def_piercing_reduction", 1_000_000),
    ("stats_change_during_damage", 1),
    ("sharp_shooting_critical", 1),
    ("autocast_sonic_blow_keeps_attacking", 1),
    ("asura_strike_slide", 1),
    ("devotion_ends_out_of_range", 1),
    ("full_protection_covers_all", 1),
    ("divest_through_protection_rate", 10_000),
];

/// The file, what stands there once, and what comes in its place.
const CHANGES: [(&str, &str, &str); 17] = [
    (
        "map/battle.cpp",
        "if ((!skill_id || skill_id == PA_SACRIFICE) && tstatus->flee2 && rnd()%1000 < tstatus->flee2) {",
        "if ((!skill_id || (skill_id == PA_SACRIFICE && !battle_config.sacrifice_ignores_perfect_dodge)) \
         && !(battle_config.perfect_hit_ignores_perfect_dodge && sd && sd->bonus.perfect_hit > 0) \
         && tstatus->flee2 && rnd()%1000 < tstatus->flee2) {",
    ),
    (
        "map/battle.cpp",
        "(int64)is_attack_piercing(wd, src, target, skill_id, skill_lv, EQI_HAND_R)*(def1+vit_def)",
        "(int64)is_attack_piercing(wd, src, target, skill_id, skill_lv, EQI_HAND_R)*(def1+vit_def)\
         *100/(100+battle_config.def_piercing_reduction)",
    ),
    (
        "map/battle.cpp",
        "(int64)is_attack_piercing(wd, src, target, skill_id, skill_lv, EQI_HAND_L)*(def1+vit_def)",
        "(int64)is_attack_piercing(wd, src, target, skill_id, skill_lv, EQI_HAND_L)*(def1+vit_def)\
         *100/(100+battle_config.def_piercing_reduction)",
    ),
    (
        "map/battle.cpp",
        "if (skill_id == SN_SHARPSHOOTING || skill_id == MA_SHARPSHOOTING)",
        "if ((skill_id == SN_SHARPSHOOTING || skill_id == MA_SHARPSHOOTING) && !battle_config.sharp_shooting_critical)",
    ),
    (
        "map/skill.cpp",
        "else if( skill == AS_SONICBLOW ){",
        "else if( skill == AS_SONICBLOW && !battle_config.autocast_sonic_blow_keeps_attacking ){",
    ),
    (
        "map/status.cpp",
        "status->def = status_calc_def(&bl, sc, b_status->def);",
        "status->def = status_calc_def(&bl, sc, b_status->def); \
         if (bl.type == BL_PC && battle_config.player_def_never_negative && status->def < 0) status->def = 0;",
    ),
    (
        "map/status.cpp",
        "if (sd->delayed_damage != 0) {",
        "if (sd->delayed_damage != 0 && !battle_config.stats_change_during_damage) {",
    ),
    (
        "map/unit.cpp",
        "} else if( !battle_check_range(src, target, range) )",
        "} else if( !battle_check_range(src, target, range) && rustemu_too_far(src, target, skill_id) )",
    ),
    (
        "acolyte/asurastrike.cpp",
        "if (unit_movepos(src, src->x + x, src->y + y, 1, 1)) {",
        "if (battle_config.asura_strike_slide) { \
         if (unit_walktoxy(src, src->x + x, src->y + y, 2)) clif_spiritball(src); \
         } else if (unit_movepos(src, src->x + x, src->y + y, 1, 1)) {",
    ),
    (
        "merchant/fullprotection.cpp",
        "( dstsd && pc_checkequip(dstsd,equip[i_eqp]) < 0 )",
        "( !battle_config.full_protection_covers_all && dstsd && pc_checkequip(dstsd,equip[i_eqp]) < 0 )",
    ),
    (
        "merchant/fullprotection.cpp",
        "s++;",
        "if (battle_config.full_protection_covers_all) status_change_end(target, (sc_type)(SC_STRIPWEAPON + i_eqp)); s++;",
    ),
    ("thief/divestweapon.cpp", DIVEST, DIVEST_THROUGH),
    ("thief/divestshield.cpp", DIVEST, DIVEST_THROUGH),
    ("thief/divestarmor.cpp", DIVEST, DIVEST_THROUGH),
    ("thief/divesthelm.cpp", DIVEST, DIVEST_THROUGH),
    ("map/battle.hpp", "#include <custom/battle_config_struct.inc>", ""),
    ("map/battle.cpp", "#include <custom/battle_config_init.inc>", ""),
];
const DIVEST: &str = "clif_skill_nodamage(src,*target,getSkillId(),skill_lv,i);";
const DIVEST_THROUGH: &str = "i = rustemu_divest(src, target, getSkillId(), skill_lv, i); clif_skill_nodamage(src,*target,getSkillId(),skill_lv,i);";

pub(super) fn mend(file: &str, text: &mut String) -> anyhow::Result<()> {
    for (_, from, to) in CHANGES.iter().filter(|(of, ..)| file.ends_with(of)) {
        let found = text.matches(from).count();
        anyhow::ensure!(found == 1, "{file} has {from:?} {found} times, not once: rustemu.rs must be adapted");
        // rAthena keeps places for own settings.
        let own = if from.ends_with("struct.inc>") {
            SETTINGS.iter().map(|(name, ..)| format!("int32 {name};\n")).collect()
        } else if from.ends_with("init.inc>") {
            let line = |(name, most)| format!("{{ \"{name}\", &battle_config.{name}, 0, 0, {most}, }},\n");
            SETTINGS.map(line).concat()
        } else {
            (*to).to_owned()
        };
        *text = text.replace(from, &own);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use rusthena_cpp::Value;
    use rusthena_data::Ruleset;
    use rusthena_protocol::Pos;
    use rusthena_protocol::client::MapRequest;

    use super::SETTINGS;
    use crate::map::Map;
    use crate::rules::realm::Realm;
    use crate::rules::tests::{Scene, on_map_thread};

    /// Glistening Coat.
    const COAT: u32 = 7139;
    const SWORD: u32 = 1101;

    /// Starts a status effect for a minute, or ends one: whether that worked.
    fn effect(s: &mut Scene, id: u32, name: &str, values: Option<[i64; 4]>) -> bool {
        s.map.with_rules(|map| {
            let unit = Value::Obj(map.unit(id).unwrap());
            let kind = Value::Int(map.program().unwrap().constant(name).unwrap());
            let Some([a, b, c, d]) = values.map(|v| v.map(Value::Int)) else {
                return map.rule("status_change_end", &mut [unit, kind, Value::Int(-1)]).truth();
            };
            let (always, time) = (Value::Int(10_000), Value::Int(60_000));
            map.rule("status_change_start", &mut [unit, unit, kind, always, a, b, c, d, time, Value::Int(1)]).truth()
        })
    }

    fn config(map: &mut Map) -> rusthena_cpp::Obj {
        map.program().unwrap().global(map, "battle_config").unwrap().obj().unwrap()
    }

    /// The file has every setting, all off, and the rules know them.
    fn file_is_read(ruleset: Ruleset) {
        let text = include_str!("../../../conf/battle/rustemu.conf");
        let mut s = Scene::on("prontera", ruleset, &[]);
        let lines = text.lines().filter(|l| !l.starts_with("//")).filter_map(|l| l.split_once(':'));
        let mut told: Vec<&str> = lines
            .map(|(name, value)| {
                assert!(["no", "0"].contains(&value.trim()), "{name} is on");
                name
            })
            .collect();
        let mut known = SETTINGS.map(|(name, _)| name);
        told.sort_unstable();
        known.sort_unstable();
        assert_eq!(told, known);
        for (name, most) in SETTINGS {
            s.map.with_rules(|map| {
                let program = map.program().unwrap();
                let config = config(map);
                // Off again at the end, as all tests share what is set.
                for value in [most, 0] {
                    let args = [name, &value.to_string()].map(|text| program.new_text(map, text.to_owned()));
                    assert!(map.rule("battle_set_value", &mut args.clone()).truth(), "{name}");
                    assert_eq!(map.int(config, name), value, "{name}");
                }
            });
        }
        s.check();
    }

    #[test]
    fn file_is_read_renewal() {
        on_map_thread(|| file_is_read(Ruleset::Renewal));
    }

    #[test]
    fn file_is_read_pre_renewal() {
        on_map_thread(|| file_is_read(Ruleset::PreRenewal));
    }

    fn devotion(ruleset: Ruleset) {
        let mut s = Scene::on("prontera", ruleset, &[]);
        let _guard = s.join(1, 14, Pos::new(50, 50), &[(255, 5)]);
        let _guarded = s.join(2, 1, Pos::new(52, 50), &[]);
        s.check();
        let config = config(&mut s.map);
        s.map.set(config, "devotion_ends_out_of_range", Value::Int(1));
        assert!(effect(&mut s, 2, "SC_DEVOTION", Some([1, 0, 7, 0])));
        s.request(2, MapRequest::Walk(Pos::new(57, 50)));
        s.wait(2000);
        assert_eq!(s.player(2).pos(), Pos::new(57, 50));
        assert!(effect(&mut s, 2, "SC_DEVOTION", None), "ended within its range");
        assert!(effect(&mut s, 2, "SC_DEVOTION", Some([1, 0, 7, 0])));
        s.request(2, MapRequest::Walk(Pos::new(60, 50)));
        s.wait(2000);
        s.check();
        assert!(!effect(&mut s, 2, "SC_DEVOTION", None), "goes on out of range");
    }

    #[test]
    fn devotion_renewal() {
        on_map_thread(|| devotion(Ruleset::Renewal));
    }

    #[test]
    fn devotion_pre_renewal() {
        on_map_thread(|| devotion(Ruleset::PreRenewal));
    }

    /// Two players on a map where they may fight; the first has `coats`.
    fn duel(ruleset: Ruleset, job: u16, coats: u16) -> (Scene, rusthena_cpp::Obj) {
        let mut s = Scene::on("prontera", ruleset, &["pvp"]);
        let mut first = Realm::new_player(1, if coats > 0 { &[(COAT, 9)] } else { &[] });
        first.inventory.iter_mut().flatten().for_each(|coat| coat.amount = coats);
        first.character.job = job;
        s.join_as(first);
        let mut second = Realm::new_player(2, &[(SWORD, 1)]);
        second.inventory.iter_mut().flatten().for_each(|sword| sword.worn = 2);
        s.join_as(second);
        s.wait(6000);
        s.check();
        let config = config(&mut s.map);
        SETTINGS.iter().for_each(|(name, _)| s.map.set(config, name, Value::Int(0)));
        (s, config)
    }

    fn part(s: &mut Scene, id: u32, name: &str) -> rusthena_cpp::Obj {
        let unit = s.map.unit(id).unwrap();
        s.map.part(unit, name).unwrap()
    }

    /// How many of `tries` blows hurt somebody with full Perfect Dodge.
    fn blows(s: &mut Scene, tries: u32, skill: i64) -> u32 {
        let mut hurt = 0;
        for _ in 0..tries {
            for id in [1, 2] {
                s.map.unit_rule("status_percent_heal", id, &[Value::Int(100), Value::Int(100)]);
            }
            // As good as certain, whatever the calculation of stats says.
            let target = part(s, 2, "battle_status");
            s.map.set(target, "flee2", Value::Int(1000));
            let before = s.player(2).saved.character.hp;
            let now = Value::Int(s.now as i64);
            s.map.with_rules(|map| {
                let [me, foe] = [1, 2].map(|id| Value::Obj(map.unit(id).unwrap()));
                if skill == 0 {
                    map.rule("battle_weapon_attack", &mut [me, foe, now, Value::Int(0)]);
                } else {
                    let weapon = Value::Int(map.program().unwrap().constant("BF_WEAPON").unwrap());
                    let how = [Value::Int(skill), Value::Int(5), now, Value::Int(0)];
                    map.rule("skill_attack", &mut [weapon, me, me, foe, how[0], how[1], how[2], how[3]]);
                }
            });
            s.wait(1500);
            hurt += u32::from(s.player(2).saved.character.hp < before);
        }
        hurt
    }

    fn perfect_dodge(ruleset: Ruleset) {
        const SACRIFICE: i64 = 368;
        let (mut s, config) = duel(ruleset, 1, 0);
        assert_eq!((blows(&mut s, 8, 0), blows(&mut s, 8, SACRIFICE)), (0, 0));
        s.map.set(config, "sacrifice_ignores_perfect_dodge", Value::Int(1));
        assert_eq!(blows(&mut s, 8, 0), 0);
        assert_eq!(blows(&mut s, 8, SACRIFICE), 8);
        let bonus = part(&mut s, 1, "bonus");
        s.map.set(bonus, "perfect_hit", Value::Int(5));
        assert_eq!(blows(&mut s, 8, 0), 0);
        s.map.set(config, "perfect_hit_ignores_perfect_dodge", Value::Int(1));
        assert!(blows(&mut s, 8, 0) > 0);
        s.check();
    }

    #[test]
    fn perfect_dodge_renewal() {
        on_map_thread(|| perfect_dodge(Ruleset::Renewal));
    }

    #[test]
    fn perfect_dodge_pre_renewal() {
        on_map_thread(|| perfect_dodge(Ruleset::PreRenewal));
    }

    /// A linked Rogue divests through Chemical Protection, for a coat each.
    fn divest(ruleset: Ruleset) {
        const ROGUE_SPIRIT: i64 = 456;
        const DIVEST_WEAPON: i64 = 215;
        for (rate, linked, coats, through, left) in [
            (0, true, 3, false, 3),
            (10_000, false, 3, false, 3),
            (10_000, true, 3, true, 2),
            (10_000, true, 0, false, 0),
        ] {
            let (mut s, config) = duel(ruleset, 17, coats);
            s.map.set(config, "divest_through_protection_rate", Value::Int(rate));
            if linked {
                assert!(effect(&mut s, 1, "SC_SPIRIT", Some([5, ROGUE_SPIRIT, 0, 0])));
            }
            assert!(effect(&mut s, 2, "SC_CP_WEAPON", Some([5, 0, 0, 0])));
            let done = s.map.with_rules(|map| {
                let units = [1, 2].map(|id| Value::Obj(map.unit(id).unwrap()));
                let how = [Value::Int(DIVEST_WEAPON), Value::Int(5), Value::Int(0)];
                map.rule("rustemu_divest", &mut [units[0], units[1], how[0], how[1], how[2]]).truth()
            });
            s.wait(100);
            let bag = s.player(1).saved.inventory.iter().flatten();
            let count: u16 = bag.filter(|i| i.item == COAT).map(|i| i.amount).sum();
            s.check();
            let case = format!("rate {rate}, linked {linked}, {coats} coats");
            assert_eq!((done, count), (through, left), "{case}");
            assert_eq!(effect(&mut s, 2, "SC_CP_WEAPON", None), !through, "{case}");
            assert_eq!(effect(&mut s, 2, "SC_STRIPWEAPON", None), through, "{case}");
        }
    }

    #[test]
    fn divest_renewal() {
        on_map_thread(|| divest(Ruleset::Renewal));
    }

    #[test]
    fn divest_pre_renewal() {
        on_map_thread(|| divest(Ruleset::PreRenewal));
    }

    /// The mean loss of HP by blows that always hit somebody with much DEF.
    fn harm(s: &mut Scene, skill: i64, critical: i64) -> f64 {
        const TRIES: i32 = 15;
        let mut sum = 0;
        for _ in 0..TRIES {
            s.map.unit_rule("status_percent_heal", 2, &[Value::Int(100), Value::Int(100)]);
            let (me, foe) = (part(s, 1, "battle_status"), part(s, 2, "battle_status"));
            for (status, name, value) in
                [(foe, "def", 40), (foe, "flee", 1), (foe, "flee2", 0), (me, "hit", 1000), (me, "cri", critical)]
            {
                s.map.set(status, name, Value::Int(value));
            }
            let (before, now) = (s.player(2).saved.character.hp, Value::Int(s.now as i64));
            s.map.with_rules(|map| {
                let [me, foe] = [1, 2].map(|id| Value::Obj(map.unit(id).unwrap()));
                let weapon = Value::Int(map.program().unwrap().constant("BF_WEAPON").unwrap());
                map.rule(
                    "skill_attack",
                    &mut [weapon, me, me, foe, Value::Int(skill), Value::Int(1), now, Value::Int(0)],
                );
            });
            s.wait(1500);
            sum += before as i32 - s.player(2).saved.character.hp as i32;
        }
        f64::from(sum) / f64::from(TRIES)
    }

    fn defense(ruleset: Ruleset) {
        let (mut s, config) = duel(ruleset, 1, 0);
        for (on, lowest) in [(0, false), (1, true)] {
            s.map.set(config, "player_def_never_negative", Value::Int(on));
            assert!(effect(&mut s, 2, "SC_ODINS_POWER", Some([2, 0, 0, 0])));
            let status = part(&mut s, 2, "battle_status");
            let def = s.map.int(status, "def");
            assert!(if lowest { def == 0 } else { def < 0 }, "{on}: {def}");
            assert!(effect(&mut s, 2, "SC_ODINS_POWER", None));
        }
        // A blow on its way holds up new stats.
        for on in [0, 1] {
            s.map.set(config, "stats_change_during_damage", Value::Int(on));
            let status = part(&mut s, 1, "battle_status");
            let before = s.map.int(status, "str");
            let unit = s.map.unit(1).unwrap();
            s.map.set(unit, "delayed_damage", Value::Int(1));
            assert!(effect(&mut s, 1, "SC_INCSTR", Some([30, 0, 0, 0])));
            assert_eq!(s.map.int(status, "str") - before, 30 * on);
            s.map.set(unit, "delayed_damage", Value::Int(0));
            assert!(effect(&mut s, 1, "SC_INCSTR", None));
        }
        s.check();
    }

    #[test]
    fn defense_renewal() {
        on_map_thread(|| defense(Ruleset::Renewal));
    }

    #[test]
    fn defense_pre_renewal() {
        on_map_thread(|| defense(Ruleset::PreRenewal));
    }

    #[test]
    fn piercing_is_weakened() {
        const INVESTIGATE: i64 = 266;
        const BASH: i64 = 5;
        on_map_thread(|| {
            let (mut s, config) = duel(Ruleset::PreRenewal, 1, 0);
            let mut mean = |skill, value| {
                s.map.set(config, "def_piercing_reduction", Value::Int(value));
                harm(&mut s, skill, 0)
            };
            let (full, half) = (mean(INVESTIGATE, 0), mean(INVESTIGATE, 100));
            assert!((0.4..0.6).contains(&(half / full)), "{half} of {full}");
            let (full, same) = (mean(BASH, 0), mean(BASH, 100));
            assert!((0.85..1.15).contains(&(same / full)), "{same} of {full}");
            s.check();
        });
    }

    #[test]
    fn sharp_shooting_can_be_critical() {
        const SHARP_SHOOTING: i64 = 382;
        on_map_thread(|| {
            let (mut s, config) = duel(Ruleset::PreRenewal, 1, 0);
            let bonus = part(&mut s, 1, "bonus");
            // Off, it ignores DEF but gets no bonus to critical damage.
            s.map.set(bonus, "crit_atk_rate", Value::Int(100));
            let off = harm(&mut s, SHARP_SHOOTING, 2000);
            s.map.set(config, "sharp_shooting_critical", Value::Int(1));
            let on = harm(&mut s, SHARP_SHOOTING, 2000);
            assert!(off > 0.0 && on > off * 1.5, "{on} after {off}");
            s.check();
        });
    }

    #[test]
    fn sonic_blow_from_a_card_keeps_attacking() {
        const SWORD_WITH_SLOTS: u32 = 1102;
        const INJUSTICE_CARD: u32 = 4268;
        on_map_thread(|| {
            let (mut s, config) = duel(Ruleset::PreRenewal, 1, 0);
            let mut armed = Realm::new_player(3, &[(SWORD_WITH_SLOTS, 1)]);
            armed.pos = Pos::new(51, 52);
            armed.inventory.iter_mut().flatten().for_each(|sword| {
                sword.worn = 2;
                sword.cards[0] = INJUSTICE_CARD;
            });
            s.join_as(armed);
            s.wait(6000);
            let spells = part(&mut s, 3, "autospell");
            let spell = s.map.entry(spells, 0).obj().unwrap();
            s.map.set(spell, "rate", Value::Int(1000));
            for (on, goes_on) in [(0, false), (1, true)] {
                s.map.set(config, "autocast_sonic_blow_keeps_attacking", Value::Int(on));
                s.map.unit_rule("status_percent_heal", 2, &[Value::Int(100), Value::Int(100)]);
                s.map.with_rules(|map| {
                    let [me, foe] = [3, 2].map(|id| Value::Obj(map.unit(id).unwrap()));
                    map.rule("unit_attack", &mut [me, Value::Int(2), Value::Int(1)]);
                    let program = map.program().unwrap();
                    let kind = ["BF_WEAPON", "BF_SHORT", "BF_NORMAL"].map(|n| program.constant(n).unwrap());
                    let kind = Value::Int(kind.iter().sum());
                    let hit = Value::Int(program.constant("ATK_DEF").unwrap());
                    let now = Value::Int(map.clock as i64);
                    map.rule("skill_additional_effect", &mut [me, foe, Value::Int(0), Value::Int(1), kind, hit, now]);
                });
                let move_ = part(&mut s, 3, "ud");
                let timer = s.map.int(move_, "attacktimer");
                assert_eq!(timer != -1, goes_on, "{on}");
                s.wait(3000);
            }
            s.check();
        });
    }
}
