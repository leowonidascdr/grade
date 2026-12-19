#![forbid(unsafe_code)]
//! Durable SQLite checkpointing and crash reconciliation adapter for batch production
//! (`REC-02`, `D09`, Acceptances `J` and `K`).
//!
//! Hexagonal boundary: this crate owns SQLite (`rusqlite` bundled, WAL + `synchronous=FULL`)
//! and confined filesystem staging/promotion while keeping `grade-core` free of I/O and DB crates.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::num::NonZeroUsize;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use grade_core::batch::{
    BatchError, BatchJob, BatchPieceId, BatchSnapshot, CollisionPolicy, FailurePolicy,
    FailureStage, FileReconciliationAction, FileStatus, JobStatus, LoadProfile, NameToken,
    ObservedFileState, OutputFormat, OutputOrganization, OutputProfile, PlannedFile,
    ReconciliationReport, UnitFailure, UnitId, UnitStatus, UnitWorkItem,
};
use grade_core::records::RecordId;
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use sha2::{Digest, Sha256};

const SCHEMA_VERSION: i64 = 1;
const COLOCATED_PROJECT_APPLICATION_ID: i32 = 0x4752_4450;
const SQLITE_SIDECARS: [&str; 3] = ["-wal", "-shm", "-journal"];
const STAGING_ROOT_NAME: &str = ".grade-staging";
static STAGING_SEQ: AtomicU64 = AtomicU64::new(1);

/// Computes the lowercase hexadecimal SHA-256 digest of a byte slice.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

/// Active SQLite durability settings reported by an open `BatchStore`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DurabilityStatus {
    pub journal_mode: String,
    pub synchronous: i64,
    pub schema_version: i64,
}

/// Explicit error taxonomy for durable batch persistence and reconciliation.
#[derive(Debug)]
pub enum StoreError {
    Sqlite(rusqlite::Error),
    Io(std::io::Error),
    Batch(BatchError),
    InvalidJobId(String),
    JobNotFound(String),
    DuplicateJob(String),
    PathConfinement(String),
    ValidationFailed(String),
    CorruptedStore(String),
    TargetAlreadyExists(String),
    DigestMismatch { expected: String, actual: String },
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sqlite(e) => write!(f, "sqlite error: {e}"),
            Self::Io(e) => write!(f, "io error: {e}"),
            Self::Batch(e) => write!(f, "batch domain error: {e:?}"),
            Self::InvalidJobId(id) => write!(f, "invalid job id: {id}"),
            Self::JobNotFound(id) => write!(f, "batch job not found: {id}"),
            Self::DuplicateJob(id) => write!(f, "batch job already exists: {id}"),
            Self::PathConfinement(msg) => write!(f, "path confinement error: {msg}"),
            Self::ValidationFailed(msg) => write!(f, "artifact validation failed: {msg}"),
            Self::CorruptedStore(msg) => write!(f, "corrupted batch store: {msg}"),
            Self::TargetAlreadyExists(path) => write!(f, "target output already exists: {path}"),
            Self::DigestMismatch { expected, actual } => {
                write!(f, "digest mismatch: expected {expected}, got {actual}")
            }
        }
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Sqlite(e) => Some(e),
            Self::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(value: rusqlite::Error) -> Self {
        Self::Sqlite(value)
    }
}

impl From<std::io::Error> for StoreError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<BatchError> for StoreError {
    fn from(value: BatchError) -> Self {
        Self::Batch(value)
    }
}

/// Durable SQLite checkpoint store and filesystem reconciler for `BatchJob`.
pub struct BatchStore {
    conn: Connection,
}

impl BatchStore {
    /// Opens or creates a durable SQLite batch store configured with WAL + `synchronous=FULL`.
    pub fn open(db_path: impl AsRef<Path>) -> Result<Self, StoreError> {
        let db_path = db_path.as_ref();
        if let Some(parent) = db_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }

