// Adapted from coppice server/src/providers/codex.rs @1f2dc7e0.
// Kept verbatim: `extract_assistant_text` and the `turn.failed` / `error`
// handling from `CodexLines::on_json`. Replaced: launch (read-only sandbox in a
// scratch dir, prompt on stdin; no MCP, resume, or attachments).
//
//! Codex CLI (`codex exec --json`).

use crate::cli_runner::{self, tail, CliSpec};
use crate::error::ConnectorError;
use crate::{get, LaunchSubst, CODEX};
use serde_json::Value;
use std::process::Command;

const NAME: &str = "Codex";

pub fn argv(version: Option<&str>, scratch: &str, model: Option<&str>) -> Vec<String> {
    let contract = get(CODEX).expect("codex connector").run_contract;
    let mut argv = contract.argv(&LaunchSubst {
        read_only: true,
        plan: false,
        worktree: scratch,
        hostname: "",
        port: "",
        version,
    });
    crate::model_flag::push_model_flag(&mut argv, "-m", model);
    argv
}

pub fn run(spec: CliSpec<'_>) -> Result<String, ConnectorError> {
    let scratch = spec.scratch.to_string_lossy().to_string();
    let mut cmd = Command::new(spec.binary);
    cmd.args(argv(spec.version, &scratch, spec.model));
    // Codex takes its root from `-C`; the prompt stays on stdin.
    cli_runner::prepare(&mut cmd, spec.scratch);
    let out = cli_runner::run(cmd, Some(spec.prompt.to_string()), spec.timeout, "codex")?;
    read(&out.stdout, &out.stderr, out.success)
}

/// The final agent message from a `--json` run.
pub fn read(stdout: &str, stderr: &str, success: bool) -> Result<String, ConnectorError> {
    let mut last_message = String::new();
    // `turn.failed`, with its message when it had one.
    let mut turn_failed: Option<Option<String>> = None;
    // The latest `error` event. Codex also reports retries this way, so it only
    // explains a failure; it does not cause one.
    let mut last_error: Option<String> = None;
    let mut completed = false;
    for line in stdout.lines() {
        let Ok(value) = serde_json::from_str::<Value>(line) else { continue };
        if let Some(text) = extract_assistant_text(&value) {
            last_message = text;
        }
        match value.get("type").and_then(|v| v.as_str()) {
            Some("turn.failed") => {
                turn_failed = Some(value.pointer("/error/message").and_then(|v| v.as_str()).map(str::to_string));
            }
            Some("error") => last_error = value.get("message").and_then(|v| v.as_str()).map(str::to_string),
            Some("turn.completed") => completed = true,
            _ => {}
        }
    }
    if let Some(reason) = turn_failed {
        let detail = reason.or(last_error).unwrap_or_else(|| "the turn failed".into());
        return Err(ConnectorError::Unavailable(format!("{NAME} ended with an error: {detail}")));
    }
    if !success && !completed {
        return Err(ConnectorError::Unavailable(format!("{NAME} exited with an error: {}", tail(stderr))));
    }
    if last_message.trim().is_empty() {
        return Err(ConnectorError::Unavailable(format!("{NAME} produced no reply: {}", tail(stderr))));
    }
    Ok(last_message)
}

fn extract_assistant_text(value: &Value) -> Option<String> {
    // Codex CLI event format:
    // - {"type":"thread.started","thread_id":"..."}
    // - {"type":"turn.started"}
    // - {"type":"item.completed","item":{"type":"agent_message","text":"..."}}
    // - {"type":"turn.completed","usage":{...}}
    let ty = value.get("type").and_then(|v| v.as_str())?;
    if ty == "item.completed" {
        let item = value.get("item")?;
        item.get("id").and_then(|v| v.as_str()).filter(|id| !id.trim().is_empty())?;
        let item_type = item.get("type").and_then(|v| v.as_str())?;
        if item_type == "agent_message" {
            return item.get("text").and_then(|v| v.as_str()).map(str::to_string);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!("{}/tests/fixtures/codex/{name}.jsonl", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    #[test]
    fn read_only_argv_uses_the_read_only_sandbox_never_the_bypass() {
        let a = argv(Some("0.163.0"), "/scratch", Some("gpt-5"));
        assert!(a.windows(2).any(|w| w == ["--sandbox", "read-only"]), "{a:?}");
        assert!(!a.iter().any(|x| x == "--dangerously-bypass-approvals-and-sandbox"));
        assert!(a.windows(2).any(|w| w == ["-C", "/scratch"]));
        assert!(a.windows(2).any(|w| w == ["-m", "gpt-5"]));
        assert!(a.iter().any(|x| x == "--no-daemon"));
        assert!(!argv(None, "/s", None).iter().any(|x| x == "--no-daemon"));
    }

    #[test]
    fn reads_the_last_message_of_the_recorded_runs() {
        for (name, status) in [("done", "done"), ("blocked", "blocked")] {
            let text = read(&fixture(name), "", true).unwrap();
            let v: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(v["status"], status);
        }
    }

    #[test]
    fn a_failed_turn_fails_with_its_message_or_the_last_error() {
        let failed = json!({ "type": "turn.failed", "error": { "message": "usage limit reached" } }).to_string();
        let err = read(&failed, "", false).unwrap_err().to_string();
        assert!(err.contains("usage limit reached"), "{err}");
        let out = format!(
            "{}\n{}",
            json!({ "type": "error", "message": "stream disconnected" }),
            json!({ "type": "turn.failed" })
        );
        assert!(read(&out, "", true).unwrap_err().to_string().contains("stream disconnected"));
    }

    #[test]
    fn a_retry_error_event_alone_is_not_a_failure() {
        let out = format!(
            "{}\n{}\n{}",
            json!({ "type": "error", "message": "Reconnecting... 1/5" }),
            json!({ "type": "item.completed", "item": { "id": "m", "type": "agent_message", "text": "ok" } }),
            json!({ "type": "turn.completed" })
        );
        assert_eq!(read(&out, "", true).unwrap(), "ok");
    }
}
