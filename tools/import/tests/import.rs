//! An update of rAthena, played through with a changed copy of our data.

use std::fs;
use std::path::{Path, PathBuf};

use rusthena_import as import;

fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap().map(Result::unwrap) {
        let to = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy(&entry.path(), &to);
        } else {
            fs::copy(entry.path(), to).unwrap();
        }
    }
}

/// Changes one place of a file, whatever its ends of lines are.
fn edit(file: PathBuf, from: &str, to: &str) {
    let text = String::from_utf8_lossy(&fs::read(&file).unwrap()).replace("\r\n", "\n");
    assert!(text.contains(from), "{from} is not in {}", file.display());
    fs::write(file, text.replacen(from, to, 1)).unwrap();
}

#[test]
fn an_update_is_checked_compared_and_can_be_undone() {
    let project = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let root = std::env::temp_dir().join(format!("rusthena-update-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let (rathena, target) = (root.join("rathena"), root.join("server"));
    // Our folders stand in for a checkout; only `src` has another name.
    for (ours, theirs) in [("conf/battle", ""), ("conf/msg_conf", ""), ("db", ""), ("npc", ""), ("rules", "src")] {
        copy(&project.join(ours), &rathena.join(if theirs.is_empty() { ours } else { theirs }));
    }
    for file in ["atcommands.yml", "groups.yml", "motd.txt"] {
        fs::copy(project.join("conf").join(file), rathena.join("conf").join(file)).unwrap();
    }
    fs::copy(project.join("LICENSE"), rathena.join("LICENSE")).unwrap();
    let version = |name: &str| {
        fs::create_dir_all(rathena.join("rules")).unwrap();
        fs::write(rathena.join("rules/COMMIT"), format!("{name}\n")).unwrap();
    };
    version("one");
    let commit = || fs::read_to_string(target.join("rules/COMMIT")).unwrap();
    let report = || fs::read_to_string(target.join("update/last-import.md")).unwrap();

    import::run(&rathena, &target).unwrap();
    assert!(report().contains("Not compared"));
    assert!(target.join("conf/groups.yml").is_file() && target.join("conf/motd.txt").is_file());
    for file in ["renewal.txt", "pre-renewal.txt", "commands.txt"] {
        let [made, ours] = [&target, &project]
            .map(|d| fs::read_to_string(d.join("rules/constants").join(file)).unwrap().replace('\r', ""));
        assert!(made == ours, "rules/constants/{file} is not what the rules say");
    }

    let city = "npc/cities/alberta.txt";
    // Somebody changed two files and added one.
    fs::write(target.join(city), "// mine\n").unwrap();
    let geffen = target.join("npc/cities/geffen.txt");
    fs::write(&geffen, [b"// mine\n", &fs::read(&geffen).unwrap()[..]].concat()).unwrap();
    let own =
        "Header:\n  Type: ITEM_DB\n  Version: 3\n\nBody:\n  - Id: 502\n    AegisName: My_Potion\n    Name: Mine\n";
    fs::create_dir_all(target.join("db/import")).unwrap();
    fs::write(target.join("db/import/item_db.yml"), own).unwrap();
    edit(rathena.join(city), "script", "script ");
    version("two");
    let bash = "base_skillratio += 30 * skill_lv;";
    edit(rathena.join("src/map/skills/swordman/bash.cpp"), bash, &format!("{bash} brand_new_rule(src);"));
    edit(rathena.join("src/map/path.cpp"), "bool path_search(", "bool  path_search(");
    let after = ", int32 flag, cell_chk cell)\n{\n";
    edit(rathena.join("src/map/path.cpp"), after, &format!("{after}\tif (x0 == x1) return true;\n"));
    edit(rathena.join("db/re/item_db_usable.yml"), "AegisName: Red_Potion\n", "AegisName: Redder_Potion\n");
    let max = "\texport_constant(MAX_LEVEL);\n";
    edit(rathena.join("src/map/script_constants.hpp"), max, &format!("{max}\texport_constant2(\"NEWS\", 7);\n"));
    let commands = "struct script_function buildin_func[] = {\n";
    let command = "BUILDIN_FUNC(brandnew) { brand_new_helper(st); return SCRIPT_CMD_SUCCESS; }\n";
    let listed = format!("{command}{commands}\tBUILDIN_DEF(brandnew, \"i\"),\n");
    edit(rathena.join("src/map/script.cpp"), commands, &listed);
    let npc = "\nalberta,100,100,4\tscript\tBrandNew\t100,{\n\tbrandnew(NEWS);\n\tend;\n}\n";
    let other = rathena.join("npc/cities/aldebaran.txt");
    fs::write(&other, [fs::read(&other).unwrap(), npc.into()].concat()).unwrap();
    import::run(&rathena, &target).unwrap();
    assert_eq!(commit(), "two\n");
    let text = report();
    for expected in [
        "From rAthena one to two.",
        // Other tables still use the old name.
        "- db/item_group_db.yml: Unknown Item Red_Potion.",
        "- `npc/cities/alberta.txt` changed in rAthena, its version is `update/theirs/npc/cities/alberta.txt`",
        "## Your files to look at (1)",
        "`path_search` changed, ours is in Rust",
        "- `brand_new_rule()`, used by SkillBash::calculateSkillRatio\n",
        "- `brandnew (needs brand_new_helper())`, used by npc/cities/aldebaran.txt BrandNew\n",
        "- Items changed (1): 501 Redder_Potion (only renewal)\n",
        "- Script constants added (1): NEWS\n",
        "- Script commands added (1): brandnew\n",
        "| NPCs (`npc`) | 1 | 0 | 0 |",
    ] {
        assert!(text.contains(expected), "{expected:?} is not in\n{text}");
    }

    let own = text.lines().find(|line| line.contains("db/item_db.yml: 502"));
    assert!(own.is_none(), "{own:?}");

    let start = |file: PathBuf| fs::read_to_string(file).unwrap().starts_with("// mine");
    assert!(start(target.join(city)) && start(geffen) && target.join("db/import/item_db.yml").is_file());
    assert!(!start(target.join("update/theirs").join(city)));

    // What does not work changes nothing.
    let items = rathena.join("db/pre-re/item_db_etc.yml");
    let good = fs::read(&items).unwrap();
    version("three");
    fs::write(&items, [&good[..], b"\n   - Id: [broken\n  x"].concat()).unwrap();
    let broken = format!("{:#}", import::run(&rathena, &target).unwrap_err());
    assert!(broken.contains("in pre-renewal mode") && broken.contains("item_db_etc.yml"), "{broken}");
    fs::remove_file(&items).unwrap();
    let removed = format!("{:#}", import::run(&rathena, &target).unwrap_err());
    assert!(removed.contains("needs db/pre-re/item_db_etc.yml, which is not there"), "{removed}");
    assert_eq!((commit(), report()), ("two\n".into(), text));
    assert!(!target.join("update/new").exists() && !target.join("update/ready").exists());

    let news = || fs::read_to_string(target.join("rules/constants/renewal.txt")).unwrap().contains("NEWS 7\n");
    assert!(news());
    import::back(&target).unwrap();
    assert!(commit() == "one\n" && !news() && report().contains("from rAthena two to one"));
    import::back(&target).unwrap();
    assert!(commit() == "two\n" && news());
    fs::remove_dir_all(root).unwrap();
}
