//! One generic connector `Model`: every agent CLI behind the same call.
//!
//! `connectors` does not depend on `pith-core` (the `Model` trait lives there),
//! so this returns the connector's final assistant text and the core adapter
//! turns that into JSON.
//!
//! # Threading
//!
//! [`ConnectorModel::complete`] blocks, and the ACP family builds a current-thread
//! tokio runtime inside it. `Runtime::block_on` panics when called from a
//! runtime worker thread, so every caller must run on a blocking thread
//! (`spawn_blocking`, or a plain sync thread). Tauri commands do (`block()`),
//! and the CLI and tests are plain sync.

#[path = "catalog.rs"]
mod catalog;

use crate::cli_runner::{self, CliSpec};
use crate::error::ConnectorError;
use crate::{acp_cli, check_min_version, claude_code, codex, cursor, kilo_code, opencode, probe};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct ConnectorModel {
    id: &'static str,
    display_name: &'static str,
    binary: PathBuf,
    model: Option<String>,
    timeout: Duration,
    version: Option<String>,
    scratch_root: Option<PathBuf>,
}

impl ConnectorModel {
    /// Resolves the connector's binary on the (augmented) `PATH`.
    pub fn new(
        id: &str,
        model: Option<String>,
        timeout: Duration,
    ) -> Result<ConnectorModel, ConnectorError> {
        let descriptor = descriptor(id)?;
        let binary =
            probe::resolve_binary(descriptor.binary, &cli_runner::cli_path()).ok_or_else(|| {
                ConnectorError::Unavailable(format!(
                    "`{}` not found on PATH; install {} ({})",
                    descriptor.binary, descriptor.display_name, descriptor.install.docs_url
                ))
            })?;
        ConnectorModel::with_binary(id, binary, model, timeout)
    }

    /// For tests and an explicit binary path. Reads `--version` once.
    pub fn with_binary(
        id: &str,
        binary: PathBuf,
        model: Option<String>,
        timeout: Duration,
    ) -> Result<ConnectorModel, ConnectorError> {
        let descriptor = descriptor(id)?;
        let version = crate::cli_version::detect(&binary);
        Ok(ConnectorModel {
            id: descriptor.id,
            display_name: descriptor.display_name,
            binary,
            model,
            timeout,
            version,
            scratch_root: None,
        })
    }

    /// Where connectors whose read-only mode does not protect temp folders (Grok)
    /// get their scratch directory. Must not be under a temp folder.
    pub fn with_scratch_root(mut self, root: PathBuf) -> ConnectorModel {
        self.scratch_root = Some(root);
        self
    }

    pub fn id(&self) -> &str {
        self.id
    }

    pub fn version(&self) -> Option<&str> {
        self.version.as_deref()
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    pub fn label(&self) -> String {
        match &self.version {
            Some(v) => format!("{} {v}", self.id),
            None => self.id.to_string(),
        }
    }

    /// Unknown or unverified versions stay on JSON memory reads.
    pub fn memory_reads_use_json(&self) -> bool {
        catalog::memory_reads_use_json(self.id, self.version.as_deref())
    }

    /// Sends `prompt` and returns the agent's final reply text. Read-only: the
    /// agent runs in a fresh scratch directory that is removed afterwards.
    pub fn complete(&self, prompt: &str) -> Result<String, ConnectorError> {
        self.complete_limited(prompt, self.timeout, None)
    }

    /// Same as [`complete`], using `timeout` for this call and stopping if
    /// `cancel` is set. Timed-out or cancelled children use the existing
    /// process-group cleanup.
    pub fn complete_limited(
        &self,
        prompt: &str,
        timeout: Duration,
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<String, ConnectorError> {
        if cancel.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed)) {
            return Err(ConnectorError::Cancelled);
        }
        if timeout.is_zero() {
            return Err(ConnectorError::Timeout);
        }
        let _cancel = cli_runner::arm_cancel(cancel);
        let descriptor = descriptor(self.id)?;
        check_min_version(descriptor, self.version.as_deref())
            .map_err(ConnectorError::Unavailable)?;
        let acp_spec = acp_cli::spec_for(self.id);
        let needs_non_temp = acp_spec.is_some_and(|s| s.read_only_needs_non_temp_dir);
        let scratch = self.scratch(needs_non_temp)?;
        let spec = CliSpec {
            binary: &self.binary,
            version: self.version.as_deref(),
            model: self.model.as_deref(),
            scratch: scratch.path(),
            prompt,
            timeout,
        };
        let text = match self.id {
            crate::CLAUDE_CODE => claude_code::run(spec),
            crate::CODEX => codex::run(spec),
            crate::CURSOR => cursor::run(spec),
            crate::KILO_CODE => kilo_code::run(spec),
            crate::OPENCODE => opencode::run(spec),
            id => match acp_spec {
                Some(acp) => acp_cli::run(
                    acp,
                    spec.binary,
                    spec.version,
                    spec.model,
                    spec.scratch,
                    prompt,
                    spec.timeout,
                ),
                None => Err(ConnectorError::Unavailable(format!(
                    "{} can't answer questions",
                    self.display_name_or(id)
                ))),
            },
        }?;
        if text.len() > cli_runner::MAX_CLI_OUTPUT_BYTES {
            return Err(ConnectorError::BadOutput(format!(
                "{} reply exceeds {} bytes",
                self.display_name,
                cli_runner::MAX_CLI_OUTPUT_BYTES
            )));
        }
        Ok(text)
    }

    fn display_name_or<'a>(&'a self, id: &'a str) -> &'a str {
        if self.display_name.is_empty() {
            id
        } else {
            self.display_name
        }
    }

    /// A fresh scratch directory for one call. Fails closed: a connector whose
    /// read-only mode does not hold in temp folders never gets one.
    fn scratch(&self, needs_non_temp: bool) -> Result<tempfile::TempDir, ConnectorError> {
        let unavailable = |m: String| ConnectorError::Unavailable(m);
        if !needs_non_temp {
            return tempfile::TempDir::new().map_err(|e| unavailable(format!("temp dir: {e}")));
        }
        let root = self
            .scratch_root
            .clone()
            .or_else(|| cli_runner::dirs_home().map(|h| h.join(".local").join("share").join("pith").join("scratch")))
            .ok_or_else(|| {
                unavailable(format!(
                    "{} can't be kept read-only in a temp folder, and Pith has no other folder to run it in.",
                    self.display_name
                ))
            })?;
        std::fs::create_dir_all(&root)
            .map_err(|e| unavailable(format!("scratch folder {}: {e}", root.display())))?;
        let dir = tempfile::Builder::new()
            .prefix("ask-")
            .tempdir_in(&root)
            .map_err(|e| unavailable(format!("scratch folder {}: {e}", root.display())))?;
        let real = std::fs::canonicalize(dir.path()).unwrap_or_else(|_| dir.path().to_path_buf());
        if acp_cli::in_temp_dir(&real, &acp_cli::temp_roots())
            || acp_cli::in_temp_dir(dir.path(), &acp_cli::temp_roots())
        {
            return Err(unavailable(format!(
                "{} can't be kept read-only in a temp folder ({}). Move Pith's data folder out of the temp folder, then try again.",
                self.display_name,
                dir.path().display()
            )));
        }
        Ok(dir)
    }

    pub fn binary(&self) -> &Path {
        &self.binary
    }
}

fn descriptor(id: &str) -> Result<&'static crate::ConnectorDescriptor, ConnectorError> {
    crate::get(id).ok_or_else(|| ConnectorError::Unavailable(format!("unknown connector `{id}`")))
}