        let mut conn = Connection::open(db_path)?;
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA busy_timeout = 5000;
             PRAGMA synchronous = FULL;",
        )?;

        let journal_mode: String =
            conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
        if !journal_mode.eq_ignore_ascii_case("wal") {
            return Err(StoreError::CorruptedStore(format!(
                "expected SQLite WAL journal mode, got '{journal_mode}'"
            )));
        }

        // Check and initialize schema version atomically inside an IMMEDIATE transaction.
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: i64 = tx.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        match version {
            0 => init_schema_tx(&tx)?,
            SCHEMA_VERSION => verify_batch_tables_present_tx(&tx)?,
            other => {
                return Err(StoreError::CorruptedStore(format!(
                    "unsupported batch store schema version {other}"
                )));
            }
        }
        tx.commit()?;

        Ok(Self { conn })
    }

    /// Opens an existing SQLite database whose batch tables are co-located inside a per-project
    /// database (`decisoes_tecnologicas_e_licenciamento.txt §6`, `D01`).
    ///
    /// Enforces symlink/reparse-point confinement on every path prefix, the target file, and all
    /// SQLite sidecars (`-wal`, `-shm`, `-journal`), preflights the database read-only before
    /// enabling WAL (leaving foreign or future-version databases byte-for-byte untouched), and
    /// verifies `user_version == 1`, expected `application_id`, required tables, and integrity.
    pub fn open_colocated(db_path: impl AsRef<Path>) -> Result<Self, StoreError> {
        let db_path = db_path.as_ref();
        validate_colocated_db_path(db_path)?;

        // Read-only preflight before opening read-write or mutating journal_mode to WAL.
        {
            let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
            let ro = Connection::open_with_flags(db_path, flags)?;
            let version: i64 = ro.query_row("PRAGMA user_version", [], |row| row.get(0))?;
            if version != SCHEMA_VERSION {
                return Err(StoreError::CorruptedStore(format!(
                    "unsupported co-located batch database schema version {version} (expected {SCHEMA_VERSION})"
                )));
            }
            let app_id: i32 = ro.query_row("PRAGMA application_id", [], |row| row.get(0))?;
            if app_id != 0 && app_id != COLOCATED_PROJECT_APPLICATION_ID {
                return Err(StoreError::CorruptedStore(format!(
                    "co-located database has unexpected application_id {app_id:#x}"
                )));
            }
            verify_batch_tables_present_conn(&ro)?;
        }

        let mut conn = Connection::open(db_path)?;
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA busy_timeout = 5000;
             PRAGMA synchronous = FULL;",
        )?;
        let journal_mode: String =
            conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
        if !journal_mode.eq_ignore_ascii_case("wal") {
            return Err(StoreError::CorruptedStore(format!(
                "expected SQLite WAL journal mode, got '{journal_mode}'"
            )));
        }

        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: i64 = tx.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version != SCHEMA_VERSION {
            return Err(StoreError::CorruptedStore(format!(
                "unsupported co-located batch database schema version {version} (expected {SCHEMA_VERSION})"
            )));
        }
        verify_batch_tables_present_tx(&tx)?;
        tx.commit()?;

        verify_connection_integrity(&conn)?;
        Ok(Self { conn })
    }

    /// Queries the active SQLite durability settings (`journal_mode`, `synchronous`, `user_version`).
    pub fn durability_status(&self) -> Result<DurabilityStatus, StoreError> {
        let journal_mode: String = self
            .conn
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
        let synchronous: i64 = self
            .conn
            .query_row("PRAGMA synchronous", [], |row| row.get(0))?;
        let schema_version: i64 = self
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))?;
        Ok(DurabilityStatus {
            journal_mode,
            synchronous,
            schema_version,
        })
    }

    /// Computes the confined hidden staging directory for a job under its destination root.
    pub fn staging_dir_for(
        &self,
        job_id: &str,
        destination_dir: &Path,
    ) -> Result<PathBuf, StoreError> {
        validate_job_id(job_id)?;
        Ok(destination_dir.join(STAGING_ROOT_NAME).join(job_id))
    }

    /// Persists a newly planned `BatchJob` inside an atomic SQLite transaction.
    pub fn create_job(&mut self, job_id: &str, job: &BatchJob) -> Result<(), StoreError> {
        validate_job_id(job_id)?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let exists: Option<i64> = tx
            .query_row(
                "SELECT 1 FROM batch_jobs WHERE job_id = ?1",
                params![job_id],
                |row| row.get(0),
            )
            .optional()?;
        if exists.is_some() {
            return Err(StoreError::DuplicateJob(job_id.to_string()));
        }
        write_snapshot_tx(&tx, job_id, &job.snapshot())?;
        tx.commit()?;
        Ok(())
    }

    /// Atomically saves the full current state of an existing `BatchJob`.
    pub fn save_job(&mut self, job_id: &str, job: &BatchJob) -> Result<(), StoreError> {
        validate_job_id(job_id)?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let exists: Option<i64> = tx
            .query_row(
                "SELECT 1 FROM batch_jobs WHERE job_id = ?1",
                params![job_id],
                |row| row.get(0),
            )
            .optional()?;
        if exists.is_none() {
            return Err(StoreError::JobNotFound(job_id.to_string()));
        }
        tx.execute("DELETE FROM batch_files WHERE job_id = ?1", params![job_id])?;
        tx.execute("DELETE FROM batch_units WHERE job_id = ?1", params![job_id])?;
        tx.execute("DELETE FROM batch_jobs WHERE job_id = ?1", params![job_id])?;
        write_snapshot_tx(&tx, job_id, &job.snapshot())?;
        tx.commit()?;
        Ok(())
    }

    /// Loads and structurally validates a persisted `BatchJob` under a WAL snapshot transaction.
    pub fn load_job(&self, job_id: &str) -> Result<BatchJob, StoreError> {
        validate_job_id(job_id)?;
        let snapshot = read_snapshot(&self.conn, job_id)?;
        BatchJob::restore(snapshot).map_err(StoreError::from)
    }

    /// Validates produced artifact bytes, writes them to a confined brand-new staging file,
    /// verifies the written SHA-256 + `sync_all`, and durably checkpoints `Validated` in SQLite.
    ///
    /// Pre-checks job/unit/file state before touching disk, persists via an O(1) incremental
    /// transaction, and keeps `*job` synchronized with SQLite on any failure.
    pub fn stage_and_validate_file<F>(
        &mut self,
        job_id: &str,
        job: &mut BatchJob,
        unit_id: UnitId,
        piece_id: &BatchPieceId,
        bytes: &[u8],
        validator: F,
    ) -> Result<String, StoreError>
    where
        F: FnOnce(&[u8]) -> Result<(), String>,
    {
        validate_job_id(job_id)?;
        if matches!(job.status(), JobStatus::Cancelled | JobStatus::Completed) {
            return Err(StoreError::Batch(BatchError::InvalidJobTransition {
                from: job.status(),
                action: "stage_and_validate",
            }));
        }
        {
            let unit = job.unit(unit_id).ok_or(BatchError::UnknownUnit(unit_id))?;
            if !matches!(
                unit.status,
                UnitStatus::InProgress | UnitStatus::Staged | UnitStatus::Validated
            ) {
                return Err(StoreError::Batch(BatchError::InvalidFileTransition {
                    unit_id,
                    piece_id: piece_id.clone(),
                    action: "stage_and_validate",
                }));
            }
            let file = unit
                .files
                .iter()
                .find(|f| &f.piece_id == piece_id)
                .ok_or_else(|| BatchError::UnknownPiece {
                    unit_id,
                    piece_id: piece_id.clone(),
                })?;
            if !matches!(file.status, FileStatus::Pending) {
                return Err(StoreError::Batch(BatchError::InvalidFileTransition {
                    unit_id,
                    piece_id: piece_id.clone(),
                    action: "stage_and_validate",
                }));
            }
        }

        if let Err(raw_reason) = validator(bytes) {
            let reason = if raw_reason.trim().is_empty() {
                "artifact validation failed".to_string()
            } else {
                raw_reason
            };
            let mut next = job.clone();
            next.fail_file(
                unit_id,
                piece_id,
                FailureStage::ValidateArtifact,
                reason.clone(),
            )?;
            self.update_unit_file_checkpoint(job_id, &next, unit_id, piece_id)?;
            *job = next;
            return Err(StoreError::ValidationFailed(reason));
        }

        let dest_dir = PathBuf::from(&job.profile().destination_dir);
        let staging_dir = ensure_confined_staging_dir(&dest_dir, job_id)?;

        let sha256 = sha256_hex(bytes);
        let (staging_name, staging_abs, mut file) =
            create_unique_staging_file(&dest_dir, job_id, unit_id, piece_id)?;

        let write_result = (|| -> Result<(), StoreError> {
            file.write_all(bytes)?;
            file.sync_all()?;
            drop(file);

            let actual = sha256_hex(&fs::read(&staging_abs)?);
            if actual != sha256 {
                return Err(StoreError::DigestMismatch {
                    expected: sha256.clone(),
                    actual,
                });
            }
            sync_dir_if_supported(&staging_dir)?;

            let mut next = job.clone();
            next.mark_file_staged(unit_id, piece_id, staging_name)?;
            next.mark_file_validated(unit_id, piece_id, sha256.clone())?;
            self.update_unit_file_checkpoint(job_id, &next, unit_id, piece_id)?;
            *job = next;
            Ok(())
        })();

        if let Err(err) = write_result {
            let _ = fs::remove_file(&staging_abs);
            return Err(err);
        }

        Ok(sha256)
    }

    /// Promotes a validated staging file to its confined final destination, verifies SHA-256 and
    /// `sync_all`, commits `Confirmed` in SQLite (O(1) update), and only then removes staging (`D09`).
    pub fn publish_and_confirm_file(
        &mut self,
        job_id: &str,
        job: &mut BatchJob,
        unit_id: UnitId,
        piece_id: &BatchPieceId,
    ) -> Result<(), StoreError> {
        validate_job_id(job_id)?;
        if matches!(job.status(), JobStatus::Cancelled | JobStatus::Completed) {
            return Err(StoreError::Batch(BatchError::InvalidJobTransition {
                from: job.status(),
                action: "publish_and_confirm",
            }));
        }
        let policy_allows_overwrite = matches!(
            job.profile().collision_policy,
            CollisionPolicy::OverwriteWithAuthorization { .. }
        );
        let (relative_path, allow_overwrite, staging_name, expected_sha256) = {
            let unit = job.unit(unit_id).ok_or(BatchError::UnknownUnit(unit_id))?;
            let file = unit
                .files
                .iter()
                .find(|f| &f.piece_id == piece_id)
                .ok_or_else(|| BatchError::UnknownPiece {
                    unit_id,
                    piece_id: piece_id.clone(),
                })?;
            match &file.status {
                FileStatus::Validated {
                    staging_path,
                    sha256,
                } => (
                    file.relative_path.clone(),
                    file.overwrote_existing && policy_allows_overwrite,
                    staging_path.clone(),
                    sha256.clone(),
                ),
                _ => {
                    return Err(StoreError::Batch(BatchError::InvalidFileTransition {
                        unit_id,
                        piece_id: piece_id.clone(),
                        action: "publish_and_confirm",
                    }));
                }
            }
        };

        let dest_dir = PathBuf::from(&job.profile().destination_dir);
        let staging_abs = resolve_confined_staging_regular(&dest_dir, job_id, &staging_name)?;
        promote_verified_file(
            &dest_dir,
            &staging_abs,
            &relative_path,
            &expected_sha256,
            allow_overwrite,
        )?;

        let mut next = job.clone();
        next.confirm_file(unit_id, piece_id)?;
        self.update_unit_file_checkpoint(job_id, &next, unit_id, piece_id)?;
        *job = next;

        // Clean up staging strictly AFTER SQLite confirmation has committed.
        remove_staging_file_if_present(&staging_abs)?;
        if let Some(staging_dir) = staging_abs.parent() {
            let _ = sync_dir_if_supported(staging_dir);
        }
        Ok(())
    }

    /// Resets selected `Failed` or `NeedsReview` units back to `Pending`, commits SQLite first,
    /// and removes obsolete staging evidence files belonging to the reset non-confirmed pieces.
    pub fn reprocess_units(
        &mut self,
        job_id: &str,
        job: &mut BatchJob,
        unit_ids: &[UnitId],
    ) -> Result<usize, StoreError> {
        validate_job_id(job_id)?;
        let dest_dir = PathBuf::from(&job.profile().destination_dir);

        let mut obsolete_staging = Vec::new();
        for &uid in unit_ids {
            if let Some(unit) = job.unit(uid)
                && matches!(
                    unit.status,
                    UnitStatus::Failed(_) | UnitStatus::NeedsReview { .. }
                )
            {
                for file in &unit.files {
                    if !matches!(file.status, FileStatus::Confirmed { .. })
                        && let Some(staging_name) = file.status.staging_path()
                    {
                        obsolete_staging.push(staging_name.to_string());
                    }
                }
            }
        }

        let mut next = job.clone();
        let reset = next.reprocess_units(unit_ids)?;
        if reset > 0 {
            self.save_job(job_id, &next)?;
            *job = next;

            for staging_name in obsolete_staging {
                if let Ok(staging_abs) =
                    resolve_confined_staging_regular(&dest_dir, job_id, &staging_name)
                {
                    remove_staging_file_if_present(&staging_abs)?;
                }
            }
            if let Ok(staging_dir) = resolve_confined_staging_dir_if_present(&dest_dir, job_id)
                && let Some(dir) = staging_dir
            {
                let _ = sync_dir_if_supported(&dir);
            }
        }
        Ok(reset)
    }

    /// Loads a job and reconciles every unit/file against real files on disk (`REC-02`, `D09`).
    ///
    /// Idempotent across repeated calls: retained staging evidence on `NeedsReview` / `Failed`
    /// files remains tracked so it is never falsely flagged as an orphan, and calling
    /// `reconcile_job` on a `Cancelled` job never publishes new final outputs.
    pub fn reconcile_job(
        &mut self,
        job_id: &str,
    ) -> Result<(BatchJob, ReconciliationReport), StoreError> {
        validate_job_id(job_id)?;
        let mut job = self.load_job(job_id)?;
        let dest_dir = PathBuf::from(&job.profile().destination_dir);
        let policy_allows_overwrite = matches!(
            job.profile().collision_policy,
            CollisionPolicy::OverwriteWithAuthorization { .. }
        );

        let known_staging: BTreeSet<String> = job
            .units()
            .iter()
            .flat_map(|u| u.files.iter())
            .filter_map(|f| f.status.staging_path().map(ToOwned::to_owned))
            .collect();

        let orphan_staging_files = find_orphan_staging_files(&dest_dir, job_id, &known_staging)?;

        let plan =
            job.plan_reconciliation(|_uid, file| observe_planned_file(&dest_dir, job_id, file));

        let mut promotion_outcomes: BTreeMap<(UnitId, BatchPieceId), Result<(), String>> =
            BTreeMap::new();
        let mut post_commit_staging_cleanup: Vec<PathBuf> = Vec::new();

        for unit_plan in &plan.unit_plans {
            for (piece_id, action) in &unit_plan.file_actions {
                match action {
                    FileReconciliationAction::PromoteFromStaging {
                        staging_path,
                        final_path,
                        sha256,
                    } => {
                        let allow_overwrite = policy_allows_overwrite
                            && job
                                .unit(unit_plan.unit_id)
                                .and_then(|u| u.files.iter().find(|f| &f.piece_id == piece_id))
                                .is_some_and(|f| f.overwrote_existing);
                        let outcome = (|| -> Result<(), String> {
                            let staging_abs =
                                resolve_confined_staging_regular(&dest_dir, job_id, staging_path)
                                    .map_err(|e| e.to_string())?;
                            promote_verified_file(
                                &dest_dir,
                                &staging_abs,
                                final_path,
                                sha256,
                                allow_overwrite,
                            )
                            .map_err(|e| e.to_string())?;
                            post_commit_staging_cleanup.push(staging_abs);
                            Ok(())
                        })();
                        promotion_outcomes.insert((unit_plan.unit_id, piece_id.clone()), outcome);
                    }
                    FileReconciliationAction::ConfirmExistingFinal {
                        final_path,
                        sha256,
                        cleanup_staging,
                    } => {
                        let outcome = (|| -> Result<(), String> {
                            let final_abs =
                                resolve_confined_existing_regular(&dest_dir, final_path)
                                    .map_err(|e| e.to_string())?;
                            let actual =
                                sha256_hex(&fs::read(&final_abs).map_err(|e| e.to_string())?);
                            if actual != *sha256 {
                                return Err(format!(
                                    "digest mismatch while confirming existing output: expected {sha256}, got {actual}"
                                ));
                            }
                            sync_existing_file(&final_abs).map_err(|e| e.to_string())?;
                            if let Some(parent) = final_abs.parent() {
                                sync_dir_if_supported(parent).map_err(|e| e.to_string())?;
                            }
                            if let Some(s) = cleanup_staging
                                && let Ok(staging_abs) =
                                    resolve_confined_staging_regular(&dest_dir, job_id, s)
                            {
                                post_commit_staging_cleanup.push(staging_abs);
                            }
                            Ok(())
                        })();
                        promotion_outcomes.insert((unit_plan.unit_id, piece_id.clone()), outcome);
                    }
                    FileReconciliationAction::ResetToPending {
                        cleanup_staging: Some(s),
                        ..
                    } => {
                        if let Ok(staging_abs) =
                            resolve_confined_staging_regular(&dest_dir, job_id, s)
                        {
                            post_commit_staging_cleanup.push(staging_abs);
                        }
                    }
                    _ => {}
                }
            }
        }

        let report =
            job.apply_reconciliation_results(&plan, &promotion_outcomes, orphan_staging_files);
        self.save_job(job_id, &job)?;

        // Delete obsolete staging files strictly AFTER SQLite commit succeeds.
        for path in post_commit_staging_cleanup {
            let _ = remove_staging_file_if_present(&path);
        }
        if let Ok(Some(staging_dir)) = resolve_confined_staging_dir_if_present(&dest_dir, job_id) {
            let _ = sync_dir_if_supported(&staging_dir);
        }

        Ok((job, report))
    }

    /// Incremental O(1) SQLite checkpoint persisting only the job-level status, cancel guard,
    /// and current batch size (`start`, `pause`, `resume`, `suspend`, `cancel`, `adjust_batch_size`).
    pub fn checkpoint_job_state(&mut self, job_id: &str, job: &BatchJob) -> Result<(), StoreError> {
        validate_job_id(job_id)?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let updated = tx.execute(
            "UPDATE batch_jobs
             SET status = ?1, pre_cancel_status = ?2, current_batch_size = ?3
             WHERE job_id = ?4",
            params![
                encode_job_status(job.status()),
                job.pre_cancel_status().map(encode_job_status),
                to_sql_i64(job.current_batch_size().get(), "current_batch_size")?,
                job_id,
            ],
        )?;
        if updated != 1 {
            return Err(StoreError::JobNotFound(job_id.to_string()));
        }
        tx.commit()?;
        Ok(())
    }

    /// Incremental O(1) SQLite checkpoint persisting job-level state and one unit's status
    /// (`Pending` or `InProgress` only; transitions carrying file metadata must use
    /// `checkpoint_file_state`, `stage_and_validate_file`, `publish_and_confirm_file`, or `save_job`).
    pub fn checkpoint_unit_state(
        &mut self,
        job_id: &str,
        job: &BatchJob,
        unit_id: UnitId,
    ) -> Result<(), StoreError> {
        validate_job_id(job_id)?;
        let unit = job.unit(unit_id).ok_or(BatchError::UnknownUnit(unit_id))?;
        if !matches!(unit.status, UnitStatus::Pending | UnitStatus::InProgress) {
            return Err(StoreError::CorruptedStore(format!(
                "checkpoint_unit_state only supports Pending/InProgress transitions, got {:?}",
                unit.status
            )));
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let updated_job = tx.execute(
            "UPDATE batch_jobs
             SET status = ?1, pre_cancel_status = ?2, current_batch_size = ?3
             WHERE job_id = ?4",
            params![
                encode_job_status(job.status()),
                job.pre_cancel_status().map(encode_job_status),
                to_sql_i64(job.current_batch_size().get(), "current_batch_size")?,
                job_id,
            ],
        )?;
        if updated_job != 1 {
            return Err(StoreError::JobNotFound(job_id.to_string()));
        }
        let (u_status, u_review) = encode_unit_status(&unit.status);
        let uid_sql = to_sql_i64_u64(unit.unit_id.0, "unit_id")?;
        let updated_unit = tx.execute(
            "UPDATE batch_units
             SET status = ?1, review_reason = ?2
             WHERE job_id = ?3 AND unit_id = ?4",
            params![u_status, u_review, job_id, uid_sql],
        )?;
        if updated_unit != 1 {
            return Err(StoreError::CorruptedStore(format!(
                "missing batch_units row for job '{job_id}' unit {}",
                unit.unit_id.0
            )));
        }
        tx.commit()?;
        Ok(())
    }

    /// Atomically releases an unconfirmed active unit back to `Pending` (rolling back any Phase-A
    /// `Staged`/`Validated` files), commits SQLite FIRST, and only then removes obsolete staging
    /// files (`§3.3`, `§10.2`, `REC-03`).
    pub fn release_unit_to_pending(
        &mut self,
        job_id: &str,
        job: &mut BatchJob,
        unit_id: UnitId,
    ) -> Result<(), StoreError> {
        validate_job_id(job_id)?;
        let dest_dir = PathBuf::from(&job.profile().destination_dir);
        let mut next = job.clone();
        let obsolete_staging = next.release_unit_to_pending(unit_id)?;
        self.save_job(job_id, &next)?;
        *job = next;

        for staging_name in obsolete_staging {
            if let Ok(staging_abs) =
                resolve_confined_staging_regular(&dest_dir, job_id, &staging_name)
            {
                let _ = remove_staging_file_if_present(&staging_abs);
            }
        }
        if let Ok(Some(staging_dir)) = resolve_confined_staging_dir_if_present(&dest_dir, job_id) {
            let _ = sync_dir_if_supported(&staging_dir);
        }
        Ok(())
    }

    /// Incremental O(1) SQLite checkpoint persisting job, unit, and single piece file status
    /// (e.g. after `fail_file` or `flag_file_for_review`).
    pub fn checkpoint_file_state(
        &mut self,
        job_id: &str,
        job: &BatchJob,
        unit_id: UnitId,
        piece_id: &BatchPieceId,
    ) -> Result<(), StoreError> {
        validate_job_id(job_id)?;
        self.update_unit_file_checkpoint(job_id, job, unit_id, piece_id)
    }

    /// Incremental O(1) SQLite checkpoint update for a single unit/file transition.
    fn update_unit_file_checkpoint(
        &mut self,
        job_id: &str,
        job: &BatchJob,
        unit_id: UnitId,
        piece_id: &BatchPieceId,
    ) -> Result<(), StoreError> {
        let unit = job.unit(unit_id).ok_or(BatchError::UnknownUnit(unit_id))?;
        let file = unit
            .files
            .iter()
            .find(|f| &f.piece_id == piece_id)
            .ok_or_else(|| BatchError::UnknownPiece {
                unit_id,
                piece_id: piece_id.clone(),
            })?;

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let updated_job = tx.execute(
            "UPDATE batch_jobs
             SET status = ?1, pre_cancel_status = ?2, current_batch_size = ?3
             WHERE job_id = ?4",
            params![
                encode_job_status(job.status()),
                job.pre_cancel_status().map(encode_job_status),
                to_sql_i64(job.current_batch_size().get(), "current_batch_size")?,
                job_id,
            ],
        )?;
        if updated_job != 1 {
            return Err(StoreError::JobNotFound(job_id.to_string()));
        }

        let (u_status, u_review) = encode_unit_status(&unit.status);
        let uid_sql = to_sql_i64_u64(unit.unit_id.0, "unit_id")?;
        let updated_unit = tx.execute(
            "UPDATE batch_units
             SET status = ?1, review_reason = ?2
             WHERE job_id = ?3 AND unit_id = ?4",
            params![u_status, u_review, job_id, uid_sql],
        )?;
        if updated_unit != 1 {
            return Err(StoreError::CorruptedStore(format!(
                "missing batch_units row for job '{job_id}' unit {}",
                unit.unit_id.0
            )));
        }

        let (f_status, staging, final_p, sha, f_stage, f_msg, f_review) =
            encode_file_status(&file.status);
        let updated_file = tx.execute(
            "UPDATE batch_files
             SET status = ?1, staging_path = ?2, final_path = ?3, sha256 = ?4,
                 failure_stage = ?5, failure_message = ?6, review_reason = ?7
             WHERE job_id = ?8 AND unit_id = ?9 AND piece_id = ?10",
            params![
                f_status,
                staging,
                final_p,
                sha,
                f_stage,
                f_msg,
                f_review,
                job_id,
                uid_sql,
                file.piece_id.as_str(),
            ],
        )?;
        if updated_file != 1 {
            return Err(StoreError::CorruptedStore(format!(
                "missing batch_files row for job '{job_id}' unit {} piece '{}'",
                unit.unit_id.0,
                file.piece_id.as_str()
            )));
        }

        tx.commit()?;
        Ok(())
    }
}

