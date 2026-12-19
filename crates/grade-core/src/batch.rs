//! Batch production planning, output profiles, execution state machine, safe interruption,
//! failure isolation, and selective reprocessing (SAI-01, LOT-01, LOT-03, REC-01, REC-03, REC-04).
//!
//! This module is pure domain logic in memory: it performs no filesystem or editor I/O and
//! introduces no external dependencies. Durable SQLite checkpoints (`REC-02`, `D09`) and
//! TraceDraw worker execution (`LOT-02`, `D08`) build on top of these types.

use std::collections::{BTreeMap, BTreeSet};
use std::num::{NonZeroU64, NonZeroUsize};

use crate::approval::{AdaptationMode, ApprovalBook, PieceApprovalStatus};
use crate::art::PieceId;
use crate::catalog::Catalog;
use crate::project::Project;
use crate::records::RecordId;

/// Strongly typed identifier for a piece within a batch job.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct BatchPieceId(String);

impl BatchPieceId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// 1-based sequential identifier for an expanded production unit.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct UnitId(pub u64);

/// Supported export formats for batch output profiles (SAI-01).
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum OutputFormat {
    Pdf,
    Jpeg,
    Png,
    Svg,
    Cdr,
    Tdraw,
}

impl OutputFormat {
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Pdf => "pdf",
            Self::Jpeg => "jpg",
            Self::Png => "png",
            Self::Svg => "svg",
            Self::Cdr => "cdr",
            Self::Tdraw => "tdraw",
        }
    }
}

/// Folder organization strategy under the configured destination directory (SAI-01).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OutputOrganization {
    Flat,
    ByPlayer,
    BySize,
    ByPiece,
    ByModel,
    ByBatch,
}

/// Token used to compose output file names (SAI-01).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NameToken {
    Size,
    Number,
    Name,
    Piece,
    Model,
    UnitId,
    CopyIndex,
    Variation,
    Literal(String),
}

/// Policy applied when a planned output path collides with another planned or existing file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CollisionPolicy {
    BlockForReview,
    GenerateUniqueName,
    OverwriteWithAuthorization { reason: String },
}

/// Output destination, format, folder organization, naming template, and collision policy (SAI-01).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OutputProfile {
    pub destination_dir: String,
    pub format: OutputFormat,
    pub organization: OutputOrganization,
    pub name_template: Vec<NameToken>,
    pub separator: String,
    pub collision_policy: CollisionPolicy,
}

impl OutputProfile {
    pub fn validate(&self, supported_formats: &[OutputFormat]) -> Result<(), BatchError> {
        if self.destination_dir.trim().is_empty() {
            return Err(BatchError::EmptyDestination);
        }
        if !supported_formats.contains(&self.format) {
            return Err(BatchError::UnsupportedFormat(self.format));
        }
        if self.name_template.is_empty() {
            return Err(BatchError::EmptyNameTemplate);
        }
        if !is_safe_separator(&self.separator) {
            return Err(BatchError::InvalidSeparator(self.separator.clone()));
        }
        if let CollisionPolicy::OverwriteWithAuthorization { reason } = &self.collision_policy
            && reason.trim().is_empty()
        {
            return Err(BatchError::MissingOverwriteAuthorization);
        }
        Ok(())
    }
}

/// Load profile controlling initial batch chunk sizing (LOT-01, LOT-03).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LoadProfile {
    Economic,
    BalancedAuto,
    Performance,
    Manual { units_per_batch: NonZeroUsize },
}

impl LoadProfile {
    pub fn initial_batch_size(self) -> NonZeroUsize {
        match self {
            Self::Economic => NonZeroUsize::new(1).expect("non-zero"),
            Self::BalancedAuto => NonZeroUsize::new(10).expect("non-zero"),
            Self::Performance => NonZeroUsize::new(20).expect("non-zero"),
            Self::Manual { units_per_batch } => units_per_batch,
        }
    }
}

/// Policy applied when a unit fails during execution (REC-03).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FailurePolicy {
    ContinueOnFailure,
    SuspendOnFailure,
}

/// Stage at which a unit file failed (REC-03).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FailureStage {
    PrepareCopy,
    Compose,
    ExportStaging,
    ValidateArtifact,
    ConfirmOutput,
    Cleanup,
}

/// Piece specification required for each expanded unit (LOT-01).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PieceOutputSpec {
    pub piece_id: BatchPieceId,
    pub piece_name: String,
    pub model_name: String,
    pub revision: String,
}

/// Validated record input used to expand the production queue (LOT-01).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QueueItemInput {
    pub record_id: RecordId,
    pub quantity: NonZeroU64,
    pub garment_name: String,
    pub variation: Option<String>,
    pub size: String,
    pub player_name: Option<String>,
    pub player_number: Option<String>,
    pub pieces: Vec<PieceOutputSpec>,
}

/// Planned output file belonging to a unit.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlannedFile {
    pub piece_id: BatchPieceId,
    pub piece_name: String,
    pub model_name: String,
    pub revision: String,
    pub relative_path: String,
    pub overwrote_existing: bool,
    pub status: FileStatus,
}

/// Explicit lifecycle state of an individual output file (LOT-02, REC-02, REC-03).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FileStatus {
    Pending,
    Staged {
        staging_path: String,
    },
    Validated {
        staging_path: String,
        sha256: String,
    },
    Confirmed {
        final_path: String,
        sha256: String,
    },
    Failed(UnitFailure),
    NeedsReview {
        reason: String,
        staging_path: Option<String>,
    },
}

impl FileStatus {
    /// Returns any staging filename still referenced by this file (including retained evidence).
    pub fn staging_path(&self) -> Option<&str> {
        match self {
            Self::Staged { staging_path } | Self::Validated { staging_path, .. } => {
                Some(staging_path.as_str())
            }
            Self::NeedsReview { staging_path, .. } => staging_path.as_deref(),
            Self::Failed(err) => err.staging_path.as_deref(),
            Self::Pending | Self::Confirmed { .. } => None,
        }
    }
}

/// Structured failure record for a single unit/piece (REC-03).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UnitFailure {
    pub record_id: RecordId,
    pub unit_id: UnitId,
    pub piece_id: BatchPieceId,
    pub revision: String,
    pub stage: FailureStage,
    pub message: String,
    pub target_path: String,
    pub staging_path: Option<String>,
}

/// Explicit lifecycle state of a production unit (LOT-02, REC-01, REC-03).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UnitStatus {
    Pending,
    InProgress,
    Staged,
    Validated,
    Confirmed,
    Failed(Vec<UnitFailure>),
    NeedsReview { reason: String },
}

/// Expanded unit work item preserving traceability to its source record (LOT-01, REC-04).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UnitWorkItem {
    pub unit_id: UnitId,
    pub record_id: RecordId,
    pub copy_index: u64,
    pub copy_total: u64,
    pub batch_index: usize,
    pub garment_name: String,
    pub variation: Option<String>,
    pub size: String,
    pub player_name: Option<String>,
    pub player_number: Option<String>,
    pub files: Vec<PlannedFile>,
    pub status: UnitStatus,
}

/// Lifecycle state of the overall batch job (LOT-03, REC-01).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JobStatus {
    Pending,
    Running,
    PauseRequested,
    Paused,
    CancelRequested,
    Cancelled,
    Suspended,
    Completed,
}

/// Progress snapshot distinguishing unit counts from file counts (LOT-01, LOT-03, REC-04).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BatchProgress {
    pub status: JobStatus,
    pub total_units: usize,
    pub total_files: usize,
    pub pending_units: usize,
    pub in_progress_units: usize,
    pub confirmed_units: usize,
    pub confirmed_files: usize,
    pub failed_units: usize,
    pub needs_review_units: usize,
}

/// Explicit domain errors for batch planning and execution.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BatchError {
    EmptyDestination,
    UnsupportedFormat(OutputFormat),
    EmptyNameTemplate,
    InvalidSeparator(String),
    MissingOverwriteAuthorization,
    EmptyQueue,
    MissingPieces(RecordId),
    DuplicatePieceId {
        record_id: RecordId,
        piece_id: BatchPieceId,
    },
    UnitCountOverflow,
    PathCollision {
        path: String,
    },
    InvalidJobTransition {
        from: JobStatus,
        action: &'static str,
    },
    UnknownUnit(UnitId),
    UnknownPiece {
        unit_id: UnitId,
        piece_id: BatchPieceId,
    },
    InvalidFileTransition {
        unit_id: UnitId,
        piece_id: BatchPieceId,
        action: &'static str,
    },
    UnitInProgress(UnitId),
    UnitAlreadyConfirmed(UnitId),
    EmptyFailureMessage,
    EmptyPath,
    InvalidSnapshot(String),
}

/// Serializable-agnostic snapshot of a `BatchJob` for hexagonal persistence adapters (REC-02).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BatchSnapshot {
    pub profile: OutputProfile,
    pub load_profile: LoadProfile,
    pub current_batch_size: NonZeroUsize,
    pub failure_policy: FailurePolicy,
    pub status: JobStatus,
    pub pre_cancel_status: Option<JobStatus>,
    pub units: Vec<UnitWorkItem>,
}

