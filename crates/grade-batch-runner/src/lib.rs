#![forbid(unsafe_code)]
//! Editor-agnostic batch production runner (`LOT-02`, `LOT-03`, `PLG-04`, `REC-01`–`REC-04`).
//!
//! Coordinates durable SQLite checkpoints ([`BatchStore`]), pure domain state ([`BatchJob`]),
//! cooperative interruption, adaptive resource monitoring, approval verification (`VAL-03`),
//! and concrete editor adapters implementing [`PieceExecutor`], without depending on any
//! specific vector editor or IPC implementation.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use grade_batch_store::{BatchStore, StoreError};
use grade_core::approval::{AdaptationMode, ApprovalBook, PieceApprovalStatus};
use grade_core::art::PieceId;
use grade_core::batch::{
    ApprovedQueueItem, BatchError, BatchJob, BatchPieceId, BatchProgress, FailureStage, FileStatus,
    JobStatus, LoadProfile, OutputFormat, ReconciliationReport, UnitId, UnitStatus, UnitWorkItem,
};
use grade_core::catalog::Catalog;
use grade_core::project::Project;
use grade_core::records::RecordId;

const MIB: u64 = 1024 * 1024;

/// Official consolidated (orchestrator + editor worker) alert reference threshold (500 MiB, §3.1).
pub const DEFAULT_CONSOLIDATED_ALERT_BYTES: u64 = 500 * MIB;

/// Experimental D08 attention threshold for available OS RAM percentage.
pub const DEFAULT_ATTENTION_AVAILABLE_PCT: f64 = 25.0;

/// Experimental D08 critical threshold for available OS RAM percentage (§3.3).
pub const DEFAULT_CRITICAL_AVAILABLE_PCT: f64 = 15.0;

/// Live health and authorization summary reported by an editor connector (`PLG-01`, `VAL-04`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionHealth {
    pub connector_name: String,
    pub engine_name: String,
    pub engine_version: String,
    pub commercial_authorized: bool,
}

/// Separated orchestrator and editor worker resource telemetry sample (`§3.1`, `LOT-03`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResourceSample {
    pub orchestrator_rss_bytes: Option<u64>,
    pub worker_rss_bytes: Option<u64>,
    pub consolidated_rss_bytes: Option<u64>,
    pub available_memory_pct: Option<f64>,
}

impl ResourceSample {
    fn merge_worst(self, other: Self) -> Self {
        let max_opt = |a: Option<u64>, b: Option<u64>| match (a, b) {
            (Some(x), Some(y)) => Some(x.max(y)),
            (Some(x), None) | (None, Some(x)) => Some(x),
            (None, None) => None,
        };
        let min_pct = |a: Option<f64>, b: Option<f64>| match (a, b) {
            (Some(x), Some(y)) if x.is_finite() && y.is_finite() => Some(x.min(y)),
            (Some(x), _) if x.is_finite() => Some(x),
            (_, Some(y)) if y.is_finite() => Some(y),
            _ => None,
        };
        Self {
            orchestrator_rss_bytes: max_opt(
                self.orchestrator_rss_bytes,
                other.orchestrator_rss_bytes,
            ),
            worker_rss_bytes: max_opt(self.worker_rss_bytes, other.worker_rss_bytes),
            consolidated_rss_bytes: max_opt(
                self.consolidated_rss_bytes,
                other.consolidated_rss_bytes,
            ),
            available_memory_pct: min_pct(self.available_memory_pct, other.available_memory_pct),
        }
    }
}

/// Editor-agnostic execution request for a single piece of a production unit (`LOT-01`, `LOT-02`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PieceExecutionRequest {
    pub job_id: String,
    pub unit_id: UnitId,
    pub record_id: RecordId,
    pub copy_index: u64,
    pub copy_total: u64,
    pub garment_name: String,
    pub variation: Option<String>,
    pub size: String,
    pub player_name: Option<String>,
    pub player_number: Option<String>,
    pub piece_id: BatchPieceId,
    pub piece_name: String,
    pub model_name: String,
    pub revision: String,
    pub output_format: OutputFormat,
    pub relative_path: String,
}

/// Artifact bytes and diagnostics produced by a concrete editor connector for one piece (`LOT-02`).
#[derive(Clone, Debug, PartialEq)]
pub struct ProducedArtifact {
    pub bytes: Vec<u8>,
    pub warnings: Vec<String>,
    pub expected_dimensions_px: Option<(u32, u32)>,
    pub temporary_files_active: usize,
    pub telemetry: Option<ResourceSample>,
}

/// Explicit failure classes returned by a [`PieceExecutor`] (`PLG-04`, `REC-03`, `§3.3`, `§10.2`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExecutionError {
    /// Deterministic piece/unit failure (e.g. fidelity block, missing target, overflow).
    UnitFailure {
        stage: FailureStage,
        message: String,
    },
    /// Loss of conclusive reply, worker crash, timeout, or framing mismatch (`PLG-04`).
    /// Must halt further calls and require explicit reconciliation before retrying.
    IndeterminateSession {
        stage: FailureStage,
        message: String,
    },
    /// Critical memory pressure detected before sending a mutating command (`§3.3`).
    CriticalMemoryPressure { message: String },
    /// Missing, expired, revoked, or invalid commercial authorization (`VAL-04`, `§10.2`).
    AuthorizationDenied { message: String },
    /// Editor connector unavailable, disconnected, or incompatible (`PLG-01`, `PLG-04`).
    SessionUnavailable { message: String },
}

impl fmt::Display for ExecutionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnitFailure { stage, message } => {
                write!(f, "unit failure ({stage:?}): {message}")
            }
            Self::IndeterminateSession { stage, message } => {
                write!(f, "indeterminate session ({stage:?}): {message}")
            }
            Self::CriticalMemoryPressure { message } => {
                write!(f, "critical memory pressure: {message}")
            }
            Self::AuthorizationDenied { message } => write!(f, "authorization denied: {message}"),
            Self::SessionUnavailable { message } => write!(f, "session unavailable: {message}"),
        }
    }
}

impl std::error::Error for ExecutionError {}

/// Universal hexagonal port implemented by each editor connector (TraceDraw, CorelDRAW, Illustrator).
pub trait PieceExecutor {
    /// Declares the output formats verified for this connector (`SAI-01`, `PLG-02`).
    fn supported_formats(&self) -> &[OutputFormat];

    /// Verifies that the editor session is reachable, compatible, and commercially authorized.
    fn check_session(&mut self) -> Result<SessionHealth, ExecutionError>;

    /// Produces one piece artifact from an isolated temporary copy without touching the master.
    fn produce_piece(
        &mut self,
        request: &PieceExecutionRequest,
    ) -> Result<ProducedArtifact, ExecutionError>;

    /// Optional format-specific deep integrity validation run before confirming a staged artifact.
    fn validate_artifact(
        &self,
        _request: &PieceExecutionRequest,
        _bytes: &[u8],
    ) -> Result<(), String> {
        Ok(())
    }

    /// Cooperatively recycles the temporary copy / worker session strictly between confirmed units.
    fn recycle_session(&mut self) -> Result<(), ExecutionError>;

