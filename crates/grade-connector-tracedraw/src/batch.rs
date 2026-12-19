//! TraceDraw concrete adapter implementing the editor-agnostic [`PieceExecutor`] port
//! (`LOT-02`, `LOT-03`, `PLG-02`, `PLG-04`, `VAL-04`, `D03`, `D05`).
//!
//! Operates strictly on isolated temporary copies inside [`SessionWorkspace`], reusing the exact
//! piece composition, D03 vector tolerances, and D05 graphical fidelity validation from preview
//! rendering while preserving the read-only master file and IPC contract `0.3.0-phase3`.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use grade_batch_runner::{
    ExecutionError, PieceExecutionRequest, PieceExecutor, ProducedArtifact, ResourceSample,
    SessionHealth,
};
use grade_connector_ipc::{
    CapabilityStatus, ConnectorError, ConnectorSession, DEFAULT_REQUEST_TIMEOUT,
    DocumentInspection, ExportFormat, ExportRequest, METHOD_APPLY_PLAN, METHOD_EXPORT_UNIT,
    METHOD_INSPECT_WORKING_COPY, RPC_ERR_SECURITY_VIOLATION, SessionConfig, SessionState,
    SessionWorkspace, economy::Economy, sha256_hex, verified_file_sha256,
};
use grade_core::art::PieceId;
use grade_core::batch::{ApprovedQueueItem, BatchPieceId, FailureStage, OutputFormat, UnitId};
use grade_core::catalog::Catalog;
use grade_core::fidelity::ColorConversionPolicy;
use grade_core::geometry::D03_TOLERANCES;
use grade_core::project::Project;
use grade_core::records::RecordId;

use crate::{Adaptation, PreviewError, compose_piece_with_inspection, fidelity};

/// Formats verified in the TraceDraw `0.3.0-phase3` IPC contract (`SAI-01`, `PLG-02`).
/// JPEG remains experimental outside this contract until D08/D07 promotion; TIFF is planned later.
pub const TRACEDRAW_SUPPORTED_FORMATS: &[OutputFormat] = &[
    OutputFormat::Pdf,
    OutputFormat::Png,
    OutputFormat::Svg,
    OutputFormat::Cdr,
    OutputFormat::Tdraw,
];

/// Mapping from a planned batch piece to its read-only master file and per-record approved
/// adaptation modes.
#[derive(Clone, Debug)]
pub struct TraceDrawPieceSource {
    pub piece_id: PieceId,
    pub master_path: PathBuf,
    pub expected_master_sha256: String,
    /// Fallback adaptation mode when `adaptation_by_record` does not contain a specific record.
    pub adaptation: Option<Adaptation>,
    /// Per-record approved adaptation overrides (e.g. distinct page origins across sizes M/G).
    pub adaptation_by_record: BTreeMap<RecordId, Option<Adaptation>>,
    /// Only `true` when constructed from verified `ApprovalBook` entries that already confirmed
    /// any `WarnAndReview` text overflow decisions (`ELE-04`, `H`).
    pub allow_approved_warn_overflow: bool,
}

impl TraceDrawPieceSource {
    fn adaptation_for(&self, record_id: &RecordId) -> Option<Adaptation> {
        self.adaptation_by_record
            .get(record_id)
            .copied()
            .unwrap_or(self.adaptation)
    }
}

/// Configuration for [`TraceDrawBatchExecutor`].
#[derive(Clone, Debug)]
pub struct TraceDrawBatchConfig {
    pub worker_binary: PathBuf,
    pub economic_mode: bool,
    pub color_policy: ColorConversionPolicy,
    pub png_dpi: f64,
    pub cdr_version: Option<u16>,
    pub text_as_curves: bool,
    pub request_timeout: Duration,
}

impl Default for TraceDrawBatchConfig {
    fn default() -> Self {
        Self {
            worker_binary: PathBuf::new(),
            economic_mode: false,
            color_policy: ColorConversionPolicy::PreserveOriginal,
            png_dpi: 150.0,
            cdr_version: Some(27),
            text_as_curves: false,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
        }
    }
}

