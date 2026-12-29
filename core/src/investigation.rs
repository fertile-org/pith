//! Adaptive investigation. Task 4.1 exposes the scoped read dispatcher.

pub mod tools;

pub use crate::memory::snapshot_revision;
pub use tools::{dispatch, dispatch_json, parse_call, Session, ToolCall, ToolError, ToolResult};
