use std::fs;
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::protocol::{
    ApplyPlanParams, ApplyPlanResult, CONTRACT_VERSION, CloseSessionParams, CloseSessionResult,
    DiagnoseSessionParams, DiagnoseSessionResult, ExportFormat, ExportUnitParams, ExportUnitResult,
    InspectWorkingCopyParams, InspectWorkingCopyResult, JsonRpcRequest, JsonRpcResponse,
    METHOD_APPLY_PLAN, METHOD_CLOSE_SESSION, METHOD_DIAGNOSE_SESSION, METHOD_EXPORT_UNIT,
    METHOD_INSPECT_WORKING_COPY, METHOD_PING, METHOD_RENDER_PREVIEW, PingParams, PingResult,
    PlanOperation, RenderPreviewParams, RenderPreviewResult, SessionState, read_bounded_line,
};
use crate::telemetry::{MemoryTelemetrySnapshot, sample_process_memory};
use crate::workspace::file_sha256;
use crate::{ConnectorError, SessionWorkspace};

/// Default handshake timeout aligned with ENG-002 and ADR-0002 v2.
pub const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// Default per-request timeout for read-only inspection calls.
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Default maximum JSON-RPC NDJSON frame size in bytes (4 MiB initial ceiling).
pub const DEFAULT_MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;

const MAX_STDERR_BYTES: usize = 64 * 1024;
const SHUTDOWN_GRACE_TIMEOUT: Duration = Duration::from_secs(3);

/// Supervisor configuration for a connector session.
#[derive(Debug, Clone)]
pub struct SessionConfig {
    pub session_dir: PathBuf,
    pub client_name: String,
    pub handshake_timeout: Duration,
    pub request_timeout: Duration,
    pub max_frame_bytes: usize,
    #[cfg(target_os = "linux")]
    pub isolate_network: bool,
}

impl SessionConfig {
    pub fn new(session_dir: PathBuf) -> Self {
        Self {
            session_dir,
            client_name: "grade-supervisor".to_string(),
            handshake_timeout: DEFAULT_HANDSHAKE_TIMEOUT,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            max_frame_bytes: DEFAULT_MAX_FRAME_BYTES,
            #[cfg(target_os = "linux")]
            isolate_network: false,
        }
    }

    /// Require a fresh Linux network namespace. The supervisor never retries without isolation.
    /// Requires util-linux unshare and permission to create unprivileged user namespaces.
    #[cfg(target_os = "linux")]
    #[must_use]
    pub fn with_isolated_network(mut self) -> Self {
        self.isolate_network = true;
        self
    }
}

/// Inspection output paired with transport measurements needed for Phase 1–2 calibration.
#[derive(Debug, Clone, PartialEq)]
pub struct MeasuredInspection {
    pub result: InspectWorkingCopyResult,
    pub response_frame_bytes: usize,
}

/// Transactional plan output paired with transport measurements.
#[derive(Debug, Clone, PartialEq)]
pub struct MeasuredPlan {
    pub result: ApplyPlanResult,
    pub response_frame_bytes: usize,
}

/// Preview rendering output paired with transport measurements.
#[derive(Debug, Clone, PartialEq)]
pub struct MeasuredPreview {
    pub result: RenderPreviewResult,
    pub response_frame_bytes: usize,
}

/// Export output paired with transport measurements.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeasuredExport {
    pub result: ExportUnitResult,
    pub response_frame_bytes: usize,
}

/// Typed parameters for supervised staged export inside a [`SessionWorkspace`].
#[derive(Debug, Clone)]
pub struct ExportRequest {
    pub working_copy_path: PathBuf,
    pub expected_revision_sha256: String,
    pub format: ExportFormat,
    pub output_path: PathBuf,
    pub page_index: usize,
    pub dpi: Option<f64>,
    pub cdr_version: Option<u16>,
    pub text_as_curves: bool,
}

struct OutgoingFrame {
    encoded: String,
    written: mpsc::Sender<std::io::Result<()>>,
}