    /// Gracefully shuts down the active connector session at safe points or completion.
    fn close_session(&mut self) -> Result<(), ExecutionError>;
}

/// Cooperative interruption signal inspected immediately and applied at safe points (`REC-01`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum ControlAction {
    Continue = 0,
    Pause = 1,
    CancelRequested = 2,
    CancelConfirmed = 3,
    AbortCancel = 4,
}

impl ControlAction {
    fn from_u8(raw: u8) -> Self {
        match raw {
            1 => Self::Pause,
            2 => Self::CancelRequested,
            3 => Self::CancelConfirmed,
            4 => Self::AbortCancel,
            _ => Self::Continue,
        }
    }
}

/// Thread-safe cooperative control handle shared between callers/UI and [`BatchRunner`].
#[derive(Clone, Debug, Default)]
pub struct RunControl {
    state: Arc<AtomicU8>,
}

impl RunControl {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn state(&self) -> ControlAction {
        ControlAction::from_u8(self.state.load(Ordering::SeqCst))
    }

    pub fn clear(&self) {
        self.state
            .store(ControlAction::Continue as u8, Ordering::SeqCst);
    }

    pub fn request_pause(&self) {
        self.state
            .store(ControlAction::Pause as u8, Ordering::SeqCst);
    }

    pub fn request_cancel(&self) {
        self.state
            .store(ControlAction::CancelRequested as u8, Ordering::SeqCst);
    }

    pub fn confirm_cancel(&self) {
        self.state
            .store(ControlAction::CancelConfirmed as u8, Ordering::SeqCst);
    }

    pub fn abort_cancel(&self) {
        self.state
            .store(ControlAction::AbortCancel as u8, Ordering::SeqCst);
    }
}

/// Live project/catalog/approval precondition verified before running or resuming (`VAL-01`–`VAL-03`).
pub struct ApprovalGuard<'a> {
    pub project: &'a Project,
    pub catalog: &'a Catalog,
    pub approvals: &'a ApprovalBook,
    pub piece_map: BTreeMap<BatchPieceId, PieceId>,
    pub expected_adaptations: BTreeMap<(RecordId, BatchPieceId), Option<AdaptationMode>>,
}

impl<'a> ApprovalGuard<'a> {
    /// Builds an [`ApprovalGuard`] directly from validated [`ApprovedQueueItem`]s, binding
    /// every `(record_id, batch_piece_id)` to its approved `PieceId` and `AdaptationMode`.
    pub fn from_approved_queue(
        project: &'a Project,
        catalog: &'a Catalog,
        approvals: &'a ApprovalBook,
        approved: &[ApprovedQueueItem],
    ) -> Self {
        let mut piece_map = BTreeMap::new();
        let mut expected_adaptations = BTreeMap::new();
        for item in approved {
            for piece in &item.pieces {
                piece_map.insert(piece.batch_piece_id.clone(), piece.piece_id);
                expected_adaptations.insert(
                    (
                        item.queue_item.record_id.clone(),
                        piece.batch_piece_id.clone(),
                    ),
                    piece.adaptation,
                );
            }
        }
        Self {
            project,
            catalog,
            approvals,
            piece_map,
            expected_adaptations,
        }
    }

    fn verify_pending_units(&self, job: &BatchJob) -> Result<(), RunnerError> {
        for unit in job.units() {
            if matches!(unit.status, UnitStatus::Confirmed) {
                continue;
            }
            let record = self.project.record(&unit.record_id).ok_or_else(|| {
                RunnerError::ApprovalPlanMismatch {
                    record_id: unit.record_id.clone(),
                    detail: "record no longer exists in live project".to_string(),
                }
            })?;
            if !self
                .project
                .is_record_ready(self.catalog, &unit.record_id)
                .unwrap_or(false)
            {
                return Err(RunnerError::ApprovalPlanMismatch {
                    record_id: unit.record_id.clone(),
                    detail: "record has unresolved pending review issues".to_string(),
                });
            }
            let garment_id =
                record
                    .garment_id
                    .as_ref()
                    .ok_or_else(|| RunnerError::ApprovalPlanMismatch {
                        record_id: unit.record_id.clone(),
                        detail: "record has no associated garment".to_string(),
                    })?;
            let garment_name = self
                .catalog
                .garment(garment_id)
                .map(|g| g.name.as_str())
                .ok_or_else(|| RunnerError::ApprovalPlanMismatch {
                    record_id: unit.record_id.clone(),
                    detail: "record garment missing from catalog".to_string(),
                })?;
            let size_label = record
                .group_id
                .as_ref()
                .zip(record.size_id.as_ref())
                .and_then(|(gid, sid)| {
                    self.catalog
                        .size_group(garment_id, gid)
                        .and_then(|g| g.size(sid))
                        .map(|s| s.label.as_str())
                })
                .ok_or_else(|| RunnerError::ApprovalPlanMismatch {
                    record_id: unit.record_id.clone(),
                    detail: "record size missing from catalog".to_string(),
                })?;
            let live_variation = record.variation_id.as_ref().and_then(|vid| {
                self.project
                    .variations_for(garment_id)
                    .iter()
                    .find(|v| &v.id == vid)
                    .map(|v| v.name.as_str())
            });

            if garment_name != unit.garment_name
                || size_label != unit.size
                || live_variation != unit.variation.as_deref()
                || record.name != unit.player_name
                || record.number != unit.player_number
                || record.quantity.map(std::num::NonZeroU64::get) != Some(unit.copy_total)
            {
                return Err(RunnerError::ApprovalPlanMismatch {
                    record_id: unit.record_id.clone(),
                    detail: "live record data diverged from planned batch job; replan required"
                        .to_string(),
                });
            }

            let artwork = self.project.artwork(garment_id).ok_or_else(|| {
                RunnerError::ApprovalPlanMismatch {
                    record_id: unit.record_id.clone(),
                    detail: "garment artwork missing from project".to_string(),
                }
            })?;
            let live_piece_ids: BTreeSet<PieceId> =
                artwork.pieces().iter().map(|p| p.id()).collect();
            let mut planned_piece_ids = BTreeSet::new();
            for file in &unit.files {
                let Some(&piece_id) = self.piece_map.get(&file.piece_id) else {
                    return Err(RunnerError::ApprovalMappingMissing {
                        record_id: unit.record_id.clone(),
                        piece_id: file.piece_id.clone(),
                    });
                };
                planned_piece_ids.insert(piece_id);
            }
            if planned_piece_ids != live_piece_ids {
                return Err(RunnerError::ApprovalPlanMismatch {
                    record_id: unit.record_id.clone(),
                    detail: "garment piece set changed after batch planning; replan required"
                        .to_string(),
                });
            }

            for file in &unit.files {
                if matches!(file.status, FileStatus::Confirmed { .. }) {
                    continue;
                }
                let &piece_id = self.piece_map.get(&file.piece_id).expect("verified above");
                let status = self.approvals.piece_status(
                    self.project,
                    self.catalog,
                    &unit.record_id,
                    piece_id,
                );
                match status {
                    PieceApprovalStatus::Approved {
                        adaptation,
                        master_sha256,
                        ..
                    } => {
                        if master_sha256 != file.revision {
                            return Err(RunnerError::ApprovalRevisionMismatch {
                                record_id: unit.record_id.clone(),
                                piece_id: file.piece_id.clone(),
                                expected_revision: file.revision.clone(),
                                approved_revision: master_sha256,
                            });
                        }
                        if let Some(&expected_adapt) = self
                            .expected_adaptations
                            .get(&(unit.record_id.clone(), file.piece_id.clone()))
                            && expected_adapt != adaptation
                        {
                            return Err(RunnerError::ApprovalPlanMismatch {
                                record_id: unit.record_id.clone(),
                                detail: format!(
                                    "approved adaptation mode changed for piece '{}'",
                                    file.piece_id.as_str()
                                ),
                            });
                        }
                    }
                    other => {
                        return Err(RunnerError::ApprovalRequired {
                            record_id: unit.record_id.clone(),
                            piece_id: file.piece_id.clone(),
                            status: Box::new(other),
                        });
                    }
                }
            }
        }
        Ok(())
    }
}

