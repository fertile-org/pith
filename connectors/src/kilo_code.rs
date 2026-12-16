// Adapted from coppice server/src/providers/kilo_code.rs @1f2dc7e0.
// Kept verbatim: `is_error_event`, `is_terminal_event`, `extract_session_id`
// is dropped (no resume), `extract_assistant_text`.
// Replaced: launch (read-only `ask` agent in a scratch dir; no MCP, resume,
// or attachments).
//
//! Kilo Code CLI (`kilo run --format json`).
//!
//! Kilo is a documented OpenCode fork (`@kilocode/cli`, binary `kilo`). The
//! exact `--format json` event schema for the installed version is not verified
//! in CI, so event parsing is defensive: assistant text is pulled from the
//! common OpenCode-style shapes plus generic top-level `text` / `content`
//! fields.

use crate::cli_runner::{self, check_argv_prompt, tail, CliSpec};
use crate::error::ConnectorError;
use crate::{get, LaunchSubst, KILO_CODE};
use serde_json::Value;
use std::process::Command;

const NAME: &str = "Kilo Code";

pub fn argv(version: Option<&str>, scratch: &str, model: Option<&str>, prompt: &str) -> Vec<String> {
    let contract = get(KILO_CODE).expect("kilo-code connector").run_contract;
    let mut args = contract.argv(&LaunchSubst {
        read_only: true,
        plan: false,
        worktree: scratch,
        hostname: "",
        port: "",
        version,
    });
    // Model before the prompt, so a prompt that looks like a flag is still the last token.
    crate::model_flag::push_model_flag(&mut args, "--model", model);
    contract.with_prompt(args, prompt)
}

pub fn run(spec: CliSpec<'_>) -> Result<String, ConnectorError> {
    check_argv_prompt(NAME, spec.prompt)?;
    let scratch = spec.scratch.to_string_lossy().to_string();
    let mut cmd = Command::new(spec.binary);
    cmd.args(argv(spec.version, &scratch, spec.model, spec.prompt));
    cli_runner::prepare(&mut cmd, spec.scratch);
    let out = cli_runner::run(cmd, None, spec.timeout, "kilo")?;
    read(&out.stdout, &out.stderr, out.success)
}

/// The assistant text from a `--format json` run.
pub fn read(stdout: &str, stderr: &str, success: bool) -> Result<String, ConnectorError> {
    let mut assistant_text = String::new();
    let mut saw_error = false;
    let mut terminal = false;
    for line in stdout.lines() {
        let Ok(value) = serde_json::from_str::<Value>(line) else { continue };
        saw_error |= is_error_event(&value);
        terminal |= is_terminal_event(&value);
        if let Some(text) = extract_assistant_text(&value) {
            assistant_text.push_str(&text);
        }
    }
    if !success && !terminal {
        return Err(ConnectorError::Unavailable(format!("{NAME} exited with an error: {}", tail(stderr))));
    }
    if assistant_text.trim().is_empty() {
        let why = if saw_error { "it reported an error event" } else { "it sent no reply" };
        return Err(ConnectorError::Unavailable(format!("{NAME} produced no reply ({why}): {}", tail(stderr))));
    }
    Ok(assistant_text)
}

fn is_error_event(value: &Value) -> bool {
    matches!(
        value.get("type").and_then(|v| v.as_str()),
        Some("error") | Some("session.error")
    )
}

fn is_terminal_event(value: &Value) -> bool {
    matches!(
        value.get("type").and_then(|v| v.as_str()),
        Some("session.idle") | Some("session.finished")
    )
}

/// Extract assistant text from common event shapes. Handles OpenCode-style
/// `session.message` events (assistant role with text parts) and falls back to
/// top-level `text` / `content` fields for simpler envelopes.
pub(crate) fn extract_assistant_text(value: &Value) -> Option<String> {
    let ty = value.get("type").and_then(|v| v.as_str())?;
    if ty == "session.message" {
        let message = value.get("properties")?.get("message")?;
        let role = message
            .get("info")
            .and_then(|i| i.get("role"))
            .or_else(|| message.get("role"))
            .and_then(|r| r.as_str());
        if role != Some("assistant") {
            return None;
        }
        let parts = message.get("parts")?.as_array()?;
        let mut text = String::new();
        for part in parts {
            let part_type = part.get("type").and_then(|t| t.as_str()).unwrap_or("");
            if part_type != "text" && part_type != "reasoning" && part_type != "compaction" {
                continue;
            }
            if let Some(t) = part.get("text").and_then(|v| v.as_str()) {
                text.push_str(t);
            }
        }
        return if text.is_empty() { None } else { Some(text) };
    }
    // Generic fallback: top-level text/content. Tool events don't carry these,
    // so this does not pick up tool output.
    value
        .get("text")
        .and_then(|v| v.as_str())
        .or_else(|| value.get("content").and_then(|v| v.as_str()))
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!("{}/tests/fixtures/kilo-code/{name}.jsonl", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    #[test]
    fn read_only_argv_selects_the_ask_agent_and_ends_with_the_prompt() {
        let a = argv(None, "/scratch", Some("anthropic/claude"), "-the prompt");
        assert!(a.windows(2).any(|w| w == ["--agent", "ask"]), "{a:?}");
        assert!(a.windows(2).any(|w| w == ["--model", "anthropic/claude"]));
        assert!(a.windows(2).any(|w| w == ["--dir", "/scratch"]));
        assert_eq!(a.last().unwrap(), "-the prompt");
    }

    #[test]
    fn the_assistant_text_of_the_recorded_runs_holds_the_final_json() {
        for (name, status) in [("done", "done"), ("blocked", "blocked")] {
            let text = read(&fixture(name), "", true).unwrap();
            // Kilo sends a progress message and then the JSON; the latter is the last `{…}`.
            let json = &text[text.find('{').unwrap()..=text.rfind('}').unwrap()];
            let v: Value = serde_json::from_str(json).unwrap();
            assert_eq!(v["status"], status);
        }
    }

    #[test]
    fn a_failed_run_with_no_idle_event_is_an_error() {
        assert!(read("", "no auth", false).unwrap_err().to_string().contains("no auth"));
    }
}