/// Filesystem-agnostic observation of a planned file during crash reconciliation (REC-02, D09).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ObservedFileState {
    pub final_exists: bool,
    pub final_sha256: Option<String>,
    pub final_confined_valid: bool,
    pub staging_exists: bool,
    pub staging_sha256: Option<String>,
    pub staging_confined_valid: bool,
}

impl ObservedFileState {
    pub fn absent() -> Self {
        Self {
            final_exists: false,
            final_sha256: None,
            final_confined_valid: true,
            staging_exists: false,
            staging_sha256: None,
            staging_confined_valid: true,
        }
    }
}

/// Pure reconciliation decision for a single planned file (REC-02, D09).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FileReconciliationAction {
    KeepConfirmed {
        final_path: String,
        sha256: String,
    },
    PromoteFromStaging {
        staging_path: String,
        final_path: String,
        sha256: String,
    },
    ConfirmExistingFinal {
        final_path: String,
        sha256: String,
        cleanup_staging: Option<String>,
    },
    ResetToPending {
        cleanup_staging: Option<String>,
        reason: String,
    },
    KeepPending,
    KeepFailed,
    FlagForReview {
        reason: String,
    },
}

/// Pure reconciliation plan for a single unit.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UnitReconciliationPlan {
    pub unit_id: UnitId,
    pub file_actions: Vec<(BatchPieceId, FileReconciliationAction)>,
}

/// Full pure reconciliation plan computed before any filesystem mutation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReconciliationPlan {
    pub unit_plans: Vec<UnitReconciliationPlan>,
}

/// Reconciliation outcome recorded for a single unit after applying physical results.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UnitReconciliationSummary {
    pub unit_id: UnitId,
    pub previous_status: UnitStatus,
    pub new_status: UnitStatus,
    pub file_actions: Vec<(BatchPieceId, FileReconciliationAction)>,
}

/// Full reconciliation report returned after crash recovery (REC-02).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReconciliationReport {
    pub previous_job_status: JobStatus,
    pub new_job_status: JobStatus,
    pub kept_confirmed_units: usize,
    pub recovered_confirmed_units: usize,
    pub reset_to_pending_units: usize,
    pub kept_failed_units: usize,
    pub flagged_for_review_units: usize,
    pub orphan_staging_files: Vec<String>,
    pub unit_summaries: Vec<UnitReconciliationSummary>,
}

/// Verified binding between a planned batch piece and its currently approved project piece
/// (VAL-01–03, LOT-01–02).
#[derive(Clone, Debug, PartialEq)]
pub struct ApprovedPieceBinding {
    pub batch_piece_id: BatchPieceId,
    pub piece_id: PieceId,
    pub piece_name: String,
    pub adaptation: Option<AdaptationMode>,
    pub master_sha256: String,
    pub composition_sha256: String,
    pub preview_sha256: String,
}

/// Queue item constructed strictly from currently approved pieces of a project record.
#[derive(Clone, Debug, PartialEq)]
pub struct ApprovedQueueItem {
    pub queue_item: QueueItemInput,
    pub pieces: Vec<ApprovedPieceBinding>,
}

/// Explicit errors returned when verifying live preview approvals before starting a batch job.
#[derive(Clone, Debug, PartialEq)]
pub enum BatchApprovalError {
    EmptySelection,
    DuplicateRecord(RecordId),
    UnknownRecord(RecordId),
    RecordPendingReview(RecordId),
    InvalidQuantity(RecordId),
    MissingGarment(RecordId),
    MissingArtwork(RecordId),
    EmptyArtwork(RecordId),
    PieceNotApproved {
        record_id: RecordId,
        piece_id: PieceId,
        piece_name: String,
        status: Box<PieceApprovalStatus>,
    },
}

/// Validates that every selected record and every piece in its garment artwork has a currently
/// valid preview approval in `approvals` (`VAL-01–03`), returning traceable [`ApprovedQueueItem`]s
/// ready for [`BatchJob::plan`].
pub fn build_approved_queue(
    project: &Project,
    catalog: &Catalog,
    approvals: &ApprovalBook,
    record_ids: &[RecordId],
) -> Result<Vec<ApprovedQueueItem>, BatchApprovalError> {
    if record_ids.is_empty() {
        return Err(BatchApprovalError::EmptySelection);
    }

    let mut seen_records = BTreeSet::new();
    let mut out = Vec::with_capacity(record_ids.len());
    for record_id in record_ids {
        if !seen_records.insert(record_id.as_str()) {
            return Err(BatchApprovalError::DuplicateRecord(record_id.clone()));
        }
        let record = project
            .record(record_id)
            .ok_or_else(|| BatchApprovalError::UnknownRecord(record_id.clone()))?;
        if !project.is_record_ready(catalog, record_id).unwrap_or(false) {
            return Err(BatchApprovalError::RecordPendingReview(record_id.clone()));
        }
        let qty = record
            .quantity
            .ok_or_else(|| BatchApprovalError::InvalidQuantity(record_id.clone()))?;
        let garment_id = record
            .garment_id
            .as_ref()
            .ok_or_else(|| BatchApprovalError::MissingGarment(record_id.clone()))?;
        let garment_name = catalog
            .garment(garment_id)
            .map(|g| g.name.clone())
            .ok_or_else(|| BatchApprovalError::MissingGarment(record_id.clone()))?;
        let group_id = record
            .group_id
            .as_ref()
            .ok_or_else(|| BatchApprovalError::RecordPendingReview(record_id.clone()))?;
        let size_id = record
            .size_id
            .as_ref()
            .ok_or_else(|| BatchApprovalError::RecordPendingReview(record_id.clone()))?;
        let size_label = catalog
            .size_group(garment_id, group_id)
            .and_then(|g| g.size(size_id))
            .map(|s| s.label.clone())
            .ok_or_else(|| BatchApprovalError::RecordPendingReview(record_id.clone()))?;
        let variation_name = record.variation_id.as_ref().and_then(|vid| {
            project
                .variations_for(garment_id)
                .iter()
                .find(|v| &v.id == vid)
                .map(|v| v.name.clone())
        });
        let artwork = project
            .artwork(garment_id)
            .ok_or_else(|| BatchApprovalError::MissingArtwork(record_id.clone()))?;
        if artwork.pieces().is_empty() {
            return Err(BatchApprovalError::EmptyArtwork(record_id.clone()));
        }
        let model_name = project.name().to_owned();

        let mut piece_specs = Vec::with_capacity(artwork.pieces().len());
        let mut approved_pieces = Vec::with_capacity(artwork.pieces().len());

        for piece in artwork.pieces() {
            let status = approvals.piece_status(project, catalog, record_id, piece.id());
            let (adaptation, master_sha256, composition_sha256, preview_sha256) = match status {
                PieceApprovalStatus::Approved {
                    adaptation,
                    master_sha256,
                    composition_sha256,
                    preview_sha256,
                } => (
                    adaptation,
                    master_sha256,
                    composition_sha256,
                    preview_sha256,
                ),
                other => {
                    return Err(BatchApprovalError::PieceNotApproved {
                        record_id: record_id.clone(),
                        piece_id: piece.id(),
                        piece_name: piece.name().to_owned(),
                        status: Box::new(other),
                    });
                }
            };

            let batch_piece_id = BatchPieceId::new(format!(
                "garment-{}-piece-{}",
                garment_id.as_str(),
                piece.id().raw()
            ));
            piece_specs.push(PieceOutputSpec {
                piece_id: batch_piece_id.clone(),
                piece_name: piece.name().to_owned(),
                model_name: model_name.clone(),
                revision: master_sha256.clone(),
            });
            approved_pieces.push(ApprovedPieceBinding {
                batch_piece_id,
                piece_id: piece.id(),
                piece_name: piece.name().to_owned(),
                adaptation,
                master_sha256,
                composition_sha256,
                preview_sha256,
            });
        }

        out.push(ApprovedQueueItem {
            queue_item: QueueItemInput {
                record_id: record_id.clone(),
                quantity: qty,
                garment_name,
                variation: variation_name,
                size: size_label,
                player_name: record.name.clone(),
                player_number: record.number.clone(),
                pieces: piece_specs,
            },
            pieces: approved_pieces,
        });
    }

    Ok(out)
}

/// Planned and stateful batch production job.
#[derive(Clone, Debug)]
pub struct BatchJob {
    profile: OutputProfile,
    load_profile: LoadProfile,
    current_batch_size: NonZeroUsize,
    failure_policy: FailurePolicy,
    status: JobStatus,
    pre_cancel_status: Option<JobStatus>,
    units: Vec<UnitWorkItem>,
    chunks: Vec<Vec<UnitId>>,
}

