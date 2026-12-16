// Adapted from coppice server/src/providers/cursor.rs @1f2dc7e0.
// Kept verbatim: `extract_assistant_text`, `result_event_is_error`, the
// `result` event handling from `CursorLines::on_json`, and the read-only
// permission deny (`Shell(*)`, `Write(**)`, from `McpServerSpec::cursor_cli_config`).
// Replaced: launch. Pith runs in an empty scratch dir with a per-run
// `CURSOR_CONFIG_DIR`, so Coppice's overlays of the worktree's `.cursor` and
// `.claude` files are unnecessary; no MCP, resume, or attachments.
//
//! Cursor Agent CLI (`cursor-agent -p --output-format stream-json`).

use crate::cli_runner::{self, check_argv_prompt, tail, CliSpec};
use crate::error::ConnectorError;
use crate::{get, LaunchSubst, CURSOR};
use serde_json::Value;
use std::path::Path;
use std::process::Command;

const NAME: &str = "Cursor";

/// `--mode ask` does not stop shell writes, so read-only runs deny them in the
/// per-run `cli-config.json` too.
pub const CLI_CONFIG_READ_ONLY: &str = r#"{"version":1,"permissions":{"allow":[],"deny":["Shell(*)","Write(**)"]}}"#;
/// The project-level `.cursor/cli.json` shape: the same rules without `version`,
/// which the project schema rejects.
pub const PROJECT_CLI_JSON_READ_ONLY: &str = r#"{"permissions":{"allow":[],"deny":["Shell(*)","Write(**)"]}}"#;

pub fn argv(version: Option<&str>, scratch: &str, model: Option<&str>, prompt: &str) -> Vec<String> {
    let contract = get(CURSOR).expect("cursor connector").run_contract;
    let pinned = contract.argv(&LaunchSubst {
        read_only: true,
        plan: false,
        worktree: scratch,
        hostname: "",
        port: "",
        version,
    });
    let mut args = contract.with_prompt(pinned, prompt);
    crate::model_flag::push_model_flag(&mut args, "--model", model);
    args
}

/// Writes the deny rules and returns the env that points the CLI at them.
fn write_read_only_config(scratch: &Path) -> std::io::Result<Vec<(String, String)>> {
    let config_dir = scratch.join("cursor-config");
    std::fs::create_dir_all(&config_dir)?;
    std::fs::write(config_dir.join("cli-config.json"), CLI_CONFIG_READ_ONLY)?;
    let project = scratch.join(".cursor");
    std::fs::create_dir_all(&project)?;
    std::fs::write(project.join("cli.json"), PROJECT_CLI_JSON_READ_ONLY)?;
    Ok(vec![("CURSOR_CONFIG_DIR".to_string(), config_dir.display().to_string())])
}

pub fn run(spec: CliSpec<'_>) -> Result<String, ConnectorError> {
    check_argv_prompt(NAME, spec.prompt)?;
    // Without the per-run deny a read-only run would use the host Cursor config
    // (and `--mode ask` does not block shell), so failing to write it fails the run.
    let env = write_read_only_config(spec.scratch)
        .map_err(|e| ConnectorError::Unavailable(format!("cannot write the read-only config for {NAME}: {e}")))?;
    let scratch = spec.scratch.to_string_lossy().to_string();
    let mut cmd = Command::new(spec.binary);
    cmd.args(argv(spec.version, &scratch, spec.model, spec.prompt));
    cli_runner::prepare(&mut cmd, spec.scratch);
    cmd.envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    let out = cli_runner::run(cmd, None, spec.timeout, "cursor-agent")?;
    read(&out.stdout, &out.stderr, out.success)
}

/// The final reply from a `stream-json` run: the `result` event replaces the
/// accumulated assistant text unless it is an error.
pub fn read(stdout: &str, stderr: &str, success: bool) -> Result<String, ConnectorError> {
    let mut assistant_text = String::new();
    let mut result_error: Option<String> = None;
    let mut saw_result = false;
    for line in stdout.lines() {
        let Ok(value) = serde_json::from_str::<Value>(line) else { continue };
        if let Some(text) = extract_assistant_text(&value) {
            assistant_text.push_str(&text);
        }
        if value.get("type").and_then(|v| v.as_str()) == Some("result") {
            saw_result = true;
            if result_event_is_error(&value) {
                result_error = Some(
                    value
                        .get("result")
                        .and_then(|v| v.as_str())
                        .unwrap_or("cursor run failed")
                        .to_string(),
                );
            } else if let Some(final_text) = value.get("result").and_then(|v| v.as_str()) {
                assistant_text = final_text.to_string();
            }
        }
    }
    if let Some(error) = result_error {
        return Err(ConnectorError::Unavailable(format!("{NAME} reported an error: {}", tail(&error))));
    }
    if !saw_result && !success {
        return Err(ConnectorError::Unavailable(format!("{NAME} exited with an error: {}", tail(stderr))));
    }
    if assistant_text.trim().is_empty() {
        return Err(ConnectorError::Unavailable(format!("{NAME} produced no reply: {}", tail(stderr))));
    }
    Ok(assistant_text)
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

fn result_event_is_error(value: &Value) -> bool {
    if value.get("type").and_then(|v| v.as_str()) != Some("result") {
        return false;
    }
    if value.get("is_error").and_then(|v| v.as_bool()) == Some(true) {
        return true;
    }
    matches!(value.get("subtype").and_then(|v| v.as_str()), Some("error"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!("{}/tests/fixtures/cursor/{name}.jsonl", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    #[test]
    fn read_only_argv_uses_ask_mode_without_force() {
        let a = argv(None, "/scratch", Some("auto"), "the prompt");
        assert!(a.windows(2).any(|w| w == ["--mode", "ask"]), "{a:?}");
        assert!(!a.iter().any(|x| x == "--force"));
        assert_eq!(a[a.iter().position(|x| x == "-p").unwrap() + 1], "the prompt");
        assert!(a.windows(2).any(|w| w == ["--model", "auto"]));
        assert!(a.windows(2).any(|w| w == ["--workspace", "/scratch"]));
    }

    #[test]
    fn the_per_run_config_denies_shell_and_write() {
        let dir = tempfile::tempdir().unwrap();
        let env = write_read_only_config(dir.path()).unwrap();
        let (key, value) = &env[0];
        assert_eq!(key, "CURSOR_CONFIG_DIR");
        let cfg: Value = serde_json::from_str(&std::fs::read_to_string(Path::new(value).join("cli-config.json")).unwrap()).unwrap();
        assert_eq!(cfg["permissions"]["deny"], serde_json::json!(["Shell(*)", "Write(**)"]));
        let project: Value = serde_json::from_str(&std::fs::read_to_string(dir.path().join(".cursor/cli.json")).unwrap()).unwrap();
        assert_eq!(project["permissions"]["deny"], cfg["permissions"]["deny"]);
        assert!(project.get("version").is_none());
    }

    #[test]
    fn reads_the_result_of_the_recorded_runs() {
        for (name, status) in [("done", "done"), ("blocked", "blocked")] {
            let v: Value = serde_json::from_str(&read(&fixture(name), "", true).unwrap()).unwrap();
            assert_eq!(v["status"], status);
        }
    }

    #[test]
    fn the_recorded_error_result_is_an_error() {
        let err = read(&fixture("error"), "", false).unwrap_err().to_string();
        assert!(err.contains("Authentication required"), "{err}");
    }
}
