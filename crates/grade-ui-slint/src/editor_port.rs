#![forbid(unsafe_code)]
//! Hexagonal port and real out-of-process IPC adapter for vector editor diagnostics (`UI-02`).
//!
//! Keeps `grade-ui-slint` strictly isolated from editor engines (no direct dependency on
//! TraceDraw crates); all communication with `grade-connector-tracedraw` happens over
//! bounded local JSON-RPC 2.0 via `grade-connector-ipc::ConnectorSession`.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use grade_connector_ipc::{
    CONTRACT_VERSION, ConnectorError, ConnectorSession, DiagnoseSessionResult, SessionConfig,
    SessionState, sanitize_diagnostic_text as ipc_sanitize_diagnostic_text,
};

/// Environment variable allowing an explicit absolute path to the `grade-connector-tracedraw` worker binary.
pub const TRACEDRAW_CONNECTOR_BIN_ENV: &str = "GRADE_TRACEDRAW_CONNECTOR_BIN";

/// Maximum byte length of sanitized diagnostic logs projected into the UI.
pub const MAX_DIAGNOSTIC_LOG_BYTES: usize = 16 * 1024;

const MAX_SHORT_FIELD_BYTES: usize = 256;
const MAX_TEMP_DIR_ATTEMPTS: u32 = 32;

static SESSION_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

/// Official editor priority order established by Amendment 1.1 (`PLG-01`, `ADR-0002 v2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorKind {
    TraceDraw,
    CorelDraw,
    AdobeIllustrator,
}

impl EditorKind {
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::TraceDraw => "TraceDraw",
            Self::CorelDraw => "CorelDRAW",
            Self::AdobeIllustrator => "Adobe Illustrator",
        }
    }

    #[must_use]
    pub const fn has_integrated_connector(self) -> bool {
        matches!(self, Self::TraceDraw)
    }

    #[must_use]
    pub const fn unavailable_explanation(self) -> &'static str {
        match self {
            Self::TraceDraw => {
                "O executável local do conector TraceDraw (grade-connector-tracedraw) não foi encontrado."
            }
            Self::CorelDraw => {
                "CorelDRAW ocupa a 2.ª prioridade oficial (Emenda 1.1), mas seu conector real ainda não está integrado neste marco. Use TraceDraw ou ative o Modo Simulação."
            }
            Self::AdobeIllustrator => {
                "Adobe Illustrator ocupa a 3.ª prioridade (expansão planejada, Emenda 1.1) e ainda não possui conector integrado. Use TraceDraw ou ative o Modo Simulação."
            }
        }
    }
}

/// Successful diagnostic handshake against an out-of-process editor connector.
#[derive(Debug, Clone)]
pub struct EditorConnectSuccess {
    pub diagnosis: DiagnoseSessionResult,
    pub stderr_log: String,
    pub binary_display: String,
}

/// Explicit failure taxonomy for connection attempts (`PLG-01`, `D07`).
#[derive(Debug, Clone)]
pub enum EditorConnectFailure {
    Unavailable {
        message: String,
        recovery_hint: String,
        stderr_log: String,
    },
    Incompatible {
        expected_contract: String,
        actual_contract: String,
        message: String,
        stderr_log: String,
    },
    TransportFailed {
        step: String,
        message: String,
        stderr_log: String,
    },
}

/// Result of a live IPC round-trip `ping` probe (`PLG-01`, `PLG-04`).
#[derive(Debug, Clone)]
pub struct EditorPingSuccess {
    pub seq: u64,
    pub latency_ms: f64,
    pub response_frame_bytes: usize,
    pub stderr_log: String,
}

/// Explicit session failure recorded with last known step (`PLG-04`).
#[derive(Debug, Clone)]
pub struct EditorSessionFailure {
    pub step: String,
    pub message: String,
    pub stderr_log: String,
}