impl BatchJob {
    /// Plans a batch job by validating the output profile, expanding records into traceable units,
    /// resolving output paths with collision handling, and partitioning into batch chunks.
    pub fn plan(
        profile: OutputProfile,
        supported_formats: &[OutputFormat],
        load_profile: LoadProfile,
        failure_policy: FailurePolicy,
        items: Vec<QueueItemInput>,
        existing_paths: &BTreeSet<String>,
    ) -> Result<Self, BatchError> {
        profile.validate(supported_formats)?;
        if items.is_empty() {
            return Err(BatchError::EmptyQueue);
        }

        let batch_size = load_profile.initial_batch_size();
        let mut units = Vec::new();
        let mut planned_paths: BTreeSet<String> = BTreeSet::new();
        let mut next_unit_num: u64 = 1;

        for item in items {
            if item.pieces.is_empty() {
                return Err(BatchError::MissingPieces(item.record_id));
            }
            let mut seen_pieces = BTreeSet::new();
            for piece in &item.pieces {
                if !seen_pieces.insert(piece.piece_id.clone()) {
                    return Err(BatchError::DuplicatePieceId {
                        record_id: item.record_id,
                        piece_id: piece.piece_id.clone(),
                    });
                }
            }

            let qty = item.quantity.get();
            for copy_index in 1..=qty {
                let unit_id = UnitId(next_unit_num);
                next_unit_num = next_unit_num
                    .checked_add(1)
                    .ok_or(BatchError::UnitCountOverflow)?;

                let batch_index = (units.len() / batch_size) + 1;
                let mut planned_files = Vec::with_capacity(item.pieces.len());

                for piece in &item.pieces {
                    let raw_rel = compose_relative_path(
                        &profile,
                        &item,
                        piece,
                        unit_id,
                        copy_index,
                        batch_index,
                    );
                    let (relative_path, overwrote_existing) = resolve_collision(
                        &raw_rel,
                        &profile.collision_policy,
                        existing_paths,
                        &mut planned_paths,
                    )?;
                    planned_files.push(PlannedFile {
                        piece_id: piece.piece_id.clone(),
                        piece_name: piece.piece_name.clone(),
                        model_name: piece.model_name.clone(),
                        revision: piece.revision.clone(),
                        relative_path,
                        overwrote_existing,
                        status: FileStatus::Pending,
                    });
                }

                units.push(UnitWorkItem {
                    unit_id,
                    record_id: item.record_id.clone(),
                    copy_index,
                    copy_total: qty,
                    batch_index,
                    garment_name: item.garment_name.clone(),
                    variation: item.variation.clone(),
                    size: item.size.clone(),
                    player_name: item.player_name.clone(),
                    player_number: item.player_number.clone(),
                    files: planned_files,
                    status: UnitStatus::Pending,
                });
            }
        }

        let chunks = build_chunks(&units, batch_size);

        Ok(Self {
            profile,
            load_profile,
            current_batch_size: batch_size,
            failure_policy,
            status: JobStatus::Pending,
            pre_cancel_status: None,
            units,
            chunks,
        })
    }

    pub fn profile(&self) -> &OutputProfile {
        &self.profile
    }

    pub fn load_profile(&self) -> LoadProfile {
        self.load_profile
    }

    pub fn failure_policy(&self) -> FailurePolicy {
        self.failure_policy
    }

    pub fn pre_cancel_status(&self) -> Option<JobStatus> {
        self.pre_cancel_status
    }

    pub fn current_batch_size(&self) -> NonZeroUsize {
        self.current_batch_size
    }

    /// Exports an editor/storage-agnostic snapshot of the entire job state.
    pub fn snapshot(&self) -> BatchSnapshot {
        BatchSnapshot {
            profile: self.profile.clone(),
            load_profile: self.load_profile,
            current_batch_size: self.current_batch_size,
            failure_policy: self.failure_policy,
            status: self.status,
            pre_cancel_status: self.pre_cancel_status,
            units: self.units.clone(),
        }
    }

    /// Restores a `BatchJob` from a persisted snapshot after validating structural invariants.
    pub fn restore(snapshot: BatchSnapshot) -> Result<Self, BatchError> {
        if snapshot.profile.destination_dir.trim().is_empty() {
            return Err(BatchError::InvalidSnapshot(
                "destination directory cannot be empty".to_string(),
            ));
        }
        if snapshot.profile.name_template.is_empty() {
            return Err(BatchError::InvalidSnapshot(
                "name template cannot be empty".to_string(),
            ));
        }
        if !is_safe_separator(&snapshot.profile.separator) {
            return Err(BatchError::InvalidSnapshot(
                "invalid separator in output profile".to_string(),
            ));
        }
        let allows_overwrite = matches!(
            snapshot.profile.collision_policy,
            CollisionPolicy::OverwriteWithAuthorization { .. }
        );
        if let CollisionPolicy::OverwriteWithAuthorization { reason } =
            &snapshot.profile.collision_policy
            && reason.trim().is_empty()
        {
            return Err(BatchError::InvalidSnapshot(
                "overwrite authorization reason cannot be empty".to_string(),
            ));
        }
        if snapshot.units.is_empty() {
            return Err(BatchError::InvalidSnapshot(
                "persisted batch job has no units".to_string(),
            ));
        }
        if snapshot.pre_cancel_status.is_some() && snapshot.status != JobStatus::CancelRequested {
            return Err(BatchError::InvalidSnapshot(
                "pre_cancel_status must only be set when job status is CancelRequested".to_string(),
            ));
        }

        let mut seen_relative_paths = BTreeSet::new();

        for (index, unit) in snapshot.units.iter().enumerate() {
            let expected_id = UnitId((index as u64) + 1);
            if unit.unit_id != expected_id {
                return Err(BatchError::InvalidSnapshot(format!(
                    "non-contiguous unit id: expected {}, found {}",
                    expected_id.0, unit.unit_id.0
                )));
            }
            if unit.record_id.as_str().trim().is_empty() {
                return Err(BatchError::InvalidSnapshot(format!(
                    "unit {} has empty record_id",
                    unit.unit_id.0
                )));
            }
            if unit.copy_index == 0 || unit.copy_index > unit.copy_total {
                return Err(BatchError::InvalidSnapshot(format!(
                    "unit {} has invalid copy bounds {}/{}",
                    unit.unit_id.0, unit.copy_index, unit.copy_total
                )));
            }
            if unit.batch_index == 0 {
                return Err(BatchError::InvalidSnapshot(format!(
                    "unit {} has zero batch_index",
                    unit.unit_id.0
                )));
            }
            if unit.files.is_empty() {
                return Err(BatchError::InvalidSnapshot(format!(
                    "unit {} has no planned files",
                    unit.unit_id.0
                )));
            }
            let mut seen_pieces = BTreeSet::new();
            for file in &unit.files {
                if file.piece_id.as_str().trim().is_empty() {
                    return Err(BatchError::InvalidSnapshot(format!(
                        "unit {} has empty piece_id",
                        unit.unit_id.0
                    )));
                }
                if !seen_pieces.insert(&file.piece_id) {
                    return Err(BatchError::InvalidSnapshot(format!(
                        "unit {} has duplicate piece id {}",
                        unit.unit_id.0,
                        file.piece_id.as_str()
                    )));
                }
                if !is_safe_relative_path(&file.relative_path) {
                    return Err(BatchError::InvalidSnapshot(format!(
                        "unit {} has unsafe relative_path '{}'",
                        unit.unit_id.0, file.relative_path
                    )));
                }
                if !seen_relative_paths.insert(file.relative_path.as_str()) {
                    return Err(BatchError::InvalidSnapshot(format!(
                        "duplicate relative_path '{}' across planned files",
                        file.relative_path
                    )));
                }
                if file.overwrote_existing && !allows_overwrite {
                    return Err(BatchError::InvalidSnapshot(format!(
                        "unit {} piece {} marks overwrote_existing without OverwriteWithAuthorization policy",
                        unit.unit_id.0,
                        file.piece_id.as_str()
                    )));
                }
                match &file.status {
                    FileStatus::Pending => {}
                    FileStatus::Staged { staging_path } => {
                        if !is_safe_staging_filename(staging_path) {
                            return Err(BatchError::InvalidSnapshot(format!(
                                "unit {} has unsafe staging_path '{}'",
                                unit.unit_id.0, staging_path
                            )));
                        }
                    }
                    FileStatus::Validated {
                        staging_path,
                        sha256,
                    } => {
                        if !is_safe_staging_filename(staging_path) || sha256.trim().is_empty() {
                            return Err(BatchError::InvalidSnapshot(format!(
                                "unit {} has invalid validated metadata",
                                unit.unit_id.0
                            )));
                        }
                    }
                    FileStatus::Confirmed { final_path, sha256 } => {
                        if final_path != &file.relative_path || sha256.trim().is_empty() {
                            return Err(BatchError::InvalidSnapshot(format!(
                                "unit {} confirmed final_path does not match relative_path or has empty sha256",
                                unit.unit_id.0
                            )));
                        }
                    }
                    FileStatus::Failed(err) => {
                        if err.message.trim().is_empty()
                            || err.unit_id != unit.unit_id
                            || err.piece_id != file.piece_id
                            || err.target_path != file.relative_path
                        {
                            return Err(BatchError::InvalidSnapshot(format!(
                                "unit {} has inconsistent failure record",
                                unit.unit_id.0
                            )));
                        }
                        if let Some(s) = &err.staging_path
                            && !is_safe_staging_filename(s)
                        {
                            return Err(BatchError::InvalidSnapshot(format!(
                                "unit {} failure has unsafe staging_path '{}'",
                                unit.unit_id.0, s
                            )));
                        }
                    }
                    FileStatus::NeedsReview {
                        reason,
                        staging_path,
                    } => {
                        if reason.trim().is_empty() {
                            return Err(BatchError::InvalidSnapshot(format!(
                                "unit {} file needs review without a reason",
                                unit.unit_id.0
                            )));
                        }
                        if let Some(s) = staging_path
                            && !is_safe_staging_filename(s)
                        {
                            return Err(BatchError::InvalidSnapshot(format!(
                                "unit {} review has unsafe staging_path '{}'",
                                unit.unit_id.0, s
                            )));
                        }
                    }
                }
            }

            let all_confirmed = unit
                .files
                .iter()
                .all(|f| matches!(f.status, FileStatus::Confirmed { .. }));
            let any_review = unit
                .files
                .iter()
                .any(|f| matches!(f.status, FileStatus::NeedsReview { .. }));
            let any_failed = unit
                .files
                .iter()
                .any(|f| matches!(f.status, FileStatus::Failed(_)));
            let any_in_flight = unit.files.iter().any(|f| {
                matches!(
                    f.status,
                    FileStatus::Staged { .. } | FileStatus::Validated { .. }
                )
            });

            match &unit.status {
                UnitStatus::Confirmed if !all_confirmed => {
                    return Err(BatchError::InvalidSnapshot(format!(
                        "unit {} marked confirmed while unconfirmed files exist",
                        unit.unit_id.0
                    )));
                }
                UnitStatus::Pending
                    if all_confirmed || any_review || any_failed || any_in_flight =>
                {
                    return Err(BatchError::InvalidSnapshot(format!(
                        "unit {} marked pending with inconsistent file statuses",
                        unit.unit_id.0
                    )));
                }
                UnitStatus::InProgress if all_confirmed || any_review || any_failed => {
                    return Err(BatchError::InvalidSnapshot(format!(
                        "unit {} marked in_progress with terminal/review/failed file statuses",
                        unit.unit_id.0
                    )));
                }
                UnitStatus::Staged => {
                    let all_staged_or_better = unit.files.iter().all(|f| {
                        matches!(
                            f.status,
                            FileStatus::Staged { .. }
                                | FileStatus::Validated { .. }
                                | FileStatus::Confirmed { .. }
                        )
                    });
                    if !all_staged_or_better || all_confirmed {
                        return Err(BatchError::InvalidSnapshot(format!(
                            "unit {} marked staged with inconsistent file statuses",
                            unit.unit_id.0
                        )));
                    }
                }
                UnitStatus::Validated => {
                    let all_validated_or_better = unit.files.iter().all(|f| {
                        matches!(
                            f.status,
                            FileStatus::Validated { .. } | FileStatus::Confirmed { .. }
                        )
                    });
                    if !all_validated_or_better || all_confirmed {
                        return Err(BatchError::InvalidSnapshot(format!(
                            "unit {} marked validated with inconsistent file statuses",
                            unit.unit_id.0
                        )));
                    }
                }
                UnitStatus::Failed(errs) if errs.is_empty() || !any_failed || any_review => {
                    return Err(BatchError::InvalidSnapshot(format!(
                        "unit {} marked failed with inconsistent error records",
                        unit.unit_id.0
                    )));
                }
                UnitStatus::NeedsReview { reason } if reason.trim().is_empty() => {
                    return Err(BatchError::InvalidSnapshot(format!(
                        "unit {} needs review without a reason",
                        unit.unit_id.0
                    )));
                }
                _ => {}
            }
        }

        if snapshot.status == JobStatus::Completed
            && !snapshot
                .units
                .iter()
                .all(|u| matches!(u.status, UnitStatus::Confirmed))
        {
            return Err(BatchError::InvalidSnapshot(
                "completed job has unconfirmed units".to_string(),
            ));
        }
        if snapshot.status == JobStatus::Pending
            && !snapshot
                .units
                .iter()
                .all(|u| matches!(u.status, UnitStatus::Pending))
        {
            return Err(BatchError::InvalidSnapshot(
                "pending job has non-pending units".to_string(),
            ));
        }

        let chunks = build_pending_chunks(&snapshot.units, snapshot.current_batch_size);

        Ok(Self {
            profile: snapshot.profile,
            load_profile: snapshot.load_profile,
            current_batch_size: snapshot.current_batch_size,
            failure_policy: snapshot.failure_policy,
            status: snapshot.status,
            pre_cancel_status: snapshot.pre_cancel_status,
            units: snapshot.units,
            chunks,
        })
    }

