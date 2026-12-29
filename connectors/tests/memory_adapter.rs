//! Mock transcripts for the session-private memory adapter.

use coppice_connectors::memory_adapter::{
    native_launch_available, retry_other_transport, transport_for, Host, Session, Transport,
    PROTOCOL_REVISION,
};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

struct MockHost {
    calls: Vec<String>,
}

impl Host for MockHost {
    fn call(&mut self, name: &str, arguments: Value) -> Result<Value, String> {
        self.calls.push(name.to_string());
        Ok(json!({
            "op": name,
            "id": arguments.get("id"),
            "evidence": arguments.get("text").cloned().unwrap_or(Value::Null),
        }))
    }
}

fn open() -> Session<MockHost> {
    Session::open(
        MockHost { calls: Vec::new() },
        Instant::now() + Duration::from_secs(30),
    )
}

fn initialize(session: &mut Session<MockHost>, id: i64) -> Value {
    parse(
        &session.handle(
            &json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "initialize",
                "params": { "protocolVersion": PROTOCOL_REVISION }
            })
            .to_string(),
            Instant::now(),
        ),
    )
}

fn parse(reply: &str) -> Value {
    serde_json::from_str(reply).unwrap()
}

#[test]
fn version_mismatch_uses_json() {
    assert_eq!(transport_for("claude-code", Some("0.0.1")), Transport::Json);
    assert_eq!(transport_for("grok", Some("9.9.9")), Transport::Json);
    assert_eq!(transport_for("cursor", None), Transport::Json);
    assert!(!native_launch_available());
}

#[test]
fn session_expiry_refuses_later_frames() {
    let mut session = Session::open(
        MockHost { calls: Vec::new() },
        Instant::now() + Duration::from_millis(1),
    );
    let started = Instant::now();
    let init = parse(
        &session.handle(
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "protocolVersion": PROTOCOL_REVISION }
            })
            .to_string(),
            started,
        ),
    );
    assert!(init.get("result").is_some(), "{init}");
    std::thread::sleep(Duration::from_millis(5));
    let expired = parse(
        &session.handle(
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/list"
            })
            .to_string(),
            Instant::now(),
        ),
    );
    assert_eq!(expired["error"]["message"], "session expired");
}

#[test]
fn invalid_tool_is_rejected() {
    let mut session = open();
    initialize(&mut session, 1);
    let reply = parse(
        &session.handle(
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": { "name": "write_fact", "arguments": { "id": "r1" } }
            })
            .to_string(),
            Instant::now(),
        ),
    );
    assert_eq!(reply["error"]["message"], "invalid tool");
    assert!(session.host().calls.is_empty());
}

#[test]
fn malformed_frames_are_rejected() {
    let mut session = open();
    for frame in ["{", "[]", "{\"method\":\"initialize\"}", "not-json"] {
        let reply = parse(&session.handle(frame, Instant::now()));
        assert_eq!(reply["error"]["message"], "malformed frame", "{frame}");
    }
}

#[test]
fn duplicate_requests_are_rejected() {
    let mut session = open();
    initialize(&mut session, 1);
    let again = parse(
        &session.handle(
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/list"
            })
            .to_string(),
            Instant::now(),
        ),
    );
    assert_eq!(again["error"]["message"], "duplicate request");
}

#[test]
fn teardown_discards_the_session() {
    let mut session = open();
    let id = session.id().to_string();
    assert!(!id.is_empty());
    initialize(&mut session, 1);
    session.teardown();
    assert!(session.torn_down());
    assert!(session.id().is_empty());
    let reply = parse(
        &session.handle(
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/list"
            })
            .to_string(),
            Instant::now(),
        ),
    );
    assert_eq!(reply["error"]["message"], "session torn down");
}

#[test]
fn partial_run_does_not_retry_another_transport() {
    let mut session = open();
    initialize(&mut session, 1);
    let reply = parse(
        &session.handle(
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "search_memory",
                    "arguments": { "id": "r1", "limit": 4, "text": "retry", "intent": "discovery" }
                }
            })
            .to_string(),
            Instant::now(),
        ),
    );
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    assert!(session.partial());
    assert!(!retry_other_transport(session.partial()));
}

#[test]
fn listed_tools_are_the_scoped_reads() {
    let mut session = open();
    initialize(&mut session, 1);
    let reply = parse(
        &session.handle(
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/list"
            })
            .to_string(),
            Instant::now(),
        ),
    );
    let names: Vec<&str> = reply["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "search_memory",
            "resolve_entity",
            "get_entity",
            "get_relationships",
            "get_history",
            "query_facts",
            "read_note",
            "find_conflicts"
        ]
    );
    assert!(!names.iter().any(|name| *name == "write_fact"));
}