/// Hexagonal port executed exclusively on the background editor worker thread (§7.3).
pub trait EditorDiagnosticPort: Send + 'static {
    /// Connects to the requested editor and runs the `diagnose_session` handshake.
    ///
    /// # Errors
    ///
    /// Returns an explicit [`EditorConnectFailure`] if the editor connector is unavailable,
    /// contract-incompatible, or fails transport/handshake checks.
    fn connect(&mut self, editor: EditorKind)
    -> Result<EditorConnectSuccess, EditorConnectFailure>;

    /// Probes liveness of the active connector session via `ping`.
    ///
    /// # Errors
    ///
    /// Returns [`EditorSessionFailure`] when the session drops or fails to respond (`PLG-04`).
    fn ping(&mut self) -> Result<EditorPingSuccess, EditorSessionFailure>;

    /// Cooperatively closes any active session and returns sanitized `stderr` diagnostics.
    ///
    /// # Errors
    ///
    /// Returns [`EditorSessionFailure`] if graceful close fails before process teardown.
    fn disconnect(&mut self) -> Result<String, EditorSessionFailure>;

    /// Reports whether the port currently holds an active real connector session.
    fn is_connected(&self) -> bool;
}

/// Sanitizes untrusted connector diagnostic logs idempotently up to 16 KiB.
#[must_use]
pub fn sanitize_diagnostic_text(raw: &str) -> String {
    ipc_sanitize_diagnostic_text(raw, MAX_DIAGNOSTIC_LOG_BYTES)
}

/// Sanitizes short single-line connector metadata fields (versions, IDs, filenames).
#[must_use]
pub fn sanitize_metadata_field(raw: &str) -> String {
    ipc_sanitize_diagnostic_text(raw, MAX_SHORT_FIELD_BYTES)
        .replace(['\n', '\t'], " ")
        .trim()
        .to_string()
}

struct TempSessionDir {
    path: PathBuf,
    #[cfg(unix)]
    identity: (u64, u64),
}