/// Ensures the three durable batch tables (`batch_jobs`, `batch_units`, `batch_files`) exist
/// inside an open SQLite transaction (`decisoes_tecnologicas_e_licenciamento.txt §6`, `D01`).
///
/// Used both by standalone [`BatchStore::open`] and by per-project SQLite initialization so
/// project data and batch checkpoints share one authoritative DDL without duplication.
pub fn ensure_batch_tables_tx(tx: &rusqlite::Transaction<'_>) -> Result<(), StoreError> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS batch_jobs (
            job_id TEXT PRIMARY KEY,
            destination_dir TEXT NOT NULL,
            format TEXT NOT NULL,
            organization TEXT NOT NULL,
            separator TEXT NOT NULL,
            name_template TEXT NOT NULL,
            collision_policy TEXT NOT NULL,
            collision_reason TEXT,
            load_profile TEXT NOT NULL,
            manual_batch_size INTEGER,
            current_batch_size INTEGER NOT NULL,
            failure_policy TEXT NOT NULL,
            status TEXT NOT NULL,
            pre_cancel_status TEXT
        );
        CREATE TABLE IF NOT EXISTS batch_units (
            job_id TEXT NOT NULL REFERENCES batch_jobs(job_id) ON DELETE CASCADE,
            unit_id INTEGER NOT NULL,
            record_id TEXT NOT NULL,
            copy_index INTEGER NOT NULL,
            copy_total INTEGER NOT NULL,
            batch_index INTEGER NOT NULL,
            garment_name TEXT NOT NULL,
            variation TEXT,
            size TEXT NOT NULL,
            player_name TEXT,
            player_number TEXT,
            status TEXT NOT NULL,
            review_reason TEXT,
            PRIMARY KEY (job_id, unit_id)
        );
        CREATE TABLE IF NOT EXISTS batch_files (
            job_id TEXT NOT NULL,
            unit_id INTEGER NOT NULL,
            file_order INTEGER NOT NULL,
            piece_id TEXT NOT NULL,
            piece_name TEXT NOT NULL,
            model_name TEXT NOT NULL,
            revision TEXT NOT NULL,
            relative_path TEXT NOT NULL,
            overwrote_existing INTEGER NOT NULL,
            status TEXT NOT NULL,
            staging_path TEXT,
            final_path TEXT,
            sha256 TEXT,
            failure_stage TEXT,
            failure_message TEXT,
            review_reason TEXT,
            PRIMARY KEY (job_id, unit_id, piece_id),
            FOREIGN KEY (job_id, unit_id) REFERENCES batch_units(job_id, unit_id) ON DELETE CASCADE
        );",
    )?;
    Ok(())
}

