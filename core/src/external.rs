//! Default-deny external memory access.
//!
//! Task 6.1 binds an explicit device-local grant to one foreground session.
//! Transport stays disabled. Pure policy tests run without the transport feature.

pub mod redact;
pub mod session;

pub use redact::ReadError;
pub use session::{
    binding_available, feature_compiled, kb_identity, transport_enabled, unix_now, ClientIdentity,
    Deny, ExternalStatus, Grant, GrantSpec, QueryHandle, Runtime, SessionView, READ_OPERATIONS,
    SESSION_MAX_SECS,
};
