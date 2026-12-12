//! Git helpers (the KB is a git repository).

use anyhow::{bail, Context, Result};
use std::path::Path;
use std::process::Command;

pub fn init(root: &Path) -> Result<()> {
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
