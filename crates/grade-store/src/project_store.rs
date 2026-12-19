//! Individual per-project SQLite persistence (`D01`, `ADR-0003`, `PRJ-01–04`, `MOD-04`, `VAL-01–03`).
//!
//! Each saved project lives in its own SQLite database named after its stable internal `project_id`
//! (`projects/<project_id>.sqlite`), co-locating project data, approvals, and durable batch
//! production checkpoints (`batch_jobs`, `batch_units`, `batch_files`) inside one atomic file.

use std::collections::HashMap;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};

use grade_batch_store::BatchStore;
use grade_core::approval::{ApprovalBook, ApprovalBookSnapshot};
use grade_core::art::{ArtError, Artwork, PieceId};
use grade_core::bindings::{BindingError, MasterRelinkOutcome, MasterSource};
use grade_core::catalog::GarmentId;
use grade_core::project::{Project, ProjectId, ProjectMetadata, ProjectSnapshot};
use grade_core::records::{ProductionRecord, RecordId, Variation, VariationId};
use grade_core::sizing::{SizeGroupId, SizeId};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use crate::db::{self, MigrationStep, ReadTxGuard};
use crate::{
    BackupReceipt, DurabilityStatus, StoreError, codec, decode_editor, encode_editor, i64_to_u64,
    project_codec, security, sha256_hex, u64_to_i64, usize_to_i64,
};

/// Current SQLite `PRAGMA user_version` for per-project Grade stores (`ADR-0003`).
pub const CURRENT_PROJECT_SCHEMA_VERSION: i64 = 1;

/// Unique SQLite `PRAGMA application_id` identifying a Grade per-project store (`"GRDP"` = `0x47524450`).
pub const PROJECT_STORE_APPLICATION_ID: i32 = 0x4752_4450;

const PROJECT_MIGRATIONS: &[MigrationStep] = &[];
const PROJECT_STORE_KIND: &str = "project store";
const PROJECT_REQUIRED_TABLES: &[&str] = &[
    "project_meta",
    "project_garments",
    "project_variations",
    "project_records",
    "project_artworks",
    "project_approvals",
    "batch_jobs",
    "batch_units",
    "batch_files",
];

/// Result of auditing a piece's saved master artwork path against the real filesystem (`MOD-04`, `D01`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MasterFileHealth {
    /// Piece has no master artwork linked yet.
    Unset,
    /// Saved path exists on disk and its real SHA-256 matches the linked fingerprint bit-for-bit.
    Intact { reference: String, sha256: String },
    /// Saved path does not exist on disk (file moved, renamed, or removed).
    Missing {
        reference: String,
        expected_sha256: String,
    },
    /// File exists at the saved path, but its real content SHA-256 differs from the linked fingerprint.
    ModifiedOnDisk {
        reference: String,
        expected_sha256: String,
        observed_sha256: String,
    },
    /// Saved path failed filesystem safety checks (e.g. symlink, reparse point, directory, or traversal).
    UnsafePath { reference: String, detail: String },
}

/// Audit entry for one configured piece's master artwork inside a project (`MOD-04`, `D01`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PieceMasterAudit {
    pub garment_id: GarmentId,
    pub piece_id: PieceId,
    pub piece_name: String,
    pub health: MasterFileHealth,
}

/// Inspects every piece's linked master artwork file on disk by computing real content SHA-256
/// hashes (never trusting filenames or modification timestamps alone).
pub fn inspect_project_master_files(project: &Project) -> Vec<PieceMasterAudit> {
    let mut results = Vec::new();
    for garment_id in project.garments() {
        let Some(art) = project.artwork(garment_id) else {
            continue;
        };
        for piece in art.pieces() {
            let health = match piece.bindings.master() {
                None => MasterFileHealth::Unset,
                Some(master) => {
                    let path = Path::new(&master.reference);
                    match security::inspect_master_file_on_disk(path) {
                        Ok((_, observed_sha256, _)) => {
                            if observed_sha256 == master.fingerprint {
                                MasterFileHealth::Intact {
                                    reference: master.reference.clone(),
                                    sha256: observed_sha256,
                                }
                            } else {
                                MasterFileHealth::ModifiedOnDisk {
                                    reference: master.reference.clone(),
                                    expected_sha256: master.fingerprint.clone(),
                                    observed_sha256,
                                }
                            }
                        }
                        Err(StoreError::MasterFileNotFound(_)) => MasterFileHealth::Missing {
                            reference: master.reference.clone(),
                            expected_sha256: master.fingerprint.clone(),
                        },
                        Err(err) => MasterFileHealth::UnsafePath {
                            reference: master.reference.clone(),
                            detail: err.to_string(),
                        },
                    }
                }
            };
            results.push(PieceMasterAudit {
                garment_id: garment_id.clone(),
                piece_id: piece.id(),
                piece_name: piece.name().to_owned(),
                health,
            });
        }
    }
    results
}

