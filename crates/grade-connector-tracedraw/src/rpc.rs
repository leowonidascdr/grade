use std::io::{self, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use grade_connector_ipc::{
    ApplyPlanParams, CONTRACT_VERSION, CloseSessionParams, CloseSessionResult, ConnectorError,
    DEFAULT_MAX_FRAME_BYTES, DiagnoseSessionParams, DiagnoseSessionResult, ExportUnitParams,
    InspectWorkingCopyParams, InspectWorkingCopyResult, JsonRpcRequest, JsonRpcResponse,
    METHOD_APPLY_PLAN, METHOD_CLOSE_SESSION, METHOD_DIAGNOSE_SESSION, METHOD_EXPORT_UNIT,
    METHOD_INSPECT_WORKING_COPY, METHOD_PING, METHOD_RENDER_PREVIEW, PingParams, PingResult,
    RPC_ERR_INTERNAL, RPC_ERR_INVALID_PARAMS, RPC_ERR_INVALID_REQUEST, RPC_ERR_METHOD_NOT_FOUND,
    RPC_ERR_PARSE, RenderPreviewParams, SessionState, read_bounded_line,
};

use crate::engine::{
    CONNECTOR_NAME, CONNECTOR_VERSION, ENGINE_NAME, ENGINE_REVISION, ENGINE_VERSION, capabilities,
    inspect_working_copy,
};
use crate::ops;

struct WorkerState {
    session_dir: PathBuf,
    session_id: String,
    diagnosed: bool,
    access: crate::access::Access,
}

impl WorkerState {
    fn new(session_dir: PathBuf) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let session_id = format!("tracedraw-{}-{nanos:x}", std::process::id());
        Self {
            session_dir,
            session_id,
            diagnosed: false,
            access: Default::default(),
        }
    }

    fn handle_request(&mut self, req: JsonRpcRequest) -> (JsonRpcResponse, bool) {
        if req.jsonrpc != "2.0" {
            return (
                JsonRpcResponse::err(req.id, RPC_ERR_INVALID_REQUEST, "jsonrpc must be \"2.0\""),
                false,
            );
        }

        if matches!(
            req.method.as_str(),
            METHOD_APPLY_PLAN | METHOD_RENDER_PREVIEW | METHOD_EXPORT_UNIT
        ) && (!self.diagnosed || !self.access.authorize(&req, &self.session_id))
        {
            return (
                JsonRpcResponse::err(
                    req.id,
                    grade_connector_ipc::RPC_ERR_SECURITY_VIOLATION,
                    "commercial authorization missing, invalid or replayed",
                ),
                false,
            );
        }

        match req.method.as_str() {
            METHOD_DIAGNOSE_SESSION => self.handle_diagnose(req),
            METHOD_PING => self.handle_ping(req),
            METHOD_INSPECT_WORKING_COPY => self.handle_inspect(req),
            METHOD_APPLY_PLAN => self.handle_apply_plan(req),
            METHOD_RENDER_PREVIEW => self.handle_render_preview(req),
            METHOD_EXPORT_UNIT => self.handle_export_unit(req),
            METHOD_CLOSE_SESSION => self.handle_close(req),
            _ => (
                JsonRpcResponse::err(
                    req.id,
                    RPC_ERR_METHOD_NOT_FOUND,
                    "method not supported by connector",
                ),
                false,
            ),
        }
    }

    fn handle_diagnose(&mut self, req: JsonRpcRequest) -> (JsonRpcResponse, bool) {
        let params: DiagnoseSessionParams = match serde_json::from_value(req.params) {
            Ok(p) => p,
            Err(e) => {
                return (
                    JsonRpcResponse::err(
                        req.id,
                        RPC_ERR_INVALID_PARAMS,
                        format!("invalid diagnose_session params: {e}"),
                    ),
                    false,
                );
            }
        };

        let session_state = if params.client_contract_version == CONTRACT_VERSION {
            SessionState::Connected
        } else {
            SessionState::Incompatible
        };
        self.diagnosed = session_state == SessionState::Connected;
        let mut capabilities = capabilities();
        if !self.access.ready() {
            for capability in &mut capabilities {
                if matches!(
                    capability.name.as_str(),
                    METHOD_APPLY_PLAN | METHOD_RENDER_PREVIEW | METHOD_EXPORT_UNIT | "clip_to_mold"
                ) {
                    capability.status = grade_connector_ipc::CapabilityStatus::Unavailable;
                    capability.note = Some("Commercial authorization required".into());
                }
            }
        }

        let result = DiagnoseSessionResult {
            session_id: self.session_id.clone(),
            contract_version: CONTRACT_VERSION.to_string(),
            connector_name: CONNECTOR_NAME.to_string(),
            connector_version: CONNECTOR_VERSION.to_string(),
            engine_name: ENGINE_NAME.to_string(),
            engine_version: ENGINE_VERSION.to_string(),
            engine_revision: ENGINE_REVISION.to_string(),
            session_state,
            capabilities,
        };

        serialize_ok(req.id, result, false)
    }

    fn handle_ping(&self, req: JsonRpcRequest) -> (JsonRpcResponse, bool) {
        if !self.diagnosed {
            return (
                JsonRpcResponse::err(
                    req.id,
                    RPC_ERR_INVALID_REQUEST,
                    "session must complete diagnose_session before ping",
                ),
                false,
            );
        }
        let params: PingParams = match serde_json::from_value(req.params) {
            Ok(p) => p,
            Err(e) => {
                return (
                    JsonRpcResponse::err(
                        req.id,
                        RPC_ERR_INVALID_PARAMS,
                        format!("invalid ping params: {e}"),
                    ),
                    false,
                );
            }
        };
        if params.session_id != self.session_id {
            return (
                JsonRpcResponse::err(
                    req.id,
                    RPC_ERR_INVALID_PARAMS,
                    "session_id does not match active connector session",
                ),
                false,
            );
        }
        let result = PingResult {
            session_id: self.session_id.clone(),
            seq: params.seq,
        };
        serialize_ok(req.id, result, false)
    }

    fn handle_inspect(&self, req: JsonRpcRequest) -> (JsonRpcResponse, bool) {
        if !self.diagnosed {
            return (
                JsonRpcResponse::err(
                    req.id,
                    RPC_ERR_INVALID_REQUEST,
                    "session must complete diagnose_session before inspection",
                ),
                false,
            );
        }

        let params: InspectWorkingCopyParams = match serde_json::from_value(req.params) {
            Ok(p) => p,
            Err(e) => {
                return (
                    JsonRpcResponse::err(
                        req.id,
                        RPC_ERR_INVALID_PARAMS,
                        format!("invalid inspect_working_copy params: {e}"),
                    ),
                    false,
                );
            }
        };

        if params.session_id != self.session_id {
            return (
                JsonRpcResponse::err(
                    req.id,
                    RPC_ERR_INVALID_PARAMS,
                    "session_id does not match active connector session",
                ),
                false,
            );
        }

        match inspect_working_copy(
            &self.session_dir,
            Path::new(&params.working_copy_path),
            &params.expected_revision_sha256,
        ) {
            Ok((revision_sha256, document)) => {
                let result = InspectWorkingCopyResult {
                    session_id: self.session_id.clone(),
                    revision_sha256,
                    document,
                };
                serialize_ok(req.id, result, false)
            }
            Err(err) => (JsonRpcResponse::err(req.id, err.code, err.message), false),
        }
    }

    fn handle_apply_plan(&self, req: JsonRpcRequest) -> (JsonRpcResponse, bool) {
        if !self.diagnosed {
            return (
                JsonRpcResponse::err(
                    req.id,
                    RPC_ERR_INVALID_REQUEST,
                    "session must complete diagnose_session before apply_plan",
                ),
                false,
            );
        }

        let params: ApplyPlanParams = match serde_json::from_value(req.params) {
            Ok(p) => p,
            Err(e) => {
                return (
                    JsonRpcResponse::err(
                        req.id,
                        RPC_ERR_INVALID_PARAMS,
                        format!("invalid apply_plan params: {e}"),
                    ),
                    false,
                );
            }
        };

        if params.session_id != self.session_id {
            return (
                JsonRpcResponse::err(
                    req.id,
                    RPC_ERR_INVALID_PARAMS,
                    "session_id does not match active connector session",
                ),
                false,
            );
        }

        match ops::apply_plan(&self.session_dir, &self.session_id, &params) {
            Ok(result) => serialize_ok(req.id, result, false),
            Err(err) => (JsonRpcResponse::err(req.id, err.code, err.message), false),
        }
    }

    fn handle_render_preview(&self, req: JsonRpcRequest) -> (JsonRpcResponse, bool) {
        if !self.diagnosed {
            return (
                JsonRpcResponse::err(
                    req.id,
                    RPC_ERR_INVALID_REQUEST,
                    "session must complete diagnose_session before render_preview",
                ),
                false,
            );
        }

        let params: RenderPreviewParams = match serde_json::from_value(req.params) {
            Ok(p) => p,
            Err(e) => {
                return (
                    JsonRpcResponse::err(
                        req.id,
                        RPC_ERR_INVALID_PARAMS,
                        format!("invalid render_preview params: {e}"),
                    ),
                    false,
                );
            }
        };

        if params.session_id != self.session_id {
            return (
                JsonRpcResponse::err(
                    req.id,
                    RPC_ERR_INVALID_PARAMS,
                    "session_id does not match active connector session",
                ),
                false,
            );
        }

        match ops::render_preview(&self.session_dir, &self.session_id, &params) {
            Ok(result) => serialize_ok(req.id, result, false),
            Err(err) => (JsonRpcResponse::err(req.id, err.code, err.message), false),
        }
    }

    fn handle_export_unit(&self, req: JsonRpcRequest) -> (JsonRpcResponse, bool) {
        if !self.diagnosed {
            return (
                JsonRpcResponse::err(
                    req.id,
                    RPC_ERR_INVALID_REQUEST,
                    "session must complete diagnose_session before export_unit",
                ),
                false,
            );
        }

        let params: ExportUnitParams = match serde_json::from_value(req.params) {
            Ok(p) => p,
            Err(e) => {
                return (
                    JsonRpcResponse::err(
                        req.id,
                        RPC_ERR_INVALID_PARAMS,
                        format!("invalid export_unit params: {e}"),
                    ),
                    false,
                );
            }
        };

        if params.session_id != self.session_id {
            return (
                JsonRpcResponse::err(
                    req.id,
                    RPC_ERR_INVALID_PARAMS,
                    "session_id does not match active connector session",
                ),
                false,
            );
        }

        match ops::export_unit(&self.session_dir, &self.session_id, &params) {
            Ok(result) => serialize_ok(req.id, result, false),
            Err(err) => (JsonRpcResponse::err(req.id, err.code, err.message), false),
        }
    }

    fn handle_close(&self, req: JsonRpcRequest) -> (JsonRpcResponse, bool) {
        let params: CloseSessionParams = match serde_json::from_value(req.params) {
            Ok(p) => p,
            Err(e) => {
                return (
                    JsonRpcResponse::err(
                        req.id,
                        RPC_ERR_INVALID_PARAMS,
                        format!("invalid close_session params: {e}"),
                    ),
                    false,
                );
            }
        };

        if self.diagnosed && params.session_id != self.session_id {
            return (
                JsonRpcResponse::err(
                    req.id,
                    RPC_ERR_INVALID_PARAMS,
                    "session_id does not match active connector session",
                ),
                false,
            );
        }

        let result = CloseSessionResult {
            session_id: self.session_id.clone(),
            closed: true,
        };
        serialize_ok(req.id, result, true)
    }
}

