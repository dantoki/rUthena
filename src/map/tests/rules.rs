//! rAthena's rules with the real tables.

use std::path::Path;

use rusthena_data::{Ruleset, Source};

fn load(ruleset: Ruleset) {
    let _ = tracing_subscriber::fmt().with_max_level(tracing::Level::DEBUG).try_init();
    let source = Source::new(ruleset, Path::new("../.."));
    let names = source.names().unwrap();
    let rules = rusthena_map::rules::load(&source, &names, Default::default()).unwrap();
    assert!(rules.program.skills().count() > 1000);
}

#[test]
fn renewal_rules_load() {
    load(Ruleset::Renewal);
}

#[test]
fn pre_renewal_rules_load() {
    load(Ruleset::PreRenewal);
}