/// Relinks one piece's master artwork in `project` to `candidate_path` after reading the real
/// file bytes from disk and verifying its true SHA-256 content digest (`MOD-04`, `D01`).
///
/// Never trusts filename alone:
/// - Identical SHA-256 updates only the stored path reference safely.
/// - Different SHA-256 (even with an identical filename in another folder) refuses silent
///   substitution, keeps the original master, flags `MasterStatus::Changed`, marks all bindings
///   `SourceChanged`, and invalidates areas/previews/preflight until explicit confirmation.
pub fn relink_piece_master_file(
    project: &mut Project,
    garment_id: &GarmentId,
    piece_id: PieceId,
    candidate_path: impl AsRef<Path>,
) -> Result<MasterRelinkOutcome, StoreError> {
    // Validate garment/piece/master preconditions read-only BEFORE hashing on disk or calling
    // `artwork_mut` (which would insert an empty Artwork entry on a missing piece).
    if !project.garments().contains(garment_id) {
        return Err(StoreError::Art(ArtError::GarmentNotSelected));
    }
    let existing_piece = project
        .artwork(garment_id)
        .and_then(|art| art.piece(piece_id))
        .ok_or(StoreError::Art(ArtError::UnknownPiece))?;
    if existing_piece.bindings.master().is_none() {
        return Err(StoreError::Binding(BindingError::MasterNotSet));
    }

    let (candidate_utf8, observed_sha256, _) =
        security::inspect_master_file_on_disk(candidate_path.as_ref())?;
    let art = project.artwork_mut(garment_id).map_err(StoreError::Art)?;
    let piece = art
        .piece_mut(piece_id)
        .ok_or(StoreError::Art(ArtError::UnknownPiece))?;
    let outcome = piece.relink_master_candidate(MasterSource {
        reference: candidate_utf8,
        fingerprint: observed_sha256,
    })?;
    Ok(outcome)
}

/// Durable individual SQLite store for one Grade project, its preview approvals, and its
/// co-located batch production checkpoints (`D01`, `ADR-0003`, tech spec §6).
pub struct ProjectStore {
    conn: Connection,
    db_path: PathBuf,
    last_migration_backup: Option<BackupReceipt>,
}

impl ProjectStore {
    /// Opens or creates a durable per-project SQLite database (`WAL` + `synchronous=FULL` +
    /// `foreign_keys=ON`), co-locating the batch checkpoint tables (`batch_jobs`, `batch_units`,
    /// `batch_files`).
    pub fn open(db_path: impl AsRef<Path>) -> Result<Self, StoreError> {
        Self::open_with_plan(
            db_path.as_ref(),
            CURRENT_PROJECT_SCHEMA_VERSION,
            PROJECT_MIGRATIONS,
        )
    }

    pub(crate) fn open_with_plan(
        db_path: &Path,
        target_version: i64,
        migrations: &[MigrationStep],
    ) -> Result<Self, StoreError> {
        let (conn, db_path, last_migration_backup) = db::open_versioned_db(
            db_path,
            target_version,
            PROJECT_STORE_APPLICATION_ID,
            PROJECT_STORE_KIND,
            PROJECT_REQUIRED_TABLES,
            init_project_schema_v1,
            migrations,
        )?;
        Ok(Self {
            conn,
            db_path,
            last_migration_backup,
        })
    }

    /// Returns the receipt of the automatic backup created if a schema migration ran during `open`.
    pub fn last_migration_backup(&self) -> Option<&BackupReceipt> {
        self.last_migration_backup.as_ref()
    }

    /// Returns the filesystem path of this project SQLite database.
    pub fn path(&self) -> &Path {
        &self.db_path
    }

    /// Queries the active SQLite durability settings (`journal_mode`, `synchronous`, `foreign_keys`, `user_version`).
    pub fn durability_status(&self) -> Result<DurabilityStatus, StoreError> {
        db::durability_status(&self.conn)
    }

    /// Verifies SQLite B-tree and foreign-key integrity on the open project database.
    pub fn verify_integrity(&self) -> Result<(), StoreError> {
        db::verify_connection_integrity(&self.conn)
    }

    /// Creates a consistent standalone backup of BOTH project state and co-located batch jobs
    /// via `VACUUM INTO` without overwriting an existing file.
    pub fn create_backup(
        &self,
        backup_path: impl AsRef<Path>,
    ) -> Result<BackupReceipt, StoreError> {
        db::create_verified_backup(
            &self.conn,
            backup_path.as_ref(),
            PROJECT_STORE_APPLICATION_ID,
            PROJECT_STORE_KIND,
        )
    }

