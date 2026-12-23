//! Compatibility checks for the shared knowledge format.

use anyhow::{bail, Context, Result};
use std::{fs, io::ErrorKind, path::Path};

const SUPPORTED: u32 = 2;

fn supported_version(marker: Option<&str>, supported: u32) -> Option<u32> {
    match marker {
        None => Some(1),
        Some(s) => s.trim().parse::<u32>().ok().filter(|v| (1..=supported).contains(v)),
    }
}

pub(crate) fn check(root: &Path) -> Result<()> {
    version(root).map(|_| ())
}

pub(crate) fn version(root: &Path) -> Result<u32> {
    let marker = root.join("facts").join("FORMAT");
    let contents = match fs::read_to_string(&marker) {
        Ok(contents) => Some(contents),
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => return Err(error).with_context(|| format!("reading {}", marker.display())),
    };
    let Some(version) = supported_version(contents.as_deref(), SUPPORTED) else {
        bail!(
            "unsupported knowledge format in {} (this version supports up to {SUPPORTED}). Upgrade Pith before using this knowledge base",
            marker.display()
        );
    };
    Ok(version)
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
