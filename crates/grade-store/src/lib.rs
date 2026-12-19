#![forbid(unsafe_code)]
//! Global SQLite persistence for application settings, shared catalog, reusable model library,
//! and project registry (`D01`, `ADR-0003`).
//!
//! Hexagonal boundary: this crate owns SQLite (`rusqlite` bundled, WAL + `synchronous=FULL`),
//! automatic pre-migration consistent backups (`VACUUM INTO`), and filesystem path safety,
//! while keeping `grade-core` 100% pure and free of I/O or serialization crates.

mod codec;
mod db;
mod project_codec;
mod project_store;
mod security;
mod workspace;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};

use grade_core::approval::ApprovalError;
use grade_core::art::{ArtError, Artwork, Library, LibrarySnapshot, Revision};
use grade_core::bindings::BindingError;
use grade_core::catalog::{
    Catalog, CatalogError, CatalogSectionSnapshot, CatalogSnapshot, GarmentId, GarmentSnapshot,
    ImageFormat, ItemRepresentation, MAX_CATALOG_SECTION_DEPTH, SectionId, normalize_search_key,
};
use grade_core::project::{EditorPreference, ProjectError, ProjectId};
use grade_core::sizing::{
    Dimension, DimensionId, DimensionValue, MeasurementUnit, SizeEntrySnapshot, SizeGroupId,
    SizeGroupSnapshot, SizeId,
};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use db::{MigrationStep, ReadTxGuard};
pub use project_store::{
    CURRENT_PROJECT_SCHEMA_VERSION, MasterFileHealth, PROJECT_STORE_APPLICATION_ID,
    PieceMasterAudit, ProjectStore, inspect_project_master_files, relink_piece_master_file,
};
pub use security::sha256_hex;
pub use workspace::WorkspaceStore;

/// Current SQLite `PRAGMA user_version` for the global Grade store (`ADR-0003`).
pub const CURRENT_GLOBAL_SCHEMA_VERSION: i64 = 1;

/// Unique SQLite `PRAGMA application_id` identifying a Grade global store (`"GRDG"` = `0x47524447`).
pub const GLOBAL_STORE_APPLICATION_ID: i32 = 0x4752_4447;

const GLOBAL_STORE_KIND: &str = "global store";
const GLOBAL_REQUIRED_TABLES: &[&str] = &[
    "app_settings",
    "catalog_meta",
    "catalog_sections",
    "catalog_garments",
    "catalog_size_groups",
    "catalog_dimensions",
    "catalog_sizes",
    "catalog_measurements",
    "model_families",
    "model_revisions",
    "project_index",
    "project_model_usage",
];

/// Active SQLite durability settings reported by an open [`GlobalStore`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DurabilityStatus {
    pub journal_mode: String,
    pub synchronous: i64,
    pub foreign_keys: bool,
    pub schema_version: i64,
}

/// Receipt returned after creating a verified consistent SQLite backup via `VACUUM INTO`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BackupReceipt {
    pub path: PathBuf,
    pub schema_version: i64,
    pub sha256: String,
    pub byte_len: u64,
}

/// Application-wide settings persisted in the global SQLite store (tech spec §6).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AppSettings {
    pub default_unit: MeasurementUnit,
    pub default_editor: Option<EditorPreference>,
    pub last_project_id: Option<ProjectId>,
}

/// Project registry row stored in the global index (`PRJ-01`, `D01`).
///
/// The internal `project_id` and `db_filename` stay immutable across user renames of `display_name`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProjectIndexEntry {
    pub project_id: ProjectId,
    pub display_name: String,
    pub client_reference: Option<String>,
    pub description: Option<String>,
    pub editor_preference: Option<EditorPreference>,
    pub db_filename: String,
}

/// Explicit error taxonomy for local SQLite persistence, projects, relinking, and migrations.
#[derive(Debug)]
pub enum StoreError {
    Sqlite(rusqlite::Error),
    Io(std::io::Error),
    Catalog(CatalogError),
    Art(ArtError),
    Project(ProjectError),
    Approval(ApprovalError),
    Binding(BindingError),
    BatchStore(grade_batch_store::StoreError),
    InvalidInput(String),
    PathSecurity(String),
    TargetAlreadyExists(String),
    UnsupportedSchemaVersion {
        found: i64,
        supported: i64,
    },
    MigrationFailed {
        from_version: i64,
        to_version: i64,
        backup_path: Option<PathBuf>,
        detail: String,
    },
    CorruptedStore(String),
    EmptyProjectStore,
    ProjectIdentityMismatch {
        expected: ProjectId,
        found: ProjectId,
    },
    MasterFileNotFound(PathBuf),
    ModelRevisionNotFound(Revision),
    ModelRevisionInUse {
        revision: Revision,
        projects: Vec<ProjectId>,
    },
    ProjectNotFound(ProjectId),
    DuplicateProject(ProjectId),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sqlite(e) => write!(f, "sqlite error: {e}"),
            Self::Io(e) => write!(f, "io error: {e}"),
            Self::Catalog(e) => write!(f, "catalog domain error: {e:?}"),
            Self::Art(e) => write!(f, "art/model domain error: {e:?}"),
            Self::Project(e) => write!(f, "project domain error: {e:?}"),
            Self::Approval(e) => write!(f, "approval domain error: {e:?}"),
            Self::Binding(e) => write!(f, "binding domain error: {e:?}"),
            Self::BatchStore(e) => write!(f, "co-located batch store error: {e}"),
            Self::InvalidInput(msg) => write!(f, "invalid input: {msg}"),
            Self::PathSecurity(msg) => write!(f, "path security error: {msg}"),
            Self::TargetAlreadyExists(p) => write!(f, "target already exists: {p}"),
            Self::UnsupportedSchemaVersion { found, supported } => write!(
                f,
                "unsupported store schema version {found} (supported up to {supported})"
            ),
            Self::MigrationFailed {
                from_version,
                to_version,
                backup_path,
                detail,
            } => write!(
                f,
                "schema migration {from_version}->{to_version} failed ({detail}); backup: {:?}",
                backup_path
            ),
            Self::CorruptedStore(msg) => write!(f, "corrupted store: {msg}"),
            Self::EmptyProjectStore => {
                write!(
                    f,
                    "project database has not been initialized with project data"
                )
            }
            Self::ProjectIdentityMismatch { expected, found } => write!(
                f,
                "project identity mismatch: expected '{}', found '{}'",
                expected.as_str(),
                found.as_str()
            ),
            Self::MasterFileNotFound(path) => {
                write!(f, "master artwork file not found: '{}'", path.display())
            }
            Self::ModelRevisionNotFound(rev) => {
                write!(
                    f,
                    "model revision '{} v{}' not found",
                    rev.name, rev.version
                )
            }
            Self::ModelRevisionInUse { revision, projects } => write!(
                f,
                "model revision '{} v{}' is referenced by {} project(s)",
                revision.name,
                revision.version,
                projects.len()
            ),
            Self::ProjectNotFound(id) => write!(f, "project '{}' not found", id.as_str()),
            Self::DuplicateProject(id) => write!(f, "project '{}' already registered", id.as_str()),
        }
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Sqlite(e) => Some(e),
            Self::Io(e) => Some(e),
            Self::BatchStore(e) => Some(e),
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

impl From<CatalogError> for StoreError {
    fn from(value: CatalogError) -> Self {
        Self::Catalog(value)
    }
}

impl From<ArtError> for StoreError {
    fn from(value: ArtError) -> Self {
        Self::Art(value)
    }
}

impl From<ProjectError> for StoreError {
    fn from(value: ProjectError) -> Self {
        Self::Project(value)
    }
}

impl From<ApprovalError> for StoreError {
    fn from(value: ApprovalError) -> Self {
        Self::Approval(value)
    }
}

impl From<BindingError> for StoreError {
    fn from(value: BindingError) -> Self {
        Self::Binding(value)
    }
}

const GLOBAL_MIGRATIONS: &[MigrationStep] = &[];

/// Durable global SQLite store for settings, shared catalog, model library, and project index.
pub struct GlobalStore {
    conn: Connection,
    db_path: PathBuf,
    last_migration_backup: Option<BackupReceipt>,
}

