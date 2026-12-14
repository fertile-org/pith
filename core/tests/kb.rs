use pith_core::config::{Config, Provider};
use pith_core::kb::Kb;
use pith_core::llm::secret;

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
    assert_eq!(c.capture_hotkey, "Ctrl+Alt+Space");
    assert_eq!(c.provider, Provider::Connector { id: "claude-code".into(), model: None });
}

#[test]
fn config_roundtrip() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("sub/config.toml");
    let c = Config {
        kb_path: Some(d.path().join("kb")),
        provider: Provider::Anthropic { model: "m".into() },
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
fn api_key_not_written_to_config_or_kb() {
    let secret = "sk-ant-PITH-TEST-DO-NOT-LEAK-9f3a2c";
    let previous = secret::anthropic_from_keychain().filter(|k| k != secret);
    secret::set_anthropic(secret).expect("OS keychain must be available for this test");

    let d = tempfile::tempdir().unwrap();
    let cfg_path = d.path().join("config.toml");
    let kb_root = d.path().join("kb");
    let cfg = Config {
        kb_path: Some(kb_root.clone()),
        provider: Provider::Anthropic {
            model: "claude-sonnet-4-20250514".into(),
        },
        ..Config::default()
    };
    cfg.save_to(&cfg_path).unwrap();
    let kb = Kb::init(&kb_root, "Hung", &["H".into()]).unwrap();

    let cfg_text = std::fs::read_to_string(&cfg_path).unwrap();
    assert!(!cfg_text.contains(secret), "config.toml must not contain the API key");
    assert!(
        !cfg_text.to_ascii_lowercase().contains("api_key"),
        "config.toml must not grow an api_key field: {cfg_text}"
    );

    fn walk_contains(dir: &std::path::Path, needle: &str) -> bool {
        for entry in walkdir_files(dir) {
            if let Ok(text) = std::fs::read_to_string(&entry) {
                if text.contains(needle) {
                    return true;
                }
            }
        }
        false
    }

    fn walkdir_files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
        let mut out = Vec::new();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(cur) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&cur) else { continue };
            for ent in rd.flatten() {
                let p = ent.path();
                if p.is_dir() {
                    if p.file_name().and_then(|n| n.to_str()) == Some(".git") {
                        continue;
                    }
                    stack.push(p);
                } else {
                    out.push(p);
                }
            }
        }
        out
    }

    assert!(
        !walk_contains(&kb.root, secret),
        "KB files must not contain the API key"
    );
    assert_eq!(kb.owner_info().unwrap().name, "Hung");

    // Restore prior keychain state so local runs do not leave the test secret behind.
    let _ = secret::clear_anthropic();
    if let Some(prev) = previous {
        let _ = secret::set_anthropic(&prev);
    }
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