/// Configurable thresholds and lifecycle options for [`BatchRunner`] (`LOT-03`, `D08`).
#[derive(Clone, Debug, PartialEq)]
pub struct RunnerConfig {
    pub consolidated_alert_bytes: u64,
    pub attention_available_pct: f64,
    pub critical_available_pct: f64,
    pub recycle_every_batches: Option<usize>,
    pub recycle_on_memory_alert: bool,
}

impl RunnerConfig {
    /// Validates that configured memory thresholds are finite and well-ordered.
    pub fn validate(&self) -> Result<(), RunnerError> {
        if self.consolidated_alert_bytes == 0 {
            return Err(RunnerError::InvalidConfig(
                "consolidated_alert_bytes must be positive".to_string(),
            ));
        }
        if !self.attention_available_pct.is_finite()
            || !self.critical_available_pct.is_finite()
            || !(0.0..=100.0).contains(&self.attention_available_pct)
            || !(0.0..=100.0).contains(&self.critical_available_pct)
            || self.critical_available_pct > self.attention_available_pct
        {
            return Err(RunnerError::InvalidConfig(
                "available memory percentages must be finite within 0..=100 with critical <= attention"
                    .to_string(),
            ));
        }
        Ok(())
    }
}

impl Default for RunnerConfig {
    fn default() -> Self {
        Self {
            consolidated_alert_bytes: DEFAULT_CONSOLIDATED_ALERT_BYTES,
            attention_available_pct: DEFAULT_ATTENTION_AVAILABLE_PCT,
            critical_available_pct: DEFAULT_CRITICAL_AVAILABLE_PCT,
            recycle_every_batches: None,
            recycle_on_memory_alert: true,
        }
    }
}

/// Warning emitted during a unit piece execution (`REC-04`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UnitWarning {
    pub unit_id: UnitId,
    pub piece_id: BatchPieceId,
    pub message: String,
}

/// Structured operational event recorded during batch execution (`LOT-03`, `REC-01`–`REC-04`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BatchEvent {
    Reconciled {
        previous_status: JobStatus,
        new_status: JobStatus,
        recovered_units: usize,
        flagged_for_review: usize,
    },
    UnitConfirmed {
        unit_id: UnitId,
        files_confirmed: usize,
    },
    FileFailed {
        unit_id: UnitId,
        piece_id: BatchPieceId,
        stage: FailureStage,
        message: String,
    },
    SessionIndeterminate {
        unit_id: UnitId,
        piece_id: BatchPieceId,
        stage: FailureStage,
        message: String,
    },
    BatchCompleted {
        batch_number: usize,
        confirmed_units: usize,
    },
    BatchSizeAdjusted {
        previous_size: usize,
        new_size: usize,
    },
    SessionRecycled {
        after_unit: UnitId,
        reason: String,
    },
    MemoryPressurePaused {
        after_unit: Option<UnitId>,
        reason: String,
    },
    Paused,
    CancelRequested,
    Cancelled,
    Completed,
}

/// Explicit errors returned by [`BatchRunner`].
#[derive(Debug)]
pub enum RunnerError {
    InvalidConfig(String),
    Store(StoreError),
    Batch(BatchError),
    UnsupportedFormat(OutputFormat),
    ApprovalMappingMissing {
        record_id: RecordId,
        piece_id: BatchPieceId,
    },
    ApprovalRevisionMismatch {
        record_id: RecordId,
        piece_id: BatchPieceId,
        expected_revision: String,
        approved_revision: String,
    },
    ApprovalPlanMismatch {
        record_id: RecordId,
        detail: String,
    },
    ApprovalRequired {
        record_id: RecordId,
        piece_id: BatchPieceId,
        status: Box<PieceApprovalStatus>,
    },
    AuthorizationDenied(String),
    SessionUnavailable(String),
}

impl fmt::Display for RunnerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(msg) => write!(f, "invalid runner configuration: {msg}"),
            Self::Store(e) => write!(f, "batch store error: {e}"),
            Self::Batch(e) => write!(f, "batch state error: {e:?}"),
            Self::UnsupportedFormat(fmt) => {
                write!(f, "output format {fmt:?} is not supported by connector")
            }
            Self::ApprovalMappingMissing {
                record_id,
                piece_id,
            } => write!(
                f,
                "missing approval piece mapping for record '{}' piece '{}'",
                record_id.as_str(),
                piece_id.as_str()
            ),
            Self::ApprovalRevisionMismatch {
                record_id,
                piece_id,
                expected_revision,
                approved_revision,
            } => write!(
                f,
                "approval revision mismatch for record '{}' piece '{}': expected {expected_revision}, approved {approved_revision}",
                record_id.as_str(),
                piece_id.as_str()
            ),
            Self::ApprovalPlanMismatch { record_id, detail } => write!(
                f,
                "planned batch job no longer matches live record '{}': {detail}",
                record_id.as_str()
            ),
            Self::ApprovalRequired {
                record_id,
                piece_id,
                status,
            } => write!(
                f,
                "valid preview approval required for record '{}' piece '{}': {status:?}",
                record_id.as_str(),
                piece_id.as_str()
            ),
            Self::AuthorizationDenied(msg) => write!(f, "commercial authorization denied: {msg}"),
            Self::SessionUnavailable(msg) => write!(f, "editor session unavailable: {msg}"),
        }
    }
}

impl std::error::Error for RunnerError {}

impl From<StoreError> for RunnerError {
    fn from(value: StoreError) -> Self {
        Self::Store(value)
    }
}

impl From<BatchError> for RunnerError {
    fn from(value: BatchError) -> Self {
        Self::Batch(value)
    }
}

/// Complete traceable result report for a batch run (`LOT-03`, `REC-04`).
#[derive(Clone, Debug, PartialEq)]
pub struct BatchRunReport {
    pub job_id: String,
    pub progress: BatchProgress,
    pub units: Vec<UnitWorkItem>,
    pub events: Vec<BatchEvent>,
    pub warnings: Vec<UnitWarning>,
    pub max_concurrent_temporaries: usize,
    pub batch_recycles: usize,
    pub telemetry_samples: Vec<ResourceSample>,
    pub reconciliation: Option<ReconciliationReport>,
}

