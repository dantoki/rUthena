//! Our paths must equal rAthena's, because the client walks the same ones.
//! `paths.txt` holds searches run by rAthena 1c33058 with Renewal maps.

use std::path::Path;

use rusthena_map::cells::load_caches;
use rusthena_map::path::PathFinder;
use rusthena_protocol::Pos;

#[test]
fn paths_match_rathena() {
    let db = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../db");
    let maps = load_caches(&[db.join("map_cache.dat"), db.join("re/map_cache.dat")]).unwrap();
    let mut finder = PathFinder::default();
    let (mut found, mut blocked) = (0, 0);
    for line in include_str!("paths.txt").lines() {
        let columns: Vec<&str> = line.split(' ').collect();
        let [map, x0, y0, x1, y1, expected] = columns[..] else { panic!("bad line {line}") };
        let at = |x: &str, y: &str| Pos::new(x.parse().unwrap(), y.parse().unwrap());
        let ours = finder.search(&maps[map], at(x0, y0), at(x1, y1));
        let ours = ours.map(|p| p.iter().map(|d| (*d as u8).to_string()).collect::<String>());
        match expected.strip_prefix('p') {
            Some(path) => {
                assert_eq!(ours.as_deref(), Some(path), "{line}");
                found += 1;
            }
            None => {
                assert_eq!(ours, None, "{line}");
                blocked += 1;
            }
        }
    }
    assert!(found > 3000 && blocked > 500, "{found} paths, {blocked} blocked");
}