enum ReaderEvent {
    Line { text: String, bytes: usize },
    Eof,
    Error(ConnectorError),
}

/// Supervised out-of-process connector session communicating over local stdin/stdout JSON-RPC 2.0.
pub struct ConnectorSession {
    child: Child,
    session_dir: PathBuf,
    stdin: Option<mpsc::Sender<OutgoingFrame>>,
    rx: mpsc::Receiver<ReaderEvent>,
    stderr_log: Arc<Mutex<String>>,
    next_id: u64,
    request_timeout: Duration,
    diagnosis: DiagnoseSessionResult,
    closed: bool,
    economic: bool,
}

impl ConnectorSession {
    /// Spawns a connector binary directly (without shell), enforces a clean headless environment,
    /// and completes the `diagnose_session` handshake within `config.handshake_timeout`.
    ///
    /// # Errors
    ///
    /// Returns explicit [`ConnectorError`] variants for missing binary, spawn failure, timeout,
    /// malformed/oversized frames, mismatched IDs, EOF, or contract incompatibility.
    pub fn connect(binary_path: &Path, config: SessionConfig) -> Result<Self, ConnectorError> {
        Self::spawn_session(binary_path, config, false)
    }

    /// Opt in only for headless connectors that support the economic startup flag.
    pub fn connect_economic(
        binary_path: &Path,
        config: SessionConfig,
    ) -> Result<Self, ConnectorError> {
        Self::spawn_session(binary_path, config, true)
    }

    fn spawn_session(
        binary_path: &Path,
        config: SessionConfig,
        economic: bool,
    ) -> Result<Self, ConnectorError> {
        if !binary_path.is_file() {
            return Err(ConnectorError::BinaryNotFound(binary_path.to_path_buf()));
        }

        let binary_path = fs::canonicalize(binary_path)?;
        let session_dir = fs::canonicalize(&config.session_dir)?;
        #[cfg(target_os = "linux")]
        let mut cmd = if config.isolate_network {
            // unshare execs the binary in place, preserving the worker PID used by telemetry.
            let mut launcher = Command::new("/usr/bin/unshare");
            launcher
                .args(["--user", "--map-current-user", "--net", "--"])
                .arg(&binary_path);
            launcher
        } else {
            Command::new(&binary_path)
        };
        #[cfg(not(target_os = "linux"))]
        let mut cmd = Command::new(&binary_path);
        if economic {
            cmd.arg("--economic");
        }
        cmd.arg("--session-dir")
            .arg(&session_dir)
            .current_dir(&session_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env_clear()
            .env("HOME", &session_dir)
            .env("TMPDIR", &session_dir)
            .env("TEMP", &session_dir)
            .env("TMP", &session_dir)
            .env("NO_COLOR", "1");
        #[cfg(windows)]
        if let Some(root) = std::env::var_os("SystemRoot") {
            cmd.env("SystemRoot", root);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| ConnectorError::SpawnFailed(e.to_string()))?;

        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| ConnectorError::SpawnFailed("child stdin unavailable".to_string()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| ConnectorError::SpawnFailed("child stdout unavailable".to_string()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| ConnectorError::SpawnFailed("child stderr unavailable".to_string()))?;

        // One request at a time. Never block the supervisor on a full pipe or join a
        // reader whose descriptor is held open by a descendant of the worker.
        let (writer, frames) = mpsc::channel::<OutgoingFrame>();
        thread::spawn(move || {
            for frame in frames {
                let sent = stdin
                    .write_all(frame.encoded.as_bytes())
                    .and_then(|_| stdin.flush());
                if frame.written.send(sent).is_err() {
                    break;
                }
            }
        });
        let (tx, rx) = mpsc::sync_channel(1);
        let max_frame_bytes = config.max_frame_bytes;
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                match read_bounded_line(&mut reader, max_frame_bytes) {
                    Ok(Some(text)) => {
                        let bytes = text.len() + 1;
                        if tx.send(ReaderEvent::Line { text, bytes }).is_err() {
                            break;
                        }
                    }
                    Ok(None) => {
                        let _ = tx.send(ReaderEvent::Eof);
                        break;
                    }
                    Err(err) => {
                        let _ = tx.send(ReaderEvent::Error(err));
                        break;
                    }
                }
            }
        });

