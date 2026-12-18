//! Batch production planning, output profiles, execution state machine, safe interruption,
//! failure isolation, and selective reprocessing (SAI-01, LOT-01, LOT-03, REC-01, REC-03, REC-04).
//!
//! This module is pure domain logic in memory: it performs no filesystem or editor I/O and
//! introduces no external dependencies. Durable SQLite checkpoints (`REC-02`, `D09`) and
//! TraceDraw worker execution (`LOT-02`, `D08`) build on top of these types.

use std::collections::BTreeSet;
use std::num::{NonZeroU64, NonZeroUsize};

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

/// Explicit lifecycle state of an individual output file (LOT-02, REC-03).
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

    pub fn current_batch_size(&self) -> NonZeroUsize {
        self.current_batch_size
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
        if staging_path.trim().is_empty() {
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
        if message.trim().is_empty() {
            return Err(BatchError::EmptyFailureMessage);
        }
        let failure_policy = self.failure_policy;
        let unit = self.unit_mut(unit_id)?;
        if matches!(unit.status, UnitStatus::Confirmed) {
            return Err(BatchError::UnitAlreadyConfirmed(unit_id));
        }
        let record_id = unit.record_id.clone();
        let file = unit_file_mut(unit, unit_id, piece_id)?;
        let failure = UnitFailure {
            record_id,
            unit_id,
            piece_id: piece_id.clone(),
            revision: file.revision.clone(),
            stage,
            message,
            target_path: file.relative_path.clone(),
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

fn sanitize_segment(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.trim().chars() {
        if ch.is_control() || matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    let cleaned = out.replace("..", "_").trim_matches('.').to_string();
    if cleaned.is_empty() {
        "_".to_string()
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
