//! Internal MCP adapter for session-only memory reads.
//!
//! JSON remains the default transport. Native launch stays unavailable until a
//! connector/version is verified. The in-process adapter maps initialize, tool
//! listing and typed calls onto the same scoped dispatcher, deadlines and
//! accounting as the JSON loop. This adapter is not an external endpoint and
//! is not registered with a client.

use super::tools::{dispatch_json, Session};
use super::{include_result, reserve, Budget, Clock};
use crate::index::Index;
use crate::memory::Memory;
use coppice_connectors::memory_adapter::{
    self, Host, Session as AdapterSession, Transport, PROTOCOL_REVISION,
};
use serde_json::{json, Value};

/// Native reads require a verified connector, a bound session and enforced limits.
fn native(verified: bool, session_bound: bool, limits_enforced: bool) -> bool {
    verified && session_bound && limits_enforced
}

/// The investigation adapter is never an external listener.
pub fn external_endpoint() -> bool {
    false
}

/// True only when this connector/version may launch the native adapter.
pub fn launch_available(connector: &str, version: Option<&str>) -> bool {
    native(memory_adapter::verified(connector, version), true, true)
        && memory_adapter::native_launch_available()
}

/// JSON unless [`launch_available`] is true for this connector/version.
pub fn transport_for(connector: &str, version: Option<&str>) -> Transport {
    if launch_available(connector, version) {
        Transport::Native
    } else {
        Transport::Json
    }
}

/// After a partial native run, do not retry through JSON or another transport.
pub fn retry_other_transport(partial: bool) -> bool {
    memory_adapter::retry_other_transport(partial)
}

struct DispatchHost<'a> {
    session: &'a mut Session,
    memory: &'a Memory,
    idx: &'a Index,
    budget: &'a mut Budget,
}

impl Host for DispatchHost<'_> {
    fn call(&mut self, name: &str, arguments: Value) -> Result<Value, String> {
        let mut call = match arguments {
            Value::Object(map) => Value::Object(map),
            _ => return Err("invalid request".into()),
        };
        if call.get("op").is_some() {
            return Err("invalid request".into());
        }
        call.as_object_mut()
            .expect("object")
            .insert("op".into(), json!(name));
        if self.budget.calls_left == 0 {
            return Err("tool call budget exhausted".into());
        }
        let reserved = reserve((self.budget.calls_left, self.budget.evidence_left), 1, 0)
            .ok_or_else(|| "tool call budget exhausted".to_string())?;
        self.budget.calls_left = reserved.0;
        self.budget.evidence_left = reserved.1;
        match dispatch_json(self.session, self.memory, self.idx, &call) {
            Ok(result) => {
                let value = serde_json::to_value(&result).unwrap_or(Value::Null);
                if include_result(self.budget, self.memory, &result, &value) {
                    Ok(value)
                } else {
                    Ok(json!({"truncated": true, "id": call.get("id")}))
                }
            }
            Err(err) => Err(err.to_string()),
        }
    }
}

/// In-process adapter bound to one investigation session.
pub struct Adapter<'a> {
    clock: &'a dyn Clock,
    inner: AdapterSession<DispatchHost<'a>>,
}

impl<'a> Adapter<'a> {
    /// Bind the adapter to the session grants, snapshot and remaining budget.
    pub fn open(
        session: &'a mut Session,
        memory: &'a Memory,
        idx: &'a Index,
        budget: &'a mut Budget,
        clock: &'a dyn Clock,
    ) -> Self {
        let deadline = budget.deadline;
        let host = DispatchHost {
            session,
            memory,
            idx,
            budget,
        };
        Self {
            clock,
            inner: AdapterSession::open(host, deadline),
        }
    }

    pub fn id(&self) -> &str {
        self.inner.id()
    }

    pub fn partial(&self) -> bool {
        self.inner.partial()
    }

    pub fn protocol_revision(&self) -> &'static str {
        PROTOCOL_REVISION
    }

    /// Handle one process-private frame against the bound session.
    pub fn handle(&mut self, frame: &str) -> String {
        self.inner.handle(frame, self.clock.now())
    }

    /// Remaining call and evidence limits after native reads.
    pub fn limits(&self) -> (usize, usize) {
        let budget = &self.inner.host().budget;
        (budget.calls_left, budget.evidence_left)
    }

    pub fn teardown(mut self) {
        self.inner.teardown();
    }
}

/// Evidence rows from a native `tools/call` reply, if the call succeeded.
pub fn evidence_from_reply(reply: &str) -> Option<Vec<Value>> {
    let value: Value = serde_json::from_str(reply).ok()?;
    let result = value.get("result")?;
    if result.get("isError").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let structured = result.get("structuredContent")?;
    structured
        .get("evidence")
        .and_then(Value::as_array)
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_is_explicit() {
        assert!(!native(false, true, true));
        assert!(!native(true, false, true));
        assert!(native(true, true, true));
        assert!(!external_endpoint());
    }

    #[test]
    fn unverified_connectors_stay_on_json() {
        assert!(!launch_available("grok", Some("1.0.62")));
        assert!(!launch_available("cursor", Some("2026.10.22")));
        assert_eq!(transport_for("codex", Some("0.163.0")), Transport::Json);
        assert!(!retry_other_transport(true));
        assert!(retry_other_transport(false));
    }
}
