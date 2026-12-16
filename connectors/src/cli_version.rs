//! `<cli> --version`, run in a scratch directory so a project-local env file
//! cannot change it. Only the version token is kept.
//!
//! Not copied from Coppice (its `cli_version.rs` is async and caches through
//! `host_env`); this is the sync probe `ClaudeCode::with_binary` already did.

use crate::cli_runner;
use crate::run_contract::version_token;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

pub fn detect(binary: &Path) -> Option<String> {
    let dir = tempfile::tempdir().ok()?;
    let mut cmd = Command::new(binary);
    cmd.arg("--version");
    cli_runner::prepare(&mut cmd, dir.path());
    let out = cli_runner::run(cmd, None, PROBE_TIMEOUT, "--version").ok()?;
    if !out.success {
        return None;
    }
    version_token(&out.stdout).map(str::to_string)
}
