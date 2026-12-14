//! Per-machine configuration.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Sensible Anthropic Messages API default when the user picks Anthropic.
pub const DEFAULT_ANTHROPIC_MODEL: &str = "claude-sonnet-4-20250514";

const BATCH_WINDOW_MAX_SECS: u64 = 86_400;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Provider {
    Connector {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
    },
    Anthropic {
        model: String,
    },
}

impl Default for Provider {
    fn default() -> Self {
        Provider::Connector { id: "claude-code".into(), model: None }
    }
}

fn default_capture_hotkey() -> String {
    // Accelerator form accepted by tauri-plugin-global-shortcut / global-hotkey (e.g. Ctrl+Alt+Space).
    "Ctrl+Alt+Space".into()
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
        match &self.provider {
            Provider::Connector { id, .. } => {
                if id != coppice_connectors::CLAUDE_CODE {
                    bail!("unsupported connector `{id}`: only claude-code is supported");
                }
            }
            Provider::Anthropic { model } => {
                if model.trim().is_empty() {
                    bail!("Anthropic model must not be empty");
                }
            }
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