fn verify_batch_tables_present_conn(conn: &Connection) -> Result<(), StoreError> {
    for table in ["batch_jobs", "batch_units", "batch_files"] {
        let found: Option<String> = conn
            .query_row(
                "SELECT name FROM sqlite_master WHERE type = 'table' AND name = ?1",
                params![table],
                |row| row.get(0),
            )
            .optional()?;
        if found.is_none() {
            return Err(StoreError::CorruptedStore(format!(
                "missing required batch table '{table}'"
            )));
        }
    }
    Ok(())
}

fn verify_batch_tables_present_tx(tx: &rusqlite::Transaction<'_>) -> Result<(), StoreError> {
    verify_batch_tables_present_conn(tx)
}

fn verify_connection_integrity(conn: &Connection) -> Result<(), StoreError> {
    let mut stmt = conn.prepare("PRAGMA integrity_check")?;
    let messages: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<_, _>>()?;
    if messages.as_slice() != ["ok"] {
        return Err(StoreError::CorruptedStore(format!(
            "SQLite integrity_check failed: {}",
            messages.join("; ")
        )));
    }
    let mut fk_stmt = conn.prepare("PRAGMA foreign_key_check")?;
    let fk_violations: usize = fk_stmt.query_map([], |_| Ok(()))?.count();
    if fk_violations > 0 {
        return Err(StoreError::CorruptedStore(format!(
            "SQLite foreign_key_check detected {fk_violations} violation(s)"
        )));
    }
    Ok(())
}

fn validate_colocated_db_path(db_path: &Path) -> Result<(), StoreError> {
    let raw = db_path.to_str().ok_or_else(|| {
        StoreError::PathConfinement("co-located database path must be valid UTF-8".to_string())
    })?;
    if raw.trim().is_empty()
        || raw.contains('\0')
        || raw.chars().any(char::is_control)
        || raw.trim().eq_ignore_ascii_case(":memory:")
    {
        return Err(StoreError::PathConfinement(format!(
            "invalid co-located database path '{}'",
            db_path.display()
        )));
    }
    if db_path
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(StoreError::PathConfinement(format!(
            "co-located database path must not contain traversal: '{}'",
            db_path.display()
        )));
    }

    // Walk every existing ancestor prefix top-down to reject symlinks and NTFS junctions.
    if let Some(parent) = db_path.parent()
        && !parent.as_os_str().is_empty()
    {
        verify_no_symlink_or_reparse_in_prefixes(parent)?;
    }

    let meta = fs::symlink_metadata(db_path)?;
    if is_symlink_or_reparse(&meta) || !meta.is_file() {
        return Err(StoreError::PathConfinement(format!(
            "co-located batch database '{}' is a symlink/reparse point or not a regular file",
            db_path.display()
        )));
    }

    for suffix in SQLITE_SIDECARS {
        let mut sidecar = db_path.as_os_str().to_os_string();
        sidecar.push(suffix);
        let sidecar_path = PathBuf::from(sidecar);
        match fs::symlink_metadata(&sidecar_path) {
            Ok(m) => {
                if is_symlink_or_reparse(&m) || !m.is_file() {
                    return Err(StoreError::PathConfinement(format!(
                        "refusing unsafe SQLite sidecar '{}'",
                        sidecar_path.display()
                    )));
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(StoreError::Io(err)),
        }
    }
    Ok(())
}

fn verify_no_symlink_or_reparse_in_prefixes(path: &Path) -> Result<(), StoreError> {
    let mut prefix = PathBuf::new();
    for comp in path.components() {
        prefix.push(comp.as_os_str());
        if matches!(
            comp,
            Component::Prefix(_) | Component::RootDir | Component::CurDir
        ) {
            continue;
        }
        #[cfg(target_os = "macos")]
        if matches!(prefix.to_str(), Some("/var" | "/tmp" | "/etc")) {
            continue;
        }
        match fs::symlink_metadata(&prefix) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) {
                    return Err(StoreError::PathConfinement(format!(
                        "ancestor directory '{}' is a symlink or reparse point",
                        prefix.display()
                    )));
                }
                if !meta.is_dir() {
                    return Err(StoreError::PathConfinement(format!(
                        "ancestor path '{}' is not a directory",
                        prefix.display()
                    )));
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => break,
            Err(err) => return Err(StoreError::Io(err)),
        }
    }
    Ok(())
}

fn init_schema_tx(tx: &rusqlite::Transaction<'_>) -> Result<(), StoreError> {
    ensure_batch_tables_tx(tx)?;
    tx.execute_batch("PRAGMA user_version = 1;")?;
    Ok(())
}

fn to_sql_i64(val: usize, field: &str) -> Result<i64, StoreError> {
    i64::try_from(val)
        .map_err(|_| StoreError::CorruptedStore(format!("{field} exceeds SQLite i64 range: {val}")))
}

fn to_sql_i64_u64(val: u64, field: &str) -> Result<i64, StoreError> {
    i64::try_from(val)
        .map_err(|_| StoreError::CorruptedStore(format!("{field} exceeds SQLite i64 range: {val}")))
}

fn write_snapshot_tx(
    tx: &rusqlite::Transaction<'_>,
    job_id: &str,
    snap: &BatchSnapshot,
) -> Result<(), StoreError> {
    let (collision_policy, collision_reason) =
        encode_collision_policy(&snap.profile.collision_policy);
    let (load_profile, manual_batch_size) = encode_load_profile(snap.load_profile);
    let manual_sql = match manual_batch_size {
        Some(v) => Some(to_sql_i64(v, "manual_batch_size")?),
        None => None,
    };
    let current_batch_sql = to_sql_i64(snap.current_batch_size.get(), "current_batch_size")?;
    let template_encoded = encode_name_template(&snap.profile.name_template);

    tx.execute(
        "INSERT INTO batch_jobs (
            job_id, destination_dir, format, organization, separator, name_template,
            collision_policy, collision_reason, load_profile, manual_batch_size,
            current_batch_size, failure_policy, status, pre_cancel_status
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        params![
            job_id,
            snap.profile.destination_dir,
            encode_format(snap.profile.format),
            encode_organization(snap.profile.organization),
            snap.profile.separator,
            template_encoded,
            collision_policy,
            collision_reason,
            load_profile,
            manual_sql,
            current_batch_sql,
            encode_failure_policy(snap.failure_policy),
            encode_job_status(snap.status),
            snap.pre_cancel_status.map(encode_job_status),
        ],
    )?;

    let mut unit_stmt = tx.prepare(
        "INSERT INTO batch_units (
            job_id, unit_id, record_id, copy_index, copy_total, batch_index,
            garment_name, variation, size, player_name, player_number, status, review_reason
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
    )?;
    let mut file_stmt = tx.prepare(
        "INSERT INTO batch_files (
            job_id, unit_id, file_order, piece_id, piece_name, model_name, revision,
            relative_path, overwrote_existing, status, staging_path, final_path, sha256,
            failure_stage, failure_message, review_reason
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
    )?;

    for unit in &snap.units {
        let uid_sql = to_sql_i64_u64(unit.unit_id.0, "unit_id")?;
        let copy_idx_sql = to_sql_i64_u64(unit.copy_index, "copy_index")?;
        let copy_tot_sql = to_sql_i64_u64(unit.copy_total, "copy_total")?;
        let batch_idx_sql = to_sql_i64(unit.batch_index, "batch_index")?;
        let (u_status, u_review_reason) = encode_unit_status(&unit.status);
        unit_stmt.execute(params![
            job_id,
            uid_sql,
            unit.record_id.as_str(),
            copy_idx_sql,
            copy_tot_sql,
            batch_idx_sql,
            unit.garment_name,
            unit.variation,
            unit.size,
            unit.player_name,
            unit.player_number,
            u_status,
            u_review_reason,
        ])?;

        for (order, file) in unit.files.iter().enumerate() {
            let order_sql = to_sql_i64(order, "file_order")?;
            let (f_status, staging, final_p, sha, f_stage, f_msg, f_review) =
                encode_file_status(&file.status);
            file_stmt.execute(params![
                job_id,
                uid_sql,
                order_sql,
                file.piece_id.as_str(),
                file.piece_name,
                file.model_name,
                file.revision,
                file.relative_path,
                i64::from(file.overwrote_existing),
                f_status,
                staging,
                final_p,
                sha,
                f_stage,
                f_msg,
                f_review,
            ])?;
        }
    }

    Ok(())
}

/// RAII read-transaction guard providing WAL snapshot isolation on `&Connection`.
struct ReadTxGuard<'a> {
    conn: &'a Connection,
    finished: bool,
}

impl<'a> ReadTxGuard<'a> {
    fn begin(conn: &'a Connection) -> Result<Self, StoreError> {
        conn.execute_batch("BEGIN DEFERRED")?;
        Ok(Self {
            conn,
            finished: false,
        })
    }

    fn finish(mut self) -> Result<(), StoreError> {
        self.conn.execute_batch("COMMIT")?;
        self.finished = true;
        Ok(())
    }
}

