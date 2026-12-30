//! Git helpers (the KB is a git repository).

use anyhow::{bail, Context, Result};
use std::io::ErrorKind;
use std::path::Path;
use std::process::{Command, Output};

pub fn init(root: &Path) -> Result<()> {
    crate::knowledge_format::check(root)?;
    let out = Command::new("git")
        .arg("init")
        .arg("--quiet")
        .current_dir(root)
        .output()
        .context("could not run `git`: is git installed and on PATH?")?;
    if !out.status.success() {
        bail!("`git init` failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitOutcome {
    Committed,
    NothingToCommit,
    Skipped(String),
}

/// Commit the generated and captured files. The files are the truth, so a
/// missing git is reported as `Skipped`, not an error.
pub fn commit(root: &Path, message: &str) -> Result<CommitOutcome> {
    commit_with_env(root, message, &[])
}

/// `commit` with extra environment variables for every git child process.
/// Tests use this to run without a global identity; no global state changes.
pub fn commit_with_env(root: &Path, message: &str, env: &[(&str, &str)]) -> Result<CommitOutcome> {
    crate::knowledge_format::check(root)?;
    let git = |args: &[&str]| -> std::io::Result<Output> {
        Command::new("git").args(args).envs(env.iter().copied()).current_dir(root).output()
    };
    let spawn_failed = |e: std::io::Error| -> Result<CommitOutcome> {
        if e.kind() == ErrorKind::NotFound {
            Ok(CommitOutcome::Skipped("git not found".into()))
        } else {
            Err(e).context("running git")
        }
    };

    let mut add = vec!["add", "-A", "--"];
    let present: Vec<&str> = ["inbox", "facts", "state", "index.md"]
        .into_iter()
        .filter(|p| root.join(p).exists())
        .collect();
    add.extend(&present);
    match git(&add) {
        Ok(o) if o.status.success() => {}
        Ok(o) => bail!("`git add` failed: {}", String::from_utf8_lossy(&o.stderr).trim()),
        Err(e) => return spawn_failed(e),
    }

    // Exit status 1 means there are staged changes.
    match git(&["diff", "--cached", "--quiet"]) {
        Ok(o) if o.status.success() => return Ok(CommitOutcome::NothingToCommit),
        Ok(o) if o.status.code() == Some(1) => {}
        Ok(o) => bail!("`git diff` failed: {}", String::from_utf8_lossy(&o.stderr).trim()),
        Err(e) => return spawn_failed(e),
    }

    let email = match git(&["config", "user.email"]) {
        Ok(o) => String::from_utf8_lossy(&o.stdout).trim().to_string(),
        Err(e) => return spawn_failed(e),
    };
    let mut args: Vec<&str> = Vec::new();
    if email.is_empty() {
        args.extend(["-c", "user.name=Pith", "-c", "user.email=pith@localhost"]);
    }
    args.extend(["commit", "--quiet", "-m", message]);
    crate::knowledge_format::check(root)?;
    match git(&args) {
        Ok(o) if o.status.success() => Ok(CommitOutcome::Committed),
        Ok(o) => bail!("`git commit` failed: {}", String::from_utf8_lossy(&o.stderr).trim()),
        Err(e) => spawn_failed(e),
    }
}