    /// Computes a pure reconciliation plan by comparing persisted unit/file states against
    /// externally observed filesystem states (REC-02, D09). Does not mutate job state yet.
    pub fn plan_reconciliation<F>(&self, mut observe: F) -> ReconciliationPlan
    where
        F: FnMut(UnitId, &PlannedFile) -> ObservedFileState,
    {
        let job_cancelled = self.status == JobStatus::Cancelled;
        let mut unit_plans = Vec::with_capacity(self.units.len());
        for unit in &self.units {
            let mut file_actions = Vec::with_capacity(unit.files.len());
            for file in &unit.files {
                let obs = observe(unit.unit_id, file);
                let action = classify_file_reconciliation(job_cancelled, unit, file, &obs);
                file_actions.push((file.piece_id.clone(), action));
            }
            unit_plans.push(UnitReconciliationPlan {
                unit_id: unit.unit_id,
                file_actions,
            });
        }
        ReconciliationPlan { unit_plans }
    }

    /// Applies the outcome of executing a `ReconciliationPlan` to the in-memory job state,
    /// recalculating pending batch chunks only after reconciliation finishes (REC-02).
    pub fn apply_reconciliation_results(
        &mut self,
        plan: &ReconciliationPlan,
        promotion_outcomes: &BTreeMap<(UnitId, BatchPieceId), Result<(), String>>,
        orphan_staging_files: Vec<String>,
    ) -> ReconciliationReport {
        let previous_job_status = self.status;
        let mut kept_confirmed_units = 0;
        let mut recovered_confirmed_units = 0;
        let mut reset_to_pending_units = 0;
        let mut kept_failed_units = 0;
        let mut flagged_for_review_units = 0;
        let mut unit_summaries = Vec::with_capacity(self.units.len());

        for unit_plan in &plan.unit_plans {
            let Some(unit) = self
                .units
                .iter_mut()
                .find(|u| u.unit_id == unit_plan.unit_id)
            else {
                continue;
            };
            let previous_status = unit.status.clone();
            let mut final_actions = Vec::with_capacity(unit_plan.file_actions.len());

            for (piece_id, planned_action) in &unit_plan.file_actions {
                let Some(file) = unit.files.iter_mut().find(|f| &f.piece_id == piece_id) else {
                    continue;
                };
                let existing_staging = file.status.staging_path().map(ToOwned::to_owned);
                match planned_action {
                    FileReconciliationAction::KeepConfirmed { .. } => {
                        final_actions.push((piece_id.clone(), planned_action.clone()));
                    }
                    FileReconciliationAction::PromoteFromStaging {
                        final_path, sha256, ..
                    }
                    | FileReconciliationAction::ConfirmExistingFinal {
                        final_path, sha256, ..
                    } => match promotion_outcomes.get(&(unit.unit_id, piece_id.clone())) {
                        Some(Ok(())) => {
                            file.status = FileStatus::Confirmed {
                                final_path: final_path.clone(),
                                sha256: sha256.clone(),
                            };
                            final_actions.push((piece_id.clone(), planned_action.clone()));
                        }
                        Some(Err(err)) => {
                            file.status = FileStatus::NeedsReview {
                                reason: err.clone(),
                                staging_path: existing_staging,
                            };
                            final_actions.push((
                                piece_id.clone(),
                                FileReconciliationAction::FlagForReview {
                                    reason: err.clone(),
                                },
                            ));
                        }
                        None => {
                            let reason = "missing physical confirmation outcome".to_string();
                            file.status = FileStatus::NeedsReview {
                                reason: reason.clone(),
                                staging_path: existing_staging,
                            };
                            final_actions.push((
                                piece_id.clone(),
                                FileReconciliationAction::FlagForReview { reason },
                            ));
                        }
                    },
                    FileReconciliationAction::ResetToPending { .. } => {
                        file.status = FileStatus::Pending;
                        final_actions.push((piece_id.clone(), planned_action.clone()));
                    }
                    FileReconciliationAction::KeepPending
                    | FileReconciliationAction::KeepFailed => {
                        final_actions.push((piece_id.clone(), planned_action.clone()));
                    }
                    FileReconciliationAction::FlagForReview { reason } => {
                        file.status = FileStatus::NeedsReview {
                            reason: reason.clone(),
                            staging_path: existing_staging,
                        };
                        final_actions.push((piece_id.clone(), planned_action.clone()));
                    }
                }
            }

            let review_reasons: Vec<String> = unit
                .files
                .iter()
                .filter_map(|f| match &f.status {
                    FileStatus::NeedsReview { reason, .. } => {
                        Some(format!("piece '{}': {reason}", f.piece_id.as_str()))
                    }
                    _ => None,
                })
                .collect();

            if !review_reasons.is_empty() {
                unit.status = UnitStatus::NeedsReview {
                    reason: review_reasons.join("; "),
                };
                flagged_for_review_units += 1;
            } else if unit
                .files
                .iter()
                .all(|f| matches!(f.status, FileStatus::Confirmed { .. }))
            {
                unit.status = UnitStatus::Confirmed;
                if matches!(previous_status, UnitStatus::Confirmed) {
                    kept_confirmed_units += 1;
                } else {
                    recovered_confirmed_units += 1;
                }
            } else if unit
                .files
                .iter()
                .any(|f| matches!(f.status, FileStatus::Failed(_)))
            {
                recompute_unit_status(unit);
                kept_failed_units += 1;
            } else {
                unit.status = UnitStatus::Pending;
                if !matches!(previous_status, UnitStatus::Pending) {
                    reset_to_pending_units += 1;
                }
            }

            unit_summaries.push(UnitReconciliationSummary {
                unit_id: unit.unit_id,
                previous_status,
                new_status: unit.status.clone(),
                file_actions: final_actions,
            });
        }

        // Recalculate pending chunks strictly AFTER reconciliation completes (REC-02).
        self.chunks = build_pending_chunks(&self.units, self.current_batch_size);

        self.status = if previous_job_status == JobStatus::Cancelled {
            JobStatus::Cancelled
        } else if flagged_for_review_units > 0 || !orphan_staging_files.is_empty() {
            JobStatus::Suspended
        } else if self
            .units
            .iter()
            .all(|u| matches!(u.status, UnitStatus::Confirmed))
        {
            JobStatus::Completed
        } else if previous_job_status == JobStatus::CancelRequested {
            JobStatus::CancelRequested
        } else if previous_job_status == JobStatus::Pending {
            JobStatus::Pending
        } else if previous_job_status == JobStatus::Suspended
            && kept_failed_units > 0
            && self.failure_policy == FailurePolicy::SuspendOnFailure
        {
            JobStatus::Suspended
        } else {
            JobStatus::Paused
        };

        // Keep pre_cancel_status consistent with the reconciled job status.
        if self.status != JobStatus::CancelRequested {
            self.pre_cancel_status = None;
        } else if matches!(
            self.pre_cancel_status,
            Some(JobStatus::Running | JobStatus::PauseRequested)
        ) {
            self.pre_cancel_status = Some(JobStatus::Paused);
        }

        ReconciliationReport {
            previous_job_status,
            new_job_status: self.status,
            kept_confirmed_units,
            recovered_confirmed_units,
            reset_to_pending_units,
            kept_failed_units,
            flagged_for_review_units,
            orphan_staging_files,
            unit_summaries,
        }
    }

