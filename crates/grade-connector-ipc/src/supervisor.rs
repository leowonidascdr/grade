use std::fs;
use std::io::{BufReader, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, mpsc};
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
const STDERR_FLUSH_WAIT_TIMEOUT: Duration = Duration::from_millis(100);
const TRUNCATION_SUFFIX: &str = "\n… [log truncado]";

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
    stderr_eof: Arc<(Mutex<bool>, Condvar)>,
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
        Self::spawn_session(binary_path, config, false).map_err(|(err, _)| err)
    }

    /// Same as [`Self::connect`], additionally returning sanitized `stderr` diagnostics captured
    /// before handshake failure.
    ///
    /// # Errors
    ///
    /// Returns `(ConnectorError, sanitized_stderr)` on failure.
    pub fn connect_with_diagnostics(
        binary_path: &Path,
        config: SessionConfig,
    ) -> Result<Self, (ConnectorError, String)> {
        Self::spawn_session(binary_path, config, false)
    }

    /// Opt in only for headless connectors that support the economic startup flag.
    ///
    /// # Errors
    ///
    /// Returns explicit [`ConnectorError`] variants on spawn or handshake failure.
    pub fn connect_economic(
        binary_path: &Path,
        config: SessionConfig,
    ) -> Result<Self, ConnectorError> {
        Self::spawn_session(binary_path, config, true).map_err(|(err, _)| err)
    }

    fn spawn_session(
        binary_path: &Path,
        config: SessionConfig,
        economic: bool,
    ) -> Result<Self, (ConnectorError, String)> {
        if !binary_path.is_file() {
            return Err((
                ConnectorError::BinaryNotFound(binary_path.to_path_buf()),
                String::new(),
            ));
        }

        let binary_path =
            fs::canonicalize(binary_path).map_err(|e| (ConnectorError::Io(e), String::new()))?;
        let session_dir = fs::canonicalize(&config.session_dir)
            .map_err(|e| (ConnectorError::Io(e), String::new()))?;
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
            .map_err(|e| (ConnectorError::SpawnFailed(e.to_string()), String::new()))?;

        let mut stdin = child.stdin.take().ok_or_else(|| {
            (
                ConnectorError::SpawnFailed("child stdin unavailable".to_string()),
                String::new(),
            )
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            (
                ConnectorError::SpawnFailed("child stdout unavailable".to_string()),
                String::new(),
            )
        })?;
        let mut stderr = child.stderr.take().ok_or_else(|| {
            (
                ConnectorError::SpawnFailed("child stderr unavailable".to_string()),
                String::new(),
            )
        })?;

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
        let stderr_eof = Arc::new((Mutex::new(false), Condvar::new()));
        let stderr_sink = Arc::clone(&stderr_log);
        let stderr_eof_signal = Arc::clone(&stderr_eof);
        thread::spawn(move || {
            let mut sanitizer = StreamingDiagnosticSanitizer::new(MAX_STDERR_BYTES);
            let mut chunk = [0u8; 1024];
            loop {
                match stderr.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        // Continue draining pipe even after truncation so a verbose worker
                        // never dies from SIGPIPE / EPIPE on stderr writes.
                        if let Some(delta) = sanitizer.push_bytes(&chunk[..n])
                            && !delta.is_empty()
                            && let Ok(mut guard) = stderr_sink.lock()
                        {
                            guard.push_str(&delta);
                        }
                    }
                    Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            if let Some(tail) = sanitizer.finish()
                && !tail.is_empty()
                && let Ok(mut guard) = stderr_sink.lock()
            {
                guard.push_str(&tail);
            }
            let (lock, cvar) = &*stderr_eof_signal;
            if let Ok(mut done) = lock.lock() {
                *done = true;
                cvar.notify_all();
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
            stderr_eof,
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

        let encoded_params = serde_json::to_value(params).map_err(|e| {
            session.terminate_child_best_effort();
            (
                ConnectorError::InvalidJsonFrame(format!("serialize handshake params: {e}")),
                session.stderr_diagnostics(),
            )
        })?;

        let (diagnosis, _bytes): (DiagnoseSessionResult, usize) = match session.call_with_timeout(
            METHOD_DIAGNOSE_SESSION,
            encoded_params,
            config.handshake_timeout,
            true,
        ) {
            Ok(res) => res,
            Err(err) => {
                session.terminate_child_best_effort();
                return Err((err, session.stderr_diagnostics()));
            }
        };

        if diagnosis.contract_version != CONTRACT_VERSION {
            let actual = diagnosis.contract_version.clone();
            session.terminate_child_best_effort();
            return Err((
                ConnectorError::IncompatibleContract {
                    expected: CONTRACT_VERSION.to_string(),
                    actual,
                },
                session.stderr_diagnostics(),
            ));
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
    pub fn close(self) -> Result<CloseSessionResult, ConnectorError> {
        self.close_with_diagnostics()
            .map(|(res, _)| res)
            .map_err(|(err, _)| err)
    }

    /// Same as [`Self::close`], also returning final flushed sanitized `stderr` diagnostics.
    ///
    /// # Errors
    ///
    /// Returns `(ConnectorError, sanitized_stderr)` if the close handshake fails or times out.
    pub fn close_with_diagnostics(
        mut self,
    ) -> Result<(CloseSessionResult, String), (ConnectorError, String)> {
        if self.closed {
            return Err((ConnectorError::SessionClosed, self.stderr_diagnostics()));
        }
        let params = CloseSessionParams {
            session_id: self.diagnosis.session_id.clone(),
        };
        let encoded = serde_json::to_value(params).map_err(|e| {
            (
                ConnectorError::InvalidJsonFrame(format!("serialize close params: {e}")),
                self.stderr_diagnostics(),
            )
        })?;
        let (result, _): (CloseSessionResult, usize) = match self.call_with_timeout(
            METHOD_CLOSE_SESSION,
            encoded,
            self.request_timeout,
            false,
        ) {
            Ok(res) => res,
            Err(err) => {
                self.closed = true;
                self.wait_or_terminate();
                return Err((err, self.stderr_diagnostics()));
            }
        };
        self.closed = true;
        self.wait_or_terminate();
        Ok((result, self.stderr_diagnostics()))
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
        self.wait_stderr_flush(STDERR_FLUSH_WAIT_TIMEOUT);
    }

    fn terminate_child_best_effort(&mut self) {
        self.closed = true;
        let _ = self.stdin.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.wait_stderr_flush(STDERR_FLUSH_WAIT_TIMEOUT);
    }

    fn wait_stderr_flush(&self, timeout: Duration) {
        let (lock, cvar) = &*self.stderr_eof;
        let deadline = Instant::now() + timeout;
        let Ok(mut done) = lock.lock() else {
            return;
        };
        while !*done {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let Ok((next, wait_res)) = cvar.wait_timeout(done, remaining) else {
                break;
            };
            done = next;
            if wait_res.timed_out() {
                break;
            }
        }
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

/// Sanitizes untrusted connector diagnostic text by stripping ANSI CSI/OSC/DCS/PM/APC escape
/// sequences, C1 controls, Unicode Bidi spoofing characters, and unsafe control characters while
/// capping output idempotently at `max_bytes` bytes (`f(f(x)) == f(x)`).
#[must_use]
pub fn sanitize_diagnostic_text(raw: &str, max_bytes: usize) -> String {
    if max_bytes == 0 {
        return String::new();
    }
    let probe_limit = max_bytes.saturating_add(1);
    let mut sanitizer = StreamingDiagnosticSanitizer::new_unmarked(probe_limit);
    let mut out = sanitizer.push_bytes(raw.as_bytes()).unwrap_or_default();
    if let Some(tail) = sanitizer.finish() {
        out.push_str(&tail);
    }
    if out.len() <= max_bytes && !sanitizer.truncated {
        return out;
    }
    if max_bytes < TRUNCATION_SUFFIX.len() {
        let mut end = max_bytes;
        while end > 0 && !out.is_char_boundary(end) {
            end -= 1;
        }
        out.truncate(end);
        return out;
    }
    let mut cut = max_bytes - TRUNCATION_SUFFIX.len();
    while cut > 0 && !out.is_char_boundary(cut) {
        cut -= 1;
    }
    out.truncate(cut);
    out.push_str(TRUNCATION_SUFFIX);
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EscapeState {
    Normal,
    Esc,
    Csi { len: usize },
    StringSeq { esc_seen: bool, len: usize },
}

struct StreamingDiagnosticSanitizer {
    max_bytes: usize,
    content_budget: usize,
    append_suffix: bool,
    emitted_bytes: usize,
    truncated: bool,
    escape_state: EscapeState,
    utf8_tail: Vec<u8>,
}

impl StreamingDiagnosticSanitizer {
    fn new(max_bytes: usize) -> Self {
        let content_budget = max_bytes.saturating_sub(TRUNCATION_SUFFIX.len());
        Self {
            max_bytes,
            content_budget,
            append_suffix: true,
            emitted_bytes: 0,
            truncated: false,
            escape_state: EscapeState::Normal,
            utf8_tail: Vec::with_capacity(4),
        }
    }

    fn new_unmarked(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            content_budget: max_bytes,
            append_suffix: false,
            emitted_bytes: 0,
            truncated: false,
            escape_state: EscapeState::Normal,
            utf8_tail: Vec::with_capacity(4),
        }
    }

    fn push_bytes(&mut self, bytes: &[u8]) -> Option<String> {
        if self.truncated || self.max_bytes == 0 {
            return None;
        }
        let mut combined;
        let slice = if self.utf8_tail.is_empty() {
            bytes
        } else {
            combined = Vec::with_capacity(self.utf8_tail.len() + bytes.len());
            combined.extend_from_slice(&self.utf8_tail);
            combined.extend_from_slice(bytes);
            self.utf8_tail.clear();
            combined.as_slice()
        };

        let mut delta = String::new();
        let mut rest = slice;
        while !rest.is_empty() && !self.truncated {
            match std::str::from_utf8(rest) {
                Ok(valid) => {
                    self.push_str_into(valid, &mut delta);
                    break;
                }
                Err(err) => {
                    let valid_up_to = err.valid_up_to();
                    if valid_up_to > 0
                        && let Ok(valid) = std::str::from_utf8(&rest[..valid_up_to])
                    {
                        self.push_str_into(valid, &mut delta);
                    }
                    if let Some(bad_len) = err.error_len() {
                        self.push_char('\u{FFFD}', &mut delta);
                        rest = &rest[valid_up_to + bad_len..];
                    } else {
                        self.utf8_tail.extend_from_slice(&rest[valid_up_to..]);
                        break;
                    }
                }
            }
        }
        Some(delta)
    }

    fn finish(&mut self) -> Option<String> {
        if self.truncated || self.utf8_tail.is_empty() {
            return None;
        }
        self.utf8_tail.clear();
        let mut delta = String::new();
        self.push_char('\u{FFFD}', &mut delta);
        Some(delta)
    }

    fn push_str_into(&mut self, s: &str, out: &mut String) {
        for ch in s.chars() {
            if self.truncated {
                break;
            }
            self.push_char(ch, out);
        }
    }

    fn push_char(&mut self, ch: char, out: &mut String) {
        match self.escape_state {
            EscapeState::Normal => self.handle_normal(ch, out),
            EscapeState::Esc => match ch {
                '[' => self.escape_state = EscapeState::Csi { len: 0 },
                ']' | 'P' | '^' | '_' => {
                    self.escape_state = EscapeState::StringSeq {
                        esc_seen: false,
                        len: 0,
                    };
                }
                '\n' => {
                    self.escape_state = EscapeState::Normal;
                    self.emit_char('\n', out);
                }
                _ => self.escape_state = EscapeState::Normal,
            },
            EscapeState::Csi { len } => {
                // ECMA-48 CSI parameter/intermediate bytes are strictly 0x20..=0x3F.
                if (' '..='?').contains(&ch) && len < 64 {
                    self.escape_state = EscapeState::Csi { len: len + 1 };
                } else if ('@'..='~').contains(&ch) {
                    // Valid CSI final byte consumed.
                    self.escape_state = EscapeState::Normal;
                } else {
                    // Unterminated/malformed CSI: abort without swallowing this char.
                    self.escape_state = EscapeState::Normal;
                    self.handle_normal(ch, out);
                }
            }
            EscapeState::StringSeq { esc_seen, len } => {
                if ch == '\x07' || ch == '\u{009C}' || (esc_seen && ch == '\\') {
                    self.escape_state = EscapeState::Normal;
                } else if ch == '\n' {
                    // Unterminated OSC/DCS/PM/APC: abort at newline so remaining logs survive.
                    self.escape_state = EscapeState::Normal;
                    self.emit_char('\n', out);
                } else if ch == '\x1b' {
                    self.escape_state = EscapeState::StringSeq {
                        esc_seen: true,
                        len: len + 1,
                    };
                } else if len >= 256 {
                    self.escape_state = EscapeState::Normal;
                } else {
                    self.escape_state = EscapeState::StringSeq {
                        esc_seen: false,
                        len: len + 1,
                    };
                }
            }
        }
    }

    fn handle_normal(&mut self, ch: char, out: &mut String) {
        match ch {
            '\x1b' => self.escape_state = EscapeState::Esc,
            '\u{009B}' => self.escape_state = EscapeState::Csi { len: 0 },
            '\u{0090}' | '\u{009D}' | '\u{009E}' | '\u{009F}' => {
                self.escape_state = EscapeState::StringSeq {
                    esc_seen: false,
                    len: 0,
                };
            }
            c if is_bidi_control(c) => {}
            '\n' | '\t' => self.emit_char(ch, out),
            c if !c.is_control() => self.emit_char(c, out),
            _ => {}
        }
    }

    fn emit_char(&mut self, ch: char, out: &mut String) {
        let len = ch.len_utf8();
        if self.emitted_bytes + len > self.content_budget {
            if !self.append_suffix {
                self.truncated = true;
                return;
            }
            if self.emitted_bytes + len <= self.max_bytes
                && self.max_bytes < TRUNCATION_SUFFIX.len()
            {
                out.push(ch);
                self.emitted_bytes += len;
                return;
            }
            self.truncated = true;
            if self.emitted_bytes + TRUNCATION_SUFFIX.len() <= self.max_bytes {
                out.push_str(TRUNCATION_SUFFIX);
                self.emitted_bytes += TRUNCATION_SUFFIX.len();
            }
            return;
        }
        out.push(ch);
        self.emitted_bytes += len;
    }
}

fn is_bidi_control(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
    )
}