    /// Opens the co-located [`BatchStore`] operating on this same project SQLite database
    /// (`decisoes_tecnologicas_e_licenciamento.txt §6`).
    pub fn open_batch_store(&self) -> Result<BatchStore, StoreError> {
        BatchStore::open_colocated(&self.db_path).map_err(StoreError::BatchStore)
    }

    /// Returns the persisted stable `project_id`, or `None` if this database was freshly created
    /// and has not yet been populated by `save_project`.
    pub fn stored_project_id(&self) -> Result<Option<ProjectId>, StoreError> {
        let guard = ReadTxGuard::begin(&self.conn)?;
        let raw: Option<String> = self
            .conn
            .query_row(
                "SELECT project_id FROM project_meta WHERE id = 1",
                [],
                |r| r.get(0),
            )
            .optional()?;
        guard.finish()?;
        match raw {
            Some(id) => {
                if id.trim().is_empty() || id.trim() != id || id.chars().any(char::is_control) {
                    return Err(StoreError::CorruptedStore(format!(
                        "invalid project_id '{id}' in project_meta"
                    )));
                }
                Ok(Some(ProjectId::new(id)))
            }
            None => Ok(None),
        }
    }

    /// Atomically saves the complete [`Project`] state into this project database while keeping
    /// co-located batch checkpoints and existing approvals untouched.
    pub fn save_project(&mut self, project: &Project) -> Result<(), StoreError> {
        let validated = Project::restore(project.snapshot())?;
        let snap = validated.snapshot();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        write_project_tx(&tx, &snap)?;
        tx.commit()?;
        Ok(())
    }

    /// Atomically saves the [`ApprovalBook`] entries belonging to `project_id`.
    ///
    /// Rejects books containing approvals for another project so cross-project approvals can
    /// never be mixed or silently dropped.
    pub fn save_approvals(
        &mut self,
        project_id: &ProjectId,
        approvals: &ApprovalBook,
    ) -> Result<(), StoreError> {
        let validated = ApprovalBook::restore(approvals.snapshot())?;
        let snap = validated.snapshot();
        validate_approvals_project_match(project_id, &snap)?;

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let stored_id: Option<String> = tx
            .query_row(
                "SELECT project_id FROM project_meta WHERE id = 1",
                [],
                |r| r.get(0),
            )
            .optional()?;
        let Some(stored_id) = stored_id else {
            return Err(StoreError::EmptyProjectStore);
        };
        if stored_id != project_id.as_str() {
            return Err(StoreError::ProjectIdentityMismatch {
                expected: ProjectId::new(stored_id),
                found: project_id.clone(),
            });
        }
        write_approvals_tx(&tx, &snap)?;
        tx.commit()?;
        Ok(())
    }

    /// Atomically saves BOTH the complete [`Project`] state AND its [`ApprovalBook`] in one
    /// single SQLite `BEGIN IMMEDIATE` transaction so a crash can never desynchronize them.
    pub fn save_project_and_approvals(
        &mut self,
        project: &Project,
        approvals: &ApprovalBook,
    ) -> Result<(), StoreError> {
        let validated_proj = Project::restore(project.snapshot())?;
        let proj_snap = validated_proj.snapshot();
        let validated_book = ApprovalBook::restore(approvals.snapshot())?;
        let book_snap = validated_book.snapshot();
        validate_approvals_project_match(&proj_snap.id, &book_snap)?;

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        write_project_tx(&tx, &proj_snap)?;
        write_approvals_tx(&tx, &book_snap)?;
        tx.commit()?;
        Ok(())
    }

