#![forbid(unsafe_code)]

pub mod error;
pub mod protocol;
pub mod supervisor;
pub mod workspace;

pub use error::ConnectorError;
pub use protocol::{
    BoundsMm, CONTRACT_VERSION, CapabilityDescriptor, CapabilityStatus, CloseSessionParams,
    CloseSessionResult, DiagnoseSessionParams, DiagnoseSessionResult, DocumentInspection,
    InspectWorkingCopyParams, InspectWorkingCopyResult, JsonRpcError, JsonRpcRequest,
    JsonRpcResponse, LayerInspection, METHOD_CLOSE_SESSION, METHOD_DIAGNOSE_SESSION,
    METHOD_INSPECT_WORKING_COPY, MissingFontInfo, ObjectInspection, ObjectKind, PageInspection,
    RPC_ERR_DOCUMENT_PARSE, RPC_ERR_INTERNAL, RPC_ERR_INVALID_PARAMS, RPC_ERR_INVALID_REQUEST,
    RPC_ERR_METHOD_NOT_FOUND, RPC_ERR_PARSE, RPC_ERR_REVISION_MISMATCH, RPC_ERR_SECURITY_VIOLATION,
    RPC_ERR_UNSUPPORTED_FORMAT, RawEngineBoundsMm, SessionState, TextInspection, read_bounded_line,
};
pub use supervisor::{
    ConnectorSession, DEFAULT_HANDSHAKE_TIMEOUT, DEFAULT_MAX_FRAME_BYTES, DEFAULT_REQUEST_TIMEOUT,
    MeasuredInspection, SessionConfig,
};
pub use workspace::{
    SessionWorkspace, sha256_hex, validate_confined_file, validate_safe_regular_file,
};
