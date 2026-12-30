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
    // macOS uses Control-Command-Space for the emoji picker, and Space chords also switch input sources.
    if cfg!(target_os = "macos") { "Ctrl+Alt+Super+N" } else { "Ctrl+Alt+Space" }.into()
}

fn default_timezone() -> String {
    "UTC".into()
}

fn default_quiet_start() -> u16 {
    22 * 60
}

fn default_quiet_end() -> u16 {
    8 * 60
}

fn default_discovery_minute() -> u16 {
    9 * 60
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
    #[serde(default = "default_timezone")]
    pub timezone: String,
    #[serde(default = "default_quiet_start")]
    pub quiet_start: u16,
    #[serde(default = "default_quiet_end")]
    pub quiet_end: u16,
    #[serde(default = "default_discovery_minute")]
    pub discovery_minute: u16,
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
            timezone: default_timezone(),
            quiet_start: default_quiet_start(),
            quiet_end: default_quiet_end(),
            discovery_minute: default_discovery_minute(),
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
        if self.quiet_start >= 24 * 60 {
            bail!("invalid minute {}", self.quiet_start);
        }
        if self.quiet_end >= 24 * 60 {
            bail!("invalid minute {}", self.quiet_end);
        }
        if self.discovery_minute >= 24 * 60 {
            bail!("invalid minute {}", self.discovery_minute);
        }
        if self.timezone.parse::<chrono_tz::Tz>().is_err() {
            bail!("unknown zone {}", self.timezone);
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
