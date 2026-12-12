//! Anthropic Messages API backend.

use super::{extract_json, schema_instruction, JsonRequest, Model, ModelError};
use serde_json::{json, Value};

pub struct Anthropic {
    api_key: String,
    model: String,
}

impl Anthropic {
    pub fn new(api_key: String, model: String) -> Anthropic {
        Anthropic { api_key, model }
    }
}

pub fn build_request_body(model: &str, req: &JsonRequest) -> Value {
    json!({
        "model": model,
        "max_tokens": 8192,
        "system": req.system,
        "messages": [{
            "role": "user",
            "content": format!("{}\n\n{}", req.user, schema_instruction(req)),
        }],
    })
}

pub fn extract_text(resp: &Value) -> Result<String, ModelError> {
    let text: String = resp["content"]
        .as_array()
        .map(|blocks| blocks.iter().filter_map(|b| b["text"].as_str()).collect())
        .unwrap_or_default();
    if text.is_empty() {
        return Err(ModelError::BadOutput("response has no text content".into()));
    }
    Ok(text)
}

impl Model for Anthropic {
    fn complete_json(&self, req: &JsonRequest) -> Result<Value, ModelError> {
        let body = build_request_body(&self.model, req);
        let resp = ureq::post("https://api.anthropic.com/v1/messages")
            .set("x-api-key", &self.api_key)
            .set("anthropic-version", "2023-06-01")
            .timeout(std::time::Duration::from_secs(300))
            .send_json(body);
        // Messages never include the key or the request headers.
        let resp = match resp {
            Ok(r) => r,
            Err(ureq::Error::Status(code, r)) => {
                let detail: String = r.into_string().unwrap_or_default().chars().take(300).collect();
                return Err(ModelError::Unavailable(format!("Anthropic API returned {code}: {detail}")));
            }
            Err(ureq::Error::Transport(t)) => {
                return Err(ModelError::Unavailable(format!("Anthropic API unreachable: {}", t.kind())));
            }
        };
        let value: Value = resp
            .into_json()
            .map_err(|e| ModelError::BadOutput(format!("response is not JSON: {e}")))?;
        extract_json(&extract_text(&value)?)
    }

    fn label(&self) -> String {
        format!("anthropic {}", self.model)
    }
}