impl BatchRunReport {
    /// Exports a deterministic RFC-4180 CSV report tracing every unit, piece, path, digest,
    /// failure stage, warnings, and review details (`REC-03`, `REC-04`).
    pub fn to_csv_report(&self) -> String {
        let mut out = String::from(
            "unit_id,record_id,copy_index,copy_total,garment,variation,size,player_name,player_number,piece_id,piece_name,model_name,revision,status,failure_stage,relative_path,sha256,detail,warnings\n",
        );
        for unit in &self.units {
            for file in &unit.files {
                let (status_label, stage_label, sha256, detail) = match &file.status {
                    FileStatus::Pending => ("Pending", String::new(), "", ""),
                    FileStatus::Staged { staging_path } => {
                        ("Staged", String::new(), "", staging_path.as_str())
                    }
                    FileStatus::Validated { sha256, .. } => {
                        ("Validated", String::new(), sha256.as_str(), "")
                    }
                    FileStatus::Confirmed { sha256, .. } => {
                        ("Confirmed", String::new(), sha256.as_str(), "")
                    }
                    FileStatus::Failed(err) => (
                        "Failed",
                        format!("{:?}", err.stage),
                        "",
                        err.message.as_str(),
                    ),
                    FileStatus::NeedsReview { reason, .. } => {
                        ("NeedsReview", String::new(), "", reason.as_str())
                    }
                };
                let joined_warnings = self
                    .warnings
                    .iter()
                    .filter(|w| w.unit_id == unit.unit_id && w.piece_id == file.piece_id)
                    .map(|w| w.message.as_str())
                    .collect::<Vec<_>>()
                    .join("; ");
                let cols = [
                    unit.unit_id.0.to_string(),
                    unit.record_id.as_str().to_string(),
                    unit.copy_index.to_string(),
                    unit.copy_total.to_string(),
                    unit.garment_name.clone(),
                    unit.variation.clone().unwrap_or_default(),
                    unit.size.clone(),
                    unit.player_name.clone().unwrap_or_default(),
                    unit.player_number.clone().unwrap_or_default(),
                    file.piece_id.as_str().to_string(),
                    file.piece_name.clone(),
                    file.model_name.clone(),
                    file.revision.clone(),
                    status_label.to_string(),
                    stage_label,
                    file.relative_path.clone(),
                    sha256.to_string(),
                    detail.to_string(),
                    joined_warnings,
                ];
                for (idx, col) in cols.iter().enumerate() {
                    if idx > 0 {
                        out.push(',');
                    }
                    out.push_str(&csv_escape(col));
                }
                out.push('\n');
            }
        }
        out
    }
}

fn csv_escape(field: &str) -> String {
    if field.contains([',', '"', '\n', '\r']) {
        let mut escaped = String::with_capacity(field.len() + 2);
        escaped.push('"');
        for ch in field.chars() {
            if ch == '"' {
                escaped.push('"');
            }
            escaped.push(ch);
        }
        escaped.push('"');
        escaped
    } else {
        field.to_string()
    }
}

/// Validates structural integrity and dimensions of exported artifact bytes before promotion
/// (`LOT-02`, `D09`).
///
/// # Errors
///
/// Returns a descriptive reason string if the bytes are empty, truncated, or violate the format
/// header/footer/dimension contract.
pub fn validate_artifact_bytes(
    format: OutputFormat,
    bytes: &[u8],
    expected_dimensions_px: Option<(u32, u32)>,
) -> Result<(), String> {
    if bytes.is_empty() {
        return Err("exported artifact is empty".to_string());
    }
    match format {
        OutputFormat::Pdf => validate_pdf_bytes(bytes),
        OutputFormat::Png => validate_png_bytes(bytes, expected_dimensions_px),
        OutputFormat::Svg => validate_svg_bytes(bytes),
        OutputFormat::Cdr => validate_cdr_bytes(bytes),
        OutputFormat::Tdraw => validate_tdraw_bytes(bytes),
        OutputFormat::Jpeg => validate_jpeg_bytes(bytes, expected_dimensions_px),
    }
}

fn validate_pdf_bytes(bytes: &[u8]) -> Result<(), String> {
    if !(bytes.starts_with(b"%PDF-1.") || bytes.starts_with(b"%PDF-2.")) {
        return Err("PDF artifact missing %PDF-1.x/%PDF-2.x header".to_string());
    }
    let trimmed = bytes.trim_ascii_end();
    if !trimmed.ends_with(b"%%EOF") {
        return Err("PDF artifact truncated before %%EOF".to_string());
    }
    if !trimmed.windows(9).any(|w| w == b"startxref") {
        return Err("PDF artifact missing startxref trailer".to_string());
    }
    Ok(())
}

fn validate_png_bytes(
    bytes: &[u8],
    expected_dimensions_px: Option<(u32, u32)>,
) -> Result<(), String> {
    const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    const IEND_CHUNK: &[u8; 12] = b"\x00\x00\x00\x00IEND\xae\x42\x60\x82";
    if bytes.len() < 45 || !bytes.starts_with(PNG_SIG) {
        return Err("PNG artifact has invalid signature or truncated body".to_string());
    }
    if !bytes.ends_with(IEND_CHUNK) {
        return Err("PNG artifact missing exact trailing IEND chunk".to_string());
    }

    let mut pos = 8usize;
    let mut saw_ihdr = false;
    let mut saw_idat = false;
    let mut saw_iend = false;

    while pos < bytes.len() {
        if bytes.len() - pos < 12 {
            return Err("PNG artifact has truncated chunk header".to_string());
        }
        let chunk_len =
            u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
                as usize;
        let chunk_type = &bytes[pos + 4..pos + 8];
        let data_start = pos + 8;
        let Some(chunk_end) = data_start
            .checked_add(chunk_len)
            .and_then(|n| n.checked_add(4))
        else {
            return Err("PNG chunk length overflow".to_string());
        };
        if chunk_end > bytes.len() {
            return Err("PNG chunk extends past end of file".to_string());
        }

        if !saw_ihdr {
            if chunk_type != b"IHDR" || chunk_len != 13 {
                return Err("PNG artifact must start with 13-byte IHDR chunk".to_string());
            }
            let width = u32::from_be_bytes([
                bytes[data_start],
                bytes[data_start + 1],
                bytes[data_start + 2],
                bytes[data_start + 3],
            ]);
            let height = u32::from_be_bytes([
                bytes[data_start + 4],
                bytes[data_start + 5],
                bytes[data_start + 6],
                bytes[data_start + 7],
            ]);
            if width == 0 || height == 0 {
                return Err("PNG artifact has zero pixel dimensions".to_string());
            }
            if let Some((ew, eh)) = expected_dimensions_px
                && (width != ew || height != eh)
            {
                return Err(format!(
                    "PNG dimensions {width}x{height} differ from expected {ew}x{eh}"
                ));
            }
            saw_ihdr = true;
        } else if chunk_type == b"IDAT" {
            saw_idat = true;
        } else if chunk_type == b"IEND" {
            if chunk_len != 0 || chunk_end != bytes.len() {
                return Err("PNG IEND chunk is malformed or followed by trailing data".to_string());
            }
            saw_iend = true;
        }
        pos = chunk_end;
    }

    if !saw_ihdr || !saw_idat || !saw_iend {
        return Err("PNG artifact missing required IHDR/IDAT/IEND chunks".to_string());
    }
    Ok(())
}

