use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::protocol::{
    CONTRACT_VERSION, CloseSessionParams, CloseSessionResult, DiagnoseSessionParams,
    DiagnoseSessionResult, InspectWorkingCopyParams, InspectWorkingCopyResult, JsonRpcRequest,
    JsonRpcResponse, METHOD_CLOSE_SESSION, METHOD_DIAGNOSE_SESSION, METHOD_INSPECT_WORKING_COPY,
    SessionState, read_bounded_line,
};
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
}

impl SessionConfig {
    pub fn new(session_dir: PathBuf) -> Self {
        Self {
            session_dir,
            client_name: "grade-supervisor".to_string(),
            handshake_timeout: DEFAULT_HANDSHAKE_TIMEOUT,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            max_frame_bytes: DEFAULT_MAX_FRAME_BYTES,
        }
    }
}

/// Inspection output paired with transport measurements needed for Phase 1 calibration.
#[derive(Debug, Clone, PartialEq)]
pub struct MeasuredInspection {
    pub result: InspectWorkingCopyResult,
    pub response_frame_bytes: usize,
}

enum ReaderEvent {
    Line { text: String, bytes: usize },
    Eof,
    Error(ConnectorError),
}

/// Supervised out-of-process connector session communicating over local stdin/stdout JSON-RPC 2.0.
pub struct ConnectorSession {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: mpsc::Receiver<ReaderEvent>,
    stdout_thread: Option<JoinHandle<()>>,
    stderr_thread: Option<JoinHandle<()>>,
    stderr_log: Arc<Mutex<String>>,
    next_id: u64,
    request_timeout: Duration,
    diagnosis: DiagnoseSessionResult,
    closed: bool,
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
        if !binary_path.is_file() {
            return Err(ConnectorError::BinaryNotFound(binary_path.to_path_buf()));
        }

        let mut cmd = Command::new(binary_path);
        cmd.arg("--session-dir")
            .arg(&config.session_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("WAYLAND_SOCKET")
            .env_remove("HTTP_PROXY")
            .env_remove("HTTPS_PROXY")
            .env_remove("ALL_PROXY")
            .env_remove("http_proxy")
            .env_remove("https_proxy")
            .env_remove("all_proxy")
            .env("NO_COLOR", "1");

        let mut child = cmd
            .spawn()
            .map_err(|e| ConnectorError::SpawnFailed(e.to_string()))?;

        let stdin = child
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

        let (tx, rx) = mpsc::channel();
        let max_frame_bytes = config.max_frame_bytes;
        let stdout_thread = thread::spawn(move || {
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
        let stderr_thread = thread::spawn(move || {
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
            stdin: Some(stdin),
            rx,
            stdout_thread: Some(stdout_thread),
            stderr_thread: Some(stderr_thread),
            stderr_log,
            next_id: 1,
            request_timeout: config.request_timeout,
            diagnosis: placeholder_diagnosis,
            closed: false,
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

    /// Returns sanitized stderr diagnostics captured so far from the connector process.
    pub fn stderr_diagnostics(&self) -> String {
        self.stderr_log
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    /// Requests read-only inspection of the verified working copy prepared in `workspace`.
    ///
    /// # Errors
    ///
    /// Returns [`ConnectorError`] if the working copy fails confinement/hash checks, the session
    /// is closed, the worker fails, or the returned revision does not match the expected hash.
    pub fn inspect_working_copy(
        &mut self,
        workspace: &SessionWorkspace,
    ) -> Result<MeasuredInspection, ConnectorError> {
        if self.closed {
            return Err(ConnectorError::SessionClosed);
        }
        let verified_path = workspace.validate_worker_path(workspace.working_copy_path())?;
        let params = InspectWorkingCopyParams {
            session_id: self.diagnosis.session_id.clone(),
            working_copy_path: verified_path.to_string_lossy().into_owned(),
            expected_revision_sha256: workspace.master_revision_sha256().to_string(),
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

        if result.revision_sha256 != workspace.master_revision_sha256() {
            return Err(ConnectorError::RevisionMismatch {
                expected: workspace.master_revision_sha256().to_string(),
                actual: result.revision_sha256,
            });
        }

        Ok(MeasuredInspection {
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

    fn call_with_timeout<T: DeserializeOwned>(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
        is_handshake: bool,
    ) -> Result<(T, usize), ConnectorError> {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);

        let request = JsonRpcRequest::new(id, method, params);
        let mut encoded = serde_json::to_string(&request)
            .map_err(|e| ConnectorError::InvalidJsonFrame(format!("encode request: {e}")))?;
        encoded.push('\n');

        let stdin = self.stdin.as_mut().ok_or(ConnectorError::SessionClosed)?;
        stdin.write_all(encoded.as_bytes())?;
        stdin.flush()?;

        let (line, bytes) = match self.rx.recv_timeout(timeout) {
            Ok(ReaderEvent::Line { text, bytes }) => (text, bytes),
            Ok(ReaderEvent::Eof) => return Err(ConnectorError::UnexpectedEof),
            Ok(ReaderEvent::Error(err)) => return Err(err),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                self.closed = true;
                return Err(if is_handshake {
                    ConnectorError::HandshakeTimeout(timeout)
                } else {
                    ConnectorError::RequestTimeout(timeout)
                });
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(ConnectorError::UnexpectedEof),
        };

        let response: JsonRpcResponse = serde_json::from_str(&line)
            .map_err(|e| ConnectorError::InvalidJsonFrame(e.to_string()))?;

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
        if let Some(err) = response.error {
            return Err(ConnectorError::RemoteError {
                code: err.code,
                message: err.message,
            });
        }
        let result_value = response.result.ok_or_else(|| {
            ConnectorError::InvalidJsonFrame("missing result field in response".to_string())
        })?;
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
        if let Some(handle) = self.stdout_thread.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.stderr_thread.take() {
            let _ = handle.join();
        }
    }

    fn terminate_child_best_effort(&mut self) {
        self.closed = true;
        let _ = self.stdin.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
        // Detach reader threads on forced abort so a leaked grandchild pipe cannot block shutdown.
        let _ = self.stdout_thread.take();
        let _ = self.stderr_thread.take();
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
