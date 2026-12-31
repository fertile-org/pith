use crate::{
    acp, acp_cli, acp_connector, cli_runner, error::ConnectorError, model::ConnectorModel,
};
use std::process::Command;

impl ConnectorModel {
    /// Discover model IDs without sending a prompt or opening the knowledge base.
    pub fn models(&self) -> Result<Vec<String>, ConnectorError> {
        let id = self.id();
        if id == crate::CLAUDE_CODE {
            return Ok(claude_code_models());
        }
        let spec = acp_cli::spec_for(id);
        let scratch = self.scratch(spec.is_some_and(|s| s.read_only_needs_non_temp_dir))?;
        if let Some(spec) = spec {
            let launch = acp::AcpLaunch {
                display_name: self.display_name.into(),
                program: self.binary.clone(),
                args: acp_cli::launch_args(spec, true, self.version()),
                env: acp_cli::env_for(spec, true),
                cwd: scratch.path().to_owned(),
                sign_in_hint: Some(spec.sign_in_hint.into()),
            };
            let turn = acp::AcpTurn {
                model: None,
                prompt: "",
                policy: acp::ToolPolicy::ReadOnly,
                session_mode: None,
            };
            let result = acp_connector::block_on(acp::run_turn(
                launch,
                turn,
                acp::AcpLimits::for_run(self.timeout),
            ))??;
            return Ok(result.models.into_iter().map(|(id, _)| id).collect());
        }
        let commands: &[&[&str]] = match id {
            crate::CODEX => &[&["debug", "models"]],
            crate::CURSOR => &[&["models"], &["--list-models"]],
            crate::OPENCODE | crate::KILO_CODE => &[&["models"]],
            _ => return Ok(vec![]),
        };
        for args in commands {
            let mut cmd = Command::new(&self.binary);
            cli_runner::prepare(&mut cmd, scratch.path());
            cmd.args(*args).env("NO_COLOR", "1");
            let out = cli_runner::run_limited(
                cmd,
                None,
                self.timeout,
                id,
                cli_runner::MAX_MODEL_LIST_BYTES,
            )?;
            if out.success {
                let mut ids = parse(id, &out.stdout);
                if ids.is_empty() && (id == crate::CURSOR || id == crate::KILO_CODE) {
                    ids = parse(id, &out.stderr);
                }
                if !ids.is_empty() {
                    return Ok(ids);
                }
            }
        }
        Ok(vec![])
    }
}

/// Native memory reads stay on JSON unless this connector/version is verified.
pub fn memory_reads_use_json(id: &str, version: Option<&str>) -> bool {
    crate::memory_adapter::transport_for(id, version) == crate::memory_adapter::Transport::Json
}

/// Coppice's curated Claude Code IDs. The CLI has no live catalog.
fn claude_code_models() -> Vec<String> {
    let mut ids = Vec::new();
    for provider in crate::get(crate::CLAUDE_CODE)
        .map(|d| d.default_model_providers)
        .unwrap_or(&[])
    {
        ids.extend(known_claude_code_models(provider));
    }
    ids
}

fn known_claude_code_models(provider_id: &str) -> Vec<String> {
    let ids: &[&str] = match provider_id {
        "sonnet" => &[
            "claude-sonnet-5-5",
            "claude-sonnet-5",
            "claude-sonnet-4-6",
            "claude-sonnet-4-5-20250929",
        ],
        "opus" => &[
            "claude-opus-5-5",
            "claude-opus-5",
            "claude-opus-4-8",
            "claude-opus-4-7",
            "claude-opus-4-6",
        ],
        "haiku" => &["claude-haiku-5-5", "claude-haiku-4-5"],
        "fable" => &["claude-fable-5-2", "claude-fable-5-1", "claude-fable-5"],
        _ => &[],
    };
    ids.iter().map(|s| (*s).to_string()).collect()
}

fn parse(id: &str, raw: &str) -> Vec<String> {
    let mut ids: Vec<String> = if id == crate::CODEX {
        parse_codex(raw)
    } else if id == crate::KILO_CODE {
        parse_kilo(raw)
    } else if id == crate::CURSOR {
        parse_cursor(raw)
    } else {
        raw.lines()
            .map(str::trim)
            .filter(|line| line.contains('/'))
            .map(str::to_owned)
            .collect()
    };
    ids.retain(|s| {
        !s.is_empty() && !s.contains(char::is_whitespace) && !s.contains(char::is_control)
    });
    ids.sort();
    ids.dedup();
    ids
}

