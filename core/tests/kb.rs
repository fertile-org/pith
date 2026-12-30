use pith_core::config::{Config, Provider};
use pith_core::kb::Kb;

#[test]
fn init_creates_layout() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("kb");
    let kb = Kb::init(&root, "Hung", &["Hùng".to_string()]).unwrap();
    assert!(kb.inbox_dir().is_dir());
    assert!(kb.facts_dir().is_dir());
    assert!(kb.state_dir().is_dir());
    assert!(root.join(".pith/device").is_file());
    assert!(kb.device.starts_with("d_") && kb.device.len() == 15);
    assert!(std::fs::read_to_string(root.join(".gitignore")).unwrap().contains(".pith/"));
    assert!(root.join("AGENTS.md").is_file());
    assert!(root.join(".git").exists());
    assert_eq!(
        std::fs::read_to_string(root.join("facts/FORMAT")).unwrap(),
        "2\n"
    );
    let ents = std::fs::read_to_string(kb.facts_dir().join("entities.jsonl")).unwrap();
    let rows: Vec<serde_json::Value> = ents.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(rows[0]["op"], "create");
    assert_eq!(rows[0]["id"], "person/me");
    assert_eq!(rows.iter().filter(|r| r["op"] == "alias").count(), 2);
    let batch = rows[0]["batch"].as_str().unwrap();
    assert!(rows.iter().all(|r| r["batch"] == batch));
    let filed = std::fs::read_to_string(kb.facts_dir().join("filed.jsonl")).unwrap();
    let end: serde_json::Value = serde_json::from_str(filed.lines().next().unwrap()).unwrap();
    assert_eq!(end["kind"], "batch_end");
    assert_eq!(end["batch"], batch);
}

#[test]
fn open_reuses_device_id() {
    let d = tempfile::tempdir().unwrap();
    let kb = Kb::init(d.path(), "Hung", &[]).unwrap();
    assert_eq!(Kb::open(d.path()).unwrap().device, kb.device);
    assert_eq!(Kb::open(d.path()).unwrap().device, kb.device);
}

#[test]
fn init_twice_fails() {
    let d = tempfile::tempdir().unwrap();
    Kb::init(d.path(), "Hung", &[]).unwrap();
    assert!(Kb::init(d.path(), "Hung", &[]).is_err());
}

#[test]
fn config_defaults_when_missing() {
    let d = tempfile::tempdir().unwrap();
    let c = Config::load_from(&d.path().join("nope.toml")).unwrap();
    assert_eq!(c.batch_window_secs, 120);
    assert_eq!(c.batch_max, 10);
    assert!(c.day_first);
    assert_eq!(c.bundle_budget_tokens, 30_000);
    assert_eq!(c.capture_hotkey, if cfg!(target_os = "macos") { "Ctrl+Alt+Super+N" } else { "Ctrl+Alt+Space" });
    assert_eq!(c.provider, Provider::Connector { id: "claude-code".into(), model: None });
}

#[test]
fn config_roundtrip() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("sub/config.toml");
    let c = Config {
        kb_path: Some(d.path().join("kb")),
        provider: Provider::Connector { id: "codex".into(), model: Some("m".into()) },
        batch_window_secs: 5,
        day_first: false,
        ..Config::default()
    };
    c.save_to(&p).unwrap();
    assert_eq!(Config::load_from(&p).unwrap(), c);
}

#[test]
fn owner_and_aliases_are_nfc_and_deduped() {
    let d = tempfile::tempdir().unwrap();
    let nfd = "Hu\u{031B}\u{0300}ng";
    let kb = Kb::init(d.path(), nfd, &[nfd.to_string(), "H".to_string()]).unwrap();
    let ents = std::fs::read_to_string(kb.facts_dir().join("entities.jsonl")).unwrap();
    let rows: Vec<serde_json::Value> = ents.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(rows[0]["name"], "H\u{1eeb}ng");
    let aliases: Vec<&str> = rows.iter().filter(|r| r["op"] == "alias").map(|r| r["alias"].as_str().unwrap()).collect();
    assert_eq!(aliases, vec!["H\u{1eeb}ng", "H"]);
}

#[test]
fn empty_owner_rejected() {
    let d = tempfile::tempdir().unwrap();
    assert!(Kb::init(d.path(), "  ", &[]).is_err());
    assert!(!d.path().join("facts").exists());
}

#[test]
fn invalid_batch_window_secs_rejected() {
    let mut c = Config::default();
    c.batch_window_secs = 0;
    let err = c.validate().unwrap_err().to_string();
    assert!(err.contains("batch_window_secs"), "{err}");
    assert!(err.contains("1"), "{err}");

    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("config.toml");
    let save_err = c.save_to(&path).unwrap_err().to_string();
    assert!(save_err.contains("batch_window_secs"), "{save_err}");
    assert!(!path.exists());
}

#[test]
fn open_upgrades_an_unmarked_knowledge_base_to_format_two() {
    let d = tempfile::tempdir().unwrap();
    let kb = Kb::init(d.path(), "Hung", &[]).unwrap();
    std::fs::remove_file(kb.facts_root().join("FORMAT")).unwrap();
    assert!(!kb.facts_root().join("FORMAT").exists());
    Kb::open(d.path()).unwrap();
    assert_eq!(
        std::fs::read_to_string(kb.facts_root().join("FORMAT")).unwrap(),
        "2\n"
    );
}

#[test]
fn open_keeps_an_explicit_format_one_marker() {
    let d = tempfile::tempdir().unwrap();
    let kb = Kb::init(d.path(), "Hung", &[]).unwrap();
    std::fs::write(kb.facts_root().join("FORMAT"), "1\n").unwrap();
    Kb::open(d.path()).unwrap();
    assert_eq!(
        std::fs::read_to_string(kb.facts_root().join("FORMAT")).unwrap(),
        "1\n"
    );
}

#[test]
fn add_owner_aliases_appends_without_renaming() {
    let d = tempfile::tempdir().unwrap();
    let kb = Kb::init(d.path(), "Hung", &["H".into()]).unwrap();
    assert_eq!(kb.add_owner_aliases(&["  ".into(), "H".into(), "Hùng".into()]).unwrap(), 1);
    let info = kb.owner_info().unwrap();
    assert_eq!(info.name, "Hung");
    assert!(info.aliases.iter().any(|a| a == "H"));
    assert!(info.aliases.iter().any(|a| a == "Hùng"));
}