    pub fn status(&self) -> JobStatus {
        self.status
    }

    pub fn batch_chunks(&self) -> &[Vec<UnitId>] {
        &self.chunks
    }

    pub fn units(&self) -> &[UnitWorkItem] {
        &self.units
    }

    pub fn unit(&self, unit_id: UnitId) -> Option<&UnitWorkItem> {
        self.units.iter().find(|u| u.unit_id == unit_id)
    }

    pub fn unit_status(&self, unit_id: UnitId) -> Option<&UnitStatus> {
        self.unit(unit_id).map(|u| &u.status)
    }

    /// Starts a pending job.
    pub fn start(&mut self) -> Result<(), BatchError> {
        match self.status {
            JobStatus::Pending => {
                self.status = JobStatus::Running;
                Ok(())
            }
            from => Err(BatchError::InvalidJobTransition {
                from,
                action: "start",
            }),
        }
    }

    /// Claims the next pending unit for execution when the job is actively running.
    /// Never starts new units when pause, cancel, suspension, or completion is active.
    pub fn next_unit(&mut self) -> Result<Option<UnitId>, BatchError> {
        if self.status != JobStatus::Running {
            return Ok(None);
        }
        if let Some(unit) = self
            .units
            .iter_mut()
            .find(|u| matches!(u.status, UnitStatus::Pending))
        {
            unit.status = UnitStatus::InProgress;
            return Ok(Some(unit.unit_id));
        }
        self.refresh_completion();
        Ok(None)
    }

    /// Records that a unit's piece file was exported to a temporary staging path.
    pub fn mark_file_staged(
        &mut self,
        unit_id: UnitId,
        piece_id: &BatchPieceId,
        staging_path: String,
    ) -> Result<(), BatchError> {
        if matches!(self.status, JobStatus::Cancelled | JobStatus::Completed) {
            return Err(BatchError::InvalidJobTransition {
                from: self.status,
                action: "stage",
            });
        }
        if !is_safe_staging_filename(&staging_path) {
            return Err(BatchError::EmptyPath);
        }
        let unit = self.unit_mut(unit_id)?;
        if !matches!(
            unit.status,
            UnitStatus::InProgress | UnitStatus::Staged | UnitStatus::Validated
        ) {
            return Err(BatchError::InvalidFileTransition {
                unit_id,
                piece_id: piece_id.clone(),
                action: "stage",
            });
        }
        let file = unit_file_mut(unit, unit_id, piece_id)?;
        if !matches!(file.status, FileStatus::Pending) {
            return Err(BatchError::InvalidFileTransition {
                unit_id,
                piece_id: piece_id.clone(),
                action: "stage",
            });
        }
        file.status = FileStatus::Staged { staging_path };
        recompute_unit_status(unit);
        Ok(())
    }

    /// Records that a staged file passed integrity/dimension validation with a verified digest.
    pub fn mark_file_validated(
        &mut self,
        unit_id: UnitId,
        piece_id: &BatchPieceId,
        sha256: String,
    ) -> Result<(), BatchError> {
        if matches!(self.status, JobStatus::Cancelled | JobStatus::Completed) {
            return Err(BatchError::InvalidJobTransition {
                from: self.status,
                action: "validate",
            });
        }
        if sha256.trim().is_empty() {
            return Err(BatchError::EmptyPath);
        }
        let unit = self.unit_mut(unit_id)?;
        let file = unit_file_mut(unit, unit_id, piece_id)?;
        let staging_path = match &file.status {
            FileStatus::Staged { staging_path } => staging_path.clone(),
            _ => {
                return Err(BatchError::InvalidFileTransition {
                    unit_id,
                    piece_id: piece_id.clone(),
                    action: "validate",
                });
            }
        };
        file.status = FileStatus::Validated {
            staging_path,
            sha256,
        };
        recompute_unit_status(unit);
        Ok(())
    }

    /// Confirms a validated file at its final destination. The unit itself transitions to
    /// `UnitStatus::Confirmed` only when ALL required files for that unit are confirmed.
    pub fn confirm_file(
        &mut self,
        unit_id: UnitId,
        piece_id: &BatchPieceId,
    ) -> Result<(), BatchError> {
        if matches!(self.status, JobStatus::Cancelled | JobStatus::Completed) {
            return Err(BatchError::InvalidJobTransition {
                from: self.status,
                action: "confirm",
            });
        }
        let unit = self.unit_mut(unit_id)?;
        let file = unit_file_mut(unit, unit_id, piece_id)?;
        let sha256 = match &file.status {
            FileStatus::Validated { sha256, .. } => sha256.clone(),
            _ => {
                return Err(BatchError::InvalidFileTransition {
                    unit_id,
                    piece_id: piece_id.clone(),
                    action: "confirm",
                });
            }
        };
        file.status = FileStatus::Confirmed {
            final_path: file.relative_path.clone(),
            sha256,
        };
        recompute_unit_status(unit);
        self.refresh_completion();
        Ok(())
    }