/// Active worker session bound to one read-only master file.
///
/// Field drop order is security-relevant: `session` MUST be declared before `workspace` so the
/// child process exits before `SessionWorkspace::drop` removes `session_dir` (especially on Windows).
struct ActiveMasterSession {
    master_path: PathBuf,
    master_sha256: String,
    session: ConnectorSession,
    workspace: SessionWorkspace,
    cached_inspection: DocumentInspection,
}

impl ActiveMasterSession {
    fn close_gracefully(self) {
        let _ = self.session.close();
        drop(self.workspace);
    }
}

/// RAII private probe directory with `0o700` permissions on Unix and identity check before cleanup.
struct ProbeDir {
    path: PathBuf,
    #[cfg(unix)]
    identity: (u64, u64),
}

impl ProbeDir {
    fn create() -> std::io::Result<Self> {
        static PROBE_SEQ: AtomicU64 = AtomicU64::new(1);
        let base = fs::canonicalize(std::env::temp_dir())?;
        let builder = &mut fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        loop {
            let id = PROBE_SEQ.fetch_add(1, Ordering::Relaxed);
            let path = base.join(format!("grade-td-probe-{}-{id}", std::process::id()));
            match builder.create(&path) {
                Ok(()) => {
                    #[cfg(unix)]
                    let identity = {
                        use std::os::unix::fs::MetadataExt;
                        let meta = fs::symlink_metadata(&path)?;
                        (meta.dev(), meta.ino())
                    };
                    return Ok(Self {
                        path,
                        #[cfg(unix)]
                        identity,
                    });
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ProbeDir {
    fn drop(&mut self) {
        let Ok(meta) = fs::symlink_metadata(&self.path) else {
            return;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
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

/// TraceDraw concrete implementation of [`PieceExecutor`] for real batch production (`LOT-02`).
pub struct TraceDrawBatchExecutor<'a> {
    project: &'a Project,
    catalog: &'a Catalog,
    sources: BTreeMap<BatchPieceId, TraceDrawPieceSource>,
    config: TraceDrawBatchConfig,
    active: Option<ActiveMasterSession>,
    last_page_size_mm: Option<(UnitId, BatchPieceId, f64, f64)>,
    ping_seq: u64,
}

impl<'a> TraceDrawBatchExecutor<'a> {
    pub fn new(
        project: &'a Project,
        catalog: &'a Catalog,
        sources: BTreeMap<BatchPieceId, TraceDrawPieceSource>,
        config: TraceDrawBatchConfig,
    ) -> Self {
        Self {
            project,
            catalog,
            sources,
            config,
            active: None,
            last_page_size_mm: None,
            ping_seq: 0,
        }
    }

    /// Builds a [`TraceDrawBatchExecutor`] directly from validated [`ApprovedQueueItem`]s,
    /// preserving per-record approved [`Adaptation`]s and approved text overflow decisions.
    pub fn from_approved_queue(
        project: &'a Project,
        catalog: &'a Catalog,
        approved: &[ApprovedQueueItem],
        mut master_path_for: impl FnMut(&BatchPieceId, PieceId) -> PathBuf,
        config: TraceDrawBatchConfig,
    ) -> Self {
        let mut sources: BTreeMap<BatchPieceId, TraceDrawPieceSource> = BTreeMap::new();
        for item in approved {
            for p in &item.pieces {
                let adapted = p.adaptation.map(Adaptation::from);
                let entry = sources.entry(p.batch_piece_id.clone()).or_insert_with(|| {
                    TraceDrawPieceSource {
                        piece_id: p.piece_id,
                        master_path: master_path_for(&p.batch_piece_id, p.piece_id),
                        expected_master_sha256: p.master_sha256.clone(),
                        adaptation: adapted,
                        adaptation_by_record: BTreeMap::new(),
                        allow_approved_warn_overflow: true,
                    }
                });
                entry
                    .adaptation_by_record
                    .insert(item.queue_item.record_id.clone(), adapted);
            }
        }
        Self::new(project, catalog, sources, config)
    }

    fn connect_session(&self, session_dir: &Path) -> Result<ConnectorSession, ConnectorError> {
        let mut cfg = SessionConfig::new(session_dir.to_path_buf());
        cfg.request_timeout = self.config.request_timeout;
        if self.config.economic_mode {
            ConnectorSession::connect_economic(&self.config.worker_binary, cfg)
        } else {
            ConnectorSession::connect(&self.config.worker_binary, cfg)
        }
    }

    fn verify_diagnosis(
        diagnosis: &grade_connector_ipc::DiagnoseSessionResult,
    ) -> Result<SessionHealth, ExecutionError> {
        if diagnosis.session_state != SessionState::Connected {
            return Err(ExecutionError::SessionUnavailable {
                message: format!(
                    "connector session state is {:?}, expected Connected",
                    diagnosis.session_state
                ),
            });
        }
        for required in [
            METHOD_INSPECT_WORKING_COPY,
            METHOD_APPLY_PLAN,
            METHOD_EXPORT_UNIT,
        ] {
            let cap = diagnosis.capabilities.iter().find(|c| c.name == required);
            match cap {
                Some(c) if c.status == CapabilityStatus::Verified => {}
                Some(c)
                    if c.status == CapabilityStatus::Unavailable
                        && c.note
                            .as_deref()
                            .is_some_and(|n| n.to_ascii_lowercase().contains("authorization")) =>
                {
                    return Err(ExecutionError::AuthorizationDenied {
                        message: c
                            .note
                            .clone()
                            .unwrap_or_else(|| "commercial authorization required".to_string()),
                    });
                }
                Some(c) => {
                    return Err(ExecutionError::SessionUnavailable {
                        message: format!(
                            "required capability '{required}' has status {:?}",
                            c.status
                        ),
                    });
                }
                None => {
                    return Err(ExecutionError::SessionUnavailable {
                        message: format!("required capability '{required}' not declared"),
                    });
                }
            }
        }
        Ok(SessionHealth {
            connector_name: diagnosis.connector_name.clone(),
            engine_name: diagnosis.engine_name.clone(),
            engine_version: diagnosis.engine_version.clone(),
            commercial_authorized: true,
        })
    }

    fn ensure_session_for(
        &mut self,
        source: &TraceDrawPieceSource,
    ) -> Result<&mut ActiveMasterSession, ExecutionError> {
        let reuse = self.active.as_ref().is_some_and(|act| {
            act.master_path == source.master_path
                && act.master_sha256 == source.expected_master_sha256
        });
        if reuse {
            // Re-verify read-only master on disk via symlink/hardlink/reparse-safe streaming hash.
            let disk_sha = match verified_file_sha256(&source.master_path) {
                Ok(sha) => sha,
                Err(e) => {
                    self.drop_active_session();
                    return Err(ExecutionError::UnitFailure {
                        stage: FailureStage::PrepareCopy,
                        message: format!("master verification failed: {e}"),
                    });
                }
            };
            if disk_sha != source.expected_master_sha256 {
                self.drop_active_session();
                return Err(ExecutionError::UnitFailure {
                    stage: FailureStage::PrepareCopy,
                    message: format!(
                        "master file changed on disk: expected {}, observed {disk_sha}",
                        source.expected_master_sha256
                    ),
                });
            }
            return Ok(self.active.as_mut().expect("checked active session"));
        }

        self.drop_active_session();

        let workspace = SessionWorkspace::prepare(&source.master_path).map_err(|e| match e {
            ConnectorError::MasterSecurityViolation(_) | ConnectorError::Io(_) => {
                ExecutionError::UnitFailure {
                    stage: FailureStage::PrepareCopy,
                    message: e.to_string(),
                }
            }
            other => map_connector_error(FailureStage::PrepareCopy, other),
        })?;

        let actual_sha = workspace.master_revision_sha256().to_owned();
        if actual_sha != source.expected_master_sha256 {
            drop(workspace);
            return Err(ExecutionError::UnitFailure {
                stage: FailureStage::PrepareCopy,
                message: format!(
                    "master SHA-256 mismatch: expected {}, got {actual_sha}",
                    source.expected_master_sha256
                ),
            });
        }

        let mut session = self
            .connect_session(workspace.session_dir())
            .map_err(|e| map_connector_error(FailureStage::PrepareCopy, e))?;
        if let Err(err) = Self::verify_diagnosis(session.diagnosis()) {
            let _ = session.close();
            drop(workspace);
            return Err(err);
        }

        let cached_inspection = match session.inspect_working_copy(&workspace) {
            Ok(insp) => insp.result.document,
            Err(e) => {
                let _ = session.close();
                drop(workspace);
                return Err(map_connector_error(FailureStage::PrepareCopy, e));
            }
        };

        self.active = Some(ActiveMasterSession {
            master_path: source.master_path.clone(),
            master_sha256: actual_sha,
            session,
            workspace,
            cached_inspection,
        });
        Ok(self.active.as_mut().expect("just initialized"))
    }

    fn drop_active_session(&mut self) {
        self.last_page_size_mm = None;
        if let Some(active) = self.active.take() {
            active.close_gracefully();
        }
    }
}

impl Drop for TraceDrawBatchExecutor<'_> {
    fn drop(&mut self) {
        self.drop_active_session();
    }
}

impl PieceExecutor for TraceDrawBatchExecutor<'_> {
    fn supported_formats(&self) -> &[OutputFormat] {
        TRACEDRAW_SUPPORTED_FORMATS
    }

    fn check_session(&mut self) -> Result<SessionHealth, ExecutionError> {
        if self.active.is_some() {
            self.ping_seq = self.ping_seq.saturating_add(1);
            let seq = self.ping_seq;
            let ping_res = self
                .active
                .as_mut()
                .expect("checked active")
                .session
                .ping(seq);
            match ping_res {
                Ok(_) => {
                    let diagnosis = self
                        .active
                        .as_ref()
                        .expect("checked active")
                        .session
                        .diagnosis();
                    return Self::verify_diagnosis(diagnosis);
                }
                Err(err) => {
                    self.drop_active_session();
                    return Err(ExecutionError::SessionUnavailable {
                        message: format!("active worker failed liveness ping: {err}"),
                    });
                }
            }
        }
        // Probe using a private RAII session directory without writing any master data.
        let probe_dir = ProbeDir::create().map_err(|e| ExecutionError::SessionUnavailable {
            message: format!("failed to prepare connector probe directory: {e}"),
        })?;
        let session = self
            .connect_session(probe_dir.path())
            .map_err(|e| map_connector_error(FailureStage::PrepareCopy, e))?;
        let health = Self::verify_diagnosis(session.diagnosis())?;
        let _ = session.close();
        Ok(health)
    }

    fn produce_piece(
        &mut self,
        request: &PieceExecutionRequest,
    ) -> Result<ProducedArtifact, ExecutionError> {
        self.last_page_size_mm = None;

        let Some(source) = self.sources.get(&request.piece_id).cloned() else {
            return Err(ExecutionError::UnitFailure {
                stage: FailureStage::PrepareCopy,
                message: format!(
                    "no TraceDraw master source configured for piece '{}'",
                    request.piece_id.as_str()
                ),
            });
        };
        if source.expected_master_sha256 != request.revision {
            return Err(ExecutionError::UnitFailure {
                stage: FailureStage::PrepareCopy,
                message: format!(
                    "piece revision mismatch: planned {}, configured {}",
                    request.revision, source.expected_master_sha256
                ),
            });
        }
        let ipc_format = map_output_format(request.output_format).ok_or_else(|| {
            ExecutionError::UnitFailure {
                stage: FailureStage::ExportStaging,
                message: format!(
                    "output format {:?} is not supported by TraceDraw contract 0.3.0-phase3",
                    request.output_format
                ),
            }
        })?;
        if request.output_format == OutputFormat::Png
            && (!self.config.png_dpi.is_finite()
                || self.config.png_dpi <= 0.0
                || self.config.png_dpi > 1200.0)
        {
            return Err(ExecutionError::UnitFailure {
                stage: FailureStage::ExportStaging,
                message: format!("invalid PNG export DPI {}", self.config.png_dpi),
            });
        }

        let project = self.project;
        let catalog = self.catalog;
        let color_policy = self.config.color_policy.clone();
        let png_dpi = self.config.png_dpi;
        let cdr_version = self.config.cdr_version;
        let text_as_curves = self.config.text_as_curves;
        let adaptation = source.adaptation_for(&request.record_id);

        let active = self.ensure_session_for(&source)?;

        let composed = match compose_piece_with_inspection(
            &mut active.session,
            &active.workspace,
            project,
            catalog,
            &request.record_id,
            source.piece_id,
            adaptation,
            Some(&active.cached_inspection),
            None,
            "piece-composed.tdraw",
            source.allow_approved_warn_overflow,
        ) {
            Ok(c) => c,
            Err(err) => {
                let drop_sess = should_drop_session(&err);
                let mapped = map_preview_error(FailureStage::Compose, err);
                if drop_sess {
                    self.drop_active_session();
                }
                return Err(mapped);
            }
        };

        let page_size_mm = (composed.page_size.width, composed.page_size.height);
        let staged_export_name = format!("piece-export.{}", request.output_format.extension());
        let staged_export_path = match active.workspace.staging_path(&staged_export_name) {
            Ok(p) => p,
            Err(e) => {
                cleanup_session_staging(&active.workspace, &composed.working_copy_path, None);
                self.drop_active_session();
                return Err(map_connector_error(FailureStage::ExportStaging, e));
            }
        };

        let export_req = ExportRequest {
            working_copy_path: composed.working_copy_path.clone(),
            expected_revision_sha256: composed.composition_sha256.clone(),
            format: ipc_format,
            output_path: staged_export_path.clone(),
            page_index: 0,
            dpi: (request.output_format == OutputFormat::Png).then_some(png_dpi),
            cdr_version: (request.output_format == OutputFormat::Cdr)
                .then_some(cdr_version.unwrap_or(27)),
            text_as_curves,
        };

        let exported = match fidelity::export_with_fidelity(
            &mut active.session,
            &active.workspace,
            export_req,
            &color_policy,
        ) {
            Ok(res) => res,
            Err(err) => {
                cleanup_session_staging(
                    &active.workspace,
                    &composed.working_copy_path,
                    Some(&staged_export_path),
                );
                let drop_sess = should_drop_session(&err);
                let mapped = map_preview_error(FailureStage::ExportStaging, err);
                if drop_sess {
                    self.drop_active_session();
                }
                return Err(mapped);
            }
        };

        if let Some(missing) = exported.export.result.missing_fonts.first() {
            cleanup_session_staging(
                &active.workspace,
                &composed.working_copy_path,
                Some(&staged_export_path),
            );
            return Err(ExecutionError::UnitFailure {
                stage: FailureStage::ExportStaging,
                message: format!("missing font during export: {}", missing.requested_family),
            });
        }

        let out_abs = match active
            .workspace
            .validate_worker_path(Path::new(&exported.export.result.output_path))
        {
            Ok(p) => p,
            Err(e) => {
                cleanup_session_staging(
                    &active.workspace,
                    &composed.working_copy_path,
                    Some(&staged_export_path),
                );
                self.drop_active_session();
                return Err(ExecutionError::IndeterminateSession {
                    stage: FailureStage::ExportStaging,
                    message: format!("exported output failed confinement check: {e}"),
                });
            }
        };

        let bytes = match fs::read(&out_abs) {
            Ok(b) => b,
            Err(e) => {
                cleanup_session_staging(
                    &active.workspace,
                    &composed.working_copy_path,
                    Some(&staged_export_path),
                );
                return Err(ExecutionError::UnitFailure {
                    stage: FailureStage::ExportStaging,
                    message: format!("failed to read staged output: {e}"),
                });
            }
        };

        let actual_sha = sha256_hex(&bytes);
        if actual_sha != exported.export.result.output_sha256 {
            cleanup_session_staging(
                &active.workspace,
                &composed.working_copy_path,
                Some(&staged_export_path),
            );
            self.drop_active_session();
            return Err(ExecutionError::IndeterminateSession {
                stage: FailureStage::ExportStaging,
                message: format!(
                    "staged export SHA-256 mismatch: expected {}, actual {actual_sha}",
                    exported.export.result.output_sha256
                ),
            });
        }

        let mem = active.session.sample_memory_telemetry();
        let telemetry = ResourceSample {
            orchestrator_rss_bytes: mem.orchestrator.rss_bytes,
            worker_rss_bytes: mem.worker.rss_bytes,
            consolidated_rss_bytes: mem.consolidated_rss_bytes,
            available_memory_pct: Economy::available_pct(),
        };
        let temporary_files_active = count_session_files(active.workspace.session_dir());

        // Immediately clean per-unit temporary files while preserving the verified working copy.
        cleanup_session_staging(
            &active.workspace,
            &composed.working_copy_path,
            Some(&staged_export_path),
        );

        let mut warnings = composed.warnings;
        warnings.extend(exported.export.result.warnings);
        for restricted in exported.export.result.restricted_fonts_to_curves {
            warnings.push(format!("restricted font converted to curves: {restricted}"));
        }
        for finding in exported.fidelity.findings {
            warnings.push(format!("fidelity [{:?}]: {}", finding.code, finding.detail));
        }

        self.last_page_size_mm = Some((
            request.unit_id,
            request.piece_id.clone(),
            page_size_mm.0,
            page_size_mm.1,
        ));

        Ok(ProducedArtifact {
            bytes,
            warnings,
            expected_dimensions_px: None,
            temporary_files_active,
            telemetry: Some(telemetry),
        })
    }

    fn validate_artifact(
        &self,
        request: &PieceExecutionRequest,
        bytes: &[u8],
    ) -> Result<(), String> {
        let expected_mm = self
            .last_page_size_mm
            .as_ref()
            .filter(|(uid, pid, _, _)| *uid == request.unit_id && *pid == request.piece_id)
            .map(|(_, _, w, h)| (*w, *h));

        match request.output_format {
            OutputFormat::Tdraw => {
                let doc = tracedraw_core::Document::from_tdraw_bytes(bytes)
                    .map_err(|e| format!("invalid .tdraw artifact: {e}"))?;
                verify_document_page_dimensions(&doc, expected_mm, ".tdraw")
            }
            OutputFormat::Cdr => {
                let (doc, _) = tracedraw_cdr::open_bytes(bytes, "verify")
                    .map_err(|e| format!("invalid .cdr artifact: {e}"))?;
                verify_document_page_dimensions(&doc, expected_mm, ".cdr")
            }
            OutputFormat::Png => {
                if !self.config.png_dpi.is_finite()
                    || self.config.png_dpi <= 0.0
                    || self.config.png_dpi > 1200.0
                {
                    return Err(format!("invalid PNG DPI {}", self.config.png_dpi));
                }
                if bytes.len() < 24 {
                    return Err("PNG buffer shorter than IHDR header".to_string());
                }
                if let Some((w_mm, h_mm)) = expected_mm {
                    let w_px = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
                    let h_px = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
                    let ideal_w = (w_mm * self.config.png_dpi / 25.4).max(1.0);
                    let ideal_h = (h_mm * self.config.png_dpi / 25.4).max(1.0);
                    if (f64::from(w_px) - ideal_w).abs() > 1.0 + 1e-9
                        || (f64::from(h_px) - ideal_h).abs() > 1.0 + 1e-9
                    {
                        return Err(format!(
                            "PNG dimensions {w_px}x{h_px} diverge from expected ~{ideal_w:.1}x{ideal_h:.1} at {} DPI",
                            self.config.png_dpi
                        ));
                    }
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn recycle_session(&mut self) -> Result<(), ExecutionError> {
        self.drop_active_session();
        Ok(())
    }

    fn close_session(&mut self) -> Result<(), ExecutionError> {
        self.drop_active_session();
        Ok(())
    }
}

fn verify_document_page_dimensions(
    doc: &tracedraw_core::Document,
    expected_mm: Option<(f64, f64)>,
    label: &str,
) -> Result<(), String> {
    let [page] = doc.pages.as_slice() else {
        return Err(format!(
            "{label} artifact has {} pages, expected 1",
            doc.pages.len()
        ));
    };
    if let Some((ew, eh)) = expected_mm {
        let tol = D03_TOLERANCES.dimension_mm;
        if (page.size.width - ew).abs() > tol || (page.size.height - eh).abs() > tol {
            return Err(format!(
                "{label} page dimensions {:.3}x{:.3} mm diverge from expected {:.3}x{:.3} mm",
                page.size.width, page.size.height, ew, eh
            ));
        }
    }
    Ok(())
}

fn map_output_format(format: OutputFormat) -> Option<ExportFormat> {
    match format {
        OutputFormat::Pdf => Some(ExportFormat::Pdf),
        OutputFormat::Png => Some(ExportFormat::Png),
        OutputFormat::Svg => Some(ExportFormat::Svg),
        OutputFormat::Cdr => Some(ExportFormat::Cdr),
        OutputFormat::Tdraw => Some(ExportFormat::Tdraw),
        OutputFormat::Jpeg => None,
    }
}

fn should_drop_session(err: &PreviewError) -> bool {
    matches!(
        err,
        PreviewError::Connector(
            ConnectorError::Indeterminate { .. }
                | ConnectorError::UnexpectedEof
                | ConnectorError::RequestTimeout(_)
                | ConnectorError::HandshakeTimeout(_)
                | ConnectorError::InvalidJsonFrame(_)
                | ConnectorError::FrameTooLarge { .. }
                | ConnectorError::MismatchedResponseId { .. }
                | ConnectorError::SessionClosed
                | ConnectorError::MasterSecurityViolation(_)
                | ConnectorError::RevisionMismatch { .. }
        )
    )
}

fn map_preview_error(stage: FailureStage, err: PreviewError) -> ExecutionError {
    match err {
        PreviewError::Connector(conn_err) => map_connector_error(stage, conn_err),
        PreviewError::Unavailable(method) => ExecutionError::SessionUnavailable {
            message: format!("required TraceDraw capability '{method}' is unavailable"),
        },
        other => ExecutionError::UnitFailure {
            stage,
            message: format!("{other:?}"),
        },
    }
}

fn map_connector_error(stage: FailureStage, err: ConnectorError) -> ExecutionError {
    match err {
        ConnectorError::MemoryPressure => ExecutionError::CriticalMemoryPressure {
            message: "connector signaled critical OS memory pressure before dispatch".to_string(),
        },
        ConnectorError::RemoteError { code, message }
            if code == RPC_ERR_SECURITY_VIOLATION
                && message.to_ascii_lowercase().contains("authorization") =>
        {
            ExecutionError::AuthorizationDenied { message }
        }
        ConnectorError::RemoteError { code, message } => ExecutionError::UnitFailure {
            stage,
            message: format!("connector RPC error {code}: {message}"),
        },
        ConnectorError::Indeterminate { method, source } => ExecutionError::IndeterminateSession {
            stage,
            message: format!("indeterminate result on '{method}': {source}"),
        },
        ConnectorError::UnexpectedEof
        | ConnectorError::RequestTimeout(_)
        | ConnectorError::HandshakeTimeout(_)
        | ConnectorError::InvalidJsonFrame(_)
        | ConnectorError::FrameTooLarge { .. }
        | ConnectorError::MismatchedResponseId { .. }
        | ConnectorError::SessionClosed => ExecutionError::IndeterminateSession {
            stage,
            message: err.to_string(),
        },
        ConnectorError::BinaryNotFound(_)
        | ConnectorError::SpawnFailed(_)
        | ConnectorError::IncompatibleContract { .. } => ExecutionError::SessionUnavailable {
            message: err.to_string(),
        },
        other => ExecutionError::UnitFailure {
            stage,
            message: other.to_string(),
        },
    }
}

fn cleanup_session_staging(
    workspace: &SessionWorkspace,
    composed_path: &Path,
    export_path: Option<&Path>,
) {
    // Never touch the base working_copy_path (or master); only remove per-unit staging files.
    if composed_path != workspace.working_copy_path() {
        let _ = fs::remove_file(composed_path);
    }
    if let Some(ep) = export_path
        && ep != workspace.working_copy_path()
    {
        let _ = fs::remove_file(ep);
    }
}

fn count_session_files(dir: &Path) -> usize {
    fs::read_dir(dir)
        .ok()
        .map(|rd| rd.filter_map(Result::ok).count())
        .unwrap_or(0)
}