impl Drop for ReadTxGuard<'_> {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.conn.execute_batch("ROLLBACK");
        }
    }
}

fn read_snapshot(conn: &Connection, job_id: &str) -> Result<BatchSnapshot, StoreError> {
    let guard = ReadTxGuard::begin(conn)?;
    let snapshot = read_snapshot_inner(conn, job_id)?;
    guard.finish()?;
    Ok(snapshot)
}

fn read_snapshot_inner(conn: &Connection, job_id: &str) -> Result<BatchSnapshot, StoreError> {
    struct JobRow {
        destination_dir: String,
        format: String,
        organization: String,
        separator: String,
        name_template: String,
        collision_policy: String,
        collision_reason: Option<String>,
        load_profile: String,
        manual_batch_size: Option<i64>,
        current_batch_size: i64,
        failure_policy: String,
        status: String,
        pre_cancel_status: Option<String>,
    }

    let job_row: Option<JobRow> = conn
        .query_row(
            "SELECT destination_dir, format, organization, separator, name_template,
                    collision_policy, collision_reason, load_profile, manual_batch_size,
                    current_batch_size, failure_policy, status, pre_cancel_status
             FROM batch_jobs WHERE job_id = ?1",
            params![job_id],
            |row| {
                Ok(JobRow {
                    destination_dir: row.get(0)?,
                    format: row.get(1)?,
                    organization: row.get(2)?,
                    separator: row.get(3)?,
                    name_template: row.get(4)?,
                    collision_policy: row.get(5)?,
                    collision_reason: row.get(6)?,
                    load_profile: row.get(7)?,
                    manual_batch_size: row.get(8)?,
                    current_batch_size: row.get(9)?,
                    failure_policy: row.get(10)?,
                    status: row.get(11)?,
                    pre_cancel_status: row.get(12)?,
                })
            },
        )
        .optional()?;

    let job_row = job_row.ok_or_else(|| StoreError::JobNotFound(job_id.to_string()))?;

    let profile = OutputProfile {
        destination_dir: job_row.destination_dir,
        format: decode_format(&job_row.format)?,
        organization: decode_organization(&job_row.organization)?,
        name_template: decode_name_template(&job_row.name_template)?,
        separator: job_row.separator,
        collision_policy: decode_collision_policy(
            &job_row.collision_policy,
            job_row.collision_reason,
        )?,
    };
    let load_profile = decode_load_profile(&job_row.load_profile, job_row.manual_batch_size)?;
    let current_batch_size =
        decode_nonzero_usize(job_row.current_batch_size, "current_batch_size")?;
    let failure_policy = decode_failure_policy(&job_row.failure_policy)?;
    let status = decode_job_status(&job_row.status)?;
    let pre_cancel_status = match job_row.pre_cancel_status {
        Some(s) => Some(decode_job_status(&s)?),
        None => None,
    };

    let mut files_by_unit: BTreeMap<u64, Vec<PlannedFile>> = BTreeMap::new();
    {
        let mut f_stmt = conn.prepare(
            "SELECT unit_id, piece_id, piece_name, model_name, revision, relative_path,
                    overwrote_existing, status, staging_path, final_path, sha256,
                    failure_stage, failure_message, review_reason
             FROM batch_files
             WHERE job_id = ?1
             ORDER BY unit_id ASC, file_order ASC",
        )?;
        let mut f_rows = f_stmt.query(params![job_id])?;
        while let Some(row) = f_rows.next()? {
            let uid_raw: i64 = row.get(0)?;
            let uid = u64::try_from(uid_raw).map_err(|_| {
                StoreError::CorruptedStore(format!("negative unit_id in batch_files: {uid_raw}"))
            })?;
            let piece_id = BatchPieceId::new(row.get::<_, String>(1)?);
            let piece_name: String = row.get(2)?;
            let model_name: String = row.get(3)?;
            let revision: String = row.get(4)?;
            let relative_path: String = row.get(5)?;
            let overwrote_raw: i64 = row.get(6)?;
            let overwrote_existing = match overwrote_raw {
                0 => false,
                1 => true,
                other => {
                    return Err(StoreError::CorruptedStore(format!(
                        "invalid overwrote_existing flag: {other}"
                    )));
                }
            };
            let status_tag: String = row.get(7)?;
            let staging_path: Option<String> = row.get(8)?;
            let final_path: Option<String> = row.get(9)?;
            let sha256: Option<String> = row.get(10)?;
            let failure_stage: Option<String> = row.get(11)?;
            let failure_message: Option<String> = row.get(12)?;
            let review_reason: Option<String> = row.get(13)?;

            let status = decode_file_status(
                &status_tag,
                UnitId(uid),
                &piece_id,
                &revision,
                &relative_path,
                staging_path,
                final_path,
                sha256,
                failure_stage,
                failure_message,
                review_reason,
            )?;

            files_by_unit.entry(uid).or_default().push(PlannedFile {
                piece_id,
                piece_name,
                model_name,
                revision,
                relative_path,
                overwrote_existing,
                status,
            });
        }
    }

    let mut units = Vec::new();
    {
        let mut u_stmt = conn.prepare(
            "SELECT unit_id, record_id, copy_index, copy_total, batch_index,
                    garment_name, variation, size, player_name, player_number,
                    status, review_reason
             FROM batch_units
             WHERE job_id = ?1
             ORDER BY unit_id ASC",
        )?;
        let mut u_rows = u_stmt.query(params![job_id])?;
        while let Some(row) = u_rows.next()? {
            let uid_raw: i64 = row.get(0)?;
            let uid = u64::try_from(uid_raw).map_err(|_| {
                StoreError::CorruptedStore(format!("negative unit_id in batch_units: {uid_raw}"))
            })?;
            let record_id = RecordId::new(row.get::<_, String>(1)?);
            let copy_index = u64::try_from(row.get::<_, i64>(2)?)
                .map_err(|_| StoreError::CorruptedStore("negative copy_index".to_string()))?;
            let copy_total = u64::try_from(row.get::<_, i64>(3)?)
                .map_err(|_| StoreError::CorruptedStore("negative copy_total".to_string()))?;
            let batch_index = usize::try_from(row.get::<_, i64>(4)?)
                .map_err(|_| StoreError::CorruptedStore("negative batch_index".to_string()))?;
            let garment_name: String = row.get(5)?;
            let variation: Option<String> = row.get(6)?;
            let size: String = row.get(7)?;
            let player_name: Option<String> = row.get(8)?;
            let player_number: Option<String> = row.get(9)?;
            let status_tag: String = row.get(10)?;
            let review_reason: Option<String> = row.get(11)?;

            let mut files = files_by_unit.remove(&uid).unwrap_or_default();
            let mut failures = Vec::new();
            for f in &mut files {
                if let FileStatus::Failed(err) = &mut f.status {
                    err.record_id = record_id.clone();
                    failures.push(err.clone());
                }
            }
            let unit_status = decode_unit_status(&status_tag, review_reason, failures)?;

            units.push(UnitWorkItem {
                unit_id: UnitId(uid),
                record_id,
                copy_index,
                copy_total,
                batch_index,
                garment_name,
                variation,
                size,
                player_name,
                player_number,
                files,
                status: unit_status,
            });
        }
    }

    if !files_by_unit.is_empty() {
        return Err(StoreError::CorruptedStore(
            "batch_files contains rows without matching batch_units".to_string(),
        ));
    }

    Ok(BatchSnapshot {
        profile,
        load_profile,
        current_batch_size,
        failure_policy,
        status,
        pre_cancel_status,
        units,
    })
}

fn validate_job_id(job_id: &str) -> Result<(), StoreError> {
    if job_id.is_empty()
        || job_id.len() > 64
        || !job_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Err(StoreError::InvalidJobId(job_id.to_string()));
    }
    Ok(())
}

fn sanitize_staging_label(input: &str) -> String {
    let mut out = String::with_capacity(input.len().min(48));
    for ch in input.chars() {
        if out.len() >= 48 {
            break;
        }
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "piece".to_string()
    } else {
        out
    }
}

#[cfg(windows)]
fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    meta.file_type().is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
}

#[cfg(not(windows))]
fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

/// Validates that `root` exists as a real non-symlink, non-reparse directory.
fn verify_real_root_dir(root: &Path) -> Result<PathBuf, StoreError> {
    let meta = fs::symlink_metadata(root).map_err(|err| {
        if err.kind() == ErrorKind::NotFound {
            StoreError::PathConfinement(format!("root directory missing: {}", root.display()))
        } else {
            StoreError::Io(err)
        }
    })?;
    if is_symlink_or_reparse(&meta) || !meta.is_dir() {
        return Err(StoreError::PathConfinement(format!(
            "root directory is symlink/reparse or non-directory: {}",
            root.display()
        )));
    }
    Ok(root.canonicalize()?)
}

/// Ensures `root` exists (creating if absent) and is a real non-symlink, non-reparse directory.
fn ensure_real_root_dir(root: &Path) -> Result<PathBuf, StoreError> {
    match fs::symlink_metadata(root) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(StoreError::PathConfinement(format!(
                    "root directory is symlink/reparse or non-directory: {}",
                    root.display()
                )));
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {
            fs::create_dir_all(root)?;
        }
        Err(err) => return Err(StoreError::Io(err)),
    }
    verify_real_root_dir(root)
}

/// Walks every component of `rel` under `root`, rejecting any symlink/reparse point or
/// non-directory intermediate component BEFORE any creation or I/O.
fn check_no_symlinks_along(root: &Path, rel: &Path) -> Result<PathBuf, StoreError> {
    let _ = verify_real_root_dir(root)?;
    let components: Vec<_> = rel.components().collect();
    let mut cursor = root.to_path_buf();
    for (idx, comp) in components.iter().enumerate() {
        let is_last = idx + 1 == components.len();
        cursor.push(comp);
        match fs::symlink_metadata(&cursor) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) {
                    return Err(StoreError::PathConfinement(format!(
                        "symlink or reparse point rejected at {}",
                        cursor.display()
                    )));
                }
                if !is_last && !meta.is_dir() {
                    return Err(StoreError::PathConfinement(format!(
                        "intermediate path component is not a directory: {}",
                        cursor.display()
                    )));
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(StoreError::Io(err)),
        }
    }
    Ok(cursor)
}

