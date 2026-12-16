// Adapted from coppice server/src/providers/opencode.rs @1f2dc7e0 (the ACP vs
// `opencode run` choice only; the 1.x `opencode serve` HTTP client and the run
// server registry are not ported).
//
//! OpenCode: ACP on 2.x, `opencode run --format json` for models ACP does not offer.
//!
//! OpenCode 1.x keeps `opencode serve` plus an HTTP client in Coppice. Pith
//! does not port that: a 1.x CLI gets a clear "update OpenCode" error.

use crate::cli_runner::{check_argv_prompt, CliSpec};
use crate::error::ConnectorError;
use crate::{opencode_acp, opencode_cli};
use std::path::Path;

/// Read-only runs deny edit and bash in the per-run `OPENCODE_CONFIG`. A project
/// `opencode.json` could allow them back unless `OPENCODE_DISABLE_PROJECT_CONFIG`
/// is set too.
pub const READ_ONLY_CONFIG: &str =
    r#"{"$schema":"https://opencode.ai/config.json","permission":{"edit":"deny","bash":"deny","write":"deny"}}"#;

fn read_only_env(scratch: &Path) -> Result<Vec<(String, String)>, ConnectorError> {
    let path = scratch.join("opencode.json");
    std::fs::write(&path, READ_ONLY_CONFIG)
        .map_err(|e| ConnectorError::Unavailable(format!("cannot write the read-only config for OpenCode: {e}")))?;
    Ok(vec![
        ("OPENCODE_CONFIG".to_string(), path.to_string_lossy().into_owned()),
        ("OPENCODE_DISABLE_PROJECT_CONFIG".to_string(), "1".to_string()),
    ])
}

pub fn run(spec: CliSpec<'_>) -> Result<String, ConnectorError> {
    let Some(version) = spec.version else {
        return Err(ConnectorError::Unavailable(
            "Couldn't read `opencode --version`, so Pith can't tell which OpenCode protocol to use.".into(),
        ));
    };
    if !opencode_acp::uses_acp(version) {
        return Err(ConnectorError::Unavailable(format!(
            "Pith needs OpenCode 2.0 or later, and this computer has {version}. Update OpenCode, then try again."
        )));
    }
    let env = read_only_env(spec.scratch)?;
    let model = opencode_acp::model_value(spec.model);
    // A model ACP doesn't offer (such as an `opencode-go/*` one) runs through
    // `opencode run`. If the list can't be read, ACP reports the model problem itself.
    let cli_model = match &model {
        Some(wanted) => match opencode_acp::offered_models(spec.binary, spec.scratch, env.clone()) {
            Ok(offered) if !offered.is_empty() && !offered.contains(wanted) => Some(wanted.clone()),
            _ => None,
        },
        None => None,
    };
    if let Some(model) = cli_model {
        check_argv_prompt("OpenCode", spec.prompt)?;
        return opencode_cli::run(opencode_cli::RunSpec {
            binary: spec.binary,
            worktree: spec.scratch,
            env,
            prompt: spec.prompt,
            run_timeout: spec.timeout,
            model: &model,
        });
    }
    opencode_acp::run(opencode_acp::RunSpec {
        binary: spec.binary,
        worktree: spec.scratch,
        env,
        prompt: spec.prompt,
        run_timeout: spec.timeout,
        model,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_read_only_config_denies_edit_bash_and_write() {
        let v: serde_json::Value = serde_json::from_str(READ_ONLY_CONFIG).unwrap();
        for tool in ["edit", "bash", "write"] {
            assert_eq!(v["permission"][tool], "deny");
        }
        let dir = tempfile::tempdir().unwrap();
        let env = read_only_env(dir.path()).unwrap();
        assert!(env.iter().any(|(k, v)| k == "OPENCODE_DISABLE_PROJECT_CONFIG" && v == "1"));
        let (_, path) = env.iter().find(|(k, _)| k == "OPENCODE_CONFIG").unwrap();
        assert_eq!(std::fs::read_to_string(path).unwrap(), READ_ONLY_CONFIG);
    }
}
