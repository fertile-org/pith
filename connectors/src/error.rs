//! Errors a connector run can end with. `pith-core` maps these to its own `ModelError`.

#[derive(Debug, thiserror::Error)]
pub enum ConnectorError {
    #[error("{0}")]
    Unavailable(String),
    #[error("{0}")]
    BadOutput(String),
    #[error("connector timed out")]
    Timeout,
    #[error("connector cancelled")]
    Cancelled,
}
