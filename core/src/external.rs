//! Default-deny external memory access.
//!
//! Task 6.1 binds an explicit device-local grant to one foreground session.
//! Task 6.2 filters evidence at the grant boundary. Task 6.3 bounds local
//! stdio, rate, bytes, and device-local audit. Default builds expose no
//! external endpoint. Real-client binding stays unavailable.

pub mod audit;
pub mod redact;
pub mod session;
pub mod transport;

pub use audit::{AuditEntry, AUDIT_MAX_ENTRIES, AUDIT_RETENTION_SECS};
pub use redact::ReadError;
pub use session::{
    binding_available, feature_compiled, kb_identity, transport_enabled, unix_now, ClientIdentity,
    Deny, ExternalStatus, Grant, GrantSpec, QueryHandle, Runtime, SessionView, READ_OPERATIONS,
    SESSION_MAX_SECS,
};
pub use transport::{handle_frame, serve_stdio, MAX_FRAME_BYTES, PROTOCOL_REVISION, READ_TOOLS};
