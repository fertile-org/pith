//! Bounded device-local audit metadata for external reads.
//!
//! Records keep timestamp, client handle, operation, result count, and
//! decision. Query strings, content, and secret values stay out.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Approved retention: one day of device-local metadata.
pub const AUDIT_RETENTION_SECS: i64 = 24 * 60 * 60;

/// Hard cap so the local log cannot grow without bound.
pub const AUDIT_MAX_ENTRIES: usize = 256;

const AUDIT_FILE: &str = "audit.jsonl";

/// Owner-visible audit row. No query text, content, or secrets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEntry {
    pub at: i64,
    pub client: String,
    pub operation: String,
    pub result_count: usize,
    pub decision: String,
}

pub fn audit_path(store: &Path) -> PathBuf {
    store.join(AUDIT_FILE)
}

pub fn load(store: &Path, now: i64) -> Result<Vec<AuditEntry>> {
    let path = audit_path(store);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let mut entries = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        if let Ok(entry) = serde_json::from_str::<AuditEntry>(line) {
            entries.push(entry);
        }
    }
    Ok(prune(entries, now))
}

pub fn persist(store: &Path, entries: &[AuditEntry]) -> Result<()> {
    let path = audit_path(store);
    if entries.is_empty() {
        if path.exists() {
            fs::remove_file(&path)?;
        }
        return Ok(());
    }
    let mut body = String::new();
    for entry in entries {
        body.push_str(&serde_json::to_string(entry)?);
        body.push('\n');
    }
    write_private(&path, body.as_bytes())
}

pub fn prune(mut entries: Vec<AuditEntry>, now: i64) -> Vec<AuditEntry> {
    entries.retain(|entry| now.saturating_sub(entry.at) <= AUDIT_RETENTION_SECS);
    if entries.len() > AUDIT_MAX_ENTRIES {
        let drop = entries.len() - AUDIT_MAX_ENTRIES;
        entries.drain(0..drop);
    }
    entries
}

pub fn clear(store: &Path) -> Result<()> {
    let path = audit_path(store);
    if path.exists() {
        fs::remove_file(&path)?;
    }
    Ok(())
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
        restrict_dir(parent)?;
    }
    let mut file = fs::File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    restrict_file(path)?;
    Ok(())
}

fn restrict_dir(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    let _ = path;
    Ok(())
}

fn restrict_file(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    let _ = path;
    Ok(())
}