    /// Renames the project's user-facing display name in place without touching its stable
    /// `project_id`, file path, records, artworks, approvals, or batch jobs (`PRJ-01`, `D01`).
    pub fn rename_project(&mut self, new_display_name: &str) -> Result<(), StoreError> {
        let trimmed = new_display_name.trim();
        if trimmed.is_empty() {
            return Err(StoreError::InvalidInput(
                "project display_name cannot be blank".to_string(),
            ));
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let updated = tx.execute(
            "UPDATE project_meta SET display_name = ?1 WHERE id = 1",
            params![trimmed],
        )?;
        if updated == 0 {
            return Err(StoreError::EmptyProjectStore);
        }
        tx.commit()?;
        Ok(())
    }

    /// Loads and validates the complete [`Project`] from SQLite, verifying SHA-256 artwork
    /// checksums and every domain invariant.
    pub fn load_project(&self) -> Result<Project, StoreError> {
        let guard = ReadTxGuard::begin(&self.conn)?;
        let tx = &self.conn;

        let meta_row = tx
            .query_row(
                "SELECT project_id, display_name, client_reference, description,
                        editor_preference, next_record_seq, next_variation_seq
                 FROM project_meta WHERE id = 1",
                [],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, i64>(5)?,
                        r.get::<_, i64>(6)?,
                    ))
                },
            )
            .optional()?;
        let Some((
            project_id_raw,
            display_name,
            client_ref,
            description,
            editor_raw,
            next_rec_i64,
            next_var_i64,
        )) = meta_row
        else {
            return Err(StoreError::EmptyProjectStore);
        };

        let mut metadata = ProjectMetadata::default();
        if let Some(ref c) = client_ref {
            if c.trim().is_empty() || c.trim() != c {
                return Err(StoreError::CorruptedStore(
                    "invalid client_reference in project_meta".to_string(),
                ));
            }
            metadata.set_client_reference(Some(c));
        }
        if let Some(ref d) = description {
            if d.trim().is_empty() || d.trim() != d {
                return Err(StoreError::CorruptedStore(
                    "invalid description in project_meta".to_string(),
                ));
            }
            metadata.set_description(Some(d));
        }
        metadata.set_editor_preference(editor_raw.as_deref().map(decode_editor).transpose()?);

        let next_record_seq = i64_to_u64(next_rec_i64, "next_record_seq")?;
        let next_variation_seq = i64_to_u64(next_var_i64, "next_variation_seq")?;

        let mut garments = Vec::new();
        {
            let mut stmt =
                tx.prepare("SELECT garment_id FROM project_garments ORDER BY position ASC")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            for row in rows {
                garments.push(GarmentId::new(row?));
            }
        }

        let mut variations_map: HashMap<String, Vec<Variation>> = HashMap::new();
        {
            let mut stmt = tx.prepare(
                "SELECT garment_id, variation_id, name
                 FROM project_variations
                 ORDER BY garment_id ASC, position ASC",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?;
            for row in rows {
                let (gid, vid, name) = row?;
                variations_map.entry(gid).or_default().push(Variation {
                    id: VariationId::new(vid),
                    name,
                });
            }
        }
        let mut variations = Vec::new();
        for g in &garments {
            if let Some(list) = variations_map.remove(g.as_str()) {
                variations.push((g.clone(), list));
            }
        }
        if !variations_map.is_empty() {
            return Err(StoreError::CorruptedStore(
                "orphan rows found in project_variations".to_string(),
            ));
        }

        let mut records = Vec::new();
        {
            let mut stmt = tx.prepare(
                "SELECT record_id, garment_id, source_garment, group_id, source_group,
                        size_id, source_size, variation_id, source_variation,
                        name, number, quantity, source_quantity
                 FROM project_records
                 ORDER BY position ASC",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, Option<String>>(7)?,
                    r.get::<_, Option<String>>(8)?,
                    r.get::<_, Option<String>>(9)?,
                    r.get::<_, Option<String>>(10)?,
                    r.get::<_, Option<i64>>(11)?,
                    r.get::<_, Option<String>>(12)?,
                ))
            })?;
            for row in rows {
                let (
                    record_id,
                    garment_id,
                    source_garment,
                    group_id,
                    source_group,
                    size_id,
                    source_size,
                    variation_id,
                    source_variation,
                    name,
                    number,
                    qty_opt,
                    source_quantity,
                ) = row?;
                let quantity = match qty_opt {
                    Some(raw_qty) => {
                        let parsed = i64_to_u64(raw_qty, "record.quantity")?;
                        Some(NonZeroU64::new(parsed).ok_or_else(|| {
                            StoreError::CorruptedStore(format!(
                                "zero quantity in project_records for '{record_id}'"
                            ))
                        })?)
                    }
                    None => None,
                };
                records.push(ProductionRecord {
                    id: RecordId::new(record_id),
                    garment_id: garment_id.map(GarmentId::new),
                    source_garment,
                    group_id: group_id.map(SizeGroupId::new),
                    source_group,
                    size_id: size_id.map(SizeId::new),
                    source_size,
                    variation_id: variation_id.map(VariationId::new),
                    source_variation,
                    name,
                    number,
                    quantity,
                    source_quantity,
                });
            }
        }

        let mut artworks_map = HashMap::new();
        {
            let mut stmt = tx.prepare(
                "SELECT garment_id, model_name, model_version, artwork_json, artwork_sha256
                 FROM project_artworks",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })?;
            for row in rows {
                let (gid, model_name, model_version, json, expected_sha) = row?;
                let actual_sha = sha256_hex(json.as_bytes());
                if actual_sha != expected_sha {
                    return Err(StoreError::CorruptedStore(format!(
                        "checksum mismatch on project artwork for garment '{gid}': expected {expected_sha}, got {actual_sha}"
                    )));
                }
                let art_snap = codec::decode_artwork(&json)?;
                match (&art_snap.revision, model_name, model_version) {
                    (None, None, None) => {}
                    (Some(rev), Some(col_name), Some(col_ver))
                        if rev.name == col_name
                            && i64::try_from(rev.version).ok() == Some(col_ver) => {}
                    _ => {
                        return Err(StoreError::CorruptedStore(format!(
                            "project_artworks model revision columns disagree with JSON for garment '{gid}'"
                        )));
                    }
                }
                artworks_map.insert(gid, art_snap);
            }
        }
        guard.finish()?;

        let mut artwork = Vec::new();
        for g in &garments {
            if let Some(art_snap) = artworks_map.remove(g.as_str()) {
                artwork.push((g.clone(), art_snap));
            }
        }
        if !artworks_map.is_empty() {
            return Err(StoreError::CorruptedStore(
                "orphan rows found in project_artworks".to_string(),
            ));
        }

        Project::restore(ProjectSnapshot {
            id: ProjectId::new(project_id_raw),
            name: display_name,
            metadata,
            garments,
            variations,
            records,
            artwork,
            next_record_seq,
            next_variation_seq,
        })
        .map_err(|e| {
            StoreError::CorruptedStore(format!("persisted project failed domain validation: {e:?}"))
        })
    }

    /// Loads and validates all persisted preview approvals for this project, checking SHA-256
    /// integrity and domain invariants.
    pub fn load_approvals(&self) -> Result<ApprovalBook, StoreError> {
        let guard = ReadTxGuard::begin(&self.conn)?;
        let tx = &self.conn;

        let stored_project_id: Option<String> = tx
            .query_row(
                "SELECT project_id FROM project_meta WHERE id = 1",
                [],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(ref pid) = stored_project_id
            && (pid.trim().is_empty() || pid.trim() != pid || pid.chars().any(char::is_control))
        {
            return Err(StoreError::CorruptedStore(format!(
                "invalid project_id '{pid}' in project_meta"
            )));
        }

        let mut entries = Vec::new();
        {
            let mut stmt = tx.prepare(
                "SELECT record_id, piece_id, master_sha256, composition_sha256,
                        preview_sha256, entry_json, entry_sha256
                 FROM project_approvals
                 ORDER BY record_id ASC, piece_id ASC",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                ))
            })?;
            for row in rows {
                let (rec_id, piece_i64, m_sha, c_sha, p_sha, json, expected_sha) = row?;
                let Some(ref proj_id) = stored_project_id else {
                    return Err(StoreError::CorruptedStore(
                        "orphan rows found in project_approvals without project_meta".to_string(),
                    ));
                };
                let actual_sha = sha256_hex(json.as_bytes());
                if actual_sha != expected_sha {
                    return Err(StoreError::CorruptedStore(format!(
                        "checksum mismatch on approval ({rec_id}, piece {piece_i64}): expected {expected_sha}, got {actual_sha}"
                    )));
                }
                let entry = project_codec::decode_approved_entry(&json)?;
                let expected_piece_raw = usize::try_from(piece_i64).map_err(|_| {
                    StoreError::CorruptedStore(format!("invalid piece_id {piece_i64} in approvals"))
                })?;
                if entry.evidence.record_id.as_str() != rec_id
                    || entry.evidence.piece_id.raw() != expected_piece_raw
                    || entry.evidence.master_sha256 != m_sha
                    || entry.evidence.composition_sha256 != c_sha
                    || entry.evidence.preview_sha256 != p_sha
                {
                    return Err(StoreError::CorruptedStore(format!(
                        "project_approvals columns disagree with payload for ({rec_id}, piece {piece_i64})"
                    )));
                }
                if entry.evidence.project_id.as_str() != proj_id {
                    return Err(StoreError::CorruptedStore(format!(
                        "approval entry belongs to project '{}' inside database for '{proj_id}'",
                        entry.evidence.project_id.as_str()
                    )));
                }
                entries.push(entry);
            }
        }
        guard.finish()?;

        ApprovalBook::restore(ApprovalBookSnapshot { entries }).map_err(|e| {
            StoreError::CorruptedStore(format!(
                "persisted approvals failed domain validation: {e:?}"
            ))
        })
    }

    /// Audits `candidate_path` on disk by computing its real content SHA-256, applies strict
    /// content-verified relinking to `(garment_id, piece_id)`, and durably updates ONLY that
    /// garment's `project_artworks` row inside a single `BEGIN IMMEDIATE` transaction (avoiding
    /// lost-update races with concurrent metadata or record edits).
    pub fn relink_piece_master_on_disk(
        &mut self,
        garment_id: &GarmentId,
        piece_id: PieceId,
        candidate_path: impl AsRef<Path>,
    ) -> Result<MasterRelinkOutcome, StoreError> {
        let (candidate_utf8, observed_sha256, _) =
            security::inspect_master_file_on_disk(candidate_path.as_ref())?;

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let meta_exists: Option<i64> = tx
            .query_row("SELECT 1 FROM project_meta WHERE id = 1", [], |r| r.get(0))
            .optional()?;
        if meta_exists.is_none() {
            return Err(StoreError::EmptyProjectStore);
        }
        let garment_selected: Option<i64> = tx
            .query_row(
                "SELECT 1 FROM project_garments WHERE garment_id = ?1",
                params![garment_id.as_str()],
                |r| r.get(0),
            )
            .optional()?;
        if garment_selected.is_none() {
            return Err(StoreError::Art(ArtError::GarmentNotSelected));
        }
        let art_row: Option<(Option<String>, Option<i64>, String, String)> = tx
            .query_row(
                "SELECT model_name, model_version, artwork_json, artwork_sha256
                 FROM project_artworks WHERE garment_id = ?1",
                params![garment_id.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((model_name, model_version, json, expected_sha)) = art_row else {
            return Err(StoreError::Art(ArtError::UnknownPiece));
        };
        let actual_sha = sha256_hex(json.as_bytes());
        if actual_sha != expected_sha {
            return Err(StoreError::CorruptedStore(format!(
                "checksum mismatch on project artwork for garment '{}': expected {expected_sha}, got {actual_sha}",
                garment_id.as_str()
            )));
        }
        let art_snap = codec::decode_artwork(&json)?;
        match (&art_snap.revision, model_name, model_version) {
            (None, None, None) => {}
            (Some(rev), Some(col_name), Some(col_ver))
                if rev.name == col_name && i64::try_from(rev.version).ok() == Some(col_ver) => {}
            _ => {
                return Err(StoreError::CorruptedStore(format!(
                    "project_artworks model revision columns disagree with JSON for garment '{}'",
                    garment_id.as_str()
                )));
            }
        }
        let mut artwork = Artwork::restore(art_snap).map_err(|e| {
            StoreError::CorruptedStore(format!(
                "persisted artwork for garment '{}' failed domain validation: {e:?}",
                garment_id.as_str()
            ))
        })?;
        let piece = artwork
            .piece_mut(piece_id)
            .ok_or(StoreError::Art(ArtError::UnknownPiece))?;
        let outcome = piece.relink_master_candidate(MasterSource {
            reference: candidate_utf8,
            fingerprint: observed_sha256,
        })?;

        let updated_json = codec::encode_artwork(&artwork.snapshot())?;
        let updated_sha = sha256_hex(updated_json.as_bytes());
        tx.execute(
            "UPDATE project_artworks
             SET artwork_json = ?1, artwork_sha256 = ?2
             WHERE garment_id = ?3",
            params![updated_json, updated_sha, garment_id.as_str()],
        )?;
        tx.commit()?;
        Ok(outcome)
    }
}

fn validate_approvals_project_match(
    project_id: &ProjectId,
    snap: &ApprovalBookSnapshot,
) -> Result<(), StoreError> {
    for entry in &snap.entries {
        if &entry.evidence.project_id != project_id {
            return Err(StoreError::ProjectIdentityMismatch {
                expected: project_id.clone(),
                found: entry.evidence.project_id.clone(),
            });
        }
    }
    Ok(())
}

fn write_project_tx(tx: &Transaction<'_>, snap: &ProjectSnapshot) -> Result<(), StoreError> {
    let existing_id: Option<String> = tx
        .query_row(
            "SELECT project_id FROM project_meta WHERE id = 1",
            [],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(existing) = existing_id
        && existing != snap.id.as_str()
    {
        return Err(StoreError::ProjectIdentityMismatch {
            expected: ProjectId::new(existing),
            found: snap.id.clone(),
        });
    }

    let next_rec = u64_to_i64(snap.next_record_seq, "next_record_seq")?;
    let next_var = u64_to_i64(snap.next_variation_seq, "next_variation_seq")?;

    tx.execute(
        "INSERT INTO project_meta
         (id, project_id, display_name, client_reference, description,
          editor_preference, next_record_seq, next_variation_seq)
         VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(id) DO UPDATE SET
            display_name = excluded.display_name,
            client_reference = excluded.client_reference,
            description = excluded.description,
            editor_preference = excluded.editor_preference,
            next_record_seq = excluded.next_record_seq,
            next_variation_seq = excluded.next_variation_seq",
        params![
            snap.id.as_str(),
            snap.name,
            snap.metadata.client_reference(),
            snap.metadata.description(),
            snap.metadata.editor_preference().map(encode_editor),
            next_rec,
            next_var,
        ],
    )?;

    tx.execute("DELETE FROM project_records", [])?;
    tx.execute("DELETE FROM project_artworks", [])?;
    tx.execute("DELETE FROM project_variations", [])?;
    tx.execute("DELETE FROM project_garments", [])?;

    for (pos, garment_id) in snap.garments.iter().enumerate() {
        tx.execute(
            "INSERT INTO project_garments (garment_id, position) VALUES (?1, ?2)",
            params![garment_id.as_str(), usize_to_i64(pos, "garment.position")?],
        )?;
    }

    for (garment_id, vars) in &snap.variations {
        for (pos, var) in vars.iter().enumerate() {
            tx.execute(
                "INSERT INTO project_variations (variation_id, garment_id, position, name)
                 VALUES (?1, ?2, ?3, ?4)",
                params![
                    var.id.as_str(),
                    garment_id.as_str(),
                    usize_to_i64(pos, "variation.position")?,
                    var.name,
                ],
            )?;
        }
    }

    for (pos, rec) in snap.records.iter().enumerate() {
        let qty = match rec.quantity {
            Some(q) => Some(u64_to_i64(q.get(), "record.quantity")?),
            None => None,
        };
        tx.execute(
            "INSERT INTO project_records
             (record_id, position, garment_id, source_garment, group_id, source_group,
              size_id, source_size, variation_id, source_variation,
              name, number, quantity, source_quantity)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                rec.id.as_str(),
                usize_to_i64(pos, "record.position")?,
                rec.garment_id.as_ref().map(GarmentId::as_str),
                rec.source_garment,
                rec.group_id.as_ref().map(SizeGroupId::as_str),
                rec.source_group,
                rec.size_id.as_ref().map(SizeId::as_str),
                rec.source_size,
                rec.variation_id.as_ref().map(VariationId::as_str),
                rec.source_variation,
                rec.name,
                rec.number,
                qty,
                rec.source_quantity,
            ],
        )?;
    }

    for (garment_id, art_snap) in &snap.artwork {
        let json = codec::encode_artwork(art_snap)?;
        let sha = sha256_hex(json.as_bytes());
        let (model_name, model_version) = match &art_snap.revision {
            Some(rev) => (
                Some(rev.name.as_str()),
                Some(usize_to_i64(rev.version, "artwork.revision.version")?),
            ),
            None => (None, None),
        };
        tx.execute(
            "INSERT INTO project_artworks
             (garment_id, model_name, model_version, artwork_json, artwork_sha256)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![garment_id.as_str(), model_name, model_version, json, sha],
        )?;
    }

    Ok(())
}

fn write_approvals_tx(tx: &Transaction<'_>, snap: &ApprovalBookSnapshot) -> Result<(), StoreError> {
    tx.execute("DELETE FROM project_approvals", [])?;
    for entry in &snap.entries {
        let json = project_codec::encode_approved_entry(entry)?;
        let sha = sha256_hex(json.as_bytes());
        let piece_i64 = usize_to_i64(entry.evidence.piece_id.raw(), "approval.piece_id")?;
        tx.execute(
            "INSERT INTO project_approvals
             (record_id, piece_id, master_sha256, composition_sha256,
              preview_sha256, entry_json, entry_sha256)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                entry.evidence.record_id.as_str(),
                piece_i64,
                entry.evidence.master_sha256,
                entry.evidence.composition_sha256,
                entry.evidence.preview_sha256,
                json,
                sha,
            ],
        )?;
    }
    Ok(())
}