    /// Records an explicit failure for a piece file, preventing unit confirmation and
    /// suspending the job if `FailurePolicy::SuspendOnFailure` is active.
    pub fn fail_file(
        &mut self,
        unit_id: UnitId,
        piece_id: &BatchPieceId,
        stage: FailureStage,
        message: String,
    ) -> Result<(), BatchError> {
        if matches!(self.status, JobStatus::Cancelled | JobStatus::Completed) {
            return Err(BatchError::InvalidJobTransition {
                from: self.status,
                action: "fail",
            });
        }
        if message.trim().is_empty() {
            return Err(BatchError::EmptyFailureMessage);
        }
        let failure_policy = self.failure_policy;
        let unit = self.unit_mut(unit_id)?;
        if matches!(unit.status, UnitStatus::Confirmed) {
            return Err(BatchError::UnitAlreadyConfirmed(unit_id));
        }
        if matches!(
            unit.status,
            UnitStatus::Pending | UnitStatus::NeedsReview { .. }
        ) {
            return Err(BatchError::InvalidFileTransition {
                unit_id,
                piece_id: piece_id.clone(),
                action: "fail",
            });
        }
        let record_id = unit.record_id.clone();
        let file = unit_file_mut(unit, unit_id, piece_id)?;
        if matches!(file.status, FileStatus::Confirmed { .. }) {
            return Err(BatchError::InvalidFileTransition {
                unit_id,
                piece_id: piece_id.clone(),
                action: "fail",
            });
        }
        let retained_staging = file.status.staging_path().map(ToOwned::to_owned);
        let failure = UnitFailure {
            record_id,
            unit_id,
            piece_id: piece_id.clone(),
            revision: file.revision.clone(),
            stage,
            message,
            target_path: file.relative_path.clone(),
            staging_path: retained_staging,
        };
        file.status = FileStatus::Failed(failure);
        recompute_unit_status(unit);

        if failure_policy == FailurePolicy::SuspendOnFailure
            && matches!(self.status, JobStatus::Running | JobStatus::PauseRequested)
        {
            self.status = JobStatus::Suspended;
        }
        Ok(())
    }

    /// Marks a piece file as needing explicit verification after an indeterminate session failure
    /// (such as worker crash, EOF, or timeout without a conclusive reply) and unconditionally
    /// suspends the job to prevent repeating exports before reconciliation (PLG-04, REC-02).
    pub fn flag_file_for_review(
        &mut self,
        unit_id: UnitId,
        piece_id: &BatchPieceId,
        reason: String,
    ) -> Result<(), BatchError> {
        if matches!(self.status, JobStatus::Cancelled | JobStatus::Completed) {
            return Err(BatchError::InvalidJobTransition {
                from: self.status,
                action: "flag_for_review",
            });
        }
        if reason.trim().is_empty() {
            return Err(BatchError::EmptyFailureMessage);
        }
        let unit = self.unit_mut(unit_id)?;
        if matches!(unit.status, UnitStatus::Confirmed) {
            return Err(BatchError::UnitAlreadyConfirmed(unit_id));
        }
        if matches!(unit.status, UnitStatus::Pending) {
            return Err(BatchError::InvalidFileTransition {
                unit_id,
                piece_id: piece_id.clone(),
                action: "flag_for_review",
            });
        }
        let file = unit_file_mut(unit, unit_id, piece_id)?;
        if matches!(file.status, FileStatus::Confirmed { .. }) {
            return Err(BatchError::InvalidFileTransition {
                unit_id,
                piece_id: piece_id.clone(),
                action: "flag_for_review",
            });
        }
        let retained_staging = file.status.staging_path().map(ToOwned::to_owned);
        file.status = FileStatus::NeedsReview {
            reason,
            staging_path: retained_staging,
        };
        recompute_unit_status(unit);
        self.pre_cancel_status = None;
        self.status = JobStatus::Suspended;
        Ok(())
    }

    /// Suspends the job at a safe point (no active in-progress unit), e.g. under critical
    /// memory pressure or revoked authorization, preserving all confirmed progress (§3.3, PLG-04).
    pub fn suspend(&mut self) -> Result<(), BatchError> {
        match self.status {
            JobStatus::Running | JobStatus::PauseRequested | JobStatus::Paused => {
                if let Some(active) = self.first_active_unit() {
                    return Err(BatchError::UnitInProgress(active));
                }
                self.status = JobStatus::Suspended;
                Ok(())
            }
            JobStatus::Suspended => Ok(()),
            from => Err(BatchError::InvalidJobTransition {
                from,
                action: "suspend",
            }),
        }
    }

    /// Releases an unconfirmed active unit (`InProgress`, `Staged`, or `Validated`) back to
    /// `Pending`, resetting any Phase-A `Staged`/`Validated` files back to `Pending` while
    /// preserving any already-confirmed files, and returns obsolete staging filenames to remove
    /// after persisting to SQLite (§3.3, §10.2, REC-03).
    pub fn release_unit_to_pending(&mut self, unit_id: UnitId) -> Result<Vec<String>, BatchError> {
        if matches!(self.status, JobStatus::Cancelled | JobStatus::Completed) {
            return Err(BatchError::InvalidJobTransition {
                from: self.status,
                action: "release_unit_to_pending",
            });
        }
        let unit = self.unit_mut(unit_id)?;
        if !matches!(
            unit.status,
            UnitStatus::InProgress | UnitStatus::Staged | UnitStatus::Validated
        ) {
            return Err(BatchError::InvalidJobTransition {
                from: self.status,
                action: "release_unit_to_pending",
            });
        }
        let has_terminal_error = unit.files.iter().any(|f| {
            matches!(
                f.status,
                FileStatus::Failed(_) | FileStatus::NeedsReview { .. }
            )
        });
        if has_terminal_error {
            return Err(BatchError::UnitInProgress(unit_id));
        }
        let mut obsolete_staging = Vec::new();
        for file in &mut unit.files {
            if matches!(
                file.status,
                FileStatus::Staged { .. } | FileStatus::Validated { .. }
            ) {
                if let Some(s) = file.status.staging_path() {
                    obsolete_staging.push(s.to_string());
                }
                file.status = FileStatus::Pending;
            }
        }
        unit.status = UnitStatus::Pending;
        self.chunks = build_pending_chunks(&self.units, self.current_batch_size);
        Ok(obsolete_staging)
    }

    /// Requests a pause at the next safe point (REC-01).
    pub fn request_pause(&mut self) -> Result<(), BatchError> {
        match self.status {
            JobStatus::Running => {
                if self.first_active_unit().is_some() {
                    self.status = JobStatus::PauseRequested;
                } else {
                    self.status = JobStatus::Paused;
                }
                Ok(())
            }
            JobStatus::PauseRequested | JobStatus::Paused => Ok(()),
            from => Err(BatchError::InvalidJobTransition {
                from,
                action: "request_pause",
            }),
        }
    }

    /// Finalizes a pending pause once no unit is actively in progress (REC-01).
    pub fn reach_safe_point(&mut self) -> Result<(), BatchError> {
        if let Some(active) = self.first_active_unit() {
            return Err(BatchError::UnitInProgress(active));
        }
        if self.status == JobStatus::PauseRequested {
            self.status = JobStatus::Paused;
        }
        Ok(())
    }

    /// Resumes a paused or suspended job, preserving all confirmed progress (REC-01).
    pub fn resume(&mut self) -> Result<(), BatchError> {
        match self.status {
            JobStatus::Paused | JobStatus::Suspended => {
                self.status = JobStatus::Running;
                Ok(())
            }
            from => Err(BatchError::InvalidJobTransition {
                from,
                action: "resume",
            }),
        }
    }

    /// Requests cancellation; requires explicit `confirm_cancel` at a safe point (REC-01).
    pub fn request_cancel(&mut self) -> Result<(), BatchError> {
        match self.status {
            JobStatus::Pending
            | JobStatus::Running
            | JobStatus::PauseRequested
            | JobStatus::Paused
            | JobStatus::Suspended => {
                self.pre_cancel_status = Some(self.status);
                self.status = JobStatus::CancelRequested;
                Ok(())
            }
            JobStatus::CancelRequested => Ok(()),
            from => Err(BatchError::InvalidJobTransition {
                from,
                action: "request_cancel",
            }),
        }
    }

    /// Aborts a pending cancel request and restores the prior state (REC-01, LOT-04).
    pub fn abort_cancel_request(&mut self) -> Result<(), BatchError> {
        if self.status != JobStatus::CancelRequested {
            return Err(BatchError::InvalidJobTransition {
                from: self.status,
                action: "abort_cancel_request",
            });
        }
        self.status = self.pre_cancel_status.take().unwrap_or(JobStatus::Paused);
        Ok(())
    }

    /// Confirms cancellation once no unit is actively in progress, preserving confirmed outputs.
    pub fn confirm_cancel(&mut self) -> Result<(), BatchError> {
        if self.status != JobStatus::CancelRequested {
            return Err(BatchError::InvalidJobTransition {
                from: self.status,
                action: "confirm_cancel",
            });
        }
        if let Some(active) = self.first_active_unit() {
            return Err(BatchError::UnitInProgress(active));
        }
        self.pre_cancel_status = None;
        self.status = JobStatus::Cancelled;
        Ok(())
    }

