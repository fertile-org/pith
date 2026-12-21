//! Per-machine configuration.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const BATCH_WINDOW_MAX_SECS: u64 = 86_400;

/// Which agent CLI answers Pith's questions. Serialized as
/// `{ kind = "connector", id, model? }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Provider {
    Connector {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
    },
}

/// Hand-rolled so an old config that says `kind = "anthropic"` (the removed
/// API-key provider) still loads: any kind other than `connector` falls back to
/// the default connector, and the next save writes `kind = "connector"`. The
/// old Anthropic model name is not carried over: it names no connector model.
impl<'de> Deserialize<'de> for Provider {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Raw {
            kind: Option<String>,
            id: Option<String>,
            model: Option<String>,
        }
        let raw = Raw::deserialize(deserializer)?;
        match raw.kind.as_deref() {
            Some("connector") => Ok(Provider::Connector {
                id: raw.id.ok_or_else(|| serde::de::Error::missing_field("id"))?,
                model: raw.model,
            }),
            _ => Ok(Provider::default()),
        }
    }
}

impl Default for Provider {
    fn default() -> Self {
        Provider::Connector { id: "claude-code".into(), model: None }
    }
}

fn default_capture_hotkey() -> String {
    // Accelerator form accepted by tauri-plugin-global-shortcut / global-hotkey (e.g. Ctrl+Alt+Space).
    // Control-Option-Space often switches input sources on macOS.
    if cfg!(target_os = "macos") { "Ctrl+Alt+P" } else { "Ctrl+Alt+Space" }.into()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub kb_path: Option<PathBuf>,
    pub provider: Provider,
    pub batch_window_secs: u64,
    pub batch_max: usize,
    pub day_first: bool,
    pub bundle_budget_tokens: usize,
    #[serde(default = "default_capture_hotkey")]
    pub capture_hotkey: String,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            kb_path: None,
            provider: Provider::default(),
            batch_window_secs: 120,
            batch_max: 10,
            day_first: true,
            bundle_budget_tokens: 30_000,
            capture_hotkey: default_capture_hotkey(),
        }
    }
}

impl Config {
    pub fn path() -> PathBuf {
        dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("pith").join("config.toml")
    }

    pub fn load_from(path: &Path) -> Result<Config> {
        if !path.exists() {
            return Ok(Config::default());
        }
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    /// Reject values that would break ask/filing or the capture hotkey.
    pub fn validate(&self) -> Result<()> {
        if self.batch_window_secs < 1 || self.batch_window_secs > BATCH_WINDOW_MAX_SECS {
            bail!(
                "batch_window_secs must be between 1 and {BATCH_WINDOW_MAX_SECS} (got {})",
                self.batch_window_secs
            );
        }
        if self.batch_max < 1 {
            bail!("batch_max must be at least 1 (got {})", self.batch_max);
        }
        if self.capture_hotkey.trim().is_empty() {
            bail!("capture_hotkey must not be empty");
        }
        // `get` admits `mock` only when the connectors crate is built with its `mock` feature.
        let Provider::Connector { id, .. } = &self.provider;
        if coppice_connectors::get(id).is_none() {
            bail!("unknown connector `{id}`");
        }
        Ok(())
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        self.validate()?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, toml::to_string_pretty(self)?).with_context(|| format!("writing {}", path.display()))
    }
}