fn validate_svg_bytes(bytes: &[u8]) -> Result<(), String> {
    let text =
        std::str::from_utf8(bytes).map_err(|e| format!("SVG artifact is not valid UTF-8: {e}"))?;
    let trimmed = text.trim();
    let Some(open_pos) = trimmed.find("<svg") else {
        return Err("SVG artifact missing <svg root tag".to_string());
    };
    let Some(close_pos) = trimmed.rfind("</svg>") else {
        return Err("SVG artifact missing </svg> closing tag".to_string());
    };
    if open_pos >= close_pos || !trimmed.ends_with("</svg>") {
        return Err("SVG artifact has malformed or truncated root element".to_string());
    }
    Ok(())
}

fn validate_cdr_bytes(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..11] == b"CDR" {
        let riff_size = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
        if riff_size < 4 || riff_size.saturating_add(8) > bytes.len() {
            return Err("CDR RIFF container is truncated".to_string());
        }
        return Ok(());
    }
    if bytes.len() >= 22
        && bytes.starts_with(b"PK\x03\x04")
        && bytes.windows(4).any(|w| w == b"PK\x05\x06")
    {
        return Ok(());
    }
    Err("CDR artifact missing complete RIFF/CDR or ZIP container structure".to_string())
}

fn validate_tdraw_bytes(bytes: &[u8]) -> Result<(), String> {
    let is_magic = bytes.len() >= 8 && (bytes.starts_with(b"TDRW") || bytes.starts_with(b"TDRAW"));
    let is_gzip = bytes.len() >= 18 && bytes.starts_with(&[0x1F, 0x8B]);
    let is_zlib = bytes.len() >= 6
        && (bytes[0] & 0x0F) == 8
        && (((u16::from(bytes[0]) << 8) | u16::from(bytes[1])).is_multiple_of(31));
    let is_zip = bytes.len() >= 22
        && bytes.starts_with(b"PK\x03\x04")
        && bytes.windows(4).any(|w| w == b"PK\x05\x06");
    let trimmed = bytes.trim_ascii();
    let is_json =
        trimmed.len() >= 2 && trimmed.first() == Some(&b'{') && trimmed.last() == Some(&b'}');
    if is_magic || is_gzip || is_zlib || is_zip || is_json {
        Ok(())
    } else {
        Err("TDRAW artifact has unrecognized or truncated container header".to_string())
    }
}

fn validate_jpeg_bytes(
    bytes: &[u8],
    expected_dimensions_px: Option<(u32, u32)>,
) -> Result<(), String> {
    if bytes.len() < 16 || !bytes.starts_with(&[0xFF, 0xD8]) {
        return Err("JPEG artifact missing SOI marker or too short".to_string());
    }
    let trimmed = bytes.trim_ascii_end();
    if !trimmed.ends_with(&[0xFF, 0xD9]) {
        return Err("JPEG artifact truncated before EOI marker".to_string());
    }

    let mut pos = 2usize;
    let mut dimensions: Option<(u32, u32)> = None;
    while pos + 1 < trimmed.len() {
        if trimmed[pos] != 0xFF {
            pos += 1;
            continue;
        }
        while pos < trimmed.len() && trimmed[pos] == 0xFF {
            pos += 1;
        }
        if pos >= trimmed.len() {
            break;
        }
        let marker = trimmed[pos];
        pos += 1;
        if marker == 0xD9 || marker == 0xDA {
            // EOI or SOS (compressed entropy data follows until EOI).
            break;
        }
        if matches!(marker, 0x01 | 0xD0..=0xD8) {
            continue;
        }
        if pos + 2 > trimmed.len() {
            return Err("JPEG marker segment truncated".to_string());
        }
        let seg_len = u16::from_be_bytes([trimmed[pos], trimmed[pos + 1]]) as usize;
        if seg_len < 2 || pos + seg_len > trimmed.len() {
            return Err("JPEG marker segment length invalid".to_string());
        }
        if matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF) {
            if seg_len < 7 {
                return Err("JPEG SOF segment truncated".to_string());
            }
            let height = u32::from(u16::from_be_bytes([trimmed[pos + 3], trimmed[pos + 4]]));
            let width = u32::from(u16::from_be_bytes([trimmed[pos + 5], trimmed[pos + 6]]));
            if width == 0 || height == 0 {
                return Err("JPEG artifact has zero pixel dimensions".to_string());
            }
            dimensions = Some((width, height));
            break;
        }
        pos += seg_len;
    }

    let (w, h) =
        dimensions.ok_or_else(|| "JPEG artifact missing SOF dimensions frame".to_string())?;
    if let Some((ew, eh)) = expected_dimensions_px
        && (w != ew || h != eh)
    {
        return Err(format!(
            "JPEG dimensions {w}x{h} differ from expected {ew}x{eh}"
        ));
    }
    Ok(())
}

/// Ensures an opened executor session is closed exactly once on every exit path.
struct SessionGuard<'a, E: PieceExecutor> {
    executor: &'a mut E,
    open: bool,
}

impl<'a, E: PieceExecutor> SessionGuard<'a, E> {
    fn new(executor: &'a mut E) -> Self {
        Self {
            executor,
            open: true,
        }
    }

    fn close_once(&mut self) {
        if self.open {
            self.open = false;
            let _ = self.executor.close_session();
        }
    }
}

impl<E: PieceExecutor> Drop for SessionGuard<'_, E> {
    fn drop(&mut self) {
        self.close_once();
    }
}

/// Editor-agnostic batch production orchestrator.
#[derive(Clone, Debug)]
pub struct BatchRunner {
    config: RunnerConfig,
}

impl BatchRunner {
    pub fn new(config: RunnerConfig) -> Self {
        Self { config }
    }

    pub fn config(&self) -> &RunnerConfig {
        &self.config
    }

    /// Executes or resumes a persisted batch job with pre-reconciliation (`REC-02`), approval
    /// verification (`VAL-03`), safe interruption (`REC-01`), failure isolation (`REC-03`),
    /// session fault handling (`PLG-04`), and adaptive load control (`LOT-03`, `D08`).
    ///
    /// # Errors
    ///
    /// Returns [`RunnerError`] on invalid configuration, unsupported format, missing/invalidated
    /// preview approval, denied commercial authorization, unavailable editor session, or
    /// SQLite/filesystem errors.
    pub fn run_job<E: PieceExecutor>(
        &self,
        store: &mut BatchStore,
        job_id: &str,
        executor: &mut E,
        approval_guard: Option<&ApprovalGuard<'_>>,
        control: &RunControl,
    ) -> Result<BatchRunReport, RunnerError> {
        self.config.validate()?;

        let mut events = Vec::new();
        let mut warnings = Vec::new();
        let mut telemetry_samples = Vec::new();
        let mut max_concurrent_temporaries = 0usize;
        let mut batch_recycles = 0usize;
        let mut reconciliation = None;

        let mut job = store.load_job(job_id)?;
        let dest_dir = PathBuf::from(&job.profile().destination_dir);
        let staging_dir = store.staging_dir_for(job_id, &dest_dir)?;
        let staging_root = dest_dir.join(".grade-staging");
        let staging_root_symlink = fs::symlink_metadata(&staging_root)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false);
        let staging_present = fs::symlink_metadata(&staging_dir).is_ok() || staging_root_symlink;

