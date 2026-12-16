use coppice_connectors::ConnectorModel;
use pith_core::llm::connector::Connector;
use pith_core::llm::replay::{Recorder, Replay};
use pith_core::llm::{extract_json, JsonRequest, Model, ModelError};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

fn req(system: &str, user: &str) -> JsonRequest {
    JsonRequest { system: system.into(), user: user.into(), schema: json!({"type":"object"}) }
}

#[test]
fn extract_json_variants() {
    assert_eq!(extract_json(r#"{"a":1}"#).unwrap(), json!({"a":1}));
    assert_eq!(extract_json("Here:\n```json\n{\"a\":2}\n```\nbye").unwrap(), json!({"a":2}));
    assert_eq!(extract_json("Sure! {\"a\":{\"b\":3}} hope that helps").unwrap(), json!({"a":{"b":3}}));
    assert!(matches!(extract_json("no json here"), Err(ModelError::BadOutput(_))));
    assert!(matches!(extract_json("{ broken"), Err(ModelError::BadOutput(_))));
}

struct Stub;
impl Model for Stub {
    fn complete_json(&self, _r: &JsonRequest) -> Result<Value, ModelError> {
        Ok(json!({"stub":true}))
    }
    fn label(&self) -> String {
        "stub".into()
    }
}

#[test]
fn replay_hit_and_miss() {
    let dir = tempfile::tempdir().unwrap();
    let rec = Recorder::new(Stub, dir.path());
    assert_eq!(rec.complete_json(&req("s", "u")).unwrap(), json!({"stub":true}));
    let replay = Replay::from_dir(dir.path());
    assert_eq!(replay.complete_json(&req("s", "u")).unwrap(), json!({"stub":true}));
    match replay.complete_json(&req("s", "other")) {
        Err(ModelError::Unavailable(m)) => assert!(m.starts_with("no recording "), "{m}"),
        other => panic!("{other:?}"),
    }
}

/// A fake CLI that answers `--version`, saves its stdin, and then runs `body`.
#[cfg(unix)]
fn fake_cli(dir: &Path, version: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let p = dir.join("fake-cli");
    let stdin = dir.join("stdin.txt");
    std::fs::write(
        &p,
        format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo '{version}'; exit 0; fi\ncat > {}\n{body}\n",
            stdin.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

#[cfg(unix)]
fn connector(id: &str, bin: PathBuf, timeout: Duration) -> Connector {
    Connector::from_model(ConnectorModel::with_binary(id, bin, None, timeout).unwrap())
}

#[cfg(unix)]
fn claude_fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../connectors/tests/fixtures/claude-code").join(format!("{name}.jsonl"))
}

#[cfg(unix)]
#[test]
fn connector_replays_a_coppice_fixture_into_the_json_answer() {
    let dir = tempfile::tempdir().unwrap();
    let bin = fake_cli(dir.path(), "2.1.300 (Claude Code)", &format!("cat {}", claude_fixture("done").display()));
    let m = connector("claude-code", bin, Duration::from_secs(20));
    assert_eq!(m.label(), "claude-code 2.1.300");
    let got = m.complete_json(&req("SYSTEM-MARK", "USER-MARK")).unwrap();
    assert_eq!(got["status"], "done");
    assert_eq!(got["summary"], "Implemented the feature.");

    // The prompt is Pith's system + user + schema instruction, in that order.
    let sent = std::fs::read_to_string(dir.path().join("stdin.txt")).unwrap();
    let (s, u, i) = (sent.find("SYSTEM-MARK"), sent.find("USER-MARK"), sent.find("Reply with JSON only"));
    assert!(s < u && u < i && s.is_some() && i.is_some(), "{sent}");
}

#[cfg(unix)]
#[test]
fn connector_pulls_json_out_of_a_chatty_reply() {
    let dir = tempfile::tempdir().unwrap();
    // printf, not echo: dash's echo would expand the `\n` escapes inside the JSON.
    let body = r#"printf '%s\n' '{"type":"result","result":"Sure!\n```json\n{\"a\":1}\n```","is_error":false}'"#;
    let m = connector("claude-code", fake_cli(dir.path(), "2.1.300", body), Duration::from_secs(20));
    assert_eq!(m.complete_json(&req("s", "u")).unwrap(), json!({"a":1}));

    let d2 = tempfile::tempdir().unwrap();
    let body = r#"echo '{"type":"result","result":"no json at all","is_error":false}'"#;
    let m = connector("claude-code", fake_cli(d2.path(), "2.1.300", body), Duration::from_secs(20));
    assert!(matches!(m.complete_json(&req("s", "u")), Err(ModelError::BadOutput(_))));
}

#[cfg(unix)]
#[test]
fn connector_errors_map_to_model_errors() {
    let dir = tempfile::tempdir().unwrap();
    let m = connector("claude-code", fake_cli(dir.path(), "2.1.300", "echo boom >&2\nexit 1"), Duration::from_secs(20));
    match m.complete_json(&req("s", "u")) {
        Err(ModelError::Unavailable(msg)) => assert!(msg.contains("boom"), "{msg}"),
        other => panic!("{other:?}"),
    }

    let d2 = tempfile::tempdir().unwrap();
    let m = connector("claude-code", fake_cli(d2.path(), "2.1.300", "sleep 30"), Duration::from_secs(1));
    let t = std::time::Instant::now();
    assert!(matches!(m.complete_json(&req("s", "u")), Err(ModelError::Timeout)));
    assert!(t.elapsed() < Duration::from_secs(10));
}

#[cfg(unix)]
#[test]
fn every_connector_id_builds_through_the_same_model() {
    // Not signed in anywhere, so only the construction is checked: unknown ids are
    // rejected, known ones accept a binary.
    let dir = tempfile::tempdir().unwrap();
    let bin = fake_cli(dir.path(), "1.0.0", "exit 0");
    for id in ["claude-code", "codex", "cursor", "kilo-code", "opencode", "copilot", "qwen-code", "kimi", "grok"] {
        let m = connector(id, bin.clone(), Duration::from_secs(5));
        assert!(m.label().starts_with(id), "{}", m.label());
    }
    assert!(ConnectorModel::with_binary("anthropic", bin, None, Duration::from_secs(5)).is_err());
}