fn serialize_ok<T: serde::Serialize>(
    id: u64,
    value: T,
    should_exit: bool,
) -> (JsonRpcResponse, bool) {
    match serde_json::to_value(value) {
        Ok(v) => (JsonRpcResponse::ok(id, v), should_exit),
        Err(e) => (
            JsonRpcResponse::err(
                id,
                RPC_ERR_INTERNAL,
                format!("failed to serialize result: {e}"),
            ),
            false,
        ),
    }
}

/// Runs the local NDJSON JSON-RPC 2.0 loop over stdin/stdout until `close_session` or EOF.
///
/// # Errors
///
/// Returns an error string if stdin/stdout I/O fails unexpectedly.
pub fn run_stdio_loop(session_dir: PathBuf, economic: bool) -> Result<(), String> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = BufReader::new(stdin.lock());
    let mut writer = stdout.lock();
    let mut exports = 0usize;
    let mut state = WorkerState::new(session_dir);

    loop {
        let line = match read_bounded_line(&mut reader, DEFAULT_MAX_FRAME_BYTES) {
            Ok(Some(line)) => line,
            Ok(None) => return Ok(()),
            Err(ConnectorError::FrameTooLarge { limit, .. }) => {
                let resp = JsonRpcResponse::err(
                    0,
                    RPC_ERR_INVALID_REQUEST,
                    format!("request frame exceeded {limit} bytes"),
                );
                write_response(&mut writer, &resp)?;
                return Ok(());
            }
            Err(err) => {
                let resp = JsonRpcResponse::err(0, RPC_ERR_PARSE, err.to_string());
                write_response(&mut writer, &resp)?;
                return Ok(());
            }
        };

        let request: JsonRpcRequest = match serde_json::from_str(&line) {
            Ok(req) => req,
            Err(err) => {
                let resp = JsonRpcResponse::err(
                    0,
                    RPC_ERR_PARSE,
                    format!("invalid JSON-RPC frame: {err}"),
                );
                write_response(&mut writer, &resp)?;
                continue;
            }
        };

        let export = economic && request.method == METHOD_EXPORT_UNIT;
        let (response, should_exit) = state.handle_request(request);
        write_response(&mut writer, &response)?;
        if export && response.error.is_none() {
            exports += 1;
            if exports
                >= grade_connector_ipc::economy::Economy::window(
                    grade_connector_ipc::economy::Economy::available_pct(),
                )
            {
                crate::economic_text::reset_offline_caches();
                exports = 0;
            }
        }
        if should_exit {
            return Ok(());
        }
    }
}

fn write_response<W: Write>(writer: &mut W, response: &JsonRpcResponse) -> Result<(), String> {
    let encoded = serde_json::to_string(response)
        .map_err(|e| format!("failed to encode JSON-RPC response: {e}"))?;
    writer
        .write_all(encoded.as_bytes())
        .and_then(|()| writer.write_all(b"\n"))
        .and_then(|()| writer.flush())
        .map_err(|e| format!("failed to write stdout response: {e}"))
}