        // Always reconcile interrupted or staged jobs before dispatching any new editor work (REC-02).
        if job.status() != JobStatus::Pending || staging_present {
            let (reconciled_job, rec_report) = store.reconcile_job(job_id)?;
            events.push(BatchEvent::Reconciled {
                previous_status: rec_report.previous_job_status,
                new_status: rec_report.new_job_status,
                recovered_units: rec_report.recovered_confirmed_units,
                flagged_for_review: rec_report.flagged_for_review_units,
            });
            job = reconciled_job;
            reconciliation = Some(rec_report);
        }

        // Terminal or review-suspended jobs must never trigger new editor calls.
        if matches!(
            job.status(),
            JobStatus::Completed | JobStatus::Cancelled | JobStatus::Suspended
        ) {
            return Ok(build_report(
                job_id,
                &job,
                events,
                warnings,
                max_concurrent_temporaries,
                batch_recycles,
                telemetry_samples,
                reconciliation,
            ));
        }

        // Handle pure control transitions BEFORE approval checks or spawning a worker (REC-01).
        if job.status() == JobStatus::CancelRequested {
            match control.state() {
                ControlAction::CancelConfirmed => {
                    job.confirm_cancel()?;
                    store.checkpoint_job_state(job_id, &job)?;
                    events.push(BatchEvent::Cancelled);
                    return Ok(build_report(
                        job_id,
                        &job,
                        events,
                        warnings,
                        max_concurrent_temporaries,
                        batch_recycles,
                        telemetry_samples,
                        reconciliation,
                    ));
                }
                ControlAction::AbortCancel => {
                    job.abort_cancel_request()?;
                    store.checkpoint_job_state(job_id, &job)?;
                    control.clear();
                    // Preserves Paused without auto-resuming (LOT-04 / REC-01).
                    if job.status() == JobStatus::Paused {
                        events.push(BatchEvent::Paused);
                        return Ok(build_report(
                            job_id,
                            &job,
                            events,
                            warnings,
                            max_concurrent_temporaries,
                            batch_recycles,
                            telemetry_samples,
                            reconciliation,
                        ));
                    }
                }
                _ => {
                    return Ok(build_report(
                        job_id,
                        &job,
                        events,
                        warnings,
                        max_concurrent_temporaries,
                        batch_recycles,
                        telemetry_samples,
                        reconciliation,
                    ));
                }
            }
        }

        match control.state() {
            ControlAction::CancelConfirmed => {
                job.request_cancel()?;
                job.confirm_cancel()?;
                store.checkpoint_job_state(job_id, &job)?;
                events.push(BatchEvent::Cancelled);
                return Ok(build_report(
                    job_id,
                    &job,
                    events,
                    warnings,
                    max_concurrent_temporaries,
                    batch_recycles,
                    telemetry_samples,
                    reconciliation,
                ));
            }
            ControlAction::CancelRequested => {
                job.request_cancel()?;
                store.checkpoint_job_state(job_id, &job)?;
                events.push(BatchEvent::CancelRequested);
                return Ok(build_report(
                    job_id,
                    &job,
                    events,
                    warnings,
                    max_concurrent_temporaries,
                    batch_recycles,
                    telemetry_samples,
                    reconciliation,
                ));
            }
            ControlAction::Pause => {
                if job.status() == JobStatus::Pending {
                    job.start()?;
                }
                if job.status() == JobStatus::Running {
                    job.request_pause()?;
                    job.reach_safe_point()?;
                }
                store.checkpoint_job_state(job_id, &job)?;
                events.push(BatchEvent::Paused);
                return Ok(build_report(
                    job_id,
                    &job,
                    events,
                    warnings,
                    max_concurrent_temporaries,
                    batch_recycles,
                    telemetry_samples,
                    reconciliation,
                ));
            }
            ControlAction::Continue | ControlAction::AbortCancel => {}
        }

        // If no pending or in-progress work remains (e.g., all remaining units are Failed awaiting
        // selective reprocessing), return cleanly without spawning the editor.
        let initial_progress = job.progress();
        if initial_progress.pending_units == 0 && initial_progress.in_progress_units == 0 {
            return Ok(build_report(
                job_id,
                &job,
                events,
                warnings,
                max_concurrent_temporaries,
                batch_recycles,
                telemetry_samples,
                reconciliation,
            ));
        }

        // Validate format support before modifying state or touching the editor (SAI-01, PLG-02).
        let format = job.profile().format;
        if !executor.supported_formats().contains(&format) {
            return Err(RunnerError::UnsupportedFormat(format));
        }

        // Enforce current preview approvals on all remaining units when provided (VAL-01–03).
        if let Some(guard) = approval_guard {
            guard.verify_pending_units(&job)?;
        }

        // Check editor session readiness and commercial authorization (PLG-01, VAL-04).
        let health = match executor.check_session() {
            Ok(h) => h,
            Err(ExecutionError::AuthorizationDenied { message }) => {
                return Err(RunnerError::AuthorizationDenied(message));
            }
            Err(ExecutionError::SessionUnavailable { message }) => {
                return Err(RunnerError::SessionUnavailable(message));
            }
            Err(other) => return Err(RunnerError::SessionUnavailable(other.to_string())),
        };
        if !health.commercial_authorized {
            return Err(RunnerError::AuthorizationDenied(
                "connector session is not commercially authorized".to_string(),
            ));
        }

        let mut session_guard = SessionGuard::new(executor);

        match job.status() {
            JobStatus::Pending => {
                job.start()?;
                store.checkpoint_job_state(job_id, &job)?;
            }
            JobStatus::Paused => {
                job.resume()?;
                store.checkpoint_job_state(job_id, &job)?;
            }
            JobStatus::Running => {}
            _ => {
                session_guard.close_once();
                return Ok(build_report(
                    job_id,
                    &job,
                    events,
                    warnings,
                    max_concurrent_temporaries,
                    batch_recycles,
                    telemetry_samples,
                    reconciliation,
                ));
            }
        }

        let mut units_in_chunk = 0usize;
        let mut completed_batches = job.progress().confirmed_units / job.current_batch_size();