fn init_project_schema_v1(tx: &Transaction<'_>) -> Result<(), StoreError> {
    tx.execute_batch(&format!(
        "CREATE TABLE project_meta (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            project_id TEXT NOT NULL,
            display_name TEXT NOT NULL,
            client_reference TEXT,
            description TEXT,
            editor_preference TEXT CHECK (editor_preference IN ('tracedraw', 'coreldraw', 'illustrator')),
            next_record_seq INTEGER NOT NULL CHECK (next_record_seq >= 1),
            next_variation_seq INTEGER NOT NULL CHECK (next_variation_seq >= 1)
         );

         CREATE TABLE project_garments (
            garment_id TEXT PRIMARY KEY,
            position INTEGER NOT NULL CHECK (position >= 0)
         );

         CREATE TABLE project_variations (
            variation_id TEXT PRIMARY KEY,
            garment_id TEXT NOT NULL REFERENCES project_garments(garment_id) ON DELETE CASCADE,
            position INTEGER NOT NULL CHECK (position >= 0),
            name TEXT NOT NULL
         );
         CREATE INDEX idx_project_variations_garment
            ON project_variations(garment_id, position);

         CREATE TABLE project_records (
            record_id TEXT PRIMARY KEY,
            position INTEGER NOT NULL CHECK (position >= 0),
            garment_id TEXT,
            source_garment TEXT,
            group_id TEXT,
            source_group TEXT,
            size_id TEXT,
            source_size TEXT,
            variation_id TEXT,
            source_variation TEXT,
            name TEXT,
            number TEXT,
            quantity INTEGER CHECK (quantity IS NULL OR quantity >= 1),
            source_quantity TEXT
         );
         CREATE INDEX idx_project_records_position ON project_records(position);

         CREATE TABLE project_artworks (
            garment_id TEXT PRIMARY KEY REFERENCES project_garments(garment_id) ON DELETE CASCADE,
            model_name TEXT,
            model_version INTEGER CHECK (model_version IS NULL OR model_version >= 1),
            artwork_json TEXT NOT NULL,
            artwork_sha256 TEXT NOT NULL
         );

         CREATE TABLE project_approvals (
            record_id TEXT NOT NULL,
            piece_id INTEGER NOT NULL CHECK (piece_id >= 1),
            master_sha256 TEXT NOT NULL,
            composition_sha256 TEXT NOT NULL,
            preview_sha256 TEXT NOT NULL,
            entry_json TEXT NOT NULL,
            entry_sha256 TEXT NOT NULL,
            PRIMARY KEY (record_id, piece_id)
         );

         PRAGMA application_id = {PROJECT_STORE_APPLICATION_ID};
         PRAGMA user_version = 1;"
    ))?;

    // Co-locate batch production tables inside the exact same per-project SQLite database.
    grade_batch_store::ensure_batch_tables_tx(tx).map_err(StoreError::BatchStore)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use grade_core::project::ProjectDraft;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static UNIT_SEQ: AtomicU64 = AtomicU64::new(1);

    fn unit_temp_dir(prefix: &str) -> PathBuf {
        let seq = UNIT_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "grade-project-store-unit-{prefix}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create unit temp dir");
        dir
    }

    #[test]
    fn project_migration_engine_creates_consistent_backup_upgrades_and_rolls_back_on_error() {
        let dir = unit_temp_dir("migrate");
        let db_path = dir.join("project-1.sqlite");
        let project = ProjectDraft::new("Migração Projeto").confirm().unwrap();

        {
            let mut v1 = ProjectStore::open(&db_path).unwrap();
            v1.save_project(&project).unwrap();
        }

        // 1. Failing migration v1 -> v2 rolls back cleanly and preserves the verified v1 backup.
        let failing = [MigrationStep {
            from_version: 1,
            to_version: 2,
            apply: |tx| {
                tx.execute_batch("CREATE TABLE temp_probe (x INTEGER);")?;
                Err(StoreError::InvalidInput(
                    "simulated project migration failure".into(),
                ))
            },
        }];
        let err = ProjectStore::open_with_plan(&db_path, 2, &failing)
            .err()
            .expect("failing migration must error");
        let fail_backup = match err {
            StoreError::MigrationFailed {
                from_version: 1,
                to_version: 2,
                backup_path: Some(p),
                ..
            } => p,
            other => panic!("unexpected error: {other:?}"),
        };
        assert!(fail_backup.is_file());
        let still_v1 = ProjectStore::open(&db_path).unwrap();
        assert_eq!(still_v1.durability_status().unwrap().schema_version, 1);
        assert_eq!(
            still_v1.load_project().unwrap().snapshot(),
            project.snapshot()
        );
        drop(still_v1);

        // 2. Succeeding migration v1 -> v2 creates verified v1 backup and upgrades atomically.
        let ok_steps = [MigrationStep {
            from_version: 1,
            to_version: 2,
            apply: |tx| {
                tx.execute_batch(
                    "CREATE TABLE project_migration_audit (note TEXT NOT NULL);
                     INSERT INTO project_migration_audit (note) VALUES ('ok-v2');",
                )?;
                Ok(())
            },
        }];
        let upgraded = ProjectStore::open_with_plan(&db_path, 2, &ok_steps).unwrap();
        assert_eq!(upgraded.durability_status().unwrap().schema_version, 2);
        assert_eq!(
            upgraded.load_project().unwrap().snapshot(),
            project.snapshot()
        );
        let receipt = upgraded
            .last_migration_backup()
            .expect("automatic pre-migration backup");
        assert_eq!(receipt.schema_version, 1);

        let backup_open = ProjectStore::open(&receipt.path).unwrap();
        assert_eq!(
            backup_open.load_project().unwrap().snapshot(),
            project.snapshot()
        );
        drop(backup_open);
        drop(upgraded);
        let _ = fs::remove_dir_all(&dir);
    }
}