        let stderr_log = Arc::new(Mutex::new(String::new()));
        let stderr_sink = Arc::clone(&stderr_log);
        thread::spawn(move || {
            let mut limited = stderr.take(MAX_STDERR_BYTES as u64);
            let mut raw = Vec::new();
            let _ = limited.read_to_end(&mut raw);
            let sanitized = sanitize_stderr(&raw);
            if let Ok(mut guard) = stderr_sink.lock() {
                guard.push_str(&sanitized);
            }
        });

        let placeholder_diagnosis = DiagnoseSessionResult {
            session_id: String::new(),
            contract_version: String::new(),
            connector_name: String::new(),
            connector_version: String::new(),
            engine_name: String::new(),
            engine_version: String::new(),
            engine_revision: String::new(),
            session_state: SessionState::Disconnected,
            capabilities: Vec::new(),
        };

        let mut session = Self {
            child,
            session_dir,
            stdin: Some(writer),
            rx,
            stderr_log,
            next_id: 1,
            request_timeout: config.request_timeout,
            diagnosis: placeholder_diagnosis,
            closed: false,
            economic,
        };

        let params = DiagnoseSessionParams {
            client_name: config.client_name,
            client_contract_version: CONTRACT_VERSION.to_string(),
        };

        let (diagnosis, _bytes): (DiagnoseSessionResult, usize) = match session.call_with_timeout(
            METHOD_DIAGNOSE_SESSION,
            serde_json::to_value(params).map_err(|e| {
                ConnectorError::InvalidJsonFrame(format!("serialize handshake params: {e}"))
            })?,
            config.handshake_timeout,
            true,
        ) {
            Ok(res) => res,
            Err(err) => {
                session.terminate_child_best_effort();
                return Err(err);
            }
        };

        if diagnosis.contract_version != CONTRACT_VERSION {
            let actual = diagnosis.contract_version.clone();
            session.terminate_child_best_effort();
            return Err(ConnectorError::IncompatibleContract {
                expected: CONTRACT_VERSION.to_string(),
                actual,
            });
        }