impl TempSessionDir {
    fn create() -> std::io::Result<Self> {
        let base = fs::canonicalize(std::env::temp_dir())?;
        for _ in 0..MAX_TEMP_DIR_ATTEMPTS {
            let seq = SESSION_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let path = base.join(format!(
                "grade-ui-session-{}-{seq}-{nanos:x}",
                std::process::id()
            ));

            #[cfg(unix)]
            let created = {
                use std::os::unix::fs::DirBuilderExt;
                let mut builder = fs::DirBuilder::new();
                builder.mode(0o700);
                builder.create(&path)
            };
            #[cfg(not(unix))]
            let created = fs::DirBuilder::new().create(&path);

            match created {
                Ok(()) => {
                    let meta = fs::symlink_metadata(&path)?;
                    if !meta.file_type().is_dir() || is_symlink_or_reparse(&meta) {
                        return Err(std::io::Error::other(
                            "created session directory failed symlink/reparse verification",
                        ));
                    }
                    #[cfg(unix)]
                    let identity = {
                        use std::os::unix::fs::MetadataExt;
                        (meta.dev(), meta.ino())
                    };
                    return Ok(Self {
                        path,
                        #[cfg(unix)]
                        identity,
                    });
                }
                Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err),
            }
        }
        Err(std::io::Error::new(
            ErrorKind::AlreadyExists,
            "failed to allocate unique isolated session directory",
        ))
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempSessionDir {
    fn drop(&mut self) {
        let Ok(meta) = fs::symlink_metadata(&self.path) else {
            return;
        };
        if !meta.file_type().is_dir() || is_symlink_or_reparse(&meta) {
            return;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if (meta.dev(), meta.ino()) != self.identity {
                return;
            }
        }
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[cfg(windows)]
fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    meta.file_type().is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

#[cfg(not(windows))]
fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

struct ActiveIpcSession {
    // Dropped before `_session_dir` so the worker exits cleanly before temp dir removal.
    session: ConnectorSession,
    _session_dir: TempSessionDir,
    ping_seq: u64,
}

enum BinaryResolution {
    Found(PathBuf),
    Missing,
    InvalidEnvPath(String),
}

/// Real production IPC adapter launching `grade-connector-tracedraw` out-of-process.
pub struct IpcTraceDrawPort {
    explicit_binary: Option<PathBuf>,
    active: Option<ActiveIpcSession>,
}

impl IpcTraceDrawPort {
    /// Creates an adapter that resolves `grade-connector-tracedraw` from `GRADE_TRACEDRAW_CONNECTOR_BIN`
    /// or beside the running Grade executable.
    #[must_use]
    pub const fn auto_discover() -> Self {
        Self {
            explicit_binary: None,
            active: None,
        }
    }

    /// Creates an adapter pinned to an explicit connector executable path.
    #[must_use]
    pub const fn with_binary_path(path: PathBuf) -> Self {
        Self {
            explicit_binary: Some(path),
            active: None,
        }
    }

    /// Returns sanitized `stderr` diagnostics captured so far from any active IPC session.
    #[must_use]
    pub fn current_stderr_diagnostics(&self) -> String {
        self.active
            .as_ref()
            .map(|active| sanitize_diagnostic_text(&active.session.stderr_diagnostics()))
            .unwrap_or_default()
    }

    fn resolve_tracedraw_binary(&self) -> BinaryResolution {
        if let Some(path) = &self.explicit_binary {
            return BinaryResolution::Found(path.clone());
        }
        if let Some(env_path) = std::env::var_os(TRACEDRAW_CONNECTOR_BIN_ENV)
            && !env_path.is_empty()
        {
            let candidate = PathBuf::from(env_path);
            if !candidate.is_absolute() {
                return BinaryResolution::InvalidEnvPath(format!(
                    "A variável {TRACEDRAW_CONNECTOR_BIN_ENV} exige caminho absoluto, mas recebeu um caminho relativo."
                ));
            }
            return BinaryResolution::Found(candidate);
        }

        let bin_name = if cfg!(windows) {
            "grade-connector-tracedraw.exe"
        } else {
            "grade-connector-tracedraw"
        };

        if let Ok(exe) = std::env::current_exe()
            && let Some(parent) = exe.parent()
        {
            let sibling = parent.join(bin_name);
            if sibling.is_file() {
                return BinaryResolution::Found(sibling);
            }
            // Only in debug Cargo builds, test/example binaries live under `target/<profile>/{deps,examples}/`.
            if cfg!(debug_assertions)
                && parent
                    .file_name()
                    .is_some_and(|n| n == "deps" || n == "examples")
                && let Some(grandparent) = parent.parent()
            {
                let target_sibling = grandparent.join(bin_name);
                if target_sibling.is_file() {
                    return BinaryResolution::Found(target_sibling);
                }
            }
        }

        BinaryResolution::Missing
    }

    fn drop_active_session(&mut self) -> String {
        if let Some(active) = self.active.take() {
            match active.session.close_with_diagnostics() {
                Ok((_, stderr)) | Err((_, stderr)) => sanitize_diagnostic_text(&stderr),
            }
        } else {
            String::new()
        }
    }
}

impl EditorDiagnosticPort for IpcTraceDrawPort {
    fn connect(
        &mut self,
        editor: EditorKind,
    ) -> Result<EditorConnectSuccess, EditorConnectFailure> {
        let _ = self.drop_active_session();

        if !editor.has_integrated_connector() {
            return Err(EditorConnectFailure::Unavailable {
                message: editor.unavailable_explanation().to_string(),
                recovery_hint:
                    "Selecione TraceDraw (1.º na prioridade oficial) ou inicie o Modo Simulação."
                        .to_string(),
                stderr_log: String::new(),
            });
        }

        let binary_path = match self.resolve_tracedraw_binary() {
            BinaryResolution::Found(path) => path,
            BinaryResolution::InvalidEnvPath(message) => {
                return Err(EditorConnectFailure::Unavailable {
                    message,
                    recovery_hint: format!(
                        "Defina {TRACEDRAW_CONNECTOR_BIN_ENV} com o caminho absoluto do executável grade-connector-tracedraw ou limpe a variável para descoberta local."
                    ),
                    stderr_log: String::new(),
                });
            }
            BinaryResolution::Missing => {
                return Err(EditorConnectFailure::Unavailable {
                    message:
                        "Executável grade-connector-tracedraw não encontrado ao lado da aplicação."
                            .to_string(),
                    recovery_hint: format!(
                        "Compile o pacote grade-connector-tracedraw ou defina a variável {TRACEDRAW_CONNECTOR_BIN_ENV} com o caminho absoluto do executável."
                    ),
                    stderr_log: String::new(),
                });
            }
        };

        let session_dir =
            TempSessionDir::create().map_err(|err| EditorConnectFailure::TransportFailed {
                step: "Preparação do diretório isolado de sessão".to_string(),
                message: format!("Falha ao criar diretório temporário da sessão: {err}"),
                stderr_log: String::new(),
            })?;

        let mut config = SessionConfig::new(session_dir.path().to_path_buf());
        config.client_name = "grade-ui-slint".to_string();

        let session = match ConnectorSession::connect_with_diagnostics(&binary_path, config) {
            Ok(session) => session,
            Err((ConnectorError::BinaryNotFound(missing), stderr)) => {
                return Err(EditorConnectFailure::Unavailable {
                    message: format!(
                        "Executável do conector TraceDraw não encontrado em \"{}\".",
                        sanitize_metadata_field(&missing.display().to_string())
                    ),
                    recovery_hint: format!(
                        "Verifique a instalação ou ajuste {TRACEDRAW_CONNECTOR_BIN_ENV} antes de reconectar."
                    ),
                    stderr_log: sanitize_diagnostic_text(&stderr),
                });
            }
            Err((ConnectorError::IncompatibleContract { expected, actual }, stderr)) => {
                let actual_clean = sanitize_metadata_field(&actual);
                return Err(EditorConnectFailure::Incompatible {
                    expected_contract: expected.clone(),
                    actual_contract: actual_clean.clone(),
                    message: format!(
                        "Versão de contrato IPC incompatível: o Grade exige {expected}, mas o conector respondeu {actual_clean}."
                    ),
                    stderr_log: sanitize_diagnostic_text(&stderr),
                });
            }
            Err((err, stderr)) => {
                return Err(EditorConnectFailure::TransportFailed {
                    step: "Handshake inicial (diagnose_session)".to_string(),
                    message: format!(
                        "Falha ao conectar ao worker TraceDraw: {}",
                        sanitize_metadata_field(&err.to_string())
                    ),
                    stderr_log: sanitize_diagnostic_text(&stderr),
                });
            }
        };

        let diagnosis = session.diagnosis().clone();
        if diagnosis.contract_version != CONTRACT_VERSION {
            let actual = sanitize_metadata_field(&diagnosis.contract_version);
            let stderr = match session.close_with_diagnostics() {
                Ok((_, s)) | Err((_, s)) => sanitize_diagnostic_text(&s),
            };
            return Err(EditorConnectFailure::Incompatible {
                expected_contract: CONTRACT_VERSION.to_string(),
                actual_contract: actual.clone(),
                message: format!(
                    "O conector reportou incompatibilidade de contrato (esperado {CONTRACT_VERSION}, recebido {actual})."
                ),
                stderr_log: stderr,
            });
        }

        match diagnosis.session_state {
            SessionState::Connected => {}
            SessionState::Incompatible => {
                let actual = sanitize_metadata_field(&diagnosis.contract_version);
                let stderr = match session.close_with_diagnostics() {
                    Ok((_, s)) | Err((_, s)) => sanitize_diagnostic_text(&s),
                };
                return Err(EditorConnectFailure::Incompatible {
                    expected_contract: CONTRACT_VERSION.to_string(),
                    actual_contract: actual.clone(),
                    message: format!(
                        "O conector recusou a sessão por incompatibilidade de contrato (recebido {actual})."
                    ),
                    stderr_log: stderr,
                });
            }
            SessionState::Unavailable => {
                let stderr = match session.close_with_diagnostics() {
                    Ok((_, s)) | Err((_, s)) => sanitize_diagnostic_text(&s),
                };
                return Err(EditorConnectFailure::Unavailable {
                    message: format!(
                        "O conector {} respondeu que o editor está indisponível neste ambiente.",
                        sanitize_metadata_field(&diagnosis.connector_name)
                    ),
                    recovery_hint:
                        "Verifique a disponibilidade do editor ou utilize o Modo Simulação (PLG-01)."
                            .to_string(),
                    stderr_log: stderr,
                });
            }
            SessionState::Disconnected | SessionState::Simulated => {
                let state_name = format!("{:?}", diagnosis.session_state);
                let stderr = match session.close_with_diagnostics() {
                    Ok((_, s)) | Err((_, s)) => sanitize_diagnostic_text(&s),
                };
                return Err(EditorConnectFailure::TransportFailed {
                    step: "Handshake inicial (diagnose_session)".to_string(),
                    message: format!(
                        "Handshake retornou estado inesperado ({state_name}) em vez de conectado."
                    ),
                    stderr_log: stderr,
                });
            }
        }

        let stderr_log = sanitize_diagnostic_text(&session.stderr_diagnostics());
        let binary_display = sanitize_metadata_field(
            &binary_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "grade-connector-tracedraw".to_string()),
        );

        self.active = Some(ActiveIpcSession {
            session,
            _session_dir: session_dir,
            ping_seq: 0,
        });

        Ok(EditorConnectSuccess {
            diagnosis,
            stderr_log,
            binary_display,
        })
    }

    fn ping(&mut self) -> Result<EditorPingSuccess, EditorSessionFailure> {
        let Some(active) = self.active.as_mut() else {
            return Err(EditorSessionFailure {
                step: "Verificação de vivacidade (ping)".to_string(),
                message: "Nenhuma sessão real ativa para verificar.".to_string(),
                stderr_log: String::new(),
            });
        };

        active.ping_seq = active.ping_seq.saturating_add(1);
        let seq = active.ping_seq;
        let started = Instant::now();
        match active.session.ping(seq) {
            Ok((_reply, response_frame_bytes)) => {
                let latency_ms = started.elapsed().as_secs_f64() * 1_000.0;
                let stderr_log = sanitize_diagnostic_text(&active.session.stderr_diagnostics());
                Ok(EditorPingSuccess {
                    seq,
                    latency_ms,
                    response_frame_bytes,
                    stderr_log,
                })
            }
            Err(err) => {
                // `ping` already waited for worker termination + stderr flush on error.
                let stderr_log = sanitize_diagnostic_text(&active.session.stderr_diagnostics());
                self.active = None;
                Err(EditorSessionFailure {
                    step: "Verificação de vivacidade (ping)".to_string(),
                    message: format!(
                        "Sessão perdida durante ping #{seq}: {}",
                        sanitize_metadata_field(&err.to_string())
                    ),
                    stderr_log,
                })
            }
        }
    }

    fn disconnect(&mut self) -> Result<String, EditorSessionFailure> {
        let Some(active) = self.active.take() else {
            return Ok(String::new());
        };
        let ActiveIpcSession {
            session,
            _session_dir,
            ..
        } = active;

        match session.close_with_diagnostics() {
            Ok((_, stderr)) => Ok(sanitize_diagnostic_text(&stderr)),
            Err((err, stderr)) => Err(EditorSessionFailure {
                step: "Encerramento cooperativo (close_session)".to_string(),
                message: format!(
                    "O conector não confirmou o encerramento cooperativo: {}",
                    sanitize_metadata_field(&err.to_string())
                ),
                stderr_log: sanitize_diagnostic_text(&stderr),
            }),
        }
    }

    fn is_connected(&self) -> bool {
        self.active.is_some()
    }
}
