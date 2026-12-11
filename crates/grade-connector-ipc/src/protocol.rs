use std::io::BufRead;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ConnectorError;

/// Version of the universal Grade–connector JSON-RPC contract (Phase 1 read-only).
pub const CONTRACT_VERSION: &str = "0.1.0-phase1";

/// JSON-RPC method names for Phase 1 read-only diagnostics.
pub const METHOD_DIAGNOSE_SESSION: &str = "diagnose_session";
pub const METHOD_INSPECT_WORKING_COPY: &str = "inspect_working_copy";
pub const METHOD_CLOSE_SESSION: &str = "close_session";

/// Standard and application JSON-RPC error codes.
pub const RPC_ERR_PARSE: i64 = -32700;
pub const RPC_ERR_INVALID_REQUEST: i64 = -32600;
pub const RPC_ERR_METHOD_NOT_FOUND: i64 = -32601;
pub const RPC_ERR_INVALID_PARAMS: i64 = -32602;
pub const RPC_ERR_INTERNAL: i64 = -32603;
pub const RPC_ERR_SECURITY_VIOLATION: i64 = -32001;
pub const RPC_ERR_REVISION_MISMATCH: i64 = -32002;
pub const RPC_ERR_UNSUPPORTED_FORMAT: i64 = -32003;
pub const RPC_ERR_DOCUMENT_PARSE: i64 = -32004;

/// JSON-RPC 2.0 request envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

impl JsonRpcRequest {
    pub fn new(id: u64, method: impl Into<String>, params: Value) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            method: method.into(),
            params,
        }
    }
}

/// JSON-RPC 2.0 error object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcError {
    pub code: i64,
    pub message: String,
}

/// JSON-RPC 2.0 response envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    pub id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

impl JsonRpcResponse {
    pub fn ok(id: u64, result: Value) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            result: Some(result),
            error: None,
        }
    }

    pub fn err(id: u64, code: i64, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            result: None,
            error: Some(JsonRpcError {
                code,
                message: message.into(),
            }),
        }
    }
}

/// Diagnostic connection states distinguished by PLG-01.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    Disconnected,
    Simulated,
    Connected,
    Incompatible,
    Unavailable,
}

/// Verification status of an individual capability (PLG-01/02).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityStatus {
    Verified,
    Unverified,
    Unavailable,
}

