//! Optional local stdio JSON-RPC for grant-filtered reads.
//!
//! Frames are size-checked before parsing. Only `get_entity` and `query_facts`
//! are listed. Diagnostics stay off protocol stdout. This path opens no socket
//! and registers no background client.

use crate::external::session::{within, Runtime, WALL_TIME};
use crate::external::ClientIdentity;
use crate::kb::Kb;
use anyhow::Result;
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::time::Instant;

/// Pinned MCP protocol revision for the external read path.
pub const PROTOCOL_REVISION: &str = "2024-11-05";

/// Hard cap on one input frame, checked before JSON allocation.
pub const MAX_FRAME_BYTES: usize = 8 * 1024;

/// Read tools exposed to a paired external session.
pub const READ_TOOLS: &[&str] = &["get_entity", "query_facts"];

/// Serve newline-delimited JSON-RPC on local stdio until EOF or shutdown.
pub fn serve_stdio(
    runtime: &mut Runtime,
    kb: &Kb,
    client: &ClientIdentity,
    now: i64,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<()> {
    if !crate::external::feature_compiled() {
        anyhow::bail!("external stdio is unavailable");
    }
    let mut initialized = false;
    let started = Instant::now();
    loop {
        match read_frame(input)? {
            Frame::Eof => break,
            Frame::Oversized => {
                write_reply(output, &rpc_error(Value::Null, -32700, "frame too large"))?;
                break;
            }
            Frame::Line(line) => {
                if started.elapsed() > crate::external::session::SESSION_WALL_TIME {
                    runtime.shutdown();
                    write_reply(output, &rpc_error(Value::Null, -32000, "session expired"))?;
                    break;
                }
                let reply = handle_frame(runtime, kb, client, now, &line, &mut initialized);
                write_reply(output, &reply)?;
            }
        }
    }
    runtime.shutdown();
    Ok(())
}

/// Handle one already-bounded frame. Oversized input never reaches this path.
pub fn handle_frame(
    runtime: &mut Runtime,
    kb: &Kb,
    client: &ClientIdentity,
    now: i64,
    frame: &str,
    initialized: &mut bool,
) -> String {
    if frame.len() > MAX_FRAME_BYTES {
        return rpc_error(Value::Null, -32700, "frame too large");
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
    match method {
        "initialize" => initialize(id, obj.get("params"), initialized),
        "tools/list" => list_tools(id, *initialized),
        "tools/call" => call_tool(
            runtime,
            kb,
            client,
            now,
            id,
            obj.get("params"),
            *initialized,
        ),
        _ => rpc_error(id, -32601, "invalid tool"),
    }
}

fn initialize(id: Value, params: Option<&Value>, initialized: &mut bool) -> String {
    let version = params
        .and_then(|params| params.get("protocolVersion"))
        .and_then(Value::as_str);
    if version != Some(PROTOCOL_REVISION) {
        return rpc_error(id, -32000, "protocol mismatch");
    }
    *initialized = true;
    rpc_result(
        id,
        json!({
            "protocolVersion": PROTOCOL_REVISION,
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "pith-external-read", "version": "1" },
        }),
    )
}

fn list_tools(id: Value, initialized: bool) -> String {
    if !initialized {
        return rpc_error(id, -32000, "session not initialized");
    }
    let tools: Vec<Value> = READ_TOOLS
        .iter()
        .map(|name| {
            json!({
                "name": name,
                "description": "Grant-filtered memory read",
                "inputSchema": { "type": "object" }
            })
        })
        .collect();
    rpc_result(id, json!({ "tools": tools }))
}

fn call_tool(
    runtime: &mut Runtime,
    kb: &Kb,
    client: &ClientIdentity,
    now: i64,
    id: Value,
    params: Option<&Value>,
    initialized: bool,
) -> String {
    if !initialized {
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
    let mut request = match params.get("arguments") {
        Some(Value::Object(map)) => Value::Object(map.clone()),
        None => json!({}),
        _ => return rpc_error(id, -32602, "invalid tool"),
    };
    if request.get("op").is_some() {
        return denied_tool(id);
    }
    request
        .as_object_mut()
        .expect("object")
        .insert("op".into(), json!(name));
    let started = Instant::now();
    match runtime.read(client, kb, &request, now) {
        Ok(result) => {
            if started.elapsed() > WALL_TIME {
                return denied_tool(id);
            }
            let bytes = result.to_string().len();
            let rows = result_rows(&result);
            if !within(rows, bytes, 1) {
                return denied_tool(id);
            }
            rpc_result(
                id,
                json!({
                    "content": [{ "type": "text", "text": result.to_string() }],
                    "structuredContent": result,
                    "isError": false
                }),
            )
        }
        Err(err) => rpc_result(
            id,
            json!({
                "content": [{ "type": "text", "text": err.body().to_string() }],
                "structuredContent": err.body(),
                "isError": true
            }),
        ),
    }
}

fn denied_tool(id: Value) -> String {
    let body = json!({ "error": "denied" });
    rpc_result(
        id,
        json!({
            "content": [{ "type": "text", "text": body.to_string() }],
            "structuredContent": body,
            "isError": true
        }),
    )
}

fn result_rows(value: &Value) -> usize {
    if let Some(facts) = value.get("facts").and_then(Value::as_array) {
        facts.len()
    } else if value.get("entity").is_some() {
        1
    } else {
        0
    }
}

enum Frame {
    Eof,
    Oversized,
    Line(String),
}

fn read_frame(input: &mut impl BufRead) -> Result<Frame> {
    let mut buf = Vec::new();
    loop {
        let available = input.fill_buf()?;
        if available.is_empty() {
            return if buf.is_empty() {
                Ok(Frame::Eof)
            } else if buf.len() > MAX_FRAME_BYTES {
                Ok(Frame::Oversized)
            } else {
                Ok(Frame::Line(String::from_utf8_lossy(&buf).into_owned()))
            };
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            if buf.len() + pos > MAX_FRAME_BYTES {
                input.consume(pos + 1);
                return Ok(Frame::Oversized);
            }
            buf.extend_from_slice(&available[..pos]);
            input.consume(pos + 1);
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
            return Ok(Frame::Line(String::from_utf8_lossy(&buf).into_owned()));
        }
        if buf.len() + available.len() > MAX_FRAME_BYTES {
            let n = available.len();
            input.consume(n);
            drain_line(input)?;
            return Ok(Frame::Oversized);
        }
        buf.extend_from_slice(available);
        let n = available.len();
        input.consume(n);
    }
}

fn drain_line(input: &mut impl BufRead) -> Result<()> {
    loop {
        let available = input.fill_buf()?;
        if available.is_empty() {
            return Ok(());
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            input.consume(pos + 1);
            return Ok(());
        }
        let n = available.len();
        input.consume(n);
    }
}

fn write_reply(output: &mut impl Write, reply: &str) -> Result<()> {
    output.write_all(reply.as_bytes())?;
    output.write_all(b"\n")?;
    output.flush()?;
    Ok(())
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
