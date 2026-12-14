//! OS keychain helpers for provider API keys.
//!
//! Keys live in the platform secret store (or `ANTHROPIC_API_KEY` as fallback
//! for Anthropic). They are never written to `config.toml` or the knowledge base.

use anyhow::{bail, Context, Result};
use keyring::Entry;

const SERVICE: &str = "app.pith.desktop";

fn entry(account: &str) -> Result<Entry> {
    Entry::new(SERVICE, account).context(
        "could not open the OS keychain (install/start a secret service, or set ANTHROPIC_API_KEY)",
    )
}

fn anthropic_entry() -> Result<Entry> {
    entry("anthropic")
}

/// Store an Anthropic API key in the OS keychain. Never returns the key.
pub fn set_anthropic(key: &str) -> Result<()> {
    let key = key.trim();
    if key.is_empty() {
        bail!("API key must not be empty");
    }
    anthropic_entry()?
        .set_password(key)
        .context("could not save the API key to the OS keychain (set ANTHROPIC_API_KEY as a fallback)")
}

/// Remove the Anthropic API key from the OS keychain if present.
pub fn clear_anthropic() -> Result<()> {
    match anthropic_entry()?.delete_credential() {
        Ok(()) => Ok(()),
        Err(keyring::Error::NoEntry) => Ok(()),
        Err(err) => Err(err).context("could not clear the API key from the OS keychain"),
    }
}

/// Keychain value only (no env fallback). Used by tests and presence checks.
pub fn anthropic_from_keychain() -> Option<String> {
    let entry = anthropic_entry().ok()?;
    let key = entry.get_password().ok()?;
    let key = key.trim().to_string();
    if key.is_empty() {
        None
    } else {
        Some(key)
    }
}

/// Whether an Anthropic key is stored in the keychain (does not read env).
pub fn anthropic_present() -> bool {
    anthropic_from_keychain().is_some()
}

/// Keychain first, then `ANTHROPIC_API_KEY`. Does not log the value.
pub fn anthropic_api_key() -> Result<String> {
    if let Some(key) = anthropic_from_keychain() {
        return Ok(key);
    }
    match std::env::var("ANTHROPIC_API_KEY") {
        Ok(key) if !key.trim().is_empty() => Ok(key.trim().to_string()),
        _ => bail!(
            "no Anthropic API key: save one in Settings (OS keychain) or set ANTHROPIC_API_KEY"
        ),
    }
}
