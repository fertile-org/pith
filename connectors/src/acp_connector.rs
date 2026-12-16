// Adapted from coppice server/src/providers/acp_connector.rs @1f2dc7e0.
// Kept: the turn-result extraction (`stop_problem`, then the agent's text).
// Dropped: the live console (`AcpConsole`), usage hooks and the async provider
// plumbing. Pith only needs the final answer.
//
//! The ACP connectors' shared runner.
//!
//! A connector that speaks the Agent Client Protocol gives its command, its
//! flags for read-only runs, and how it names models; the turn and how the run
//! ends are the same for all of them.
//!
//! The ACP client is tokio-based, so this builds a current-thread runtime per
//! call and blocks on it. That panics inside a runtime worker thread: callers
//! must run on a blocking thread (see [`crate::ConnectorModel`]).

use crate::acp::{self, AcpLaunch, AcpLimits, AcpTurn, ToolPolicy};
use crate::error::ConnectorError;
use std::path::Path;
use std::time::Duration;

/// One ACP turn for a connector.
pub struct AcpRun<'a> {
    /// Shown in errors, e.g. "OpenCode".
    pub display_name: &'static str,
    pub program: &'a Path,
    /// Arguments after the program, for this run's policy.
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub worktree: &'a Path,
    pub prompt: &'a str,
    pub run_timeout: Duration,
    /// The model's `configOptions` value, already in the connector's form.
    pub model: Option<String>,
    /// How to sign in, shown when the agent says it isn't.
    pub sign_in_hint: Option<String>,
    /// A `mode` session option to set, when the connector needs one.
    pub session_mode: Option<&'static str>,
    pub policy: ToolPolicy,
}

pub(crate) fn block_on<F: std::future::Future>(future: F) -> Result<F::Output, ConnectorError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| ConnectorError::Unavailable(format!("cannot start an async runtime: {e}")))?;
    Ok(runtime.block_on(future))
}

/// Runs the turn and returns the agent's reply text.
pub fn run(run: AcpRun<'_>) -> Result<String, ConnectorError> {
    let launch = AcpLaunch {
        display_name: run.display_name.into(),
        program: run.program.to_path_buf(),
        args: run.args,
        env: run.env,
        cwd: run.worktree.to_path_buf(),
        sign_in_hint: run.sign_in_hint,
    };
    let turn = AcpTurn {
        model: run.model.as_deref(),
        prompt: run.prompt,
        policy: run.policy,
        session_mode: run.session_mode,
    };
    let outcome = block_on(acp::run_turn(launch, turn, AcpLimits::for_run(run.run_timeout)))??;
    if let Some(problem) = outcome.stop_problem(run.display_name) {
        return Err(ConnectorError::Unavailable(problem));
    }
    if outcome.agent_text.trim().is_empty() {
        let name = run.display_name;
        return Err(ConnectorError::BadOutput(format!("{name} sent no reply")));
    }
    Ok(outcome.agent_text)
}
