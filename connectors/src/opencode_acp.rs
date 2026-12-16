// Adapted from coppice server/src/providers/opencode_acp.rs @1f2dc7e0.
// Kept verbatim: `uses_acp`, `model_value` (minus the model-provider arg),
// `offered_models`. The run builds on `acp_connector`, without the
// gateway or usage hooks.
//
//! OpenCode 2.x over ACP (`opencode acp`).
//!
//! OpenCode 2 moved its HTTP API under `/api/` behind a password and changed
//! its shape, so the 1.x `serve` client cannot talk to it. Its ACP server is a
//! standard protocol instead. Read-only is kept as deny rules in
//! `OPENCODE_CONFIG` (still honoured by `opencode acp` 2.0.20); the ACP policy
//! refusal is the second layer.

use crate::acp::{self, AcpLaunch, AcpLimits, AcpTurn, ToolPolicy};
use crate::acp_connector::{self, AcpRun};
use crate::error::ConnectorError;
use std::path::Path;
use std::time::Duration;

pub const DISPLAY_NAME: &str = "OpenCode";
pub const SIGN_IN_HINT: &str = "Run `opencode auth login`, then try again.";

/// OpenCode 2 and later speak ACP here; 1.x keeps `opencode serve`.
pub fn uses_acp(version: &str) -> bool {
    crate::version_at_least(version, "2.0.0")
}

/// The `configOptions` value for a model: `provider/model`.
pub fn model_value(model: Option<&str>) -> Option<String> {
    let model = model.map(str::trim).filter(|m| !m.is_empty())?;
    Some(model.to_string())
}

/// Models `opencode acp` lets a session choose: one handshake, no prompt.
/// On 2.0.20 this is only the `opencode/*` catalog, without providers such as
/// `opencode-go` that `opencode models` and `opencode run` do offer.
pub fn offered_models(binary: &Path, cwd: &Path, env: Vec<(String, String)>) -> Result<Vec<String>, ConnectorError> {
    let launch = AcpLaunch {
        display_name: DISPLAY_NAME.to_string(),
        program: binary.to_path_buf(),
        args: vec!["acp".into()],
        env,
        cwd: cwd.to_path_buf(),
        sign_in_hint: Some(SIGN_IN_HINT.to_string()),
    };
    let turn = AcpTurn {
        model: None,
        prompt: "",
        policy: ToolPolicy::ReadOnly,
        session_mode: None,
    };
    let outcome = acp_connector::block_on(acp::run_turn(launch, turn, AcpLimits::for_run(Duration::from_secs(60))))??;
    Ok(outcome.models.into_iter().map(|(id, _)| id).collect())
}

pub struct RunSpec<'a> {
    pub binary: &'a Path,
    pub worktree: &'a Path,
    pub env: Vec<(String, String)>,
    pub prompt: &'a str,
    pub run_timeout: Duration,
    pub model: Option<String>,
}

pub fn run(spec: RunSpec<'_>) -> Result<String, ConnectorError> {
    acp_connector::run(AcpRun {
        display_name: DISPLAY_NAME,
        program: spec.binary,
        args: vec!["acp".into()],
        env: spec.env,
        worktree: spec.worktree,
        prompt: spec.prompt,
        run_timeout: spec.run_timeout,
        model: spec.model,
        sign_in_hint: Some(SIGN_IN_HINT.into()),
        session_mode: None,
        policy: ToolPolicy::ReadOnly,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_two_and_later_use_acp() {
        assert!(uses_acp("2.0.20"));
        assert!(uses_acp("3.1.0"));
        assert!(!uses_acp("1.19.0"));
        assert!(!uses_acp("0.9.1"));
    }

    #[test]
    fn model_value_passes_a_provider_model_through() {
        assert_eq!(model_value(Some("opencode/big-pickle")).as_deref(), Some("opencode/big-pickle"));
        assert_eq!(model_value(Some("anthropic/claude")).as_deref(), Some("anthropic/claude"));
        assert_eq!(model_value(None), None);
        assert_eq!(model_value(Some("  ")), None);
    }
}
