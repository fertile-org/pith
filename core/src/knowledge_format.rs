//! Compatibility checks for the shared knowledge format.

use anyhow::{bail, Context, Result};
use std::{fs, io::ErrorKind, path::Path};

const SUPPORTED: u32 = 1;

fn writable(marker: Option<&str>, supported: u32) -> bool {
    match marker {
        None => true,
        Some(s) => matches!(s.trim().parse::<u32>(), Ok(v) if v >= 1 && v <= supported),
    }
}

pub(crate) fn check(root: &Path) -> Result<()> {
    let marker = root.join("facts").join("FORMAT");
    let contents = match fs::read_to_string(&marker) {
        Ok(contents) => Some(contents),
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => return Err(error).with_context(|| format!("reading {}", marker.display())),
    };
    if !writable(contents.as_deref(), SUPPORTED) {
        bail!(
            "unsupported knowledge format in {} (this version supports up to {SUPPORTED}). Upgrade Pith before using this knowledge base",
            marker.display()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_guard_refuses_future() {
        assert!(writable(None, 1));
        assert!(!writable(Some("2"), 1));
        assert!(!writable(Some("bad"), 2));
        assert!(writable(Some("2\n"), 2));
    }
}