    /// Resets only selected failed or needs-review units back to `Pending` for reprocessing,
    /// refusing to reset already confirmed or in-progress units (REC-03).
    pub fn reprocess_units(&mut self, unit_ids: &[UnitId]) -> Result<usize, BatchError> {
        if matches!(self.status, JobStatus::Cancelled | JobStatus::Completed) {
            return Err(BatchError::InvalidJobTransition {
                from: self.status,
                action: "reprocess",
            });
        }
        for &id in unit_ids {
            let unit = self.unit(id).ok_or(BatchError::UnknownUnit(id))?;
            match unit.status {
                UnitStatus::Confirmed => return Err(BatchError::UnitAlreadyConfirmed(id)),
                UnitStatus::InProgress | UnitStatus::Staged | UnitStatus::Validated => {
                    return Err(BatchError::UnitInProgress(id));
                }
                UnitStatus::Failed(_) | UnitStatus::NeedsReview { .. } | UnitStatus::Pending => {}
            }
        }

        let mut reset_count = 0;
        for &id in unit_ids {
            let unit = self.unit_mut(id)?;
            if matches!(
                unit.status,
                UnitStatus::Failed(_) | UnitStatus::NeedsReview { .. }
            ) {
                for file in &mut unit.files {
                    if !matches!(file.status, FileStatus::Confirmed { .. }) {
                        file.status = FileStatus::Pending;
                    }
                }
                unit.status = UnitStatus::Pending;
                reset_count += 1;
            }
        }
        if reset_count > 0 {
            self.chunks = build_pending_chunks(&self.units, self.current_batch_size);
        }
        Ok(reset_count)
    }

    /// Resets all currently failed units back to `Pending` for reprocessing (REC-03).
    pub fn reprocess_all_failed(&mut self) -> Result<usize, BatchError> {
        let failed_ids: Vec<UnitId> = self
            .units
            .iter()
            .filter(|u| matches!(u.status, UnitStatus::Failed(_)))
            .map(|u| u.unit_id)
            .collect();
        self.reprocess_units(&failed_ids)
    }

    /// Adjusts the batch chunk size for remaining pending units (LOT-03 adaptive load control).
    pub fn adjust_batch_size(&mut self, new_size: NonZeroUsize) {
        self.current_batch_size = new_size;
        let pending_ids: Vec<UnitId> = self
            .units
            .iter()
            .filter(|u| matches!(u.status, UnitStatus::Pending))
            .map(|u| u.unit_id)
            .collect();
        self.chunks = pending_ids
            .chunks(new_size.get())
            .map(|chunk| chunk.to_vec())
            .collect();
    }

    /// Returns a progress summary separating unit counts from file counts (LOT-01, LOT-03, REC-04).
    pub fn progress(&self) -> BatchProgress {
        let mut pending_units = 0;
        let mut in_progress_units = 0;
        let mut confirmed_units = 0;
        let mut failed_units = 0;
        let mut needs_review_units = 0;
        let mut total_files = 0;
        let mut confirmed_files = 0;

        for unit in &self.units {
            total_files += unit.files.len();
            confirmed_files += unit
                .files
                .iter()
                .filter(|f| matches!(f.status, FileStatus::Confirmed { .. }))
                .count();
            match unit.status {
                UnitStatus::Pending => pending_units += 1,
                UnitStatus::InProgress | UnitStatus::Staged | UnitStatus::Validated => {
                    in_progress_units += 1;
                }
                UnitStatus::Confirmed => confirmed_units += 1,
                UnitStatus::Failed(_) => failed_units += 1,
                UnitStatus::NeedsReview { .. } => needs_review_units += 1,
            }
        }

        BatchProgress {
            status: self.status,
            total_units: self.units.len(),
            total_files,
            pending_units,
            in_progress_units,
            confirmed_units,
            confirmed_files,
            failed_units,
            needs_review_units,
        }
    }

    fn unit_mut(&mut self, unit_id: UnitId) -> Result<&mut UnitWorkItem, BatchError> {
        self.units
            .iter_mut()
            .find(|u| u.unit_id == unit_id)
            .ok_or(BatchError::UnknownUnit(unit_id))
    }

    fn first_active_unit(&self) -> Option<UnitId> {
        self.units
            .iter()
            .find(|u| {
                matches!(
                    u.status,
                    UnitStatus::InProgress | UnitStatus::Staged | UnitStatus::Validated
                )
            })
            .map(|u| u.unit_id)
    }

    fn refresh_completion(&mut self) {
        if self.status == JobStatus::Running
            && !self.units.is_empty()
            && self
                .units
                .iter()
                .all(|u| matches!(u.status, UnitStatus::Confirmed))
        {
            self.status = JobStatus::Completed;
        }
    }
}

fn unit_file_mut<'a>(
    unit: &'a mut UnitWorkItem,
    unit_id: UnitId,
    piece_id: &BatchPieceId,
) -> Result<&'a mut PlannedFile, BatchError> {
    unit.files
        .iter_mut()
        .find(|f| &f.piece_id == piece_id)
        .ok_or_else(|| BatchError::UnknownPiece {
            unit_id,
            piece_id: piece_id.clone(),
        })
}

fn recompute_unit_status(unit: &mut UnitWorkItem) {
    let review_reasons: Vec<String> = unit
        .files
        .iter()
        .filter_map(|f| match &f.status {
            FileStatus::NeedsReview { reason, .. } => {
                Some(format!("piece '{}': {reason}", f.piece_id.as_str()))
            }
            _ => None,
        })
        .collect();
    if !review_reasons.is_empty() {
        unit.status = UnitStatus::NeedsReview {
            reason: review_reasons.join("; "),
        };
        return;
    }
    let failures: Vec<UnitFailure> = unit
        .files
        .iter()
        .filter_map(|f| match &f.status {
            FileStatus::Failed(err) => Some(err.clone()),
            _ => None,
        })
        .collect();
    if !failures.is_empty() {
        unit.status = UnitStatus::Failed(failures);
        return;
    }
    if unit
        .files
        .iter()
        .all(|f| matches!(f.status, FileStatus::Confirmed { .. }))
    {
        unit.status = UnitStatus::Confirmed;
    } else if unit.files.iter().all(|f| {
        matches!(
            f.status,
            FileStatus::Validated { .. } | FileStatus::Confirmed { .. }
        )
    }) {
        unit.status = UnitStatus::Validated;
    } else if unit.files.iter().all(|f| {
        matches!(
            f.status,
            FileStatus::Staged { .. } | FileStatus::Validated { .. } | FileStatus::Confirmed { .. }
        )
    }) {
        unit.status = UnitStatus::Staged;
    } else {
        unit.status = UnitStatus::InProgress;
    }
}