impl GlobalStore {
    /// Opens or creates a durable global SQLite store (`WAL` + `synchronous=FULL` + `foreign_keys=ON`).
    ///
    /// Existing databases are preflighted read-only before mutating `journal_mode` so future-version
    /// or foreign SQLite files are never altered on disk. When upgrading from an older supported
    /// schema version, creates a verified consistent backup via `VACUUM INTO` before migrating.
    pub fn open(db_path: impl AsRef<Path>) -> Result<Self, StoreError> {
        Self::open_with_plan(
            db_path.as_ref(),
            CURRENT_GLOBAL_SCHEMA_VERSION,
            GLOBAL_MIGRATIONS,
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
            GLOBAL_STORE_APPLICATION_ID,
            GLOBAL_STORE_KIND,
            GLOBAL_REQUIRED_TABLES,
            init_schema_v1,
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

    /// Returns the filesystem path of the opened global SQLite database.
    pub fn path(&self) -> &Path {
        &self.db_path
    }

    /// Queries the active SQLite durability settings (`journal_mode`, `synchronous`, `foreign_keys`, `user_version`).
    pub fn durability_status(&self) -> Result<DurabilityStatus, StoreError> {
        db::durability_status(&self.conn)
    }

    /// Verifies SQLite B-tree and foreign-key integrity on the open database.
    pub fn verify_integrity(&self) -> Result<(), StoreError> {
        db::verify_connection_integrity(&self.conn)
    }

    /// Creates a consistent, verified standalone SQLite backup at `backup_path` via `VACUUM INTO`.
    ///
    /// Stages into a sibling temp file, verifies read-only, and publishes atomically without ever
    /// overwriting an existing file or deleting a pre-existing target on collision.
    pub fn create_backup(
        &self,
        backup_path: impl AsRef<Path>,
    ) -> Result<BackupReceipt, StoreError> {
        db::create_verified_backup(
            &self.conn,
            backup_path.as_ref(),
            GLOBAL_STORE_APPLICATION_ID,
            GLOBAL_STORE_KIND,
        )
    }

    // -------------------------------------------------------------------------
    // Application settings
    // -------------------------------------------------------------------------

    /// Loads persisted application settings (defaults when first initialized).
    pub fn load_settings(&self) -> Result<AppSettings, StoreError> {
        let guard = ReadTxGuard::begin(&self.conn)?;
        let row = self
            .conn
            .query_row(
                "SELECT default_unit, default_editor, last_project_id
                 FROM app_settings WHERE id = 1",
                [],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, Option<String>>(2)?,
                    ))
                },
            )
            .optional()?;
        guard.finish()?;