        session.diagnosis = diagnosis;
        Ok(session)
    }

    pub fn diagnosis(&self) -> &DiagnoseSessionResult {
        &self.diagnosis
    }

    /// Returns the OS process ID of the supervised out-of-process connector worker.
    pub fn worker_pid(&self) -> u32 {
        self.child.id()
    }

    /// Samples separated orchestrator and worker RAM/CPU telemetry plus consolidated totals (§4.1).
    pub fn sample_memory_telemetry(&self) -> MemoryTelemetrySnapshot {
        MemoryTelemetrySnapshot::from_samples(
            sample_process_memory(std::process::id()),
            sample_process_memory(self.child.id()),
        )
    }

    /// Sends a minimal `ping` round-trip to measure pure IPC framing/transport overhead (Fase 3).
    ///
    /// # Errors
    ///
    /// Returns [`ConnectorError`] if the session is closed, times out, or echoes a mismatched sequence.
    pub fn ping(&mut self, seq: u64) -> Result<(PingResult, usize), ConnectorError> {
        if self.closed {
            return Err(ConnectorError::SessionClosed);
        }
        let params = PingParams {
            session_id: self.diagnosis.session_id.clone(),
            seq,
        };
        let (result, bytes): (PingResult, usize) = self.call_with_timeout(
            METHOD_PING,
            serde_json::to_value(params).map_err(|e| {
                ConnectorError::InvalidJsonFrame(format!("serialize ping params: {e}"))
            })?,
            self.request_timeout,
            false,
        )?;
        if result.seq != seq {
            return Err(ConnectorError::InvalidJsonFrame(format!(
                "ping sequence mismatch: expected {seq}, got {}",
                result.seq
            )));
        }
        Ok((result, bytes))
    }

    /// Returns sanitized stderr diagnostics captured so far from the connector process.
    pub fn stderr_diagnostics(&self) -> String {
        self.stderr_log
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    /// Requests read-only inspection of the initial verified working copy prepared in `workspace`.
    ///
    /// # Errors
    ///
    /// Returns [`ConnectorError`] if the working copy fails confinement/hash checks, the session
    /// is closed, the worker fails, or the returned revision does not match the expected hash.
    pub fn inspect_working_copy(
        &mut self,
        workspace: &SessionWorkspace,
    ) -> Result<MeasuredInspection, ConnectorError> {
        self.inspect_path(
            workspace,
            workspace.working_copy_path(),
            workspace.master_revision_sha256(),
        )
    }

    /// Requests read-only inspection of any session-confined working copy file at `working_copy_path`.
    ///
    /// # Errors
    ///
    /// Returns [`ConnectorError`] on confinement breach, revision mismatch, closed session, or worker error.
    pub fn inspect_path(
        &mut self,
        workspace: &SessionWorkspace,
        working_copy_path: &Path,
        expected_revision_sha256: &str,
    ) -> Result<MeasuredInspection, ConnectorError> {
        if self.closed {
            return Err(ConnectorError::SessionClosed);
        }
        let verified_path = self.validate_input(workspace, working_copy_path)?;
        let params = InspectWorkingCopyParams {
            session_id: self.diagnosis.session_id.clone(),
            working_copy_path: verified_path.to_string_lossy().into_owned(),
            expected_revision_sha256: expected_revision_sha256.to_string(),
        };
        let (result, response_frame_bytes): (InspectWorkingCopyResult, usize) = self
            .call_with_timeout(
                METHOD_INSPECT_WORKING_COPY,
                serde_json::to_value(params).map_err(|e| {
                    ConnectorError::InvalidJsonFrame(format!("serialize inspect params: {e}"))
                })?,
                self.request_timeout,
                false,
            )?;

        if result.revision_sha256 != expected_revision_sha256 {
            return Err(ConnectorError::RevisionMismatch {
                expected: expected_revision_sha256.to_string(),
                actual: result.revision_sha256,
            });
        }

        Ok(MeasuredInspection {
            result,
            response_frame_bytes,
        })
    }

    /// Executes an atomic plan of operations against a confined working copy inside `workspace`
    /// and verifies the resulting staged working copy hash on disk.
    ///
    /// # Errors
    ///
    /// Returns [`ConnectorError`] on confinement breach, worker refusal/rollback, or disk hash mismatch.
    pub fn apply_plan(
        &mut self,
        workspace: &SessionWorkspace,
        working_copy_path: &Path,
        expected_revision_sha256: &str,
        operations: Vec<PlanOperation>,
        output_path: Option<&Path>,
    ) -> Result<MeasuredPlan, ConnectorError> {
        if self.closed {
            return Err(ConnectorError::SessionClosed);
        }
        let verified_input = self.validate_input(workspace, working_copy_path)?;
        let verified_output = match output_path {
            Some(path) => Some(
                workspace
                    .validate_staging_output(path)?
                    .to_string_lossy()
                    .into_owned(),
            ),
            None => None,
        };
        let params = ApplyPlanParams {
            session_id: self.diagnosis.session_id.clone(),
            working_copy_path: verified_input.to_string_lossy().into_owned(),
            expected_revision_sha256: expected_revision_sha256.to_string(),
            operations,
            output_path: verified_output,
        };
        let (result, response_frame_bytes): (ApplyPlanResult, usize) = self.call_with_timeout(
            METHOD_APPLY_PLAN,
            serde_json::to_value(&params).map_err(|e| {
                ConnectorError::InvalidJsonFrame(format!("serialize apply_plan params: {e}"))
            })?,
            self.request_timeout,
            false,
        )?;
        self.verify_artifact(
            workspace,
            METHOD_APPLY_PLAN,
            &result.session_id,
            &result.working_copy_path,
            params.output_path.as_deref(),
            &result.revision_sha256,
        )?;

        Ok(MeasuredPlan {
            result,
            response_frame_bytes,
        })
    }

    /// Renders a calibrated PNG preview of a page into a session-confined staging file and
    /// verifies the resulting PNG SHA-256 on disk.
    ///
    /// # Errors
    ///
    /// Returns [`ConnectorError`] on confinement breach, render failure, or disk hash mismatch.
    pub fn render_preview(
        &mut self,
        workspace: &SessionWorkspace,
        working_copy_path: &Path,
        expected_revision_sha256: &str,
        page_index: usize,
        dpi: f64,
        output_path: &Path,
    ) -> Result<MeasuredPreview, ConnectorError> {
        if self.closed {
            return Err(ConnectorError::SessionClosed);
        }
        let verified_input = self.validate_input(workspace, working_copy_path)?;
        let verified_output = workspace.validate_staging_output(output_path)?;
        let params = RenderPreviewParams {
            session_id: self.diagnosis.session_id.clone(),
            working_copy_path: verified_input.to_string_lossy().into_owned(),
            expected_revision_sha256: expected_revision_sha256.to_string(),
            page_index,
            dpi,
            output_path: verified_output.to_string_lossy().into_owned(),
        };
        let (result, response_frame_bytes): (RenderPreviewResult, usize) = self.call_with_timeout(
            METHOD_RENDER_PREVIEW,
            serde_json::to_value(&params).map_err(|e| {
                ConnectorError::InvalidJsonFrame(format!("serialize render_preview params: {e}"))
            })?,
            self.request_timeout,
            false,
        )?;
        self.verify_artifact(
            workspace,
            METHOD_RENDER_PREVIEW,
            &result.session_id,
            &result.output_path,
            Some(params.output_path.as_str()),
            &result.output_sha256,
        )?;

        Ok(MeasuredPreview {
            result,
            response_frame_bytes,
        })
    }

    /// Exports a working copy into a session-confined staging artifact and verifies its SHA-256 on disk.
    ///
    /// # Errors
    ///
    /// Returns [`ConnectorError`] on confinement breach, export failure, or disk hash mismatch.
    pub fn export_unit(
        &mut self,
        workspace: &SessionWorkspace,
        request: ExportRequest,
    ) -> Result<MeasuredExport, ConnectorError> {
        if self.closed {
            return Err(ConnectorError::SessionClosed);
        }
        let verified_input = self.validate_input(workspace, &request.working_copy_path)?;
        let verified_output = workspace.validate_staging_output(&request.output_path)?;
        let params = ExportUnitParams {
            session_id: self.diagnosis.session_id.clone(),
            working_copy_path: verified_input.to_string_lossy().into_owned(),
            expected_revision_sha256: request.expected_revision_sha256,
            format: request.format,
            output_path: verified_output.to_string_lossy().into_owned(),
            page_index: request.page_index,
            dpi: request.dpi,
            cdr_version: request.cdr_version,
            text_as_curves: request.text_as_curves,
        };
        let (result, response_frame_bytes): (ExportUnitResult, usize) = self.call_with_timeout(
            METHOD_EXPORT_UNIT,
            serde_json::to_value(&params).map_err(|e| {
                ConnectorError::InvalidJsonFrame(format!("serialize export_unit params: {e}"))
            })?,
            self.request_timeout,
            false,
        )?;
        self.verify_artifact(
            workspace,
            METHOD_EXPORT_UNIT,
            &result.session_id,
            &result.output_path,
            Some(params.output_path.as_str()),
            &result.output_sha256,
        )?;

        Ok(MeasuredExport {
            result,
            response_frame_bytes,
        })
    }

    /// Gracefully closes the connector session, closes stdin, and waits for process exit.
    ///
    /// # Errors
    ///
    /// Returns [`ConnectorError`] if the close handshake fails or times out.
    pub fn close(mut self) -> Result<CloseSessionResult, ConnectorError> {
        if self.closed {
            return Err(ConnectorError::SessionClosed);
        }
        let params = CloseSessionParams {
            session_id: self.diagnosis.session_id.clone(),
        };
        let (result, _): (CloseSessionResult, usize) = self.call_with_timeout(
            METHOD_CLOSE_SESSION,
            serde_json::to_value(params).map_err(|e| {
                ConnectorError::InvalidJsonFrame(format!("serialize close params: {e}"))
            })?,
            self.request_timeout,
            false,
        )?;
        self.closed = true;
        self.wait_or_terminate();
        Ok(result)
    }

    fn validate_input(
        &self,
        workspace: &SessionWorkspace,
        path: &Path,
    ) -> Result<PathBuf, ConnectorError> {
        if self.session_dir != workspace.session_dir() {
            return Err(ConnectorError::MasterSecurityViolation(
                "workspace does not belong to this session".into(),
            ));
        }
        workspace.validate_worker_path(path)
    }

    fn verify_artifact(
        &mut self,
        workspace: &SessionWorkspace,
        method: &str,
        session_id: &str,
        path: &str,
        expected_path: Option<&str>,
        hash: &str,
    ) -> Result<(), ConnectorError> {
        let verify = || {
            let saved = workspace.validate_worker_path(Path::new(path))?;
            if self.diagnosis.session_id != session_id
                || expected_path.is_some_and(|p| Path::new(p) != saved)
            {
                return Err(ConnectorError::InvalidJsonFrame(
                    "unexpected session or artifact path".into(),
                ));
            }
            let actual = file_sha256(&saved)?;
            if actual != hash {
                return Err(ConnectorError::RevisionMismatch {
                    expected: hash.into(),
                    actual,
                });
            }
            Ok(())
        };
        verify().map_err(|source| {
            self.closed = true;
            self.wait_or_terminate();
            ConnectorError::Indeterminate {
                method: method.into(),
                source: Box::new(source),
            }
        })
    }

    fn call_with_timeout<T: DeserializeOwned>(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
        is_handshake: bool,
    ) -> Result<(T, usize), ConnectorError> {
        if self.economic
            && matches!(
                method,
                METHOD_APPLY_PLAN | METHOD_RENDER_PREVIEW | METHOD_EXPORT_UNIT
            )
            && crate::economy::Economy::critical(crate::economy::Economy::available_pct())
        {
            // No frame was sent. Read-only diagnostics and graceful close remain available.
            return Err(ConnectorError::MemoryPressure);
        }
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);

        let request = JsonRpcRequest::new(id, method, params);
        let mut encoded = serde_json::to_string(&request)
            .map_err(|e| ConnectorError::InvalidJsonFrame(format!("encode request: {e}")))?;
        encoded.push('\n');

        let result = self.exchange(id, encoded, timeout, is_handshake);
        match result {
            Ok(_) | Err(ConnectorError::RemoteError { .. }) => result,
            Err(err) if is_handshake => Err(err),
            Err(err) => {
                // A late reply must never be consumed by the next operation.
                self.closed = true;
                self.wait_or_terminate();
                if matches!(
                    method,
                    METHOD_APPLY_PLAN | METHOD_RENDER_PREVIEW | METHOD_EXPORT_UNIT
                ) {
                    Err(ConnectorError::Indeterminate {
                        method: method.to_owned(),
                        source: Box::new(err),
                    })
                } else {
                    Err(err)
                }
            }
        }
    }

    fn exchange<T: DeserializeOwned>(
        &mut self,
        id: u64,
        encoded: String,
        timeout: Duration,
        is_handshake: bool,
    ) -> Result<(T, usize), ConnectorError> {
        let started = Instant::now();
        let receive_error = |err| match err {
            mpsc::RecvTimeoutError::Disconnected => ConnectorError::UnexpectedEof,
            mpsc::RecvTimeoutError::Timeout if is_handshake => {
                ConnectorError::HandshakeTimeout(timeout)
            }
            mpsc::RecvTimeoutError::Timeout => ConnectorError::RequestTimeout(timeout),
        };
        let stdin = self.stdin.as_ref().ok_or(ConnectorError::SessionClosed)?;
        let (written, ack) = mpsc::channel();
        stdin
            .send(OutgoingFrame { encoded, written })
            .map_err(|_| ConnectorError::UnexpectedEof)?;
        let send_result = ack.recv_timeout(timeout).map_err(receive_error)?;
        // A child can emit malformed diagnostics on stdout and exit before reading the
        // request. Preserve the framing error independently of pipe scheduling, but
        // never accept a result if the request was not delivered.
        let broken_pipe = match send_result {
            Ok(()) => false,
            Err(err) if err.kind() == std::io::ErrorKind::BrokenPipe => true,
            Err(err) => return Err(ConnectorError::Io(err)),
        };

        let remaining = timeout.saturating_sub(started.elapsed());
        let (line, bytes) = match self.rx.recv_timeout(remaining).map_err(receive_error)? {
            ReaderEvent::Line { text, bytes } => (text, bytes),
            ReaderEvent::Eof => return Err(ConnectorError::UnexpectedEof),
            ReaderEvent::Error(err) => return Err(err),
        };

        let response: JsonRpcResponse = serde_json::from_str(&line)
            .map_err(|e| ConnectorError::InvalidJsonFrame(e.to_string()))?;

        if broken_pipe {
            return Err(ConnectorError::UnexpectedEof);
        }
        if response.jsonrpc != "2.0" {
            return Err(ConnectorError::InvalidJsonFrame(format!(
                "unexpected jsonrpc version: {}",
                response.jsonrpc
            )));
        }
        if response.id != id {
            return Err(ConnectorError::MismatchedResponseId {
                expected: id,
                actual: response.id,
            });
        }
        if response.error.is_some() && response.result.is_some() {
            return Err(ConnectorError::InvalidJsonFrame(
                "ambiguous response with result and error".into(),
            ));
        }
        if let Some(err) = response.error {
            return Err(ConnectorError::RemoteError {
                code: err.code,
                message: err.message,
            });
        }
        let result_value = response.result.ok_or_else(|| {
            ConnectorError::InvalidJsonFrame("missing result field in response".to_string())
        })?;
        if !is_handshake && result_value["session_id"].as_str() != Some(&self.diagnosis.session_id)
        {
            return Err(ConnectorError::InvalidJsonFrame(
                "unexpected session id".into(),
            ));
        }
        let parsed: T = serde_json::from_value(result_value)
            .map_err(|e| ConnectorError::InvalidJsonFrame(format!("invalid result schema: {e}")))?;
        Ok((parsed, bytes))
    }

    fn wait_or_terminate(&mut self) {
        let _ = self.stdin.take();
        let deadline = Instant::now() + SHUTDOWN_GRACE_TIMEOUT;
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(20));
                }
                _ => {
                    // Last-resort termination of a hung headless worker after grace timeout.
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    break;
                }
            }
        }
    }

    fn terminate_child_best_effort(&mut self) {
        self.closed = true;
        let _ = self.stdin.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl std::fmt::Debug for ConnectorSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectorSession")
            .field("session_id", &self.diagnosis.session_id)
            .field("connector_name", &self.diagnosis.connector_name)
            .field("closed", &self.closed)
            .finish()
    }
}

impl Drop for ConnectorSession {
    fn drop(&mut self) {
        if !self.closed {
            self.wait_or_terminate();
        }
    }
}

fn sanitize_stderr(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    text.chars()
        .filter(|&c| c == '\n' || c == '\t' || !c.is_control())
        .collect()
}
