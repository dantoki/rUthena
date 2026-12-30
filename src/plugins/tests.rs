use super::*;

fn manifest(rest: &str) -> anyhow::Result<Manifest> {
    Manifest::read(&format!("name = \"test\"\nversion = \"1\"\napi = 1\n{rest}"))
}

fn problem(rest: &str, wat: &str) -> String {
    let code = wat::parse_str(format!("(module {wat} (memory (export \"memory\") 1))")).unwrap();
    match PluginSet::build(vec![(manifest(rest).unwrap(), Some(code))]) {
        Ok(_) => String::new(),
        Err(e) => format!("{e:#}"),
    }
}

#[test]
fn manifests_are_checked() {
    assert!(manifest("order = 3").is_ok());
    for bad in [
        "permissions = [\"everything\"]",
        "nonsense = 1",
        "timer_ms = 1",
        "script_commands = [\"Bad Name\"]",
        "[[commands]]\nname = \"1x\"",
    ] {
        assert!(manifest(bad).is_err(), "{bad}");
    }
    assert!(Manifest::read("name = \"../up\"\nversion = \"1\"\napi = 1").is_err());
    assert!(
        Manifest::read("name = \"new\"\nversion = \"1\"\napi = 2").unwrap_err().to_string().contains("interface 2")
    );
}

#[test]
fn code_gets_only_what_it_asks_for() {
    let give = r#"(import "rusthena" "give_item" (func (param i32 i32 i32) (result i32)))"#;
    assert!(problem("", give).contains("player.items"));
    assert_eq!(problem("permissions = [\"player.items\"]", give), "");
    assert!(problem("", r#"(import "wasi_snapshot_preview1" "fd_write" (func))"#).contains("does not have"));
    assert!(problem("", r#"(import "rusthena" "format_disk" (func))"#).contains("does not have"));

    let chat = r#"(func (export "before_chat") (param i32) (result i32) (i32.const 0))"#;
    assert!(problem("", chat).contains("the permission chat"));
    assert_eq!(problem("permissions = [\"chat\"]", chat), "");
    assert!(problem("", r#"(func (export "after_login"))"#).contains("1 x i32"));
    assert!(problem("", r#"(func (export "before_lunch"))"#).contains("no hook"));
    assert!(problem("timer_ms = 1000", "").contains("no function timer"));
    assert!(problem("[[commands]]\nname = \"x\"", "").contains("no function command"));
}

#[test]
fn folders_need_a_grant() {
    let root = std::env::temp_dir().join(format!("rusthena-plugins-{}", std::process::id()));
    let make = |name: &str, rest: &str| {
        std::fs::create_dir_all(root.join(name)).unwrap();
        let text = format!("name = \"{name}\"\nversion = \"1\"\napi = 1\n{rest}");
        std::fs::write(root.join(name).join("plugin.toml"), text).unwrap();
    };
    make("a", "order = 5");
    make("b", "permissions = [\"data\"]");
    let grants = |list: &[(&str, &[Permission])]| -> Grants {
        list.iter().map(|(name, p)| ((*name).to_owned(), p.to_vec())).collect()
    };
    let data: &[Permission] = &[Permission::Data];

    assert!(discover(&root, &Grants::new()).unwrap().is_empty());
    let both = discover(&root, &grants(&[("a", &[]), ("b", data)])).unwrap();
    assert_eq!(both.iter().map(|f| f.manifest.name.as_str()).collect::<Vec<_>>(), ["b", "a"]);
    let refused = discover(&root, &grants(&[("b", &[])])).unwrap_err().to_string();
    assert!(refused.contains("b = [\"data\"]"), "{refused}");
    assert!(discover(&root, &grants(&[("c", &[])])).is_err());
    std::fs::create_dir(root.join("a/npc")).unwrap();
    assert!(discover(&root, &grants(&[("a", &[])])).unwrap_err().to_string().contains("scripts"));
    std::fs::remove_dir_all(&root).unwrap();
}