/// Creates a subdirectory chain under `root` one component at a time, verifying no component
/// is a symlink/reparse point BEFORE creating or traversing it.
fn create_confined_subdir(root: &Path, rel_dir: &Path) -> Result<PathBuf, StoreError> {
    let canon_root = ensure_real_root_dir(root)?;
    let mut cursor = root.to_path_buf();
    for comp in rel_dir.components() {
        match comp {
            Component::Normal(part) => cursor.push(part),
            _ => {
                return Err(StoreError::PathConfinement(format!(
                    "disallowed component in subdir '{}'",
                    rel_dir.display()
                )));
            }
        }
        match fs::symlink_metadata(&cursor) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                    return Err(StoreError::PathConfinement(format!(
                        "directory component is symlink/reparse or non-dir: {}",
                        cursor.display()
                    )));
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {
                fs::create_dir(&cursor)?;
                let meta = fs::symlink_metadata(&cursor)?;
                if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                    return Err(StoreError::PathConfinement(format!(
                        "created directory component is invalid: {}",
                        cursor.display()
                    )));
                }
            }
            Err(err) => return Err(StoreError::Io(err)),
        }
    }
    let canon_target = cursor.canonicalize()?;
    if !canon_target.starts_with(&canon_root) {
        return Err(StoreError::PathConfinement(format!(
            "directory escapes destination root: {}",
            cursor.display()
        )));
    }
    Ok(cursor)
}

/// Ensures `dest_dir/.grade-staging/<job_id>` exists strictly confined under `dest_dir`.
fn ensure_confined_staging_dir(dest_dir: &Path, job_id: &str) -> Result<PathBuf, StoreError> {
    validate_job_id(job_id)?;
    let rel = PathBuf::from(STAGING_ROOT_NAME).join(job_id);
    create_confined_subdir(dest_dir, &rel)
}

/// Resolves `dest_dir/.grade-staging/<job_id>` if present, rejecting any symlink/reparse along
/// `dest_dir`, `.grade-staging`, or `<job_id>` (including dangling symlinks).
fn resolve_confined_staging_dir_if_present(
    dest_dir: &Path,
    job_id: &str,
) -> Result<Option<PathBuf>, StoreError> {
    validate_job_id(job_id)?;
    match fs::symlink_metadata(dest_dir) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(StoreError::PathConfinement(format!(
                    "destination root is symlink/reparse or non-directory: {}",
                    dest_dir.display()
                )));
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(StoreError::Io(err)),
    }
    let canon_root = dest_dir.canonicalize()?;
    let rel = PathBuf::from(STAGING_ROOT_NAME).join(job_id);
    let full = check_no_symlinks_along(dest_dir, &rel)?;
    match fs::symlink_metadata(&full) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(StoreError::PathConfinement(format!(
                    "staging directory is symlink/reparse or non-directory: {}",
                    full.display()
                )));
            }
            let canon_full = full.canonicalize()?;
            if !canon_full.starts_with(&canon_root) {
                return Err(StoreError::PathConfinement(format!(
                    "staging directory escapes destination root: {}",
                    full.display()
                )));
            }
            Ok(Some(full))
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(StoreError::Io(err)),
    }
}

fn validate_destination_relative_path(rel: &str) -> Result<PathBuf, StoreError> {
    if rel.is_empty() || rel.contains('\\') || rel.contains(':') || rel.contains('\0') {
        return Err(StoreError::PathConfinement(format!(
            "disallowed characters in relative path '{rel}'"
        )));
    }
    let path = Path::new(rel);
    let mut clean = PathBuf::new();
    let mut first = true;
    for comp in path.components() {
        match comp {
            Component::Normal(part) => {
                if first && part == STAGING_ROOT_NAME {
                    return Err(StoreError::PathConfinement(format!(
                        "output path cannot reside under {STAGING_ROOT_NAME}: '{rel}'"
                    )));
                }
                first = false;
                clean.push(part);
            }
            _ => {
                return Err(StoreError::PathConfinement(format!(
                    "disallowed path component in relative path '{rel}'"
                )));
            }
        }
    }
    if first {
        return Err(StoreError::PathConfinement(
            "empty relative path".to_string(),
        ));
    }
    Ok(clean)
}

fn validate_staging_filename(name: &str) -> Result<PathBuf, StoreError> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains("..")
        || name.contains('/')
        || name.contains('\\')
        || name.contains(':')
        || name.contains('\0')
    {
        return Err(StoreError::PathConfinement(format!(
            "disallowed staging filename '{name}'"
        )));
    }
    Ok(PathBuf::from(name))
}

fn resolve_confined_destination_path(dest_dir: &Path, rel: &str) -> Result<PathBuf, StoreError> {
    let clean_rel = validate_destination_relative_path(rel)?;
    let _ = ensure_real_root_dir(dest_dir)?;
    if let Some(parent_rel) = clean_rel.parent()
        && !parent_rel.as_os_str().is_empty()
    {
        let _ = create_confined_subdir(dest_dir, parent_rel)?;
    }
    check_no_symlinks_along(dest_dir, &clean_rel)
}

fn resolve_confined_existing_regular(dest_dir: &Path, rel: &str) -> Result<PathBuf, StoreError> {
    let clean_rel = validate_destination_relative_path(rel)?;
    let canon_root = verify_real_root_dir(dest_dir)?;
    let full = check_no_symlinks_along(dest_dir, &clean_rel)?;
    let meta = fs::symlink_metadata(&full)?;
    if is_symlink_or_reparse(&meta) || !meta.is_file() {
        return Err(StoreError::PathConfinement(format!(
            "expected regular non-symlink file at {}",
            full.display()
        )));
    }
    let canon_full = full.canonicalize()?;
    if !canon_full.starts_with(&canon_root) {
        return Err(StoreError::PathConfinement(format!(
            "file escapes destination root: {}",
            full.display()
        )));
    }
    Ok(full)
}

/// Resolves `dest_dir/.grade-staging/<job_id>/<staging_name>` strictly anchored at `dest_dir`.
fn resolve_confined_staging_regular(
    dest_dir: &Path,
    job_id: &str,
    staging_name: &str,
) -> Result<PathBuf, StoreError> {
    validate_job_id(job_id)?;
    let file_part = validate_staging_filename(staging_name)?;
    let canon_root = verify_real_root_dir(dest_dir)?;
    let rel = PathBuf::from(STAGING_ROOT_NAME)
        .join(job_id)
        .join(file_part);
    let full = check_no_symlinks_along(dest_dir, &rel)?;
    let meta = fs::symlink_metadata(&full)?;
    if is_symlink_or_reparse(&meta) || !meta.is_file() {
        return Err(StoreError::PathConfinement(format!(
            "expected regular non-symlink staging file at {}",
            full.display()
        )));
    }
    let canon_full = full.canonicalize()?;
    if !canon_full.starts_with(&canon_root) {
        return Err(StoreError::PathConfinement(format!(
            "staging file escapes destination root: {}",
            full.display()
        )));
    }
    Ok(full)
}

fn create_unique_staging_file(
    dest_dir: &Path,
    job_id: &str,
    unit_id: UnitId,
    piece_id: &BatchPieceId,
) -> Result<(String, PathBuf, File), StoreError> {
    let safe_piece = sanitize_staging_label(piece_id.as_str());
    let pid = std::process::id();
    for _ in 0..1024 {
        let seq = STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
        let name = format!("u{:06}-{safe_piece}-{pid}-{seq}.staging", unit_id.0);
        let rel = PathBuf::from(STAGING_ROOT_NAME).join(job_id).join(&name);
        let abs = check_no_symlinks_along(dest_dir, &rel)?;
        match File::create_new(&abs) {
            Ok(file) => return Ok((name, abs, file)),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(StoreError::Io(err)),
        }
    }
    Err(StoreError::Io(std::io::Error::new(
        ErrorKind::AlreadyExists,
        "unable to allocate unique staging filename",
    )))
}

fn remove_staging_file_if_present(path: &Path) -> Result<(), StoreError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(StoreError::Io(err)),
    }
}

fn promote_verified_file(
    dest_dir: &Path,
    staging_abs: &Path,
    relative_path: &str,
    expected_sha256: &str,
    allow_overwrite: bool,
) -> Result<(), StoreError> {
    let staged_bytes = fs::read(staging_abs)?;
    let staged_digest = sha256_hex(&staged_bytes);
    if staged_digest != expected_sha256 {
        return Err(StoreError::DigestMismatch {
            expected: expected_sha256.to_string(),
            actual: staged_digest,
        });
    }

    let final_abs = resolve_confined_destination_path(dest_dir, relative_path)?;
    let exists = match fs::symlink_metadata(&final_abs) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_file() {
                return Err(StoreError::PathConfinement(format!(
                    "target is symlink/reparse or non-file: {}",
                    final_abs.display()
                )));
            }
            true
        }
        Err(err) if err.kind() == ErrorKind::NotFound => false,
        Err(err) => return Err(StoreError::Io(err)),
    };

    if exists && !allow_overwrite {
        return Err(StoreError::TargetAlreadyExists(relative_path.to_string()));
    }

    if allow_overwrite && exists {
        let parent = final_abs
            .parent()
            .ok_or_else(|| StoreError::PathConfinement("missing destination parent".to_string()))?;
        let seq = STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
        let replace_tmp = parent.join(format!(".grade-replace-{}-{}.tmp", std::process::id(), seq));
        let op = (|| -> Result<(), StoreError> {
            let mut tmp_file = File::create_new(&replace_tmp)?;
            tmp_file.write_all(&staged_bytes)?;
            tmp_file.sync_all()?;
            drop(tmp_file);
            fs::rename(&replace_tmp, &final_abs)?;
            Ok(())
        })();
        if let Err(err) = op {
            let _ = fs::remove_file(&replace_tmp);
            return Err(err);
        }
    } else {
        match fs::hard_link(staging_abs, &final_abs) {
            Ok(()) => {}
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {
                return Err(StoreError::TargetAlreadyExists(relative_path.to_string()));
            }
            Err(_) => {
                // Fallback when filesystem does not support hard links: write atomically to a
                // sibling temp file first, sync, then rename only if target still does not exist.
                let parent = final_abs.parent().ok_or_else(|| {
                    StoreError::PathConfinement("missing destination parent".to_string())
                })?;
                let seq = STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
                let tmp = parent.join(format!(".grade-publish-{}-{}.tmp", std::process::id(), seq));
                let op = (|| -> Result<(), StoreError> {
                    let mut out = File::create_new(&tmp)?;
                    out.write_all(&staged_bytes)?;
                    out.sync_all()?;
                    drop(out);
                    match fs::symlink_metadata(&final_abs) {
                        Ok(_) => {
                            return Err(StoreError::TargetAlreadyExists(relative_path.to_string()));
                        }
                        Err(e) if e.kind() == ErrorKind::NotFound => {}
                        Err(e) => return Err(StoreError::Io(e)),
                    }
                    fs::rename(&tmp, &final_abs)?;
                    Ok(())
                })();
                if let Err(err) = op {
                    let _ = fs::remove_file(&tmp);
                    return Err(err);
                }
            }
        }
    }

    // Re-verify confinement, digest, and fsync on final destination.
    let verified = resolve_confined_existing_regular(dest_dir, relative_path)?;
    let actual = sha256_hex(&fs::read(&verified)?);
    if actual != expected_sha256 {
        return Err(StoreError::DigestMismatch {
            expected: expected_sha256.to_string(),
            actual,
        });
    }
    sync_existing_file(&verified)?;
    if let Some(parent) = verified.parent() {
        sync_dir_if_supported(parent)?;
    }
    Ok(())
}

