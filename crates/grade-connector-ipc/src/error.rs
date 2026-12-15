use std::path::PathBuf;
use std::time::Duration;
use thiserror::Error;

/// Explicit error taxonomy for connector IPC sessions and workspace isolation.
#[derive(Debug, Error)]
pub enum ConnectorError {
    #[error("connector binary not found at path")]
    BinaryNotFound(PathBuf),

    #[error("failed to spawn connector process: {0}")]
    SpawnFailed(String),

    #[error("connector handshake exceeded timeout of {0:?}")]
    HandshakeTimeout(Duration),

    #[error("connector request exceeded timeout of {0:?}")]
    RequestTimeout(Duration),

    #[error("{method} outcome indeterminate, reconcile before retry: {source}")]
    Indeterminate {
        method: String,
        #[source]
        source: Box<ConnectorError>,
    },

    #[error("incompatible connector contract version: expected {expected}, got {actual}")]
    IncompatibleContract { expected: String, actual: String },

    #[error("invalid JSON-RPC frame from connector: {0}")]
    InvalidJsonFrame(String),

    #[error(
        "connector frame exceeded maximum allowed size of {limit} bytes (observed > {observed} bytes)"
    )]
    FrameTooLarge { limit: usize, observed: usize },

    #[error("mismatched JSON-RPC response id: expected {expected}, got {actual}")]
    MismatchedResponseId { expected: u64, actual: u64 },

    #[error("connector closed stdout unexpectedly (EOF)")]
    UnexpectedEof,

    #[error("connector returned JSON-RPC error {code}: {message}")]
    RemoteError { code: i64, message: String },

    #[error("master/session path security violation: {0}")]
    MasterSecurityViolation(String),

    #[error("working copy revision mismatch: expected {expected}, got {actual}")]
    RevisionMismatch { expected: String, actual: String },

    #[error("invalid non-finite or inverted geometry bounds: {0}")]
    InvalidGeometry(String),

    #[error("critical memory pressure: request not sent, pause at the current checkpoint")]
    MemoryPressure,

    #[error("connector session is already closed or suspended")]
    SessionClosed,

    #[error("I/O error during connector operation: {0}")]
    Io(#[from] std::io::Error),
}
