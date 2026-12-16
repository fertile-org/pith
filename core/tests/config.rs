use pith_core::config::{Config, Provider};

const ALL: [&str; 9] = [
    "claude-code",
    "codex",
    "cursor",
    "kilo-code",
    "opencode",
    "copilot",
    "qwen-code",
    "kimi",
    "grok",
];

fn with_provider(id: &str) -> Config {
    Config { provider: Provider::Connector { id: id.into(), model: None }, ..Config::default() }
}

#[test]
fn validate_accepts_all_nine_connectors_and_rejects_unknown_ids() {
    for id in ALL {
        with_provider(id).validate().unwrap_or_else(|e| panic!("{id}: {e}"));
    }
    let err = with_provider("gemini-cli").validate().unwrap_err().to_string();
    assert!(err.contains("unknown connector `gemini-cli`"), "{err}");
    assert!(with_provider("anthropic").validate().is_err());
    assert!(with_provider("").validate().is_err());
}

#[test]
fn the_nine_ids_are_exactly_the_real_connectors() {
    let mut known: Vec<&str> = coppice_connectors::all().iter().map(|d| d.id).filter(|id| *id != "mock").collect();
    known.sort();
    let mut expected = ALL.to_vec();
    expected.sort();
    assert_eq!(known, expected);
}

#[test]
fn mock_is_a_connector_only_with_the_mock_feature() {
    assert_eq!(with_provider("mock").validate().is_ok(), cfg!(feature = "mock"));
}

fn load(toml: &str) -> Config {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("config.toml");
    std::fs::write(&p, toml).unwrap();
    Config::load_from(&p).unwrap()
}

#[test]
fn a_config_with_the_removed_anthropic_provider_falls_back_to_the_default_connector() {
    for toml in [
        "[provider]\nkind = \"anthropic\"\nmodel = \"claude-sonnet-4-20250514\"\n",
        "[provider]\nkind = \"anthropic\"\n",
    ] {
        let cfg = load(toml);
        assert_eq!(cfg.provider, Provider::default(), "{toml}");
        assert_eq!(cfg.provider, Provider::Connector { id: "claude-code".into(), model: None });
        cfg.validate().unwrap();
    }
}

#[test]
fn the_fallback_is_written_back_as_a_connector_and_keeps_the_other_settings() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("config.toml");
    std::fs::write(&p, "batch_max = 3\n[provider]\nkind = \"anthropic\"\nmodel = \"x\"\n").unwrap();
    let cfg = Config::load_from(&p).unwrap();
    assert_eq!(cfg.batch_max, 3);
    cfg.save_to(&p).unwrap();
    let saved = std::fs::read_to_string(&p).unwrap();
    assert!(saved.contains("kind = \"connector\""), "{saved}");
    assert!(!saved.contains("anthropic") && !saved.contains("model"), "{saved}");
    assert_eq!(Config::load_from(&p).unwrap(), cfg);
}

#[test]
fn a_connector_provider_round_trips_with_and_without_a_model() {
    let cfg = load("[provider]\nkind = \"connector\"\nid = \"codex\"\nmodel = \"gpt-5\"\n");
    assert_eq!(cfg.provider, Provider::Connector { id: "codex".into(), model: Some("gpt-5".into()) });
    let cfg = load("[provider]\nkind = \"connector\"\nid = \"grok\"\n");
    assert_eq!(cfg.provider, Provider::Connector { id: "grok".into(), model: None });
}

#[test]
fn a_connector_provider_without_an_id_is_a_parse_error() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("config.toml");
    std::fs::write(&p, "[provider]\nkind = \"connector\"\n").unwrap();
    assert!(Config::load_from(&p).is_err());
}

#[test]
fn the_serialized_shape_is_unchanged_for_the_frontend() {
    let v = serde_json::to_value(Provider::Connector { id: "kimi".into(), model: None }).unwrap();
    assert_eq!(v, serde_json::json!({ "kind": "connector", "id": "kimi" }));
}