/// Single negotiated capability descriptor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityDescriptor {
    pub name: String,
    pub status: CapabilityStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnoseSessionParams {
    pub client_name: String,
    pub client_contract_version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnoseSessionResult {
    pub session_id: String,
    pub contract_version: String,
    pub connector_name: String,
    pub connector_version: String,
    pub engine_name: String,
    pub engine_version: String,
    pub engine_revision: String,
    pub session_state: SessionState,
    pub capabilities: Vec<CapabilityDescriptor>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectWorkingCopyParams {
    pub session_id: String,
    pub working_copy_path: String,
    pub expected_revision_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InspectWorkingCopyResult {
    pub session_id: String,
    pub revision_sha256: String,
    pub document: DocumentInspection,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloseSessionParams {
    pub session_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloseSessionResult {
    pub session_id: String,
    pub closed: bool,
}

/// Canonical Grade axis-aligned bounding box in millimetres (top-left origin, X right, Y down).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BoundsMm {
    pub x_min_mm: f64,
    pub y_top_mm: f64,
    pub x_max_mm: f64,
    pub y_bottom_mm: f64,
}

impl BoundsMm {
    /// Constructs a canonical Grade bounding box in millimetres, rejecting non-finite or inverted values.
    ///
    /// # Errors
    ///
    /// Returns [`ConnectorError::InvalidGeometry`] if any coordinate is non-finite or inverted.
    pub fn new(
        x_min_mm: f64,
        y_top_mm: f64,
        x_max_mm: f64,
        y_bottom_mm: f64,
    ) -> Result<Self, ConnectorError> {
        if ![x_min_mm, y_top_mm, x_max_mm, y_bottom_mm]
            .iter()
            .all(|v| v.is_finite())
        {
            return Err(ConnectorError::InvalidGeometry(
                "coordinates must be finite f64 values".to_string(),
            ));
        }
        if x_max_mm < x_min_mm || y_bottom_mm < y_top_mm {
            return Err(ConnectorError::InvalidGeometry(
                "bounding box min exceeds max".to_string(),
            ));
        }
        Ok(Self {
            x_min_mm,
            y_top_mm,
            x_max_mm,
            y_bottom_mm,
        })
    }

    /// Converts an engine box in bottom-left Y-up millimetres to Grade canonical top-left Y-down millimetres.
    ///
    /// # Errors
    ///
    /// Returns [`ConnectorError::InvalidGeometry`] if page height or coordinates are non-finite or inverted.
    pub fn from_y_up(
        page_height_mm: f64,
        x0_mm: f64,
        y0_mm: f64,
        x1_mm: f64,
        y1_mm: f64,
    ) -> Result<Self, ConnectorError> {
        if !page_height_mm.is_finite() || page_height_mm <= 0.0 {
            return Err(ConnectorError::InvalidGeometry(
                "page height must be finite and positive".to_string(),
            ));
        }
        if ![x0_mm, y0_mm, x1_mm, y1_mm].iter().all(|v| v.is_finite()) {
            return Err(ConnectorError::InvalidGeometry(
                "engine coordinates must be finite".to_string(),
            ));
        }
        if x1_mm < x0_mm || y1_mm < y0_mm {
            return Err(ConnectorError::InvalidGeometry(
                "engine bounding box min exceeds max".to_string(),
            ));
        }
        Self::new(x0_mm, page_height_mm - y1_mm, x1_mm, page_height_mm - y0_mm)
    }

    pub fn width_mm(&self) -> f64 {
        self.x_max_mm - self.x_min_mm
    }

    pub fn height_mm(&self) -> f64 {
        self.y_bottom_mm - self.y_top_mm
    }
}

/// Raw engine bounding box preserved alongside canonical Grade bounds for D03 calibration.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RawEngineBoundsMm {
    pub x0_mm: f64,
    pub y0_mm: f64,
    pub x1_mm: f64,
    pub y1_mm: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectKind {
    Rectangle,
    Ellipse,
    Polygon,
    Curve,
    Text,
    Group,
    ClipGroup,
    Table,
    Symbol,
    Bitmap,
    Other,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextInspection {
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_family: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_pt: Option<f64>,
    pub bold: bool,
    pub italic: bool,
    pub is_paragraph: bool,
    pub missing_font: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missing_font_substitute: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ObjectInspection {
    /// Local numeric object ID within this document/session (not globally unique across documents).
    pub local_id: u64,
    /// Persistent engine object UID when available (e.g., 128-bit UID in native `.tdraw`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub persistent_uid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub kind: ObjectKind,
    pub visible: bool,
    pub locked: bool,
    pub bounds_mm: BoundsMm,
    pub raw_engine_bounds_mm: RawEngineBoundsMm,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<TextInspection>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<ObjectInspection>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayerInspection {
    pub local_id: u64,
    pub name: String,
    pub visible: bool,
    pub locked: bool,
    pub objects: Vec<ObjectInspection>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PageInspection {
    pub local_id: u64,
    pub name: String,
    pub width_mm: f64,
    pub height_mm: f64,
    pub layers: Vec<LayerInspection>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingFontInfo {
    pub requested_family: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub substitute_family: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DocumentInspection {
    pub title: String,
    pub format: String,
    pub pages: Vec<PageInspection>,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub skipped_objects: usize,
    #[serde(default)]
    pub missing_fonts: Vec<MissingFontInfo>,
}

/// Reads a single UTF-8 NDJSON line enforcing a strict upper bound in bytes to prevent OOM.
///
/// Returns `Ok(None)` on clean EOF with zero bytes read, or `Ok(Some(line))` without trailing `\n`/`\r`.
///
/// # Errors
///
/// Returns [`ConnectorError::FrameTooLarge`] if the line exceeds `max_bytes`,
/// [`ConnectorError::InvalidJsonFrame`] if bytes are not valid UTF-8, or [`ConnectorError::Io`].
pub fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<Option<String>, ConnectorError> {
    let mut buf = Vec::new();
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            break;
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            let chunk = &available[..pos];
            if buf.len().saturating_add(chunk.len()) > max_bytes {
                let observed = buf.len().saturating_add(chunk.len());
                reader.consume(pos + 1);
                return Err(ConnectorError::FrameTooLarge {
                    limit: max_bytes,
                    observed,
                });
            }
            buf.extend_from_slice(chunk);
            reader.consume(pos + 1);
            break;
        }
        let len = available.len();
        if buf.len().saturating_add(len) > max_bytes {
            let observed = buf.len().saturating_add(len);
            reader.consume(len);
            return Err(ConnectorError::FrameTooLarge {
                limit: max_bytes,
                observed,
            });
        }
        buf.extend_from_slice(available);
        reader.consume(len);
    }
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    let line = String::from_utf8(buf)
        .map_err(|e| ConnectorError::InvalidJsonFrame(format!("non-UTF-8 frame: {e}")))?;
    Ok(Some(line))
}
