//! Compatibility checks for the shared knowledge format.

use anyhow::{bail, Context, Result};
use std::{
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Write},
    path::Path,
};

const SUPPORTED: u32 = 2;
const DEFAULT: u32 = 2;

fn supported_version(marker: Option<&str>, supported: u32) -> Option<u32> {
    match marker {
        None => Some(1),
        Some(s) => s
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|v| (1..=supported).contains(v)),
    }
}

fn marker_path(root: &Path) -> std::path::PathBuf {
    root.join("facts").join("FORMAT")
}

fn read_marker(root: &Path) -> Result<Option<String>> {
    let marker = marker_path(root);
    match fs::read_to_string(&marker) {
        Ok(contents) => Ok(Some(contents)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("reading {}", marker.display())),
    }
}

pub(crate) fn check(root: &Path) -> Result<()> {
    version(root).map(|_| ())
}

pub(crate) fn version(root: &Path) -> Result<u32> {
    let contents = read_marker(root)?;
    let marker = marker_path(root);
    let Some(version) = supported_version(contents.as_deref(), SUPPORTED) else {
        bail!(
            "unsupported knowledge format in {} (this version supports up to {SUPPORTED}). Upgrade Pith before using this knowledge base",
            marker.display()
        );
    };
    Ok(version)
}

pub(crate) fn marker_missing(root: &Path) -> Result<bool> {
    Ok(read_marker(root)?.is_none())
}

/// Publish `facts/FORMAT`. A missing marker is format 1 until this write.
/// Never replace a higher version with a lower one.
pub(crate) fn publish(root: &Path, version: u32) -> Result<()> {
    if !(1..=SUPPORTED).contains(&version) {
        bail!("unsupported knowledge format {version}");
    }
    let current = self::version(root)?;
    if current == version && !marker_missing(root)? {
        return Ok(());
    }
    if current > version {
        bail!(
            "cannot downgrade knowledge format from {current} to {version} in {}",
            marker_path(root).display()
        );
    }
    let facts = root.join("facts");
    fs::create_dir_all(&facts)?;
    let pith = root.join(".pith");
    fs::create_dir_all(&pith)?;
    let tmp = pith.join("FORMAT.tmp");
    {
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&tmp)
            .with_context(|| format!("writing {}", tmp.display()))?;
        write!(file, "{version}\n")?;
        file.sync_all()?;
    }
    let marker = marker_path(root);
    fs::rename(&tmp, &marker).with_context(|| {
        format!(
            "publishing {} (the facts and .pith directories must share a filesystem)",
            marker.display()
        )
    })?;
    #[cfg(unix)]
    File::open(&facts)?.sync_all()?;
    Ok(())
}

pub(crate) fn publish_default(root: &Path) -> Result<()> {
    publish(root, DEFAULT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_guard_refuses_future() {
        assert_eq!(supported_version(None, SUPPORTED), Some(1));
        assert_eq!(supported_version(Some("2"), 1), None);
        assert_eq!(supported_version(Some("3"), SUPPORTED), None);
        assert_eq!(supported_version(Some("bad"), SUPPORTED), None);
        assert_eq!(supported_version(Some("2\n"), SUPPORTED), Some(2));
    }
}
