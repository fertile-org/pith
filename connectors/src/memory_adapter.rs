//! Session-private memory adapter for a child invocation.
//!
//! Native launch stays unavailable until a connector/version is verified with
//! synthetic data. Unknown versions use JSON. The transport is process-private:
//! no public listener, no global config mutation, and no persistent credentials.

use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

/// Pinned MCP protocol revision for this adapter.
pub const PROTOCOL_REVISION: &str = "2024-11-05";

/// Hard cap on one adapter frame, checked before JSON allocation.
pub const MAX_FRAME_BYTES: usize = 128 * 1024;

/// Read tools exposed to a bound session. Writes and unrelated tools stay off.
pub const READ_TOOLS: &[&str] = &[
    "search_memory",
    "resolve_entity",
    "get_entity",
    "get_relationships",
    "get_history",
    "query_facts",
    "read_note",
    "find_conflicts",
];

/// One verified connector/version row. Empty until a live synthetic check passes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capability {
    pub connector: &'static str,
    pub version: &'static str,
    pub protocol: &'static str,
}

/// No connector/version has been verified with synthetic data.
pub const CAPABILITIES: &[Capability] = &[];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    Json,
    Native,
}

/// True only for an exact verified connector, version and protocol row.
pub fn verified(connector: &str, version: Option<&str>) -> bool {
    verified_in(CAPABILITIES, connector, version)
}

fn verified_in(table: &[Capability], connector: &str, version: Option<&str>) -> bool {
    let Some(version) = version else {
        return false;
    };
    table.iter().any(|row| {
        row.connector == connector && row.version == version && row.protocol == PROTOCOL_REVISION
    })
}

/// Unknown or unverified versions stay on JSON.
pub fn transport_for(connector: &str, version: Option<&str>) -> Transport {
    if verified(connector, version) {
        Transport::Native
    } else {
        Transport::Json
    }
}

/// Native child launch is unavailable while the capability table is empty.
pub fn native_launch_available() -> bool {
    CAPABILITIES
        .iter()
        .any(|row| row.protocol == PROTOCOL_REVISION)
}

/// A partial native run must not fall back to another transport.
pub fn retry_other_transport(partial: bool) -> bool {
    !partial
}

/// Host that executes one listed read tool.
pub trait Host {
    fn call(&mut self, name: &str, arguments: Value) -> Result<Value, String>;
}

static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);

fn ephemeral_id() -> String {
    format!(
        "mem-{}-{}",
        std::process::id(),
        NEXT_SESSION.fetch_add(1, Ordering::Relaxed)
    )
}

/// One process-private adapter session. Identity is ephemeral and discarded on teardown.
pub struct Session<H: Host> {
    id: String,
    host: H,
    initialized: bool,
    torn_down: bool,
    expired: bool,
    deadline: Instant,
    seen_ids: BTreeSet<String>,
    partial: bool,
}

