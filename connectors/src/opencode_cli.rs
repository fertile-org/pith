// Adapted from coppice server/src/providers/opencode_cli.rs @1f2dc7e0.
// Kept: `launch_args` (minus resume), the `RunLines` event reader (text,
// reasoning-free; `error` event handling) and `error_message`.
// Dropped: the console publisher, usage hook, and the async `run_cli` plumbing.
//
//! OpenCode 2.x through `opencode run --format json`, for models its ACP server
//! does not offer.
//!
//! OpenCode 2.0.20's `opencode acp` lists only the `opencode/*` catalog, so a
//! signed-in provider such as `opencode-go` cannot be chosen there, while
//! `opencode run -m opencode-go/<model>` works. Such runs take this path:
//!
//! - `--standalone` starts a private server for this process. Without it the
//!   run attaches to OpenCode's shared background service, which never sees
//!   this run's `OPENCODE_CONFIG` (read-only deny rules).
//! - `--auto` approves permissions that are not denied, so the run never waits
//!   on a prompt. Read-only runs keep `edit`, `bash`, and `write` denied in the
//!   config; verified on 2.0.20 that `--auto` does not override a deny.
//! - The project folder comes from `PWD`, not the process's working
//!   directory, and `opencode run` has no `--dir` flag; `cli_runner::prepare`
//!   sets `PWD` to the working directory.
//!
//! Events are JSON lines (`step_start`, `text`, `reasoning`, `tool_use`,
//! `step_finish`, `error`), each with a `part`.

use crate::cli_runner::{self, tail};
use crate::error::ConnectorError;
use serde_json::Value;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

pub const DISPLAY_NAME: &str = "OpenCode";

pub fn launch_args(model: &str, prompt: &str) -> Vec<String> {
    vec![
        "run".to_string(),
        "--standalone".to_string(),
        "--format".to_string(),
        "json".to_string(),
        "--auto".to_string(),
        "--model".to_string(),
        model.to_string(),
        // `--` so a prompt starting with `-` is not read as a flag.
        "--".to_string(),
        prompt.to_string(),
    ]
}

/// Reads the `--format json` stream: the assistant's text parts, in order, and
/// the last `error` event.
#[derive(Default, Debug)]
pub struct RunLines {
    pub text: String,
    pub error: Option<String>,
}

impl RunLines {
    pub fn on_json(&mut self, value: &Value) {
        let part = value.get("part").unwrap_or(&Value::Null);
        match value.get("type").and_then(Value::as_str).unwrap_or("") {
            "text" => {
                if let Some(text) = part.get("text").and_then(Value::as_str) {
                    if !self.text.is_empty() {
                        self.text.push('\n');
                    }
                    self.text.push_str(text);
                }
            }
            "error" => self.error = Some(error_message(value)),
            _ => {}
        }
    }

    pub fn feed(&mut self, stdout: &str) {
        for line in stdout.lines() {
            if let Ok(value) = serde_json::from_str::<Value>(line) {
                self.on_json(&value);
            }
        }
    }
}

fn error_message(value: &Value) -> String {
    let error = value.get("error").unwrap_or(value);
    for pointer in ["/data/message", "/message", ""] {
        if let Some(text) = error.pointer(pointer).and_then(Value::as_str) {
            if !text.trim().is_empty() {
                return text.trim().to_string();
            }
        }
    }
    error.to_string()
}

pub struct RunSpec<'a> {
    pub binary: &'a Path,
    pub worktree: &'a Path,
    pub env: Vec<(String, String)>,
    pub prompt: &'a str,
    pub run_timeout: Duration,
    /// `provider/model`, as `-m` takes it.
    pub model: &'a str,
}

pub fn run(spec: RunSpec<'_>) -> Result<String, ConnectorError> {
    let mut cmd = Command::new(spec.binary);
    cmd.args(launch_args(spec.model, spec.prompt));
    cli_runner::prepare(&mut cmd, spec.worktree);
    cmd.envs(spec.env.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    let out = cli_runner::run(cmd, None, spec.run_timeout, DISPLAY_NAME)?;
    let mut lines = RunLines::default();
    lines.feed(&out.stdout);
    if let Some(error) = lines.error {
        if lines.text.trim().is_empty() {
            return Err(ConnectorError::Unavailable(format!("{DISPLAY_NAME} reported an error: {error}")));
        }
    }
    if lines.text.trim().is_empty() {
        return Err(ConnectorError::Unavailable(format!(
            "{DISPLAY_NAME} produced no reply (exit ok: {}): {}",
            out.success,
            tail(&out.stderr)
        )));
    }
    Ok(lines.text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn launch_args_run_standalone_with_the_model() {
        assert_eq!(
            launch_args("opencode-go/kimi-k2.7-code", "-do it"),
            vec![
                "run",
                "--standalone",
                "--format",
                "json",
                "--auto",
                "--model",
                "opencode-go/kimi-k2.7-code",
                "--",
                "-do it",
            ]
        );
    }

    #[test]
    fn text_parts_join_and_tool_events_are_ignored() {
        let session = "ses_1";
        let mut lines = RunLines::default();
        for event in [
            json!({ "type": "step_start", "sessionID": session, "part": { "type": "step-start" } }),
            json!({ "type": "tool_use", "sessionID": session, "part": { "type": "tool", "id": "read_0", "tool": "read",
                "state": { "status": "completed", "output": "1: hello" } } }),
            json!({ "type": "text", "sessionID": session, "part": { "type": "text", "text": "Read it." } }),
            json!({ "type": "text", "sessionID": session, "part": { "type": "text", "text": "{\"status\":\"done\"}" } }),
        ] {
            lines.on_json(&event);
        }
        assert_eq!(lines.text, "Read it.\n{\"status\":\"done\"}");
        assert!(lines.error.is_none());
    }

    #[test]
    fn error_events_keep_their_message() {
        let mut lines = RunLines::default();
        lines.on_json(&json!({ "type": "error", "sessionID": "ses_1",
            "error": { "name": "ProviderError", "data": { "message": "model not found" } } }));
        assert_eq!(lines.error.as_deref(), Some("model not found"));
    }
}
