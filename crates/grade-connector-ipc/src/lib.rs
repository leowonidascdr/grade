#![forbid(unsafe_code)]

pub mod economy;
pub mod error;
pub mod protocol;
pub mod supervisor;
pub mod telemetry;
pub mod workspace;

pub use error::ConnectorError;
pub use protocol::{
    ApplyPlanParams, ApplyPlanResult, AsymmetricBleedMm, BoundsMm, BoxAlign, CONTRACT_VERSION,
    CapabilityDescriptor, CapabilityStatus, CloseSessionParams, CloseSessionResult,
    CreatedObjectInfo, DiagnoseSessionParams, DiagnoseSessionResult, DocumentInspection,
    ExportFormat, ExportUnitParams, ExportUnitResult, FitMode, InspectWorkingCopyParams,
    InspectWorkingCopyResult, JsonRpcError, JsonRpcRequest, JsonRpcResponse, LayerInspection,
    METHOD_APPLY_PLAN, METHOD_CLOSE_SESSION, METHOD_DIAGNOSE_SESSION, METHOD_EXPORT_UNIT,
    METHOD_INSPECT_WORKING_COPY, METHOD_PING, METHOD_RENDER_PREVIEW, MissingFontInfo,
    ObjectInspection, ObjectKind, ObjectTarget, PageInspection, PingParams, PingResult,
    PlanOperation, PreviewCalibration, RPC_ERR_CLIP_FAILED, RPC_ERR_DOCUMENT_PARSE,
    RPC_ERR_EXPORT_FAILED, RPC_ERR_FLATTENED_TARGET, RPC_ERR_INTERNAL, RPC_ERR_INVALID_PARAMS,
    RPC_ERR_INVALID_REQUEST, RPC_ERR_METHOD_NOT_FOUND, RPC_ERR_PARSE, RPC_ERR_RENDER_FAILED,
    RPC_ERR_REVISION_MISMATCH, RPC_ERR_SECURITY_VIOLATION, RPC_ERR_TARGET_AMBIGUOUS,
    RPC_ERR_TARGET_NOT_FOUND, RPC_ERR_TEXT_OVERFLOW, RPC_ERR_UNSUPPORTED_FORMAT, RawEngineBoundsMm,
    RenderPreviewParams, RenderPreviewResult, SessionState, TextInspection, TextMeasurement,
    TextOverflowPolicy, TransformSpec, read_bounded_line,
};
pub use supervisor::{
    ConnectorSession, DEFAULT_HANDSHAKE_TIMEOUT, DEFAULT_MAX_FRAME_BYTES, DEFAULT_REQUEST_TIMEOUT,
    ExportRequest, MeasuredExport, MeasuredInspection, MeasuredPlan, MeasuredPreview,
    SessionConfig, sanitize_diagnostic_text,
};
pub use telemetry::{
    AdaptiveAction, CONSOLIDATED_ALERT_THRESHOLD_BYTES, LatencyStats, MIB, MemoryEvaluation,
    MemoryPolicy, MemoryTelemetrySnapshot, ORCHESTRATOR_IDLE_TARGET_BYTES,
    ORCHESTRATOR_NORMAL_TARGET_BYTES, ProcessMemorySample, sample_process_memory,
};
pub use workspace::{
    SessionWorkspace, sha256_hex, validate_confined_file, validate_confined_output_path,
    validate_safe_regular_file, verified_file_sha256, write_atomic_confined,
};
