use pith_core::llm::anthropic::{build_request_body, extract_text};
use pith_core::llm::claude_code::ClaudeCode;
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

fn script(dir: &Path, body: &str) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join("fake-claude");
        std::fs::write(&p, format!("#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo '9.9.9 (Claude Code)'; exit 0; fi\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }
    #[cfg(windows)]
    {
        let p = dir.join("fake-claude.cmd");
        std::fs::write(&p, format!("@echo off\r\nif \"%1\"==\"--version\" (echo 9.9.9 (Claude Code) & exit /b 0)\r\n{body}\r\n")).unwrap();
        p
    }
}

#[cfg(unix)]
const OK: &str = r#"echo '{"type":"system","subtype":"init"}'
echo '{"type":"assistant"}'
echo '{"type":"result","result":"{\"ok\":true}","is_error":false}'"#;
#[cfg(windows)]
const OK: &str = r#"echo {"type":"system","subtype":"init"}
echo {"type":"assistant"}
echo {"type":"result","result":"{\"ok\":true}","is_error":false}"#;
#[cfg(unix)]
const FAIL: &str = "echo boom >&2\nexit 1";
#[cfg(windows)]
const FAIL: &str = "echo boom 1>&2\r\nexit /b 1";
#[cfg(unix)]
const SLOW: &str = "sleep 30";
#[cfg(windows)]
const SLOW: &str = "ping -n 30 127.0.0.1 >nul";

#[test]
fn claude_code_parses_result_event() {
    let dir = tempfile::tempdir().unwrap();
    let m = ClaudeCode::with_binary(script(dir.path(), OK), None, Duration::from_secs(20));
    assert_eq!(m.label(), "claude-code 9.9.9");
    assert_eq!(m.complete_json(&req("sys", "usr")).unwrap(), json!({"ok":true}));

    let d2 = tempfile::tempdir().unwrap();
    let m = ClaudeCode::with_binary(script(d2.path(), FAIL), None, Duration::from_secs(20));
    match m.complete_json(&req("s", "u")) {
        Err(ModelError::Unavailable(msg)) => assert!(msg.contains("boom"), "{msg}"),
        other => panic!("{other:?}"),
    }

    let d3 = tempfile::tempdir().unwrap();
    let m = ClaudeCode::with_binary(script(d3.path(), SLOW), None, Duration::from_secs(1));
    let t = std::time::Instant::now();
    assert!(matches!(m.complete_json(&req("s", "u")), Err(ModelError::Timeout)));
    assert!(t.elapsed() < Duration::from_secs(10));
}

#[test]
fn claude_code_error_result_is_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let body = r#"echo '{"type":"result","result":"Not logged in","is_error":true}'"#;
    #[cfg(windows)]
    let body = r#"echo {"type":"result","result":"Not logged in","is_error":true}"#;
    let m = ClaudeCode::with_binary(script(dir.path(), body), None, Duration::from_secs(20));
    assert!(matches!(m.complete_json(&req("s", "u")), Err(ModelError::Unavailable(_))));
}

#[test]
fn anthropic_body_and_text() {
    let body = build_request_body("claude-x", &req("SYS", "USR"));
    assert_eq!(body["model"], "claude-x");
    assert_eq!(body["max_tokens"], 8192);
    assert!(body["system"].as_str().unwrap().starts_with("SYS"));
    assert_eq!(body["messages"].as_array().unwrap().len(), 1);
    assert_eq!(body["messages"][0]["role"], "user");
    assert!(body["messages"][0]["content"].as_str().unwrap().contains("USR"));
    let resp = json!({"content":[{"type":"text","text":"{\"a\":1}"}]});
    assert_eq!(extract_text(&resp).unwrap(), "{\"a\":1}");
    assert!(matches!(extract_text(&json!({"content":[]})), Err(ModelError::BadOutput(_))));
}

#[cfg(unix)]
#[test]
fn claude_code_prompt_goes_over_stdin_not_argv() {
    let dir = tempfile::tempdir().unwrap();
    let (args, stdin) = (dir.path().join("args.txt"), dir.path().join("stdin.txt"));
    let body = format!(
        "printf '%s\\n' \"$@\" > {}\ncat > {}\n{}",
        args.display(),
        stdin.display(),
        r#"echo '{"type":"result","result":"{\"ok\":true}","is_error":false}'"#
    );
    let m = ClaudeCode::with_binary(script(dir.path(), &body), None, Duration::from_secs(20));
    // 300 KB prompt: far past the 128 KiB single-argument cap.
    let big = "x".repeat(300_000);
    assert_eq!(m.complete_json(&req("SYSTEM-MARK", &big)).unwrap(), json!({"ok":true}));
    let got = std::fs::read_to_string(&stdin).unwrap();
    assert!(got.contains("SYSTEM-MARK") && got.len() > 300_000, "{}", got.len());
    let argv = std::fs::read_to_string(&args).unwrap();
    assert!(argv.lines().any(|l| l == "-p"), "{argv}");
    assert!(!argv.contains("SYSTEM-MARK") && !argv.contains("xxxx"), "prompt leaked into argv");
    assert!(argv.contains("--disallowedTools"));
}

#[cfg(unix)]
#[test]
fn claude_code_child_scratch_files_do_not_outlive_the_call() {
    let dir = tempfile::tempdir().unwrap();
    let seen = dir.path().join("tmpdir.txt");
    let body = format!(
        "printf '%s' \"$TMPDIR\" > {}\nmkdir -p \"$TMPDIR/scratch-from-child\"\ncat > /dev/null\n{}",
        seen.display(),
        r#"echo '{"type":"result","result":"{\"ok\":true}","is_error":false}'"#
    );
    let m = ClaudeCode::with_binary(script(dir.path(), &body), None, Duration::from_secs(20));
    m.complete_json(&req("s", "u")).unwrap();
    let tmp = PathBuf::from(std::fs::read_to_string(&seen).unwrap());
    assert!(!tmp.as_os_str().is_empty() && tmp != std::env::temp_dir(), "{tmp:?}");
    assert!(!tmp.exists(), "child scratch dir left behind: {tmp:?}");
}