        while job.status() == JobStatus::Running {
            // Check cooperative control strictly BEFORE claiming the next unit (REC-01).
            if self.apply_safe_point_control(store, job_id, &mut job, control, &mut events)? {
                break;
            }

            let Some(unit_id) = job.next_unit()? else {
                if units_in_chunk > 0 {
                    completed_batches += 1;
                    events.push(BatchEvent::BatchCompleted {
                        batch_number: completed_batches,
                        confirmed_units: job.progress().confirmed_units,
                    });
                }
                if job.status() == JobStatus::Completed {
                    store.checkpoint_job_state(job_id, &job)?;
                    events.push(BatchEvent::Completed);
                } else if job.status() == JobStatus::Running {
                    // Pending units exhausted while failed units remain under ContinueOnFailure:
                    // never leave SQLite or report falsely marked Running.
                    job.request_pause()?;
                    job.reach_safe_point()?;
                    store.checkpoint_job_state(job_id, &job)?;
                    events.push(BatchEvent::Paused);
                }
                break;
            };

            // Durably record InProgress BEFORE calling the external editor (REC-02, PLG-04).
            store.checkpoint_unit_state(job_id, &job, unit_id)?;

            let pending_pieces: Vec<PieceExecutionRequest> = {
                let unit = job.unit(unit_id).ok_or(BatchError::UnknownUnit(unit_id))?;
                unit.files
                    .iter()
                    .filter(|f| matches!(f.status, FileStatus::Pending))
                    .map(|f| PieceExecutionRequest {
                        job_id: job_id.to_string(),
                        unit_id,
                        record_id: unit.record_id.clone(),
                        copy_index: unit.copy_index,
                        copy_total: unit.copy_total,
                        garment_name: unit.garment_name.clone(),
                        variation: unit.variation.clone(),
                        size: unit.size.clone(),
                        player_name: unit.player_name.clone(),
                        player_number: unit.player_number.clone(),
                        piece_id: f.piece_id.clone(),
                        piece_name: f.piece_name.clone(),
                        model_name: f.model_name.clone(),
                        revision: f.revision.clone(),
                        output_format: format,
                        relative_path: f.relative_path.clone(),
                    })
                    .collect()
            };

            // Phase A: produce, stage, and validate EVERY pending piece before publishing ANY file
            // of this unit (REC-03 multi-piece atomicity).
            let mut unit_failed = false;
            let mut halt_loop = false;
            let mut deferred_error: Option<RunnerError> = None;
            let mut unit_telemetry: Option<ResourceSample> = None;

            for req in &pending_pieces {
                match session_guard.executor.produce_piece(req) {
                    Ok(artifact) => {
                        let job_staged_files = count_tracked_staging_files(&job);
                        let concurrent = artifact
                            .temporary_files_active
                            .saturating_add(job_staged_files)
                            .saturating_add(1);
                        max_concurrent_temporaries = max_concurrent_temporaries.max(concurrent);
                        for w in artifact.warnings {
                            warnings.push(UnitWarning {
                                unit_id,
                                piece_id: req.piece_id.clone(),
                                message: w,
                            });
                        }
                        if let Some(sample) = artifact.telemetry {
                            unit_telemetry = Some(match unit_telemetry {
                                Some(prev) => prev.merge_worst(sample),
                                None => sample,
                            });
                            telemetry_samples.push(sample);
                        }
                        let expected_px = artifact.expected_dimensions_px;
                        let stage_res = store.stage_and_validate_file(
                            job_id,
                            &mut job,
                            unit_id,
                            &req.piece_id,
                            &artifact.bytes,
                            |bytes| {
                                validate_artifact_bytes(format, bytes, expected_px)?;
                                session_guard.executor.validate_artifact(req, bytes)
                            },
                        );
                        match stage_res {
                            Ok(_sha) => {}
                            Err(StoreError::ValidationFailed(msg)) => {
                                events.push(BatchEvent::FileFailed {
                                    unit_id,
                                    piece_id: req.piece_id.clone(),
                                    stage: FailureStage::ValidateArtifact,
                                    message: msg,
                                });
                                unit_failed = true;
                                break;
                            }
                            Err(other) => {
                                session_guard.close_once();
                                return Err(RunnerError::Store(other));
                            }
                        }
                    }
                    Err(ExecutionError::UnitFailure { stage, message }) => {
                        let normalized = if message.trim().is_empty() {
                            "piece execution failed".to_string()
                        } else {
                            message
                        };
                        job.fail_file(unit_id, &req.piece_id, stage, normalized.clone())?;
                        store.checkpoint_file_state(job_id, &job, unit_id, &req.piece_id)?;
                        events.push(BatchEvent::FileFailed {
                            unit_id,
                            piece_id: req.piece_id.clone(),
                            stage,
                            message: normalized,
                        });
                        unit_failed = true;
                        break;
                    }
                    Err(ExecutionError::IndeterminateSession { stage, message }) => {
                        // PLG-04: never repeat export without reconciliation; halt immediately.
                        let normalized = if message.trim().is_empty() {
                            "session terminated without conclusive reply".to_string()
                        } else {
                            message
                        };
                        let reason = format!("{stage:?}: {normalized}");
                        job.flag_file_for_review(unit_id, &req.piece_id, reason)?;
                        store.checkpoint_file_state(job_id, &job, unit_id, &req.piece_id)?;
                        events.push(BatchEvent::SessionIndeterminate {
                            unit_id,
                            piece_id: req.piece_id.clone(),
                            stage,
                            message: normalized,
                        });
                        unit_failed = true;
                        halt_loop = true;
                        break;
                    }
                    Err(ExecutionError::CriticalMemoryPressure { message }) => {
                        // §3.3: roll back any Phase-A staged files of this unit and suspend cleanly.
                        store.release_unit_to_pending(job_id, &mut job, unit_id)?;
                        job.suspend()?;
                        store.checkpoint_job_state(job_id, &job)?;
                        events.push(BatchEvent::MemoryPressurePaused {
                            after_unit: None,
                            reason: message,
                        });
                        unit_failed = true;
                        halt_loop = true;
                        break;
                    }
                    Err(ExecutionError::AuthorizationDenied { message }) => {
                        store.release_unit_to_pending(job_id, &mut job, unit_id)?;
                        job.suspend()?;
                        store.checkpoint_job_state(job_id, &job)?;
                        unit_failed = true;
                        halt_loop = true;
                        deferred_error = Some(RunnerError::AuthorizationDenied(message));
                        break;
                    }
                    Err(ExecutionError::SessionUnavailable { message }) => {
                        store.release_unit_to_pending(job_id, &mut job, unit_id)?;
                        job.suspend()?;
                        store.checkpoint_job_state(job_id, &job)?;
                        unit_failed = true;
                        halt_loop = true;
                        deferred_error = Some(RunnerError::SessionUnavailable(message));
                        break;
                    }
                }
            }

            if let Some(err) = deferred_error {
                session_guard.close_once();
                return Err(err);
            }
            if halt_loop {
                break;
            }

            // Phase B: promote & confirm all validated files of this unit only if every piece succeeded.
            if !unit_failed {
                let validated_piece_ids: Vec<BatchPieceId> = job
                    .unit(unit_id)
                    .ok_or(BatchError::UnknownUnit(unit_id))?
                    .files
                    .iter()
                    .filter(|f| matches!(f.status, FileStatus::Validated { .. }))
                    .map(|f| f.piece_id.clone())
                    .collect();

                for piece_id in &validated_piece_ids {
                    if let Err(err) =
                        store.publish_and_confirm_file(job_id, &mut job, unit_id, piece_id)
                    {
                        session_guard.close_once();
                        return Err(RunnerError::Store(err));
                    }
                }

                if matches!(job.unit_status(unit_id), Some(UnitStatus::Confirmed)) {
                    let files_confirmed = job.unit(unit_id).map_or(0, |u| u.files.len());
                    events.push(BatchEvent::UnitConfirmed {
                        unit_id,
                        files_confirmed,
                    });
                    units_in_chunk += 1;

                    if job.status() == JobStatus::Completed {
                        if units_in_chunk > 0 {
                            completed_batches += 1;
                            events.push(BatchEvent::BatchCompleted {
                                batch_number: completed_batches,
                                confirmed_units: job.progress().confirmed_units,
                            });
                        }
                        events.push(BatchEvent::Completed);
                        break;
                    }

                    // Safe point reached right after unit confirmation: check pause/cancel first.
                    if self.apply_safe_point_control(
                        store,
                        job_id,
                        &mut job,
                        control,
                        &mut events,
                    )? {
                        break;
                    }

                    // Adaptive load & memory telemetry evaluation strictly between confirmed units (LOT-03, D08).
                    let mut recycled_this_unit = false;
                    if let Some(sample) = unit_telemetry {
                        let critical = sample
                            .available_memory_pct
                            .is_some_and(|p| p < self.config.critical_available_pct);
                        if critical {
                            job.suspend()?;
                            store.checkpoint_job_state(job_id, &job)?;
                            events.push(BatchEvent::MemoryPressurePaused {
                                after_unit: Some(unit_id),
                                reason: format!(
                                    "available RAM {:.1}% below critical threshold {:.1}%",
                                    sample.available_memory_pct.unwrap_or(0.0),
                                    self.config.critical_available_pct
                                ),
                            });
                            break;
                        }

                        let consolidated = sample
                            .consolidated_rss_bytes
                            .or(sample.worker_rss_bytes)
                            .unwrap_or(0);
                        let alert = consolidated >= self.config.consolidated_alert_bytes;
                        let attention = sample
                            .available_memory_pct
                            .is_some_and(|p| p <= self.config.attention_available_pct);

                        if alert || attention {
                            if matches!(
                                job.load_profile(),
                                LoadProfile::BalancedAuto
                                    | LoadProfile::Performance
                                    | LoadProfile::Economic
                            ) {
                                let current = job.current_batch_size().get();
                                let reduced = (current / 2).max(1);
                                if reduced < current
                                    && let Some(nz) = NonZeroUsize::new(reduced)
                                {
                                    job.adjust_batch_size(nz);
                                    store.checkpoint_job_state(job_id, &job)?;
                                    events.push(BatchEvent::BatchSizeAdjusted {
                                        previous_size: current,
                                        new_size: reduced,
                                    });
                                }
                            }
                            if self.config.recycle_on_memory_alert {
                                if let Err(err) = session_guard.executor.recycle_session() {
                                    events.push(BatchEvent::MemoryPressurePaused {
                                        after_unit: Some(unit_id),
                                        reason: format!("recycle failed under memory alert: {err}"),
                                    });
                                    job.suspend()?;
                                    store.checkpoint_job_state(job_id, &job)?;
                                    if let ExecutionError::AuthorizationDenied { message } = err {
                                        session_guard.close_once();
                                        return Err(RunnerError::AuthorizationDenied(message));
                                    }
                                    break;
                                }
                                batch_recycles += 1;
                                recycled_this_unit = true;
                                events.push(BatchEvent::SessionRecycled {
                                    after_unit: unit_id,
                                    reason: if alert {
                                        "consolidated memory alert threshold reached".to_string()
                                    } else {
                                        "available memory attention threshold reached".to_string()
                                    },
                                });
                            }
                        }
                    }

                    // Batch chunk boundary accounting and optional periodic recycling (LOT-02).
                    if units_in_chunk >= job.current_batch_size().get() {
                        units_in_chunk = 0;
                        completed_batches += 1;
                        let progress = job.progress();
                        events.push(BatchEvent::BatchCompleted {
                            batch_number: completed_batches,
                            confirmed_units: progress.confirmed_units,
                        });
                        if !recycled_this_unit
                            && progress.pending_units > 0
                            && self
                                .config
                                .recycle_every_batches
                                .is_some_and(|n| n > 0 && completed_batches.is_multiple_of(n))
                        {
                            if let Err(err) = session_guard.executor.recycle_session() {
                                job.suspend()?;
                                store.checkpoint_job_state(job_id, &job)?;
                                session_guard.close_once();
                                return Err(match err {
                                    ExecutionError::AuthorizationDenied { message } => {
                                        RunnerError::AuthorizationDenied(message)
                                    }
                                    other => RunnerError::SessionUnavailable(other.to_string()),
                                });
                            }
                            batch_recycles += 1;
                            events.push(BatchEvent::SessionRecycled {
                                after_unit: unit_id,
                                reason: format!("completed batch {completed_batches}"),
                            });
                        }
                    }
                }
            } else if job.status() == JobStatus::Suspended {
                // SuspendOnFailure halted the job cleanly.
                break;
            }
        }

