// Adapted from coppice server/src/providers/claude_code.rs @1f2dc7e0.
// Kept verbatim: `extract_assistant_text` and the `result` event handling
// (`is_error`, `terminal_reason`) from `ClaudeLines::on_json`.
// Replaced: launch. Pith runs read-only in a scratch dir, takes the prompt on
// stdin, and keeps its own `--disallowedTools Bash,Write,Edit` (Coppice's
// read-only hook handshake and MCP wiring are server-only).
//
//! Claude Code CLI (`claude -p --output-format stream-json`).

use crate::cli_runner::{self, tail, CliSpec};
use crate::error::ConnectorError;
use crate::{get, LaunchSubst, CLAUDE_CODE};
use serde_json::Value;
use std::process::Command;

const NAME: &str = "Claude Code";

/// Removed from the model on read-only runs. A bare deny drops the tool before
/// permission mode is considered.
pub const DISALLOWED_TOOLS: &str = "Bash,Write,Edit";

pub fn argv(version: Option<&str>, scratch: &str, model: Option<&str>) -> Vec<String> {
    let contract = get(CLAUDE_CODE).expect("claude-code connector").run_contract;
    let mut argv = contract.argv(&LaunchSubst {
        read_only: true,
        plan: false,
        worktree: scratch,
        hostname: "",
        port: "",
        version,
    });
    // The prompt goes on stdin, so `-p` has no argument.
    argv.extend(["--disallowedTools".to_string(), DISALLOWED_TOOLS.to_string()]);
    crate::model_flag::push_model_flag(&mut argv, "--model", model);
    argv
}

pub fn run(spec: CliSpec<'_>) -> Result<String, ConnectorError> {
    let scratch = spec.scratch.to_string_lossy().to_string();
    let mut cmd = Command::new(spec.binary);
    cmd.args(argv(spec.version, &scratch, spec.model));
    cli_runner::prepare(&mut cmd, spec.scratch);
    // The CLI litters its temp dir with plugin scaffolding on every call; point
    // it inside the per-call directory so it is removed with it.
    let tmp = spec.scratch.join("tmp");
    std::fs::create_dir_all(&tmp).map_err(|e| ConnectorError::Unavailable(format!("temp dir: {e}")))?;
    cmd.env("TMPDIR", &tmp).env("TEMP", &tmp).env("TMP", &tmp);
    let out = cli_runner::run(cmd, Some(spec.prompt.to_string()), spec.timeout, "claude")?;
    read(&out.stdout, &out.stderr, out.success)
}

/// The reply text from a `stream-json` run.
pub fn read(stdout: &str, stderr: &str, success: bool) -> Result<String, ConnectorError> {
    let mut assistant_text = String::new();
    let mut result: Option<(String, bool, Option<String>)> = None;
    for line in stdout.lines() {
        let Ok(value) = serde_json::from_str::<Value>(line) else { continue };
        if let Some(text) = extract_assistant_text(&value) {
            assistant_text.push_str(&text);
        }
        if value["type"] == "result" {
            let is_error = value["is_error"].as_bool().unwrap_or(false);
            let reason = value["terminal_reason"].as_str().map(str::to_string);
            result = Some((value["result"].as_str().unwrap_or_default().to_string(), is_error, reason));
        }
    }
    match result {
        // terminal_reason is checked on its own: prompt_too_long has been seen
        // arriving with is_error false.
        Some((_, _, Some(reason))) if reason == "prompt_too_long" => Err(ConnectorError::Unavailable(format!(
            "{NAME}: the context window is full (terminal_reason prompt_too_long)"
        ))),
        Some((text, true, _)) => Err(ConnectorError::Unavailable(format!("{NAME} reported an error: {}", tail(&text)))),
        Some((text, false, _)) => Ok(text),
        None if success && !assistant_text.is_empty() => Ok(assistant_text),
        None => Err(ConnectorError::Unavailable(format!(
            "{NAME} produced no result (exit ok: {success}): {}",
            tail(stderr)
        ))),
    }
}

fn extract_assistant_text(value: &Value) -> Option<String> {
    let ty = value.get("type").and_then(|v| v.as_str())?;
    if ty != "assistant" {
        return None;
    }
    let content = value.get("message")?.get("content")?.as_array()?;
    let mut text = String::new();
    for part in content {
        if part.get("type").and_then(|t| t.as_str()) == Some("text") {
            if let Some(t) = part.get("text").and_then(|v| v.as_str()) {
                text.push_str(t);
            }
        }
    }
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!("{}/tests/fixtures/claude-code/{name}.jsonl", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    #[test]
    fn read_only_argv_denies_writes_and_shell() {
        let a = argv(Some("2.1.300"), "/scratch", Some("sonnet"));
        assert!(a.windows(2).any(|w| w == ["--permission-mode", "dontAsk"]), "{a:?}");
        assert!(!a.iter().any(|x| x == "bypassPermissions"));
        assert!(a.windows(2).any(|w| w == ["--disallowedTools", "Bash,Write,Edit"]));
        assert!(a.windows(2).any(|w| w == ["--model", "sonnet"]));
        // `-p` takes the prompt from stdin, so nothing follows it but flags.
        let p = a.iter().position(|x| x == "-p").unwrap();
        assert!(a[p + 1].starts_with("--"), "{a:?}");
    }

    #[test]
    fn an_older_claude_gets_no_permission_flag_but_keeps_the_deny() {
        let a = argv(None, "/scratch", None);
        assert!(!a.iter().any(|x| x == "--permission-mode"));
        assert!(a.iter().any(|x| x == "--disallowedTools"));
    }

    #[test]
    fn reads_the_result_of_the_recorded_runs() {
        for name in ["done", "blocked", "agentic"] {
            let text = read(&fixture(name), "", true).unwrap();
            let v: Value = serde_json::from_str(&text).unwrap();
            assert!(v["status"] == "done" || v["status"] == "blocked", "{name}: {text}");
        }
    }

    #[test]
    fn an_error_result_is_an_error() {
        let out = r#"{"type":"result","subtype":"error","is_error":true,"result":"Not logged in"}"#;
        let err = read(out, "", false).unwrap_err().to_string();
        assert!(err.contains("Not logged in"), "{err}");
    }

    #[test]
    fn no_result_falls_back_to_assistant_text_only_on_success() {
        let out = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"hi"}]}}"#;
        assert_eq!(read(out, "", true).unwrap(), "hi");
        assert!(read(out, "boom", false).is_err());
        assert!(read("", "boom", true).unwrap_err().to_string().contains("boom"));
    }
}