impl<H: Host> Session<H> {
    /// Open a session bound to `deadline`. No listener is started.
    pub fn open(host: H, deadline: Instant) -> Self {
        Self {
            id: ephemeral_id(),
            host,
            initialized: false,
            torn_down: false,
            expired: false,
            deadline,
            seen_ids: BTreeSet::new(),
            partial: false,
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn partial(&self) -> bool {
        self.partial
    }

    pub fn torn_down(&self) -> bool {
        self.torn_down
    }

    pub fn host(&self) -> &H {
        &self.host
    }

    pub fn host_mut(&mut self) -> &mut H {
        &mut self.host
    }

    /// Handle one JSON-RPC frame. Errors stay in the reply; the session does not
    /// switch transports.
    pub fn handle(&mut self, frame: &str, now: Instant) -> String {
        if self.torn_down {
            return rpc_error(Value::Null, -32000, "session torn down");
        }
        if self.expired || now >= self.deadline {
            self.expired = true;
            return rpc_error(Value::Null, -32000, "session expired");
        }
        if frame.len() > MAX_FRAME_BYTES {
            return rpc_error(Value::Null, -32700, "malformed frame");
        }
        let value: Value = match serde_json::from_str(frame) {
            Ok(value) => value,
            Err(_) => return rpc_error(Value::Null, -32700, "malformed frame"),
        };
        let Some(obj) = value.as_object() else {
            return rpc_error(Value::Null, -32700, "malformed frame");
        };
        if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return rpc_error(Value::Null, -32700, "malformed frame");
        }
        let Some(method) = obj.get("method").and_then(Value::as_str) else {
            return rpc_error(Value::Null, -32700, "malformed frame");
        };
        let id = obj.get("id").cloned().unwrap_or(Value::Null);
        if id.is_null() {
            return rpc_error(Value::Null, -32700, "malformed frame");
        }
        let id_key = id.to_string();
        if !self.seen_ids.insert(id_key) {
            return rpc_error(id, -32000, "duplicate request");
        }
        match method {
            "initialize" => self.initialize(id, obj.get("params")),
            "tools/list" => self.list_tools(id),
            "tools/call" => self.call_tool(id, obj.get("params")),
            _ => rpc_error(id, -32601, "invalid tool"),
        }
    }

    /// Drop session identity and refuse further frames.
    pub fn teardown(&mut self) {
        self.torn_down = true;
        self.initialized = false;
        self.seen_ids.clear();
        self.id.clear();
        self.partial = false;
    }

    fn initialize(&mut self, id: Value, params: Option<&Value>) -> String {
        let version = params
            .and_then(|params| params.get("protocolVersion"))
            .and_then(Value::as_str);
        if version != Some(PROTOCOL_REVISION) {
            return rpc_error(id, -32000, "protocol mismatch");
        }
        self.initialized = true;
        rpc_result(
            id,
            json!({
                "protocolVersion": PROTOCOL_REVISION,
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "pith-memory", "version": "1" },
                "sessionId": self.id,
            }),
        )
    }

    fn list_tools(&self, id: Value) -> String {
        if !self.initialized {
            return rpc_error(id, -32000, "session not initialized");
        }
        let tools: Vec<Value> = READ_TOOLS
            .iter()
            .map(|name| {
                json!({
                    "name": name,
                    "description": "Scoped memory read",
                    "inputSchema": { "type": "object" }
                })
            })
            .collect();
        rpc_result(id, json!({ "tools": tools }))
    }

    fn call_tool(&mut self, id: Value, params: Option<&Value>) -> String {
        if !self.initialized {
            return rpc_error(id, -32000, "session not initialized");
        }
        let Some(params) = params.and_then(Value::as_object) else {
            return rpc_error(id, -32602, "invalid tool");
        };
        let Some(name) = params.get("name").and_then(Value::as_str) else {
            return rpc_error(id, -32602, "invalid tool");
        };
        if !READ_TOOLS.contains(&name) {
            return rpc_error(id, -32601, "invalid tool");
        }
        let arguments = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));
        match self.host.call(name, arguments) {
            Ok(result) => {
                self.partial = true;
                rpc_result(
                    id,
                    json!({
                        "content": [{ "type": "text", "text": result.to_string() }],
                        "structuredContent": result,
                        "isError": false
                    }),
                )
            }
            Err(message) => {
                self.partial = true;
                rpc_result(
                    id,
                    json!({
                        "content": [{ "type": "text", "text": message }],
                        "isError": true
                    }),
                )
            }
        }
    }
}

fn rpc_result(id: Value, result: Value) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string()
}

fn rpc_error(id: Value, code: i64, message: &str) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message }
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_versions_are_not_verified() {
        assert!(!verified("claude-code", Some("2.1.318")));
        assert!(!verified("grok", None));
        assert_eq!(transport_for("cursor", Some("2026.10.22")), Transport::Json);
        assert!(!native_launch_available());
    }

    #[test]
    fn verified_in_requires_exact_version_and_protocol() {
        let table = [Capability {
            connector: "mock",
            version: "1.0.0",
            protocol: PROTOCOL_REVISION,
        }];
        assert!(verified_in(&table, "mock", Some("1.0.0")));
        assert!(!verified_in(&table, "mock", Some("1.0.1")));
        assert!(!verified_in(&table, "mock", None));
        assert!(!verified_in(&table, "grok", Some("1.0.0")));
    }
}