fn observe_planned_file(dest_dir: &Path, job_id: &str, file: &PlannedFile) -> ObservedFileState {
    let (final_exists, final_confined_valid, final_sha256) =
        inspect_confined_destination_file(dest_dir, &file.relative_path);

    let (staging_exists, staging_confined_valid, staging_sha256) = match file.status.staging_path()
    {
        Some(staging_name) => inspect_confined_staging_file(dest_dir, job_id, staging_name),
        None => (false, true, None),
    };

    ObservedFileState {
        final_exists,
        final_sha256,
        final_confined_valid,
        staging_exists,
        staging_sha256,
        staging_confined_valid,
    }
}

fn inspect_confined_destination_file(dest_dir: &Path, rel: &str) -> (bool, bool, Option<String>) {
    let Ok(clean_rel) = validate_destination_relative_path(rel) else {
        return (false, false, None);
    };
    inspect_confined_under_root(dest_dir, &clean_rel)
}

fn inspect_confined_staging_file(
    dest_dir: &Path,
    job_id: &str,
    staging_name: &str,
) -> (bool, bool, Option<String>) {
    if validate_job_id(job_id).is_err() {
        return (false, false, None);
    }
    let Ok(file_part) = validate_staging_filename(staging_name) else {
        return (false, false, None);
    };
    let rel = PathBuf::from(STAGING_ROOT_NAME)
        .join(job_id)
        .join(file_part);
    inspect_confined_under_root(dest_dir, &rel)
}

fn inspect_confined_under_root(root: &Path, clean_rel: &Path) -> (bool, bool, Option<String>) {
    match fs::symlink_metadata(root) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return (true, false, None);
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => return (false, true, None),
        Err(_) => return (true, false, None),
    }

    let full = match check_no_symlinks_along(root, clean_rel) {
        Ok(p) => p,
        Err(_) => return (true, false, None),
    };
    match fs::symlink_metadata(&full) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_file() {
                return (true, false, None);
            }
            let Ok(canon_root) = root.canonicalize() else {
                return (true, false, None);
            };
            let Ok(canon_full) = full.canonicalize() else {
                return (true, false, None);
            };
            if !canon_full.starts_with(&canon_root) {
                return (true, false, None);
            }
            match fs::read(&canon_full) {
                Ok(bytes) => (true, true, Some(sha256_hex(&bytes))),
                Err(_) => (true, true, None),
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => (false, true, None),
        Err(_) => (true, false, None),
    }
}

fn find_orphan_staging_files(
    dest_dir: &Path,
    job_id: &str,
    known_staging: &BTreeSet<String>,
) -> Result<Vec<String>, StoreError> {
    let Some(staging_dir) = resolve_confined_staging_dir_if_present(dest_dir, job_id)? else {
        return Ok(Vec::new());
    };
    let mut orphans = Vec::new();
    collect_orphan_entries(&staging_dir, "", known_staging, &mut orphans)?;
    orphans.sort();
    Ok(orphans)
}

fn collect_orphan_entries(
    dir: &Path,
    prefix: &str,
    known_staging: &BTreeSet<String>,
    orphans: &mut Vec<String>,
) -> Result<(), StoreError> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let rel = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if is_symlink_or_reparse(&meta) {
            return Err(StoreError::PathConfinement(format!(
                "symlink or reparse point found inside staging: {}",
                path.display()
            )));
        }
        if meta.is_dir() {
            let before = orphans.len();
            collect_orphan_entries(&path, &rel, known_staging, orphans)?;
            if orphans.len() == before {
                orphans.push(format!("{rel}/"));
            }
        } else if !known_staging.contains(&rel) {
            orphans.push(rel);
        }
    }
    Ok(())
}

#[cfg(unix)]
fn sync_existing_file(path: &Path) -> Result<(), StoreError> {
    File::open(path)?.sync_all()?;
    Ok(())
}

#[cfg(not(unix))]
fn sync_existing_file(path: &Path) -> Result<(), StoreError> {
    fs::OpenOptions::new().write(true).open(path)?.sync_all()?;
    Ok(())
}

#[cfg(unix)]
fn sync_dir_if_supported(dir: &Path) -> Result<(), StoreError> {
    match File::open(dir)?.sync_all() {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::InvalidInput => Ok(()),
        Err(err) => Err(StoreError::Io(err)),
    }
}

#[cfg(not(unix))]
fn sync_dir_if_supported(_dir: &Path) -> Result<(), StoreError> {
    Ok(())
}

// --- Lossless SQLite text codecs ---

fn encode_format(f: OutputFormat) -> &'static str {
    match f {
        OutputFormat::Pdf => "pdf",
        OutputFormat::Jpeg => "jpeg",
        OutputFormat::Png => "png",
        OutputFormat::Svg => "svg",
        OutputFormat::Cdr => "cdr",
        OutputFormat::Tdraw => "tdraw",
    }
}

fn decode_format(s: &str) -> Result<OutputFormat, StoreError> {
    match s {
        "pdf" => Ok(OutputFormat::Pdf),
        "jpeg" => Ok(OutputFormat::Jpeg),
        "png" => Ok(OutputFormat::Png),
        "svg" => Ok(OutputFormat::Svg),
        "cdr" => Ok(OutputFormat::Cdr),
        "tdraw" => Ok(OutputFormat::Tdraw),
        other => Err(StoreError::CorruptedStore(format!(
            "unknown output format '{other}'"
        ))),
    }
}

fn encode_organization(o: OutputOrganization) -> &'static str {
    match o {
        OutputOrganization::Flat => "flat",
        OutputOrganization::ByPlayer => "by_player",
        OutputOrganization::BySize => "by_size",
        OutputOrganization::ByPiece => "by_piece",
        OutputOrganization::ByModel => "by_model",
        OutputOrganization::ByBatch => "by_batch",
    }
}

fn decode_organization(s: &str) -> Result<OutputOrganization, StoreError> {
    match s {
        "flat" => Ok(OutputOrganization::Flat),
        "by_player" => Ok(OutputOrganization::ByPlayer),
        "by_size" => Ok(OutputOrganization::BySize),
        "by_piece" => Ok(OutputOrganization::ByPiece),
        "by_model" => Ok(OutputOrganization::ByModel),
        "by_batch" => Ok(OutputOrganization::ByBatch),
        other => Err(StoreError::CorruptedStore(format!(
            "unknown organization '{other}'"
        ))),
    }
}

fn encode_name_template(tokens: &[NameToken]) -> String {
    let mut out = String::new();
    for token in tokens {
        let (tag, payload) = match token {
            NameToken::Size => ("S", ""),
            NameToken::Number => ("N", ""),
            NameToken::Name => ("P", ""),
            NameToken::Piece => ("K", ""),
            NameToken::Model => ("M", ""),
            NameToken::UnitId => ("U", ""),
            NameToken::CopyIndex => ("C", ""),
            NameToken::Variation => ("V", ""),
            NameToken::Literal(text) => ("L", text.as_str()),
        };
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{tag}:{}:{payload};", payload.len());
    }
    out
}

fn decode_name_template(encoded: &str) -> Result<Vec<NameToken>, StoreError> {
    let mut tokens = Vec::new();
    let mut rest = encoded;
    while !rest.is_empty() {
        let (tag, after_tag) = rest.split_once(':').ok_or_else(|| {
            StoreError::CorruptedStore("malformed name_template encoding".to_string())
        })?;
        let (len_str, after_len) = after_tag.split_once(':').ok_or_else(|| {
            StoreError::CorruptedStore("malformed name_template length".to_string())
        })?;
        let len: usize = len_str.parse().map_err(|_| {
            StoreError::CorruptedStore("invalid name_template token length".to_string())
        })?;
        if len >= after_len.len() || !after_len.is_char_boundary(len) {
            return Err(StoreError::CorruptedStore(
                "truncated name_template payload".to_string(),
            ));
        }
        if tag != "L" && len != 0 {
            return Err(StoreError::CorruptedStore(format!(
                "non-literal name_template token '{tag}' cannot carry payload"
            )));
        }
        let payload = &after_len[..len];
        let trailing = &after_len[len..];
        let Some(next_rest) = trailing.strip_prefix(';') else {
            return Err(StoreError::CorruptedStore(
                "missing delimiter in name_template".to_string(),
            ));
        };
        let token = match tag {
            "S" => NameToken::Size,
            "N" => NameToken::Number,
            "P" => NameToken::Name,
            "K" => NameToken::Piece,
            "M" => NameToken::Model,
            "U" => NameToken::UnitId,
            "C" => NameToken::CopyIndex,
            "V" => NameToken::Variation,
            "L" => NameToken::Literal(payload.to_string()),
            other => {
                return Err(StoreError::CorruptedStore(format!(
                    "unknown name_template token tag '{other}'"
                )));
            }
        };
        tokens.push(token);
        rest = next_rest;
    }
    Ok(tokens)
}

