//! Model access: one trait, several backends.

pub mod connector;
pub mod replay;

use crate::config::{Config, Provider};
use anyhow::Result;
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Hard cap on one model reply, checked before JSON allocation.
pub const MAX_MODEL_REPLY_BYTES: usize = 128 * 1024;

#[derive(Debug, Clone)]
pub struct JsonRequest {
    pub system: String,
    pub user: String,
    pub schema: Value,
}

#[derive(Debug, thiserror::Error)]
pub enum ModelError {
    #[error("model unavailable: {0}")]
    Unavailable(String),
    #[error("bad model output: {0}")]
    BadOutput(String),
    #[error("model timed out")]
    Timeout,
    #[error("model cancelled")]
    Cancelled,
}

pub trait Model: Send + Sync {
    fn complete_json(&self, req: &JsonRequest) -> Result<Value, ModelError>;
    fn label(&self) -> String;

    /// True when this backend can stop a call at a remaining deadline.
    fn enforces_deadline(&self) -> bool {
        false
    }

    /// Complete with a remaining deadline. Direct mode keeps using [`complete_json`].
    fn complete_json_until(
        &self,
        req: &JsonRequest,
        remaining: Duration,
        cancel: Option<&AtomicBool>,
    ) -> Result<Value, ModelError> {
        if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            return Err(ModelError::Cancelled);
        }
        if remaining.is_zero() {
            return Err(ModelError::Timeout);
        }
        self.complete_json(req)
    }
}

impl<M: Model + ?Sized> Model for &M {
    fn complete_json(&self, req: &JsonRequest) -> Result<Value, ModelError> {
        (**self).complete_json(req)
    }
    fn label(&self) -> String {
        (**self).label()
    }
    fn enforces_deadline(&self) -> bool {
        (**self).enforces_deadline()
    }
    fn complete_json_until(
        &self,
        req: &JsonRequest,
        remaining: Duration,
        cancel: Option<&AtomicBool>,
    ) -> Result<Value, ModelError> {
        (**self).complete_json_until(req, remaining, cancel)
    }
}

/// Reject a reply that is already too large to parse.
pub fn bound_reply(text: &str) -> Result<(), ModelError> {
    if text.len() > MAX_MODEL_REPLY_BYTES {
        return Err(ModelError::BadOutput(format!(
            "model reply exceeds {MAX_MODEL_REPLY_BYTES} bytes"
        )));
    }
    Ok(())
}

/// The whole text as JSON, else the first fenced json block, else the outermost `{…}` span.
pub fn extract_json(text: &str) -> Result<Value, ModelError> {
    bound_reply(text)?;
    if let Ok(v) = serde_json::from_str::<Value>(text.trim()) {
        return Ok(v);
    }
    if let Some(start) = text.find("```json") {
        let rest = &text[start + "```json".len()..];
        if let Some(end) = rest.find("```") {
            if let Ok(v) = serde_json::from_str::<Value>(rest[..end].trim()) {
                return Ok(v);
            }
        }
    }
    if let (Some(a), Some(b)) = (text.find('{'), text.rfind('}')) {
        if a < b {
            if let Ok(v) = serde_json::from_str::<Value>(&text[a..=b]) {
                return Ok(v);
            }
        }
    }
    let head: String = text.chars().take(200).collect();
    Err(ModelError::BadOutput(format!("no JSON found in model reply: {head}")))
}

/// The instruction appended after the user text.
pub(crate) fn schema_instruction(req: &JsonRequest) -> String {
    format!("Reply with JSON only matching this schema:\n{}", req.schema)
}

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(300);

pub fn model_from_config(cfg: &Config) -> Result<Box<dyn Model>> {
    match &cfg.provider {
        Provider::Connector { id, model } => {
            Ok(Box::new(connector::Connector::new(id, model.clone(), DEFAULT_TIMEOUT)?))
        }
    }
}
