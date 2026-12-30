use crate::{
    acp, acp_cli, acp_connector, cli_runner, error::ConnectorError, model::ConnectorModel,
};
use std::process::Command;

impl ConnectorModel {
    /// Discover model IDs without sending a prompt or opening the knowledge base.
    pub fn models(&self) -> Result<Vec<String>, ConnectorError> {
        let id = self.id();
        if id == crate::CLAUDE_CODE {
            return Ok(crate::get(id)
                .unwrap()
                .default_model_providers
                .iter()
                .map(|s| s.to_string())
                .collect());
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
            let out = cli_runner::run(cmd, None, self.timeout, id)?;
            if out.success {
                let mut ids = parse(id, &out.stdout);
                if ids.is_empty() && id == crate::CURSOR {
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

fn parse(id: &str, raw: &str) -> Vec<String> {
    let mut ids: Vec<String> = if id == crate::CODEX {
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
    } else {
        raw.lines()
            .map(str::trim)
            .filter_map(|line| {
                if id == crate::CURSOR {
                    [" - ", " – ", " — "]
                        .iter()
                        .find_map(|sep| line.split_once(sep).map(|p| p.0))
                } else {
                    line.contains('/').then_some(line)
                }
            })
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
        parse(crate::OPENCODE, "provider/model\nnoise"),
        ["provider/model"]
    );
}