fn parse_codex(raw: &str) -> Vec<String> {
    let value: serde_json::Value = serde_json::from_str(raw).unwrap_or_default();
    value["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["visibility"] != "hide")
        .filter_map(|m| m["slug"].as_str())
        .filter(|s| !s.starts_with("azure/"))
        .map(str::to_owned)
        .collect()
}

/// `kilo models` prints `kilo/<provider>/<model>`. `--model` wants the rest.
fn parse_kilo(raw: &str) -> Vec<String> {
    raw.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("Error"))
        .filter_map(|line| line.strip_prefix("kilo/"))
        .filter(|rest| rest.contains('/'))
        .map(str::to_owned)
        .collect()
}

fn parse_cursor(raw: &str) -> Vec<String> {
    let cleaned = strip_ansi(raw);
    let mut ids = Vec::new();
    for line in cleaned.lines() {
        let line = line.trim();
        if line.is_empty()
            || line.eq_ignore_ascii_case("models")
            || line.starts_with("Available")
            || line.starts_with("Error")
        {
            continue;
        }
        let line = strip_cursor_markers(line);
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let id = [" - ", " – ", " — "]
            .iter()
            .find_map(|sep| line.split_once(sep).map(|p| p.0.trim()))
            .unwrap_or(line);
        if !id.is_empty() && !id.contains(' ') {
            ids.push(id.to_string());
        }
    }
    ids
}

fn strip_cursor_markers(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find('(') {
        let after = &rest[start + 1..];
        let Some(end) = after.find(')') else {
            out.push_str(rest);
            return out;
        };
        let inner = after[..end].trim();
        let parts: Vec<&str> = inner
            .split(',')
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .collect();
        let marker = !parts.is_empty()
            && parts
                .iter()
                .all(|part| *part == "current" || *part == "default");
        if marker {
            out.push_str(&rest[..start]);
            if out.ends_with(' ') {
                out.pop();
            }
            rest = &after[end + 1..];
        } else {
            let keep = start + 1 + end + 1;
            out.push_str(&rest[..keep]);
            rest = &rest[keep..];
        }
    }
    out.push_str(rest);
    out
}

fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.peek() {
            Some('[') => {
                chars.next();
                for ch in chars.by_ref() {
                    if ch.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            Some(']') => {
                chars.next();
                while let Some(ch) = chars.next() {
                    if ch == '\u{7}' {
                        break;
                    }
                    if ch == '\u{1b}' {
                        if matches!(chars.peek(), Some('\\')) {
                            chars.next();
                        }
                        break;
                    }
                }
            }
            Some(_) => {
                chars.next();
            }
            None => {}
        }
    }
    out
}

#[test]
fn filters_catalog_entries() {
    assert_eq!(
        parse(
            crate::CODEX,
            r#"{"models":[{"slug":"a"},{"slug":"b","visibility":"hide"},{"slug":"a"}]}"#
        ),
        ["a"]
    );
    assert_eq!(parse(crate::CURSOR, "Models\na - Alpha"), ["a"]);
    assert_eq!(
        parse(
            crate::CURSOR,
            "Available models\n\nauto - Auto (current, default)\ncomposer-2.5 - Composer 2.5"
        ),
        ["auto", "composer-2.5"]
    );
    assert_eq!(
        parse(crate::OPENCODE, "provider/model\nnoise"),
        ["provider/model"]
    );
    assert_eq!(
        parse(
            crate::KILO_CODE,
            "kilo/anthropic/claude-sonnet\nkilo/~openai/gpt-4o\nanthropic/ignored"
        ),
        ["anthropic/claude-sonnet", "~openai/gpt-4o"]
    );
}

#[test]
fn parses_the_captured_codex_catalog() {
    let raw = include_str!("../tests/fixtures/models/codex-0.179.0-debug-models.json");
    assert!(raw.len() > 128 * 1024);
    let ids = parse(crate::CODEX, raw);
    assert!(ids.iter().any(|id| id == "gpt-5.5"), "{ids:?}");
    assert!(ids.iter().any(|id| id == "gpt-6.3-astra"), "{ids:?}");
    assert!(!ids.iter().any(|id| id == "codex-auto-review"), "{ids:?}");
}