fn encode_collision_policy(p: &CollisionPolicy) -> (&'static str, Option<&str>) {
    match p {
        CollisionPolicy::BlockForReview => ("block", None),
        CollisionPolicy::GenerateUniqueName => ("unique", None),
        CollisionPolicy::OverwriteWithAuthorization { reason } => {
            ("overwrite", Some(reason.as_str()))
        }
    }
}

fn decode_collision_policy(
    tag: &str,
    reason: Option<String>,
) -> Result<CollisionPolicy, StoreError> {
    match tag {
        "block" => Ok(CollisionPolicy::BlockForReview),
        "unique" => Ok(CollisionPolicy::GenerateUniqueName),
        "overwrite" => Ok(CollisionPolicy::OverwriteWithAuthorization {
            reason: reason.unwrap_or_default(),
        }),
        other => Err(StoreError::CorruptedStore(format!(
            "unknown collision_policy '{other}'"
        ))),
    }
}

fn encode_load_profile(p: LoadProfile) -> (&'static str, Option<usize>) {
    match p {
        LoadProfile::Economic => ("economic", None),
        LoadProfile::BalancedAuto => ("balanced_auto", None),
        LoadProfile::Performance => ("performance", None),
        LoadProfile::Manual { units_per_batch } => ("manual", Some(units_per_batch.get())),
    }
}

fn decode_load_profile(tag: &str, manual_size: Option<i64>) -> Result<LoadProfile, StoreError> {
    match tag {
        "economic" => Ok(LoadProfile::Economic),
        "balanced_auto" => Ok(LoadProfile::BalancedAuto),
        "performance" => Ok(LoadProfile::Performance),
        "manual" => {
            let raw = manual_size.ok_or_else(|| {
                StoreError::CorruptedStore("manual load_profile missing batch size".to_string())
            })?;
            let units_per_batch = decode_nonzero_usize(raw, "manual_batch_size")?;
            Ok(LoadProfile::Manual { units_per_batch })
        }
        other => Err(StoreError::CorruptedStore(format!(
            "unknown load_profile '{other}'"
        ))),
    }
}

fn decode_nonzero_usize(raw: i64, field: &str) -> Result<NonZeroUsize, StoreError> {
    let val = usize::try_from(raw)
        .map_err(|_| StoreError::CorruptedStore(format!("invalid {field}: {raw}")))?;
    NonZeroUsize::new(val)
        .ok_or_else(|| StoreError::CorruptedStore(format!("zero {field} not allowed")))
}

fn encode_failure_policy(p: FailurePolicy) -> &'static str {
    match p {
        FailurePolicy::ContinueOnFailure => "continue",
        FailurePolicy::SuspendOnFailure => "suspend",
    }
}

fn decode_failure_policy(s: &str) -> Result<FailurePolicy, StoreError> {
    match s {
        "continue" => Ok(FailurePolicy::ContinueOnFailure),
        "suspend" => Ok(FailurePolicy::SuspendOnFailure),
        other => Err(StoreError::CorruptedStore(format!(
            "unknown failure_policy '{other}'"
        ))),
    }
}

fn encode_job_status(s: JobStatus) -> &'static str {
    match s {
        JobStatus::Pending => "pending",
        JobStatus::Running => "running",
        JobStatus::PauseRequested => "pause_requested",
        JobStatus::Paused => "paused",
        JobStatus::CancelRequested => "cancel_requested",
        JobStatus::Cancelled => "cancelled",
        JobStatus::Suspended => "suspended",
        JobStatus::Completed => "completed",
    }
}

fn decode_job_status(s: &str) -> Result<JobStatus, StoreError> {
    match s {
        "pending" => Ok(JobStatus::Pending),
        "running" => Ok(JobStatus::Running),
        "pause_requested" => Ok(JobStatus::PauseRequested),
        "paused" => Ok(JobStatus::Paused),
        "cancel_requested" => Ok(JobStatus::CancelRequested),
        "cancelled" => Ok(JobStatus::Cancelled),
        "suspended" => Ok(JobStatus::Suspended),
        "completed" => Ok(JobStatus::Completed),
        other => Err(StoreError::CorruptedStore(format!(
            "unknown job status '{other}'"
        ))),
    }
}

fn encode_unit_status(s: &UnitStatus) -> (&'static str, Option<&str>) {
    match s {
        UnitStatus::Pending => ("pending", None),
        UnitStatus::InProgress => ("in_progress", None),
        UnitStatus::Staged => ("staged", None),
        UnitStatus::Validated => ("validated", None),
        UnitStatus::Confirmed => ("confirmed", None),
        UnitStatus::Failed(_) => ("failed", None),
        UnitStatus::NeedsReview { reason } => ("needs_review", Some(reason.as_str())),
    }
}

fn decode_unit_status(
    tag: &str,
    review_reason: Option<String>,
    failures: Vec<UnitFailure>,
) -> Result<UnitStatus, StoreError> {
    match tag {
        "pending" => Ok(UnitStatus::Pending),
        "in_progress" => Ok(UnitStatus::InProgress),
        "staged" => Ok(UnitStatus::Staged),
        "validated" => Ok(UnitStatus::Validated),
        "confirmed" => Ok(UnitStatus::Confirmed),
        "failed" => Ok(UnitStatus::Failed(failures)),
        "needs_review" => Ok(UnitStatus::NeedsReview {
            reason: review_reason.unwrap_or_default(),
        }),
        other => Err(StoreError::CorruptedStore(format!(
            "unknown unit status '{other}'"
        ))),
    }
}

fn encode_failure_stage(stage: FailureStage) -> &'static str {
    match stage {
        FailureStage::PrepareCopy => "prepare_copy",
        FailureStage::Compose => "compose",
        FailureStage::ExportStaging => "export_staging",
        FailureStage::ValidateArtifact => "validate_artifact",
        FailureStage::ConfirmOutput => "confirm_output",
        FailureStage::Cleanup => "cleanup",
    }
}

fn decode_failure_stage(s: &str) -> Result<FailureStage, StoreError> {
    match s {
        "prepare_copy" => Ok(FailureStage::PrepareCopy),
        "compose" => Ok(FailureStage::Compose),
        "export_staging" => Ok(FailureStage::ExportStaging),
        "validate_artifact" => Ok(FailureStage::ValidateArtifact),
        "confirm_output" => Ok(FailureStage::ConfirmOutput),
        "cleanup" => Ok(FailureStage::Cleanup),
        other => Err(StoreError::CorruptedStore(format!(
            "unknown failure stage '{other}'"
        ))),
    }
}

#[allow(clippy::type_complexity)]
fn encode_file_status(
    s: &FileStatus,
) -> (
    &'static str,
    Option<&str>,
    Option<&str>,
    Option<&str>,
    Option<&str>,
    Option<&str>,
    Option<&str>,
) {
    match s {
        FileStatus::Pending => ("pending", None, None, None, None, None, None),
        FileStatus::Staged { staging_path } => (
            "staged",
            Some(staging_path.as_str()),
            None,
            None,
            None,
            None,
            None,
        ),
        FileStatus::Validated {
            staging_path,
            sha256,
        } => (
            "validated",
            Some(staging_path.as_str()),
            None,
            Some(sha256.as_str()),
            None,
            None,
            None,
        ),
        FileStatus::Confirmed { final_path, sha256 } => (
            "confirmed",
            None,
            Some(final_path.as_str()),
            Some(sha256.as_str()),
            None,
            None,
            None,
        ),
        FileStatus::Failed(err) => (
            "failed",
            err.staging_path.as_deref(),
            None,
            None,
            Some(encode_failure_stage(err.stage)),
            Some(err.message.as_str()),
            None,
        ),
        FileStatus::NeedsReview {
            reason,
            staging_path,
        } => (
            "needs_review",
            staging_path.as_deref(),
            None,
            None,
            None,
            None,
            Some(reason.as_str()),
        ),
    }
}

fn require_non_empty(val: Option<String>, field: &str) -> Result<String, StoreError> {
    match val {
        Some(s) if !s.trim().is_empty() => Ok(s),
        _ => Err(StoreError::CorruptedStore(format!(
            "missing or empty required field '{field}'"
        ))),
    }
}

#[allow(clippy::too_many_arguments)]
fn decode_file_status(
    tag: &str,
    unit_id: UnitId,
    piece_id: &BatchPieceId,
    revision: &str,
    relative_path: &str,
    staging_path: Option<String>,
    final_path: Option<String>,
    sha256: Option<String>,
    failure_stage: Option<String>,
    failure_message: Option<String>,
    review_reason: Option<String>,
) -> Result<FileStatus, StoreError> {
    match tag {
        "pending" => Ok(FileStatus::Pending),
        "staged" => Ok(FileStatus::Staged {
            staging_path: require_non_empty(staging_path, "staging_path")?,
        }),
        "validated" => Ok(FileStatus::Validated {
            staging_path: require_non_empty(staging_path, "staging_path")?,
            sha256: require_non_empty(sha256, "sha256")?,
        }),
        "confirmed" => Ok(FileStatus::Confirmed {
            final_path: require_non_empty(final_path, "final_path")?,
            sha256: require_non_empty(sha256, "sha256")?,
        }),
        "failed" => {
            let stage_str = require_non_empty(failure_stage, "failure_stage")?;
            let message = require_non_empty(failure_message, "failure_message")?;
            if let Some(s) = &staging_path
                && s.trim().is_empty()
            {
                return Err(StoreError::CorruptedStore(
                    "failed file has empty staging_path".to_string(),
                ));
            }
            Ok(FileStatus::Failed(UnitFailure {
                record_id: RecordId::new(""),
                unit_id,
                piece_id: piece_id.clone(),
                revision: revision.to_string(),
                stage: decode_failure_stage(&stage_str)?,
                message,
                target_path: relative_path.to_string(),
                staging_path,
            }))
        }
        "needs_review" => {
            if let Some(s) = &staging_path
                && s.trim().is_empty()
            {
                return Err(StoreError::CorruptedStore(
                    "needs_review file has empty staging_path".to_string(),
                ));
            }
            Ok(FileStatus::NeedsReview {
                reason: require_non_empty(review_reason, "review_reason")?,
                staging_path,
            })
        }
        other => Err(StoreError::CorruptedStore(format!(
            "unknown file status '{other}'"
        ))),
    }
}
