//! Model access: one trait, several backends.

pub mod anthropic;
pub mod claude_code;
pub mod replay;

use crate::config::{Config, Provider};
use anyhow::{bail, Result};
use serde_json::Value;
use std::time::Duration;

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
}

pub trait Model: Send + Sync {
    fn complete_json(&self, req: &JsonRequest) -> Result<Value, ModelError>;
    fn label(&self) -> String;
}

impl<M: Model + ?Sized> Model for &M {
    fn complete_json(&self, req: &JsonRequest) -> Result<Value, ModelError> {
        (**self).complete_json(req)
    }
    fn label(&self) -> String {
        (**self).label()
    }
}

/// The whole text as JSON, else the first fenced json block, else the outermost `{…}` span.
pub fn extract_json(text: &str) -> Result<Value, ModelError> {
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
        Provider::Connector { id, model } if id == coppice_connectors::CLAUDE_CODE => {
            Ok(Box::new(claude_code::ClaudeCode::new(model.clone(), DEFAULT_TIMEOUT)?))
        }
        Provider::Connector { id, .. } => bail!("unsupported connector `{id}`: only claude-code is supported"),
        Provider::Anthropic { model } => {
            let key = std::env::var("ANTHROPIC_API_KEY")
                .map_err(|_| anyhow::anyhow!("ANTHROPIC_API_KEY is not set"))?;
            Ok(Box::new(anthropic::Anthropic::new(key, model.clone())))
        }
    }
}