        let Some((unit_str, editor_opt, last_proj_opt)) = row else {
            return Err(StoreError::CorruptedStore(
                "missing singleton row in app_settings".to_string(),
            ));
        };
        let default_unit = decode_unit(&unit_str)?;
        let default_editor = editor_opt.as_deref().map(decode_editor).transpose()?;
        let last_project_id = match last_proj_opt {
            Some(raw) => {
                if raw.trim().is_empty() || raw.trim() != raw || raw.chars().any(char::is_control) {
                    return Err(StoreError::CorruptedStore(
                        "invalid last_project_id in app_settings".to_string(),
                    ));
                }
                Some(ProjectId::new(raw))
            }
            None => None,
        };
        Ok(AppSettings {
            default_unit,
            default_editor,
            last_project_id,
        })
    }

    /// Atomically persists application settings.
    pub fn save_settings(&mut self, settings: &AppSettings) -> Result<(), StoreError> {
        let last_proj = match &settings.last_project_id {
            Some(id) => {
                let raw = id.as_str();
                if raw.trim().is_empty() || raw.trim() != raw || raw.chars().any(char::is_control) {
                    return Err(StoreError::InvalidInput(
                        "last_project_id cannot be blank, untrimmed, or contain control characters"
                            .to_string(),
                    ));
                }
                Some(raw)
            }
            None => None,
        };
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let updated = tx.execute(
            "UPDATE app_settings
             SET default_unit = ?1, default_editor = ?2, last_project_id = ?3
             WHERE id = 1",
            params![
                encode_unit(settings.default_unit),
                settings.default_editor.map(encode_editor),
                last_proj,
            ],
        )?;
        if updated != 1 {
            return Err(StoreError::CorruptedStore(
                "missing singleton row in app_settings".to_string(),
            ));
        }
        tx.commit()?;
        Ok(())
    }

    // -------------------------------------------------------------------------
    // Shared catalog (CAT-01–07, TAM-01–04, MED-01–04)
    // -------------------------------------------------------------------------

    /// Atomically saves the entire shared catalog to normalized SQLite tables.
    pub fn save_catalog(&mut self, catalog: &Catalog) -> Result<(), StoreError> {
        let validated = Catalog::restore(catalog.snapshot())?;
        let snap = validated.snapshot();

        let next_section_seq = u64_to_i64(snap.next_section_seq, "next_section_seq")?;
        let next_garment_seq = u64_to_i64(snap.next_garment_seq, "next_garment_seq")?;
        let next_group_seq = u64_to_i64(snap.next_group_seq, "next_group_seq")?;

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        let updated = tx.execute(
            "UPDATE catalog_meta
             SET next_section_seq = ?1, next_garment_seq = ?2, next_group_seq = ?3
             WHERE id = 1",
            params![next_section_seq, next_garment_seq, next_group_seq],
        )?;
        if updated != 1 {
            return Err(StoreError::CorruptedStore(
                "missing singleton row in catalog_meta".to_string(),
            ));
        }

        // Clear existing catalog rows respecting ON DELETE RESTRICT on sections/garments.
        tx.execute("DELETE FROM catalog_garments", [])?;
        tx.execute("UPDATE catalog_sections SET parent_section_id = NULL", [])?;
        tx.execute("DELETE FROM catalog_sections", [])?;

        insert_sections_tx(&tx, None, &snap.sections, 0)?;
        tx.commit()?;
        Ok(())
    }

    /// Loads and validates the complete shared catalog from SQLite.
    pub fn load_catalog(&self) -> Result<Catalog, StoreError> {
        let guard = ReadTxGuard::begin(&self.conn)?;
        let tx = &self.conn;

        let meta_row = tx
            .query_row(
                "SELECT next_section_seq, next_garment_seq, next_group_seq
                 FROM catalog_meta WHERE id = 1",
                [],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                },
            )
            .optional()?;
        let Some((next_sec_i64, next_garm_i64, next_grp_i64)) = meta_row else {
            return Err(StoreError::CorruptedStore(
                "missing singleton row in catalog_meta".to_string(),
            ));
        };
        let next_section_seq = i64_to_u64(next_sec_i64, "next_section_seq")?;
        let next_garment_seq = i64_to_u64(next_garm_i64, "next_garment_seq")?;
        let next_group_seq = i64_to_u64(next_grp_i64, "next_group_seq")?;

        // Load measurements keyed by (garment_id, group_id, size_id).
        let mut meas_map: HashMap<(String, String, String), BTreeMap<String, DimensionValue>> =
            HashMap::new();
        {
            let mut stmt = tx.prepare(
                "SELECT garment_id, group_id, size_id, dimension_id, value_kind, value
                 FROM catalog_measurements",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, f64>(5)?,
                ))
            })?;
            for row in rows {
                let (gid, grpid, sid, did, kind, value) = row?;
                let dv = decode_dimension_value(&kind, value)?;
                meas_map
                    .entry((gid, grpid, sid))
                    .or_default()
                    .insert(did, dv);
            }
        }

        // Load dimensions ordered by position per (garment_id, group_id).
        let mut dims_map: HashMap<(String, String), Vec<Dimension>> = HashMap::new();
        {
            let mut stmt = tx.prepare(
                "SELECT garment_id, group_id, dimension_id, name
                 FROM catalog_dimensions
                 ORDER BY garment_id, group_id, position ASC",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })?;
            for row in rows {
                let (gid, grpid, did, name) = row?;
                dims_map.entry((gid, grpid)).or_default().push(Dimension {
                    id: DimensionId::new(did),
                    name,
                });
            }
        }

        // Load sizes ordered by position per (garment_id, group_id).
        let mut sizes_map: HashMap<(String, String), Vec<SizeEntrySnapshot>> = HashMap::new();
        {
            let mut stmt = tx.prepare(
                "SELECT garment_id, group_id, size_id, label
                 FROM catalog_sizes
                 ORDER BY garment_id, group_id, position ASC",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })?;
            for row in rows {
                let (gid, grpid, sid, label) = row?;
                let values = meas_map
                    .remove(&(gid.clone(), grpid.clone(), sid.clone()))
                    .unwrap_or_default();
                sizes_map
                    .entry((gid, grpid))
                    .or_default()
                    .push(SizeEntrySnapshot {
                        id: SizeId::new(sid),
                        label,
                        values,
                    });
            }
        }
        if !meas_map.is_empty() {
            return Err(StoreError::CorruptedStore(
                "orphan measurements found in catalog_measurements".to_string(),
            ));
        }

        // Load size groups ordered by position per garment_id.
        let mut groups_map: HashMap<String, Vec<SizeGroupSnapshot>> = HashMap::new();
        {
            let mut stmt = tx.prepare(
                "SELECT garment_id, group_id, name, prefix, suffix, display_unit,
                        reference_size_id, revision, next_size_seq, next_dimension_seq
                 FROM catalog_size_groups
                 ORDER BY garment_id, position ASC",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, i64>(7)?,
                    r.get::<_, i64>(8)?,
                    r.get::<_, i64>(9)?,
                ))
            })?;
            for row in rows {
                let (gid, grpid, name, prefix, suffix, unit_str, ref_size, rev_i64, ns_i64, nd_i64) =
                    row?;
                let key = (gid.clone(), grpid.clone());
                let dimensions = dims_map.remove(&key).unwrap_or_default();
                let sizes = sizes_map.remove(&key).unwrap_or_default();
                groups_map.entry(gid).or_default().push(SizeGroupSnapshot {
                    id: SizeGroupId::new(grpid),
                    name,
                    prefix,
                    suffix,
                    display_unit: decode_unit(&unit_str)?,
                    dimensions,
                    sizes,
                    reference_size: ref_size.map(SizeId::new),
                    revision: i64_to_u64(rev_i64, "group.revision")?,
                    next_size_seq: i64_to_u64(ns_i64, "group.next_size_seq")?,
                    next_dimension_seq: i64_to_u64(nd_i64, "group.next_dimension_seq")?,
                });
            }
        }
        if !dims_map.is_empty() || !sizes_map.is_empty() {
            return Err(StoreError::CorruptedStore(
                "orphan dimensions or sizes found without parent size group".to_string(),
            ));
        }

        // Load garments ordered by position per section_id.
        let mut garments_map: HashMap<String, Vec<GarmentSnapshot>> = HashMap::new();
        {
            let mut stmt = tx.prepare(
                "SELECT garment_id, section_id, name, rep_kind, rep_icon, rep_image_format, rep_image_blob
                 FROM catalog_garments
                 ORDER BY section_id, position ASC",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, Option<Vec<u8>>>(6)?,
                ))
            })?;
            for row in rows {
                let (gid, sid, name, rep_kind, rep_icon, rep_fmt, rep_blob) = row?;
                let representation = decode_representation(&rep_kind, rep_icon, rep_fmt, rep_blob)?;
                let size_groups = groups_map.remove(&gid).unwrap_or_default();
                garments_map.entry(sid).or_default().push(GarmentSnapshot {
                    id: GarmentId::new(gid),
                    name,
                    representation,
                    size_groups,
                });
            }
        }
        if !groups_map.is_empty() {
            return Err(StoreError::CorruptedStore(
                "orphan size groups found without parent garment".to_string(),
            ));
        }

        // Load sections and build parent -> children tree while enforcing depth limit & cycle check.
        struct RawSection {
            id: String,
            name: String,
            representation: ItemRepresentation,
        }
        let mut children_by_parent: HashMap<Option<String>, Vec<RawSection>> = HashMap::new();
        let mut total_sections = 0usize;
        {
            let mut stmt = tx.prepare(
                "SELECT section_id, parent_section_id, name, rep_kind, rep_icon, rep_image_format, rep_image_blob
                 FROM catalog_sections
                 ORDER BY position ASC",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, Option<Vec<u8>>>(6)?,
                ))
            })?;
            for row in rows {
                let (id, parent_id, name, rep_kind, rep_icon, rep_fmt, rep_blob) = row?;
                let representation = decode_representation(&rep_kind, rep_icon, rep_fmt, rep_blob)?;
                children_by_parent
                    .entry(parent_id)
                    .or_default()
                    .push(RawSection {
                        id,
                        name,
                        representation,
                    });
                total_sections += 1;
            }
        }
        guard.finish()?;

        fn build_subtree(
            parent: Option<String>,
            children_by_parent: &mut HashMap<Option<String>, Vec<RawSection>>,
            garments_map: &mut HashMap<String, Vec<GarmentSnapshot>>,
            visited: &mut BTreeSet<String>,
            depth: usize,
        ) -> Result<Vec<CatalogSectionSnapshot>, StoreError> {
            let Some(raw_children) = children_by_parent.remove(&parent) else {
                return Ok(Vec::new());
            };
            if depth >= MAX_CATALOG_SECTION_DEPTH {
                return Err(StoreError::CorruptedStore(format!(
                    "catalog section nesting exceeds maximum depth {MAX_CATALOG_SECTION_DEPTH}"
                )));
            }
            let mut out = Vec::with_capacity(raw_children.len());
            for raw in raw_children {
                if !visited.insert(raw.id.clone()) {
                    return Err(StoreError::CorruptedStore(format!(
                        "cycle detected in catalog_sections at '{}'",
                        raw.id
                    )));
                }
                let garments = garments_map.remove(&raw.id).unwrap_or_default();
                let sections = build_subtree(
                    Some(raw.id.clone()),
                    children_by_parent,
                    garments_map,
                    visited,
                    depth + 1,
                )?;
                out.push(CatalogSectionSnapshot {
                    id: SectionId::new(raw.id),
                    name: raw.name,
                    representation: raw.representation,
                    garments,
                    sections,
                });
            }
            Ok(out)
        }

        let mut visited = BTreeSet::new();
        let sections = build_subtree(
            None,
            &mut children_by_parent,
            &mut garments_map,
            &mut visited,
            0,
        )?;
        if visited.len() != total_sections
            || !children_by_parent.is_empty()
            || !garments_map.is_empty()
        {
            return Err(StoreError::CorruptedStore(
                "unreachable or cyclic sections/garments detected in catalog tables".to_string(),
            ));
        }

        let snapshot = CatalogSnapshot {
            sections,
            next_section_seq,
            next_garment_seq,
            next_group_seq,
        };
        Catalog::restore(snapshot).map_err(|e| {
            StoreError::CorruptedStore(format!("persisted catalog failed domain validation: {e:?}"))
        })
    }

    // -------------------------------------------------------------------------
    // Reusable model library (MOD-01, D01 Option 1 — full retention)
    // -------------------------------------------------------------------------

    /// Saves a new immutable model revision while retaining every previous version (`D01` Option 1).
    ///
    /// Version numbers increase strictly monotonically per normalized model name and are never
    /// recycled even after manual deletion of an unused revision.
    pub fn save_model_revision(
        &mut self,
        name: &str,
        artwork: &Artwork,
    ) -> Result<Revision, StoreError> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(StoreError::Art(ArtError::EmptyName));
        }
        if artwork.pieces().is_empty() {
            return Err(StoreError::Art(ArtError::EmptyModel));
        }
        let model_key = normalize_search_key(trimmed);
        if model_key.is_empty() {
            return Err(StoreError::Art(ArtError::EmptyName));
        }

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        let existing_family: Option<(String, i64)> = tx
            .query_row(
                "SELECT canonical_name, next_version FROM model_families WHERE model_key = ?1",
                params![model_key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;

        let (canonical_name, version_i64) = match existing_family {
            Some((canon, next_v)) => {
                if next_v < 1 {
                    return Err(StoreError::CorruptedStore(format!(
                        "invalid next_version {next_v} for model '{model_key}'"
                    )));
                }
                let max_rev: i64 = tx.query_row(
                    "SELECT COALESCE(MAX(version), 0) FROM model_revisions WHERE model_key = ?1",
                    params![model_key],
                    |r| r.get(0),
                )?;
                if next_v <= max_rev {
                    return Err(StoreError::CorruptedStore(format!(
                        "model_families.next_version ({next_v}) <= max existing revision ({max_rev}) for '{model_key}'"
                    )));
                }
                let next_after = next_v.checked_add(1).ok_or_else(|| {
                    StoreError::CorruptedStore("model version counter overflow".to_string())
                })?;
                tx.execute(
                    "UPDATE model_families SET next_version = ?1 WHERE model_key = ?2",
                    params![next_after, model_key],
                )?;
                (canon, next_v)
            }
            None => {
                tx.execute(
                    "INSERT INTO model_families (model_key, canonical_name, next_version)
                     VALUES (?1, ?2, 2)",
                    params![model_key, trimmed],
                )?;
                (trimmed.to_owned(), 1)
            }
        };

        let version = usize::try_from(version_i64).map_err(|_| {
            StoreError::CorruptedStore(format!("invalid version integer {version_i64}"))
        })?;
        let revision = Revision {
            name: canonical_name.clone(),
            version,
        };

        let mut art_snap = artwork.snapshot();
        art_snap.revision = Some(revision.clone());
        let validated_art = Artwork::restore(art_snap)?;
        let validated_snap = validated_art.snapshot();

        let artwork_json = codec::encode_artwork(&validated_snap)?;
        let artwork_sha256 = sha256_hex(artwork_json.as_bytes());
        let max_pos: i64 = tx.query_row(
            "SELECT COALESCE(MAX(position), -1) FROM model_revisions",
            [],
            |r| r.get(0),
        )?;
        let next_pos = max_pos.checked_add(1).ok_or_else(|| {
            StoreError::CorruptedStore("model revision position overflow".to_string())
        })?;

        tx.execute(
            "INSERT INTO model_revisions
             (model_key, version, model_name, position, artwork_json, artwork_sha256)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                model_key,
                version_i64,
                canonical_name,
                next_pos,
                artwork_json,
                artwork_sha256,
            ],
        )?;

        tx.commit()?;
        Ok(revision)
    }

    /// Loads the complete reusable model library, verifying SHA-256 checksums, family metadata,
    /// and every domain invariant.
    pub fn load_model_library(&self) -> Result<Library, StoreError> {
        let guard = ReadTxGuard::begin(&self.conn)?;
        let tx = &self.conn;

        let mut next_version_by_model = BTreeMap::new();
        let mut canonical_by_key: HashMap<String, String> = HashMap::new();
        {
            let mut stmt = tx.prepare(
                "SELECT model_key, canonical_name, next_version
                 FROM model_families
                 ORDER BY model_key ASC",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })?;
            for row in rows {
                let (key, canonical_name, next_v) = row?;
                if canonical_name.trim().is_empty()
                    || canonical_name.trim() != canonical_name
                    || normalize_search_key(&canonical_name) != key
                {
                    return Err(StoreError::CorruptedStore(format!(
                        "model_families key '{key}' disagrees with canonical_name '{canonical_name}'"
                    )));
                }
                let parsed = usize::try_from(next_v).map_err(|_| {
                    StoreError::CorruptedStore(format!("invalid next_version {next_v}"))
                })?;
                if parsed == 0 {
                    return Err(StoreError::CorruptedStore(format!(
                        "zero next_version for model family '{key}'"
                    )));
                }
                canonical_by_key.insert(key.clone(), canonical_name);
                next_version_by_model.insert(key, parsed);
            }
        }

        let mut revisions = Vec::new();
        {
            let mut stmt = tx.prepare(
                "SELECT model_key, model_name, version, artwork_json, artwork_sha256
                 FROM model_revisions
                 ORDER BY position ASC",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })?;
            for row in rows {
                let (model_key, name, version_i64, json, expected_sha) = row?;
                let Some(expected_canon) = canonical_by_key.get(&model_key) else {
                    return Err(StoreError::CorruptedStore(format!(
                        "model_revisions references missing model_family '{model_key}'"
                    )));
                };
                if name != *expected_canon || normalize_search_key(&name) != model_key {
                    return Err(StoreError::CorruptedStore(format!(
                        "model_revisions name '{name}' disagrees with model_key '{model_key}' / canonical '{expected_canon}'"
                    )));
                }
                let actual_sha = sha256_hex(json.as_bytes());
                if actual_sha != expected_sha {
                    return Err(StoreError::CorruptedStore(format!(
                        "checksum mismatch on model revision '{name} v{version_i64}': expected {expected_sha}, got {actual_sha}"
                    )));
                }
                let version = usize::try_from(version_i64).map_err(|_| {
                    StoreError::CorruptedStore(format!("invalid version {version_i64}"))
                })?;
                let art_snap = codec::decode_artwork(&json)?;
                revisions.push((Revision { name, version }, art_snap));
            }
        }
        guard.finish()?;

        Library::restore(LibrarySnapshot {
            revisions,
            next_version_by_model,
        })
        .map_err(|e| StoreError::CorruptedStore(format!("persisted model library invalid: {e:?}")))
    }

    /// Manually deletes a model revision ONLY when no saved project references it (`D01` Option 1).
    ///
    /// Preserves the monotonic `next_version` counter in `model_families` so deleted version
    /// numbers are never reused.
    pub fn delete_model_revision(&mut self, revision: &Revision) -> Result<(), StoreError> {
        let model_key = normalize_search_key(revision.name.trim());
        let version_i64 = i64::try_from(revision.version).map_err(|_| {
            StoreError::InvalidInput(format!("invalid revision version {}", revision.version))
        })?;

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        let stored_name: Option<String> = tx
            .query_row(
                "SELECT model_name FROM model_revisions WHERE model_key = ?1 AND version = ?2",
                params![model_key, version_i64],
                |r| r.get(0),
            )
            .optional()?;
        let Some(stored_name) = stored_name else {
            return Err(StoreError::ModelRevisionNotFound(revision.clone()));
        };
        if stored_name != revision.name {
            return Err(StoreError::ModelRevisionNotFound(revision.clone()));
        }

        let mut referencing = Vec::new();
        {
            let mut stmt = tx.prepare(
                "SELECT project_id FROM project_model_usage
                 WHERE model_key = ?1 AND version = ?2
                 ORDER BY project_id ASC",
            )?;
            let rows =
                stmt.query_map(params![model_key, version_i64], |r| r.get::<_, String>(0))?;
            for row in rows {
                referencing.push(ProjectId::new(row?));
            }
        }
        if !referencing.is_empty() {
            return Err(StoreError::ModelRevisionInUse {
                revision: revision.clone(),
                projects: referencing,
            });
        }

        tx.execute(
            "DELETE FROM model_revisions WHERE model_key = ?1 AND version = ?2",
            params![model_key, version_i64],
        )?;
        tx.commit()?;
        Ok(())
    }

    // -------------------------------------------------------------------------
    // Project registry index (PRJ-01, D01)
    // -------------------------------------------------------------------------

    /// Registers a new project in the global index with stable internal ID and database filename.
    pub fn register_project(&mut self, entry: &ProjectIndexEntry) -> Result<(), StoreError> {
        let proj_id = entry.project_id.as_str();
        if proj_id.trim().is_empty()
            || proj_id.trim() != proj_id
            || proj_id.chars().any(char::is_control)
        {
            return Err(StoreError::InvalidInput(
                "project_id cannot be blank, untrimmed, or contain control characters".to_string(),
            ));
        }
        let display_name = entry.display_name.trim();
        if display_name.is_empty() {
            return Err(StoreError::InvalidInput(
                "project display_name cannot be blank".to_string(),
            ));
        }
        security::validate_db_filename(&entry.db_filename)?;

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        let exists: Option<i64> = tx
            .query_row(
                "SELECT 1 FROM project_index WHERE project_id = ?1",
                params![proj_id],
                |r| r.get(0),
            )
            .optional()?;
        if exists.is_some() {
            return Err(StoreError::DuplicateProject(entry.project_id.clone()));
        }

        let dup_filename: Option<String> = tx
            .query_row(
                "SELECT project_id FROM project_index WHERE db_filename = ?1 COLLATE NOCASE",
                params![entry.db_filename],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(owner) = dup_filename {
            return Err(StoreError::InvalidInput(format!(
                "database filename '{}' collides (case-insensitively) with project '{owner}'",
                entry.db_filename
            )));
        }

        let max_order: i64 = tx.query_row(
            "SELECT COALESCE(MAX(sort_order), -1) FROM project_index",
            [],
            |r| r.get(0),
        )?;
        let next_order = max_order
            .checked_add(1)
            .ok_or_else(|| StoreError::CorruptedStore("project sort_order overflow".to_string()))?;
        tx.execute(
            "INSERT INTO project_index
             (project_id, display_name, client_reference, description, editor_preference, db_filename, sort_order)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                proj_id,
                display_name,
                normalize_optional_str(entry.client_reference.as_deref()),
                normalize_optional_str(entry.description.as_deref()),
                entry.editor_preference.map(encode_editor),
                entry.db_filename,
                next_order,
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Renames a project's user-facing display name without altering its stable ID or DB filename (`PRJ-01`).
    pub fn rename_project(
        &mut self,
        project_id: &ProjectId,
        new_display_name: &str,
    ) -> Result<(), StoreError> {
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
            "UPDATE project_index SET display_name = ?1 WHERE project_id = ?2",
            params![trimmed, project_id.as_str()],
        )?;
        if updated == 0 {
            return Err(StoreError::ProjectNotFound(project_id.clone()));
        }
        tx.commit()?;
        Ok(())
    }

    /// Lists all registered projects in deterministic creation order, validating every row on read.
    pub fn list_projects(&self) -> Result<Vec<ProjectIndexEntry>, StoreError> {
        let guard = ReadTxGuard::begin(&self.conn)?;
        let mut stmt = self.conn.prepare(
            "SELECT project_id, display_name, client_reference, description, editor_preference, db_filename
             FROM project_index
             ORDER BY sort_order ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, String>(5)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, name, client, desc, editor, db_file) = row?;
            if id.trim().is_empty() || id.trim() != id || id.chars().any(char::is_control) {
                return Err(StoreError::CorruptedStore(format!(
                    "invalid project_id '{id}' in project_index"
                )));
            }
            if name.trim().is_empty() || name.trim() != name {
                return Err(StoreError::CorruptedStore(format!(
                    "invalid display_name '{name}' in project_index for '{id}'"
                )));
            }
            security::validate_db_filename(&db_file).map_err(|e| {
                StoreError::CorruptedStore(format!(
                    "unsafe db_filename in project_index for '{id}': {e}"
                ))
            })?;
            validate_stored_optional_text(client.as_deref(), "client_reference", &id)?;
            validate_stored_optional_text(desc.as_deref(), "description", &id)?;
            out.push(ProjectIndexEntry {
                project_id: ProjectId::new(id),
                display_name: name,
                client_reference: client,
                description: desc,
                editor_preference: editor.as_deref().map(decode_editor).transpose()?,
                db_filename: db_file,
            });
        }
        drop(stmt);
        guard.finish()?;
        Ok(out)
    }

    /// Searches registered projects by display name using whitespace-separated terms ignoring case
    /// and diacritics (matching `ProjectSpace::search_projects` in `PRJ-01`).
    pub fn search_projects(&self, query: &str) -> Result<Vec<ProjectIndexEntry>, StoreError> {
        let normalized = normalize_search_key(query);
        let terms: Vec<&str> = normalized.split_whitespace().collect();
        let all = self.list_projects()?;
        if terms.is_empty() {
            return Ok(all);
        }
        Ok(all
            .into_iter()
            .filter(|entry| {
                let name_key = normalize_search_key(&entry.display_name);
                terms.iter().all(|term| name_key.contains(term))
            })
            .collect())
    }

    /// Replaces the set of model revisions referenced by `project_id` (`D01` Option 1 guard).
    pub fn set_project_model_references(
        &mut self,
        project_id: &ProjectId,
        revisions: &[Revision],
    ) -> Result<(), StoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let exists: Option<i64> = tx
            .query_row(
                "SELECT 1 FROM project_index WHERE project_id = ?1",
                params![project_id.as_str()],
                |r| r.get(0),
            )
            .optional()?;
        if exists.is_none() {
            return Err(StoreError::ProjectNotFound(project_id.clone()));
        }

        tx.execute(
            "DELETE FROM project_model_usage WHERE project_id = ?1",
            params![project_id.as_str()],
        )?;

        let mut inserted = BTreeSet::new();
        for rev in revisions {
            let model_key = normalize_search_key(rev.name.trim());
            let version_i64 = i64::try_from(rev.version).map_err(|_| {
                StoreError::InvalidInput(format!("invalid revision version {}", rev.version))
            })?;
            let stored: Option<String> = tx
                .query_row(
                    "SELECT model_name FROM model_revisions WHERE model_key = ?1 AND version = ?2",
                    params![model_key, version_i64],
                    |r| r.get(0),
                )
                .optional()?;
            if stored.as_deref() != Some(rev.name.as_str()) {
                return Err(StoreError::ModelRevisionNotFound(rev.clone()));
            }
            if inserted.insert((model_key.clone(), version_i64)) {
                tx.execute(
                    "INSERT INTO project_model_usage (project_id, model_key, version)
                     VALUES (?1, ?2, ?3)",
                    params![project_id.as_str(), model_key, version_i64],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Lists all projects currently referencing the exact `revision` (matching `model_name` and `version`).
    pub fn projects_using_revision(
        &self,
        revision: &Revision,
    ) -> Result<Vec<ProjectId>, StoreError> {
        let model_key = normalize_search_key(revision.name.trim());
        let version_i64 = i64::try_from(revision.version).map_err(|_| {
            StoreError::InvalidInput(format!("invalid revision version {}", revision.version))
        })?;
        let guard = ReadTxGuard::begin(&self.conn)?;
        let mut stmt = self.conn.prepare(
            "SELECT u.project_id
             FROM project_model_usage u
             INNER JOIN model_revisions r
               ON r.model_key = u.model_key AND r.version = u.version
             WHERE u.model_key = ?1 AND u.version = ?2 AND r.model_name = ?3
             ORDER BY u.project_id ASC",
        )?;
        let rows = stmt.query_map(params![model_key, version_i64, revision.name], |r| {
            r.get::<_, String>(0)
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(ProjectId::new(row?));
        }
        drop(stmt);
        guard.finish()?;
        Ok(out)
    }

    /// Removes a project from the global registry (cascading its model usage records).
    pub fn unregister_project(&mut self, project_id: &ProjectId) -> Result<(), StoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let removed = tx.execute(
            "DELETE FROM project_index WHERE project_id = ?1",
            params![project_id.as_str()],
        )?;
        if removed == 0 {
            return Err(StoreError::ProjectNotFound(project_id.clone()));
        }
        tx.execute(
            "UPDATE app_settings SET last_project_id = NULL WHERE id = 1 AND last_project_id = ?1",
            params![project_id.as_str()],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Looks up one registered project entry by its stable `project_id`, validating every field.
    pub fn project_index_entry(
        &self,
        project_id: &ProjectId,
    ) -> Result<Option<ProjectIndexEntry>, StoreError> {
        let guard = ReadTxGuard::begin(&self.conn)?;
        let row = self
            .conn
            .query_row(
                "SELECT project_id, display_name, client_reference, description, editor_preference, db_filename
                 FROM project_index WHERE project_id = ?1",
                params![project_id.as_str()],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, String>(5)?,
                    ))
                },
            )
            .optional()?;
        guard.finish()?;
        let Some((id, name, client, desc, editor, db_file)) = row else {
            return Ok(None);
        };
        if id.trim().is_empty() || id.trim() != id || id.chars().any(char::is_control) {
            return Err(StoreError::CorruptedStore(format!(
                "invalid project_id '{id}' in project_index"
            )));
        }
        if name.trim().is_empty() || name.trim() != name {
            return Err(StoreError::CorruptedStore(format!(
                "invalid display_name '{name}' in project_index for '{id}'"
            )));
        }
        security::validate_db_filename(&db_file).map_err(|e| {
            StoreError::CorruptedStore(format!(
                "unsafe db_filename in project_index for '{id}': {e}"
            ))
        })?;
        validate_stored_optional_text(client.as_deref(), "client_reference", &id)?;
        validate_stored_optional_text(desc.as_deref(), "description", &id)?;
        Ok(Some(ProjectIndexEntry {
            project_id: ProjectId::new(id),
            display_name: name,
            client_reference: client,
            description: desc,
            editor_preference: editor.as_deref().map(decode_editor).transpose()?,
            db_filename: db_file,
        }))
    }

    /// Checks whether `db_filename` is already claimed (case-insensitively) by a registered project.
    pub(crate) fn db_filename_in_use(
        &self,
        db_filename: &str,
    ) -> Result<Option<ProjectId>, StoreError> {
        let guard = ReadTxGuard::begin(&self.conn)?;
        let owner: Option<String> = self
            .conn
            .query_row(
                "SELECT project_id FROM project_index WHERE db_filename = ?1 COLLATE NOCASE",
                params![db_filename],
                |r| r.get(0),
            )
            .optional()?;
        guard.finish()?;
        Ok(owner.map(ProjectId::new))
    }

    /// Protects every revision in `revisions` by adding them to `project_model_usage` (union with
    /// existing references) BEFORE mutating a project database so a crash mid-save can never
    /// expose an actively referenced revision to manual deletion (`D01` Option 1).
    pub(crate) fn add_project_model_references(
        &mut self,
        project_id: &ProjectId,
        revisions: &[Revision],
    ) -> Result<(), StoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let exists: Option<i64> = tx
            .query_row(
                "SELECT 1 FROM project_index WHERE project_id = ?1",
                params![project_id.as_str()],
                |r| r.get(0),
            )
            .optional()?;
        if exists.is_none() {
            return Err(StoreError::ProjectNotFound(project_id.clone()));
        }
        for rev in revisions {
            let model_key = normalize_search_key(rev.name.trim());
            let version_i64 = i64::try_from(rev.version).map_err(|_| {
                StoreError::InvalidInput(format!("invalid revision version {}", rev.version))
            })?;
            let stored: Option<String> = tx
                .query_row(
                    "SELECT model_name FROM model_revisions WHERE model_key = ?1 AND version = ?2",
                    params![model_key, version_i64],
                    |r| r.get(0),
                )
                .optional()?;
            if stored.as_deref() != Some(rev.name.as_str()) {
                return Err(StoreError::ModelRevisionNotFound(rev.clone()));
            }
            tx.execute(
                "INSERT OR IGNORE INTO project_model_usage (project_id, model_key, version)
                 VALUES (?1, ?2, ?3)",
                params![project_id.as_str(), model_key, version_i64],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Checks read-only that every model revision in `revisions` exists in `model_revisions`.
    pub(crate) fn validate_revisions_exist(
        &self,
        revisions: &[Revision],
    ) -> Result<(), StoreError> {
        let guard = ReadTxGuard::begin(&self.conn)?;
        for rev in revisions {
            let model_key = normalize_search_key(rev.name.trim());
            let version_i64 = i64::try_from(rev.version).map_err(|_| {
                StoreError::InvalidInput(format!("invalid revision version {}", rev.version))
            })?;
            let stored: Option<String> = self
                .conn
                .query_row(
                    "SELECT model_name FROM model_revisions WHERE model_key = ?1 AND version = ?2",
                    params![model_key, version_i64],
                    |r| r.get(0),
                )
                .optional()?;
            if stored.as_deref() != Some(rev.name.as_str()) {
                return Err(StoreError::ModelRevisionNotFound(rev.clone()));
            }
        }
        guard.finish()?;
        Ok(())
    }

    /// Registers a new project AND its initial model revision usage in one atomic transaction.
    pub(crate) fn register_project_with_references(
        &mut self,
        entry: &ProjectIndexEntry,
        revisions: &[Revision],
    ) -> Result<(), StoreError> {
        let proj_id = entry.project_id.as_str();
        if proj_id.trim().is_empty()
            || proj_id.trim() != proj_id
            || proj_id.chars().any(char::is_control)
        {
            return Err(StoreError::InvalidInput(
                "project_id cannot be blank, untrimmed, or contain control characters".to_string(),
            ));
        }
        let display_name = entry.display_name.trim();
        if display_name.is_empty() {
            return Err(StoreError::InvalidInput(
                "project display_name cannot be blank".to_string(),
            ));
        }
        security::validate_db_filename(&entry.db_filename)?;

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let exists: Option<i64> = tx
            .query_row(
                "SELECT 1 FROM project_index WHERE project_id = ?1",
                params![proj_id],
                |r| r.get(0),
            )
            .optional()?;
        if exists.is_some() {
            return Err(StoreError::DuplicateProject(entry.project_id.clone()));
        }
        let dup_filename: Option<String> = tx
            .query_row(
                "SELECT project_id FROM project_index WHERE db_filename = ?1 COLLATE NOCASE",
                params![entry.db_filename],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(owner) = dup_filename {
            return Err(StoreError::InvalidInput(format!(
                "database filename '{}' collides (case-insensitively) with project '{owner}'",
                entry.db_filename
            )));
        }
        let max_order: i64 = tx.query_row(
            "SELECT COALESCE(MAX(sort_order), -1) FROM project_index",
            [],
            |r| r.get(0),
        )?;
        let next_order = max_order
            .checked_add(1)
            .ok_or_else(|| StoreError::CorruptedStore("project sort_order overflow".to_string()))?;
        tx.execute(
            "INSERT INTO project_index
             (project_id, display_name, client_reference, description, editor_preference, db_filename, sort_order)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                proj_id,
                display_name,
                normalize_optional_str(entry.client_reference.as_deref()),
                normalize_optional_str(entry.description.as_deref()),
                entry.editor_preference.map(encode_editor),
                entry.db_filename,
                next_order,
            ],
        )?;
        replace_project_model_usage_tx(&tx, &entry.project_id, revisions)?;
        tx.commit()?;
        Ok(())
    }

    /// Updates a registered project's metadata AND its model revision references atomically.
    pub(crate) fn update_project_metadata_and_references(
        &mut self,
        entry: &ProjectIndexEntry,
        revisions: &[Revision],
    ) -> Result<(), StoreError> {
        let display_name = entry.display_name.trim();
        if display_name.is_empty() {
            return Err(StoreError::InvalidInput(
                "project display_name cannot be blank".to_string(),
            ));
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let updated = tx.execute(
            "UPDATE project_index
             SET display_name = ?1, client_reference = ?2, description = ?3, editor_preference = ?4
             WHERE project_id = ?5",
            params![
                display_name,
                normalize_optional_str(entry.client_reference.as_deref()),
                normalize_optional_str(entry.description.as_deref()),
                entry.editor_preference.map(encode_editor),
                entry.project_id.as_str(),
            ],
        )?;
        if updated == 0 {
            return Err(StoreError::ProjectNotFound(entry.project_id.clone()));
        }
        replace_project_model_usage_tx(&tx, &entry.project_id, revisions)?;
        tx.commit()?;
        Ok(())
    }
}

fn replace_project_model_usage_tx(
    tx: &Transaction<'_>,
    project_id: &ProjectId,
    revisions: &[Revision],
) -> Result<(), StoreError> {
    tx.execute(
        "DELETE FROM project_model_usage WHERE project_id = ?1",
        params![project_id.as_str()],
    )?;
    let mut inserted = BTreeSet::new();
    for rev in revisions {
        let model_key = normalize_search_key(rev.name.trim());
        let version_i64 = i64::try_from(rev.version).map_err(|_| {
            StoreError::InvalidInput(format!("invalid revision version {}", rev.version))
        })?;
        let stored: Option<String> = tx
            .query_row(
                "SELECT model_name FROM model_revisions WHERE model_key = ?1 AND version = ?2",
                params![model_key, version_i64],
                |r| r.get(0),
            )
            .optional()?;
        if stored.as_deref() != Some(rev.name.as_str()) {
            return Err(StoreError::ModelRevisionNotFound(rev.clone()));
        }
        if inserted.insert((model_key.clone(), version_i64)) {
            tx.execute(
                "INSERT INTO project_model_usage (project_id, model_key, version)
                 VALUES (?1, ?2, ?3)",
                params![project_id.as_str(), model_key, version_i64],
            )?;
        }
    }
    Ok(())
}

// -----------------------------------------------------------------------------
// Schema initialization
// -----------------------------------------------------------------------------

fn init_schema_v1(tx: &Transaction<'_>) -> Result<(), StoreError> {
    tx.execute_batch(&format!(
        "CREATE TABLE app_settings (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            default_unit TEXT NOT NULL CHECK (default_unit IN ('cm', 'mm')),
            default_editor TEXT CHECK (default_editor IN ('tracedraw', 'coreldraw', 'illustrator')),
            last_project_id TEXT
         );
         INSERT INTO app_settings (id, default_unit, default_editor, last_project_id)
         VALUES (1, 'cm', NULL, NULL);

         CREATE TABLE catalog_meta (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            next_section_seq INTEGER NOT NULL CHECK (next_section_seq >= 1),
            next_garment_seq INTEGER NOT NULL CHECK (next_garment_seq >= 1),
            next_group_seq INTEGER NOT NULL CHECK (next_group_seq >= 1)
         );
         INSERT INTO catalog_meta (id, next_section_seq, next_garment_seq, next_group_seq)
         VALUES (1, 1, 1, 1);

         CREATE TABLE catalog_sections (
            section_id TEXT PRIMARY KEY,
            parent_section_id TEXT REFERENCES catalog_sections(section_id) ON DELETE RESTRICT,
            position INTEGER NOT NULL CHECK (position >= 0),
            name TEXT NOT NULL,
            rep_kind TEXT NOT NULL CHECK (rep_kind IN ('none', 'lucide', 'image')),
            rep_icon TEXT,
            rep_image_format TEXT CHECK (rep_image_format IN ('png', 'jpeg', 'webp')),
            rep_image_blob BLOB
         );
         CREATE INDEX idx_catalog_sections_parent ON catalog_sections(parent_section_id, position);

         CREATE TABLE catalog_garments (
            garment_id TEXT PRIMARY KEY,
            section_id TEXT NOT NULL REFERENCES catalog_sections(section_id) ON DELETE RESTRICT,
            position INTEGER NOT NULL CHECK (position >= 0),
            name TEXT NOT NULL,
            rep_kind TEXT NOT NULL CHECK (rep_kind IN ('none', 'lucide', 'image')),
            rep_icon TEXT,
            rep_image_format TEXT CHECK (rep_image_format IN ('png', 'jpeg', 'webp')),
            rep_image_blob BLOB
         );
         CREATE INDEX idx_catalog_garments_section ON catalog_garments(section_id, position);

         CREATE TABLE catalog_size_groups (
            garment_id TEXT NOT NULL REFERENCES catalog_garments(garment_id) ON DELETE CASCADE,
            group_id TEXT NOT NULL,
            position INTEGER NOT NULL CHECK (position >= 0),
            name TEXT NOT NULL,
            prefix TEXT NOT NULL,
            suffix TEXT NOT NULL,
            display_unit TEXT NOT NULL CHECK (display_unit IN ('cm', 'mm')),
            reference_size_id TEXT,
            revision INTEGER NOT NULL CHECK (revision >= 1),
            next_size_seq INTEGER NOT NULL CHECK (next_size_seq >= 1),
            next_dimension_seq INTEGER NOT NULL CHECK (next_dimension_seq >= 1),
            PRIMARY KEY (garment_id, group_id)
         );

         CREATE TABLE catalog_dimensions (
            garment_id TEXT NOT NULL,
            group_id TEXT NOT NULL,
            dimension_id TEXT NOT NULL,
            position INTEGER NOT NULL CHECK (position >= 0),
            name TEXT NOT NULL,
            PRIMARY KEY (garment_id, group_id, dimension_id),
            FOREIGN KEY (garment_id, group_id)
                REFERENCES catalog_size_groups(garment_id, group_id) ON DELETE CASCADE
         );

         CREATE TABLE catalog_sizes (
            garment_id TEXT NOT NULL,
            group_id TEXT NOT NULL,
            size_id TEXT NOT NULL,
            position INTEGER NOT NULL CHECK (position >= 0),
            label TEXT NOT NULL,
            PRIMARY KEY (garment_id, group_id, size_id),
            FOREIGN KEY (garment_id, group_id)
                REFERENCES catalog_size_groups(garment_id, group_id) ON DELETE CASCADE
         );

         CREATE TABLE catalog_measurements (
            garment_id TEXT NOT NULL,
            group_id TEXT NOT NULL,
            size_id TEXT NOT NULL,
            dimension_id TEXT NOT NULL,
            value_kind TEXT NOT NULL CHECK (value_kind IN ('physical_mm', 'percent_of_reference')),
            value REAL NOT NULL,
            PRIMARY KEY (garment_id, group_id, size_id, dimension_id),
            FOREIGN KEY (garment_id, group_id, size_id)
                REFERENCES catalog_sizes(garment_id, group_id, size_id) ON DELETE CASCADE,
            FOREIGN KEY (garment_id, group_id, dimension_id)
                REFERENCES catalog_dimensions(garment_id, group_id, dimension_id) ON DELETE CASCADE
         );

         CREATE TABLE model_families (
            model_key TEXT PRIMARY KEY,
            canonical_name TEXT NOT NULL,
            next_version INTEGER NOT NULL CHECK (next_version >= 1)
         );

         CREATE TABLE model_revisions (
            model_key TEXT NOT NULL REFERENCES model_families(model_key) ON DELETE RESTRICT,
            version INTEGER NOT NULL CHECK (version >= 1),
            model_name TEXT NOT NULL,
            position INTEGER NOT NULL CHECK (position >= 0),
            artwork_json TEXT NOT NULL,
            artwork_sha256 TEXT NOT NULL,
            PRIMARY KEY (model_key, version)
         );

         CREATE TABLE project_index (
            project_id TEXT PRIMARY KEY,
            display_name TEXT NOT NULL,
            client_reference TEXT,
            description TEXT,
            editor_preference TEXT CHECK (editor_preference IN ('tracedraw', 'coreldraw', 'illustrator')),
            db_filename TEXT NOT NULL UNIQUE COLLATE NOCASE,
            sort_order INTEGER NOT NULL CHECK (sort_order >= 0)
         );

         CREATE TABLE project_model_usage (
            project_id TEXT NOT NULL REFERENCES project_index(project_id) ON DELETE CASCADE,
            model_key TEXT NOT NULL,
            version INTEGER NOT NULL CHECK (version >= 1),
            PRIMARY KEY (project_id, model_key, version),
            FOREIGN KEY (model_key, version)
                REFERENCES model_revisions(model_key, version) ON DELETE RESTRICT
         );
         CREATE INDEX idx_project_model_usage_revision
            ON project_model_usage(model_key, version);

         PRAGMA application_id = {GLOBAL_STORE_APPLICATION_ID};
         PRAGMA user_version = 1;"
    ))?;
    Ok(())
}

fn insert_sections_tx(
    tx: &Transaction<'_>,
    parent_id: Option<&str>,
    sections: &[CatalogSectionSnapshot],
    depth: usize,
) -> Result<(), StoreError> {
    if depth >= MAX_CATALOG_SECTION_DEPTH && !sections.is_empty() {
        return Err(StoreError::InvalidInput(format!(
            "catalog section nesting exceeds maximum depth {MAX_CATALOG_SECTION_DEPTH}"
        )));
    }
    for (pos, section) in sections.iter().enumerate() {
        let pos_i64 = usize_to_i64(pos, "section.position")?;
        let (rep_kind, rep_icon, rep_fmt, rep_blob) =
            encode_representation(&section.representation);
        tx.execute(
            "INSERT INTO catalog_sections
             (section_id, parent_section_id, position, name, rep_kind, rep_icon, rep_image_format, rep_image_blob)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                section.id.as_str(),
                parent_id,
                pos_i64,
                section.name,
                rep_kind,
                rep_icon,
                rep_fmt,
                rep_blob,
            ],
        )?;

        for (gpos, garment) in section.garments.iter().enumerate() {
            let gpos_i64 = usize_to_i64(gpos, "garment.position")?;
            let (gk, gi, gf, gb) = encode_representation(&garment.representation);
            tx.execute(
                "INSERT INTO catalog_garments
                 (garment_id, section_id, position, name, rep_kind, rep_icon, rep_image_format, rep_image_blob)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    garment.id.as_str(),
                    section.id.as_str(),
                    gpos_i64,
                    garment.name,
                    gk,
                    gi,
                    gf,
                    gb,
                ],
            )?;

            for (grp_pos, group) in garment.size_groups.iter().enumerate() {
                let grp_pos_i64 = usize_to_i64(grp_pos, "group.position")?;
                tx.execute(
                    "INSERT INTO catalog_size_groups
                     (garment_id, group_id, position, name, prefix, suffix, display_unit,
                      reference_size_id, revision, next_size_seq, next_dimension_seq)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                    params![
                        garment.id.as_str(),
                        group.id.as_str(),
                        grp_pos_i64,
                        group.name,
                        group.prefix,
                        group.suffix,
                        encode_unit(group.display_unit),
                        group.reference_size.as_ref().map(SizeId::as_str),
                        u64_to_i64(group.revision, "group.revision")?,
                        u64_to_i64(group.next_size_seq, "group.next_size_seq")?,
                        u64_to_i64(group.next_dimension_seq, "group.next_dimension_seq")?,
                    ],
                )?;

                for (dpos, dim) in group.dimensions.iter().enumerate() {
                    tx.execute(
                        "INSERT INTO catalog_dimensions
                         (garment_id, group_id, dimension_id, position, name)
                         VALUES (?1, ?2, ?3, ?4, ?5)",
                        params![
                            garment.id.as_str(),
                            group.id.as_str(),
                            dim.id.as_str(),
                            usize_to_i64(dpos, "dimension.position")?,
                            dim.name,
                        ],
                    )?;
                }

                for (spos, size) in group.sizes.iter().enumerate() {
                    tx.execute(
                        "INSERT INTO catalog_sizes
                         (garment_id, group_id, size_id, position, label)
                         VALUES (?1, ?2, ?3, ?4, ?5)",
                        params![
                            garment.id.as_str(),
                            group.id.as_str(),
                            size.id.as_str(),
                            usize_to_i64(spos, "size.position")?,
                            size.label,
                        ],
                    )?;

                    for (dim_id, val) in &size.values {
                        let (kind, num) = encode_dimension_value(*val);
                        tx.execute(
                            "INSERT INTO catalog_measurements
                             (garment_id, group_id, size_id, dimension_id, value_kind, value)
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                            params![
                                garment.id.as_str(),
                                group.id.as_str(),
                                size.id.as_str(),
                                dim_id,
                                kind,
                                num,
                            ],
                        )?;
                    }
                }
            }
        }

        insert_sections_tx(tx, Some(section.id.as_str()), &section.sections, depth + 1)?;
    }
    Ok(())
}

// -----------------------------------------------------------------------------
// Scalar encoding/decoding helpers
// -----------------------------------------------------------------------------

fn encode_unit(unit: MeasurementUnit) -> &'static str {
    match unit {
        MeasurementUnit::Centimeters => "cm",
        MeasurementUnit::Millimeters => "mm",
    }
}

fn decode_unit(raw: &str) -> Result<MeasurementUnit, StoreError> {
    match raw {
        "cm" => Ok(MeasurementUnit::Centimeters),
        "mm" => Ok(MeasurementUnit::Millimeters),
        other => Err(StoreError::CorruptedStore(format!(
            "unknown measurement unit '{other}'"
        ))),
    }
}

pub(crate) fn encode_editor(pref: EditorPreference) -> &'static str {
    match pref {
        EditorPreference::TraceDraw => "tracedraw",
        EditorPreference::CorelDraw => "coreldraw",
        EditorPreference::AdobeIllustrator => "illustrator",
    }
}

pub(crate) fn decode_editor(raw: &str) -> Result<EditorPreference, StoreError> {
    match raw {
        "tracedraw" => Ok(EditorPreference::TraceDraw),
        "coreldraw" => Ok(EditorPreference::CorelDraw),
        "illustrator" => Ok(EditorPreference::AdobeIllustrator),
        other => Err(StoreError::CorruptedStore(format!(
            "unknown editor preference '{other}'"
        ))),
    }
}

fn encode_representation(
    rep: &ItemRepresentation,
) -> (
    &'static str,
    Option<&str>,
    Option<&'static str>,
    Option<&[u8]>,
) {
    match rep {
        ItemRepresentation::None => ("none", None, None, None),
        ItemRepresentation::LucideIcon(icon) => ("lucide", Some(icon.as_str()), None, None),
        ItemRepresentation::Image(img) => {
            let fmt = match img.format() {
                ImageFormat::Png => "png",
                ImageFormat::Jpeg => "jpeg",
                ImageFormat::Webp => "webp",
            };
            ("image", None, Some(fmt), Some(img.bytes()))
        }
    }
}

fn decode_representation(
    kind: &str,
    icon: Option<String>,
    fmt: Option<String>,
    blob: Option<Vec<u8>>,
) -> Result<ItemRepresentation, StoreError> {
    match kind {
        "none" => {
            if icon.is_some() || fmt.is_some() || blob.is_some() {
                return Err(StoreError::CorruptedStore(
                    "representation 'none' must not carry icon or image data".to_string(),
                ));
            }
            Ok(ItemRepresentation::None)
        }
        "lucide" => {
            let Some(icon_name) = icon else {
                return Err(StoreError::CorruptedStore(
                    "representation 'lucide' missing icon name".to_string(),
                ));
            };
            if icon_name.trim() != icon_name {
                return Err(StoreError::CorruptedStore(
                    "stored icon name has surrounding whitespace".to_string(),
                ));
            }
            if fmt.is_some() || blob.is_some() {
                return Err(StoreError::CorruptedStore(
                    "representation 'lucide' must not carry image data".to_string(),
                ));
            }
            ItemRepresentation::lucide_icon(icon_name)
                .map_err(|e| StoreError::CorruptedStore(format!("invalid stored icon: {e:?}")))
        }
        "image" => {
            let (Some(fmt_str), Some(bytes)) = (fmt, blob) else {
                return Err(StoreError::CorruptedStore(
                    "representation 'image' missing format or bytes".to_string(),
                ));
            };
            if icon.is_some() {
                return Err(StoreError::CorruptedStore(
                    "representation 'image' must not carry icon name".to_string(),
                ));
            }
            let rep = ItemRepresentation::image(bytes)
                .map_err(|e| StoreError::CorruptedStore(format!("invalid stored image: {e:?}")))?;
            let ItemRepresentation::Image(ref img) = rep else {
                unreachable!("ItemRepresentation::image always constructs Image");
            };
            let expected_fmt = match fmt_str.as_str() {
                "png" => ImageFormat::Png,
                "jpeg" => ImageFormat::Jpeg,
                "webp" => ImageFormat::Webp,
                other => {
                    return Err(StoreError::CorruptedStore(format!(
                        "unknown stored image format '{other}'"
                    )));
                }
            };
            if img.format() != expected_fmt {
                return Err(StoreError::CorruptedStore(
                    "stored image format column disagrees with magic bytes".to_string(),
                ));
            }
            Ok(rep)
        }
        other => Err(StoreError::CorruptedStore(format!(
            "unknown representation kind '{other}'"
        ))),
    }
}

fn encode_dimension_value(val: DimensionValue) -> (&'static str, f64) {
    match val {
        DimensionValue::PhysicalMm(mm) => ("physical_mm", mm),
        DimensionValue::PercentOfReference(pct) => ("percent_of_reference", pct),
    }
}

fn decode_dimension_value(kind: &str, value: f64) -> Result<DimensionValue, StoreError> {
    match kind {
        "physical_mm" => Ok(DimensionValue::PhysicalMm(value)),
        "percent_of_reference" => Ok(DimensionValue::PercentOfReference(value)),
        other => Err(StoreError::CorruptedStore(format!(
            "unknown measurement value_kind '{other}'"
        ))),
    }
}

fn validate_stored_optional_text(
    value: Option<&str>,
    field: &str,
    project_id: &str,
) -> Result<(), StoreError> {
    if let Some(raw) = value
        && (raw.trim().is_empty() || raw.trim() != raw)
    {
        return Err(StoreError::CorruptedStore(format!(
            "invalid {field} in project_index for '{project_id}'"
        )));
    }
    Ok(())
}

fn normalize_optional_str(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

pub(crate) fn u64_to_i64(value: u64, label: &str) -> Result<i64, StoreError> {
    i64::try_from(value)
        .map_err(|_| StoreError::InvalidInput(format!("{label} exceeds SQLite integer range")))
}

pub(crate) fn usize_to_i64(value: usize, label: &str) -> Result<i64, StoreError> {
    i64::try_from(value)
        .map_err(|_| StoreError::InvalidInput(format!("{label} exceeds SQLite integer range")))
}

pub(crate) fn i64_to_u64(value: i64, label: &str) -> Result<u64, StoreError> {
    u64::try_from(value)
        .map_err(|_| StoreError::CorruptedStore(format!("negative integer for {label}: {value}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use grade_core::art::{Operation, Origin};
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static UNIT_BACKUP_SEQ: AtomicU64 = AtomicU64::new(1);

    fn test_temp_dir(prefix: &str) -> PathBuf {
        let seq = UNIT_BACKUP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "grade-store-unit-{prefix}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create unit temp dir");
        dir
    }

    #[test]
    fn migration_engine_creates_consistent_backup_upgrades_and_rolls_back_on_error() {
        let dir = test_temp_dir("migrate");
        let db_path = dir.join("global.sqlite");

        // 1. Seed a real v1 database with catalog + model revision.
        let mut catalog = Catalog::empty();
        let sec = catalog.create_section(None, "Esportiva").unwrap();
        let _shirt = catalog.create_garment(&sec, "Camisa").unwrap();
        let mut art = Artwork::default();
        let _ = art
            .add_piece("Frente", Origin::ReadyMold, Operation::Personalize)
            .unwrap();
        {
            let mut v1 = GlobalStore::open(&db_path).unwrap();
            v1.save_catalog(&catalog).unwrap();
            v1.save_model_revision("Base", &art).unwrap();
        }

        // 2. A failing v1 -> v2 step MUST leave DB at v1 AND preserve the pre-migration backup!
        let failing_steps = [MigrationStep {
            from_version: 1,
            to_version: 2,
            apply: |tx| {
                tx.execute_batch("CREATE TABLE migration_probe (id INTEGER PRIMARY KEY);")?;
                Err(StoreError::InvalidInput(
                    "simulated migration failure".into(),
                ))
            },
        }];
        let err = GlobalStore::open_with_plan(&db_path, 2, &failing_steps)
            .err()
            .expect("migration must fail");
        let backup_on_fail = match err {
            StoreError::MigrationFailed {
                from_version: 1,
                to_version: 2,
                backup_path: Some(p),
                ..
            } => p,
            other => panic!("unexpected error: {other:?}"),
        };
        assert!(backup_on_fail.is_file());
        // Original DB rolled back cleanly to v1 with intact data and no partial table.
        let still_v1 = GlobalStore::open(&db_path).unwrap();
        assert_eq!(still_v1.durability_status().unwrap().schema_version, 1);
        assert_eq!(still_v1.load_catalog().unwrap(), catalog);
        drop(still_v1);

        // 3. A valid v1 -> v2 step creates a verified v1 backup and upgrades DB atomically to v2!
        let ok_steps = [MigrationStep {
            from_version: 1,
            to_version: 2,
            apply: |tx| {
                tx.execute_batch(
                    "CREATE TABLE migration_audit (note TEXT NOT NULL);
                     INSERT INTO migration_audit (note) VALUES ('upgraded-to-v2');",
                )?;
                Ok(())
            },
        }];
        let upgraded = GlobalStore::open_with_plan(&db_path, 2, &ok_steps).unwrap();
        assert_eq!(upgraded.durability_status().unwrap().schema_version, 2);
        assert_eq!(upgraded.load_catalog().unwrap(), catalog);
        assert_eq!(
            upgraded.load_model_library().unwrap().revisions().count(),
            1
        );
        let receipt = upgraded
            .last_migration_backup()
            .expect("automatic pre-migration backup receipt");
        assert_eq!(receipt.schema_version, 1);
        assert!(receipt.path.is_file());

        // Pre-migration backup still opens independently as a valid v1 GlobalStore!
        let restored_backup = GlobalStore::open(&receipt.path).unwrap();
        assert_eq!(
            restored_backup.durability_status().unwrap().schema_version,
            1
        );
        assert_eq!(restored_backup.load_catalog().unwrap(), catalog);

        drop(restored_backup);
        drop(upgraded);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn migration_engine_rejects_foreign_key_violation_before_commit_and_keeps_backup() {
        let dir = test_temp_dir("migrate-fk-fail");
        let db_path = dir.join("global.sqlite");
        {
            let _v1 = GlobalStore::open(&db_path).unwrap();
        }
        let bad_fk_steps = [MigrationStep {
            from_version: 1,
            to_version: 2,
            apply: |tx| {
                tx.execute_batch(
                    "CREATE TABLE bad_child (
                        id INTEGER PRIMARY KEY,
                        parent_id TEXT REFERENCES catalog_sections(section_id)
                     );",
                )?;
                // Temporarily disable FK checks to simulate a broken migration DML.
                tx.execute_batch("PRAGMA ignore_check_constraints = ON;")?;
                tx.execute_batch(
                    "CREATE TABLE broken_fk (ref_id TEXT REFERENCES nonexistent(id));",
                )?;
                tx.execute("INSERT INTO broken_fk (ref_id) VALUES ('x')", [])?;
                Ok(())
            },
        }];
        let err = GlobalStore::open_with_plan(&db_path, 2, &bad_fk_steps)
            .err()
            .expect("broken FK migration must fail");
        assert!(matches!(
            err,
            StoreError::MigrationFailed {
                backup_path: Some(_),
                ..
            }
        ));
        let still_v1 = GlobalStore::open(&db_path).unwrap();
        assert_eq!(still_v1.durability_status().unwrap().schema_version, 1);
        drop(still_v1);
        let _ = fs::remove_dir_all(&dir);
    }
}