fn classify_file_reconciliation(
    job_cancelled: bool,
    unit: &UnitWorkItem,
    file: &PlannedFile,
    obs: &ObservedFileState,
) -> FileReconciliationAction {
    if !obs.final_confined_valid {
        return FileReconciliationAction::FlagForReview {
            reason: "destination path failed confinement or symlink check".to_string(),
        };
    }

    match &file.status {
        FileStatus::Confirmed { final_path, sha256 } => {
            if !obs.final_exists {
                FileReconciliationAction::FlagForReview {
                    reason: "confirmed output missing on disk".to_string(),
                }
            } else if obs.final_sha256.as_deref() == Some(sha256.as_str()) {
                FileReconciliationAction::KeepConfirmed {
                    final_path: final_path.clone(),
                    sha256: sha256.clone(),
                }
            } else {
                FileReconciliationAction::FlagForReview {
                    reason: "confirmed output digest mismatch (tampered or diverged)".to_string(),
                }
            }
        }
        FileStatus::Validated {
            staging_path,
            sha256,
        } => {
            if !obs.staging_confined_valid {
                return FileReconciliationAction::FlagForReview {
                    reason: "staged file failed path confinement or symlink check".to_string(),
                };
            }
            if job_cancelled {
                // Never publish new outputs for a cancelled job (REC-01).
                return FileReconciliationAction::ResetToPending {
                    cleanup_staging: obs.staging_exists.then(|| staging_path.clone()),
                    reason: "job cancelled before publication".to_string(),
                };
            }
            let all_pieces_ready = unit.files.iter().all(|other| {
                matches!(
                    other.status,
                    FileStatus::Validated { .. } | FileStatus::Confirmed { .. }
                )
            });
            if !all_pieces_ready {
                // Never promote one piece of a multi-piece unit until ALL required pieces have
                // been validated (Phase B) — prevents publishing partial units after a Phase-A
                // crash, sibling failure, or session interruption (REC-03).
                if obs.final_exists && !file.overwrote_existing {
                    return FileReconciliationAction::FlagForReview {
                        reason: "unexpected unconfirmed output exists while sibling pieces were not all validated"
                            .to_string(),
                    };
                }
                return FileReconciliationAction::ResetToPending {
                    cleanup_staging: obs.staging_exists.then(|| staging_path.clone()),
                    reason: "unit did not validate all required pieces before interruption"
                        .to_string(),
                };
            }
            if obs.final_exists {
                if obs.final_sha256.as_deref() != Some(sha256.as_str()) {
                    return FileReconciliationAction::FlagForReview {
                        reason: "existing unconfirmed output conflicts with validated digest"
                            .to_string(),
                    };
                }
                if obs.staging_exists {
                    if obs.staging_sha256.as_deref() != Some(sha256.as_str()) {
                        return FileReconciliationAction::FlagForReview {
                            reason: "staging and final both exist with inconsistent digest or path"
                                .to_string(),
                        };
                    }
                    FileReconciliationAction::ConfirmExistingFinal {
                        final_path: file.relative_path.clone(),
                        sha256: sha256.clone(),
                        cleanup_staging: Some(staging_path.clone()),
                    }
                } else {
                    FileReconciliationAction::ConfirmExistingFinal {
                        final_path: file.relative_path.clone(),
                        sha256: sha256.clone(),
                        cleanup_staging: None,
                    }
                }
            } else if obs.staging_exists {
                if obs.staging_sha256.as_deref() == Some(sha256.as_str()) {
                    FileReconciliationAction::PromoteFromStaging {
                        staging_path: staging_path.clone(),
                        final_path: file.relative_path.clone(),
                        sha256: sha256.clone(),
                    }
                } else {
                    FileReconciliationAction::FlagForReview {
                        reason: "staged file digest mismatch before confirmation".to_string(),
                    }
                }
            } else {
                FileReconciliationAction::FlagForReview {
                    reason: "validated staging file missing before confirmation".to_string(),
                }
            }
        }
        FileStatus::Staged { staging_path } => {
            if !obs.staging_confined_valid {
                FileReconciliationAction::FlagForReview {
                    reason: "staged file failed path confinement or symlink check".to_string(),
                }
            } else if obs.final_exists && !file.overwrote_existing {
                FileReconciliationAction::FlagForReview {
                    reason: "unconfirmed output already exists while file was only staged"
                        .to_string(),
                }
            } else {
                FileReconciliationAction::ResetToPending {
                    cleanup_staging: obs.staging_exists.then(|| staging_path.clone()),
                    reason: "interrupted before artifact validation".to_string(),
                }
            }
        }
        FileStatus::Pending => {
            if obs.final_exists && !file.overwrote_existing {
                FileReconciliationAction::FlagForReview {
                    reason: "unexpected unconfirmed output already present at destination"
                        .to_string(),
                }
            } else if matches!(
                unit.status,
                UnitStatus::InProgress | UnitStatus::Staged | UnitStatus::Validated
            ) {
                FileReconciliationAction::ResetToPending {
                    cleanup_staging: None,
                    reason: "unit interrupted while in progress".to_string(),
                }
            } else {
                FileReconciliationAction::KeepPending
            }
        }
        FileStatus::Failed(_) => {
            if obs.final_exists && !file.overwrote_existing {
                FileReconciliationAction::FlagForReview {
                    reason: "unexpected output present at destination for failed file".to_string(),
                }
            } else {
                FileReconciliationAction::KeepFailed
            }
        }
        FileStatus::NeedsReview { reason, .. } => FileReconciliationAction::FlagForReview {
            reason: reason.clone(),
        },
    }
}

fn build_pending_chunks(units: &[UnitWorkItem], batch_size: NonZeroUsize) -> Vec<Vec<UnitId>> {
    let pending_ids: Vec<UnitId> = units
        .iter()
        .filter(|u| matches!(u.status, UnitStatus::Pending))
        .map(|u| u.unit_id)
        .collect();
    pending_ids
        .chunks(batch_size.get())
        .map(|chunk| chunk.to_vec())
        .collect()
}

fn build_chunks(units: &[UnitWorkItem], batch_size: NonZeroUsize) -> Vec<Vec<UnitId>> {
    units
        .chunks(batch_size.get())
        .map(|chunk| chunk.iter().map(|u| u.unit_id).collect())
        .collect()
}

fn compose_relative_path(
    profile: &OutputProfile,
    item: &QueueItemInput,
    piece: &PieceOutputSpec,
    unit_id: UnitId,
    copy_index: u64,
    batch_index: usize,
) -> String {
    let subdir = match profile.organization {
        OutputOrganization::Flat => None,
        OutputOrganization::ByPlayer => {
            let label = item
                .player_name
                .as_deref()
                .or(item.player_number.as_deref())
                .unwrap_or("sem-jogador");
            Some(sanitize_segment(label))
        }
        OutputOrganization::BySize => Some(sanitize_segment(&item.size)),
        OutputOrganization::ByPiece => Some(sanitize_segment(&piece.piece_name)),
        OutputOrganization::ByModel => Some(sanitize_segment(&piece.model_name)),
        OutputOrganization::ByBatch => Some(format!("lote-{batch_index:03}")),
    };

    let mut parts = Vec::with_capacity(profile.name_template.len());
    for token in &profile.name_template {
        let raw = match token {
            NameToken::Size => Some(item.size.as_str()),
            NameToken::Number => item.player_number.as_deref(),
            NameToken::Name => item.player_name.as_deref(),
            NameToken::Piece => Some(piece.piece_name.as_str()),
            NameToken::Model => Some(piece.model_name.as_str()),
            NameToken::UnitId => None,
            NameToken::CopyIndex => None,
            NameToken::Variation => item.variation.as_deref(),
            NameToken::Literal(text) => Some(text.as_str()),
        };
        let segment = match token {
            NameToken::UnitId => format!("{:04}", unit_id.0),
            NameToken::CopyIndex => copy_index.to_string(),
            _ => match raw {
                Some(text) if !text.trim().is_empty() => sanitize_segment(text),
                _ => continue,
            },
        };
        if !segment.is_empty() {
            parts.push(segment);
        }
    }

    let stem = if parts.is_empty() {
        format!("unidade-{:04}", unit_id.0)
    } else {
        parts.join(&profile.separator)
    };
    let filename = format!("{stem}.{}", profile.format.extension());

    match subdir {
        Some(dir) if !dir.is_empty() => format!("{dir}/{filename}"),
        _ => filename,
    }
}

fn is_safe_separator(sep: &str) -> bool {
    !sep.contains("..")
        && !sep.chars().any(|ch| {
            ch.is_control()
                || matches!(
                    ch,
                    '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0'
                )
        })
}

fn is_safe_relative_path(path: &str) -> bool {
    if path.is_empty()
        || path.starts_with('/')
        || path.ends_with('/')
        || path.contains('\\')
        || path.contains('\0')
        || path.contains(':')
    {
        return false;
    }
    let mut parts = path.split('/');
    let Some(first) = parts.next() else {
        return false;
    };
    if first == ".grade-staging" {
        return false;
    }
    for part in std::iter::once(first).chain(parts) {
        if part.is_empty() || part == "." || part == ".." || part.chars().any(char::is_control) {
            return false;
        }
    }
    true
}

fn is_safe_staging_filename(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains("..")
        && !name.chars().any(|ch| {
            ch.is_control()
                || matches!(
                    ch,
                    '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0'
                )
        })
}

fn is_windows_reserved_name(segment: &str) -> bool {
    let stem = segment.split('.').next().unwrap_or(segment);
    matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn sanitize_segment(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.trim().chars() {
        if ch.is_control() || matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    let cleaned = out
        .replace("..", "_")
        .trim_matches(|c: char| c == '.' || c.is_whitespace())
        .to_string();
    if cleaned.is_empty() || cleaned == ".grade-staging" {
        "_".to_string()
    } else if is_windows_reserved_name(&cleaned) {
        format!("{cleaned}_")
    } else {
        cleaned
    }
}

fn resolve_collision(
    candidate: &str,
    policy: &CollisionPolicy,
    existing_paths: &BTreeSet<String>,
    planned_paths: &mut BTreeSet<String>,
) -> Result<(String, bool), BatchError> {
    let collides_internal = planned_paths.contains(candidate);
    let collides_existing = existing_paths.contains(candidate);

    if !collides_internal && !collides_existing {
        planned_paths.insert(candidate.to_string());
        return Ok((candidate.to_string(), false));
    }

    match policy {
        CollisionPolicy::BlockForReview => Err(BatchError::PathCollision {
            path: candidate.to_string(),
        }),
        CollisionPolicy::OverwriteWithAuthorization { .. } => {
            if collides_internal {
                // Two files within the same batch job must never overwrite each other.
                return Err(BatchError::PathCollision {
                    path: candidate.to_string(),
                });
            }
            planned_paths.insert(candidate.to_string());
            Ok((candidate.to_string(), true))
        }
        CollisionPolicy::GenerateUniqueName => {
            let (base, ext) = match candidate.rsplit_once('.') {
                Some((b, e)) => (b, Some(e)),
                None => (candidate, None),
            };
            let mut suffix: u64 = 2;
            loop {
                let next = match ext {
                    Some(e) => format!("{base}-{suffix}.{e}"),
                    None => format!("{base}-{suffix}"),
                };
                if !existing_paths.contains(&next) && planned_paths.insert(next.clone()) {
                    return Ok((next, false));
                }
                suffix = suffix.checked_add(1).ok_or(BatchError::UnitCountOverflow)?;
            }
        }
    }
}
