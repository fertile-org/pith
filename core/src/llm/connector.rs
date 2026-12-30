//! The one `Model` for every agent CLI. The launching and output reading live in
//! `coppice-connectors`; this builds the prompt and pulls the JSON out of the reply.

use super::{bound_reply, extract_json, schema_instruction, JsonRequest, Model, ModelError};
use coppice_connectors::{ConnectorError, ConnectorModel};
use serde_json::Value;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// Wraps a [`ConnectorModel`]. `complete_json` blocks and the ACP family builds
/// a tokio runtime inside it, so call it from a blocking thread, never from an
/// async runtime worker (`Runtime::block_on` panics there). The Tauri commands
/// run on `spawn_blocking`; the CLI and tests are plain sync.
pub struct Connector {
    inner: ConnectorModel,
}

fn map(err: ConnectorError) -> ModelError {
    match err {
        ConnectorError::Unavailable(m) => ModelError::Unavailable(m),
        ConnectorError::BadOutput(m) => ModelError::BadOutput(m),
        ConnectorError::Timeout => ModelError::Timeout,
        ConnectorError::Cancelled => ModelError::Cancelled,
    }
}

impl Connector {
    /// Resolves the connector's CLI on `PATH`.
    pub fn new(
        id: &str,
        model: Option<String>,
        timeout: Duration,
    ) -> Result<Connector, ModelError> {
        Ok(Connector::from_model(
            ConnectorModel::new(id, model, timeout).map_err(map)?,
        ))
    }

    pub fn from_model(inner: ConnectorModel) -> Connector {
        // Grok's read-only sandbox does not protect temp folders, so it runs in a
        // scratch folder under Pith's data dir.
        let inner = match dirs::data_dir() {
            Some(dir) => inner.with_scratch_root(dir.join("pith").join("scratch")),
            None => inner,
        };
        Connector { inner }
    }

    fn prompt(req: &JsonRequest) -> String {
        format!(
            "{}\n\n{}\n\n{}",
            req.system,
            req.user,
            schema_instruction(req)
        )
    }

    fn parse_reply(text: &str) -> Result<Value, ModelError> {
        bound_reply(text)?;
        extract_json(text)
    }

    /// Native memory launch stays unavailable until this connector/version is verified.
    pub fn native_memory_launch_available(&self) -> bool {
        crate::investigation::native::launch_available(self.inner.id(), self.inner.version())
    }

    /// Direct Ask and filing stay on JSON. Unknown versions also stay on JSON.
    pub fn memory_transport(&self) -> coppice_connectors::MemoryTransport {
        crate::investigation::native::transport_for(self.inner.id(), self.inner.version())
    }
}

impl Model for Connector {
    fn complete_json(&self, req: &JsonRequest) -> Result<Value, ModelError> {
        let text = self.inner.complete(&Self::prompt(req)).map_err(map)?;
        Self::parse_reply(&text)
    }

    fn label(&self) -> String {
        self.inner.label()
    }

    fn enforces_deadline(&self) -> bool {
        true
    }

    fn complete_json_until(
        &self,
        req: &JsonRequest,
        remaining: Duration,
        cancel: Option<&AtomicBool>,
    ) -> Result<Value, ModelError> {
        if remaining.is_zero() {
            return Err(ModelError::Timeout);
        }
        let timeout = remaining.min(self.inner.timeout());
        let text = self
            .inner
            .complete_limited(&Self::prompt(req), timeout, cancel)
            .map_err(map)?;
        Self::parse_reply(&text)
    }
}