        session_guard.close_once();

        Ok(build_report(
            job_id,
            &job,
            events,
            warnings,
            max_concurrent_temporaries,
            batch_recycles,
            telemetry_samples,
            reconciliation,
        ))
    }

    fn apply_safe_point_control(
        &self,
        store: &mut BatchStore,
        job_id: &str,
        job: &mut BatchJob,
        control: &RunControl,
        events: &mut Vec<BatchEvent>,
    ) -> Result<bool, RunnerError> {
        match control.state() {
            ControlAction::Continue | ControlAction::AbortCancel => Ok(false),
            ControlAction::Pause => {
                job.request_pause()?;
                job.reach_safe_point()?;
                store.checkpoint_job_state(job_id, job)?;
                events.push(BatchEvent::Paused);
                Ok(true)
            }
            ControlAction::CancelRequested => {
                job.request_cancel()?;
                store.checkpoint_job_state(job_id, job)?;
                events.push(BatchEvent::CancelRequested);
                Ok(true)
            }
            ControlAction::CancelConfirmed => {
                job.request_cancel()?;
                job.confirm_cancel()?;
                store.checkpoint_job_state(job_id, job)?;
                events.push(BatchEvent::Cancelled);
                Ok(true)
            }
        }
    }
}

fn count_tracked_staging_files(job: &BatchJob) -> usize {
    job.units()
        .iter()
        .flat_map(|u| u.files.iter())
        .filter(|f| f.status.staging_path().is_some())
        .count()
}

#[allow(clippy::too_many_arguments)]
fn build_report(
    job_id: &str,
    job: &BatchJob,
    events: Vec<BatchEvent>,
    warnings: Vec<UnitWarning>,
    max_concurrent_temporaries: usize,
    batch_recycles: usize,
    telemetry_samples: Vec<ResourceSample>,
    reconciliation: Option<ReconciliationReport>,
) -> BatchRunReport {
    BatchRunReport {
        job_id: job_id.to_string(),
        progress: job.progress(),
        units: job.units().to_vec(),
        events,
        warnings,
        max_concurrent_temporaries,
        batch_recycles,
        telemetry_samples,
        reconciliation,
    }
}
