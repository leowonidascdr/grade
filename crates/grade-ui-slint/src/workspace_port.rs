#![forbid(unsafe_code)]
//! Hexagonal persistence port and SQLite adapter wrapping `grade-store::WorkspaceStore` (`UI-03`).
//!
//! All SQLite I/O runs exclusively on the dedicated `grade-workspace-io` background thread (§7.3).
//! `grade-core` stays 100% pure, and `.slint` receives only validated display projections.

use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use grade_core::catalog::{
    Catalog, CatalogError, CatalogImage, GarmentCreationDraft, GarmentEditDraft, GarmentId,
    MAX_REPRESENTATION_IMAGE_BYTES, SectionCreationDraft, SectionEditDraft, SectionId,
    normalize_search_key,
};
use grade_core::import::{
    ImportConflictPolicy, ImportError, ImportOutcome, ImportSession, SpreadsheetWorkbook,
};
use grade_core::project::{EditorPreference, Project, ProjectDraft, ProjectId, ProjectSummary};
use grade_core::records::{RecordId, VariationId};
use grade_core::sizing::{DemandStatus, SizeGroupId, SizeId};
use grade_store::{ProjectIndexEntry, StoreError, WorkspaceStore};

use crate::catalog_icons::{
    DecodedThumbnail, build_catalog_thumbnail_map, representation_error_message,
    validate_and_decode_uploaded_image,
};
use crate::demand_vm::{format_garment_selection_error, format_record_error};
use crate::import_vm::{
    MAX_CSV_COLUMNS, MAX_CSV_FILE_BYTES, MAX_CSV_ROWS, ProjectedDemandRow, format_import_error,
    format_xlsx_error,
};

/// Environment variable allowing an explicit absolute directory for Grade local SQLite persistence.
pub const GRADE_DATA_DIR_ENV: &str = "GRADE_DATA_DIR";

const MAX_TEMP_DIR_ATTEMPTS: u32 = 32;
const EXTRA_PROJECT_ID_RETRY_HEADROOM: usize = 32;
const MAX_PROJECT_ID_ALLOCATION_ATTEMPTS: usize = 10_000;
static EPHEMERAL_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

/// Summary row projected for one persisted project on the Projects screen (`PRJ-01`).
#[derive(Debug, Clone)]
pub struct ProjectCardSummary {
    pub project_id: ProjectId,
    pub display_name: String,
    pub client_reference: Option<String>,
    pub description: Option<String>,
    pub editor_preference: Option<EditorPreference>,
    pub garment_count: usize,
    pub record_count: usize,
    pub total_units: u64,
    pub pending_issue_count: usize,
    pub technical_context_unlocked: bool,
    pub corrupted_reason: Option<String>,
}

/// Consistent snapshot of project cards, total persisted count, garment usage across all saved
/// projects (`CAT-07`), pre-decoded compact custom thumbnails (`§7.3`), and authoritative catalog.
#[derive(Debug, Clone)]
pub struct WorkspaceSnapshot {
    pub projects: Vec<ProjectCardSummary>,
    pub total_project_count: usize,
    pub catalog: Catalog,
    pub garment_usage_counts: HashMap<GarmentId, usize>,
    pub unreadable_project_count: usize,
    pub thumbnails: HashMap<String, DecodedThumbnail>,
}

/// Complete domain summary returned when opening or creating a project.
#[derive(Debug, Clone)]
pub struct OpenedProjectBundle {
    pub project: Project,
    pub summary: ProjectSummary,
    pub garment_names: Vec<String>,
    pub demand_rows: Vec<ProjectedDemandRow>,
    pub unresolved_garment_buckets_count: usize,
}

/// Failure details returned when committing an import fails on the worker thread.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct ImportCommitFailure {
    pub message: String,
    /// Populated when SQLite reports existing records so the UI can immediately reveal
    /// the Append vs. Replace selector (`IMP-03` / C1 recovery).
    pub refreshed_record_count: Option<usize>,
}

/// Hexagonal persistence port executed exclusively on the background workspace worker thread (§7.3).
pub trait WorkspacePersistencePort: Send + 'static {
    /// Loads the filtered project list (matching `query`), total project count, and shared catalog.
    ///
    /// # Errors
    ///
    /// Returns a human-readable Portuguese error message if the global store cannot be queried.
    fn load_snapshot(&mut self, query: &str) -> Result<WorkspaceSnapshot, String>;

    /// Confirms `draft` with a collision-free `ProjectId`, persists it in its individual SQLite DB,
    /// and updates the global index (`PRJ-02` / `ADR-0003`).
    ///
    /// # Errors
    ///
    /// Returns a human-readable Portuguese error message if validation or creation fails.
    fn create_project(&mut self, draft: &ProjectDraft) -> Result<OpenedProjectBundle, String>;

    /// Opens an existing saved project from disk and computes its live [`ProjectSummary`].
    ///
    /// # Errors
    ///
    /// Returns a human-readable Portuguese error message if the project cannot be opened.
    fn open_project(&mut self, project_id: &ProjectId) -> Result<OpenedProjectBundle, String>;

    /// Renames a project's display name in both its individual DB and the global index (`PRJ-01`).
    ///
    /// # Errors
    ///
    /// Returns a human-readable Portuguese error message if rename fails.
    fn rename_project(&mut self, project_id: &ProjectId, new_name: &str) -> Result<String, String>;

    /// Permanently deletes a saved project from disk and the global index.
    ///
    /// # Errors
    ///
    /// Returns a human-readable Portuguese error message if safe deletion fails.
    fn delete_project(&mut self, project_id: &ProjectId) -> Result<(), String>;

    /// Atomically creates a section in the authoritative shared catalog on disk (`CAT-04`)
    /// and returns its new [`SectionId`] together with a fresh [`WorkspaceSnapshot`].
    ///
    /// # Errors
    ///
    /// Returns a human-readable Portuguese error message if validation or persistence fails.
    fn create_catalog_section(
        &mut self,
        parent: Option<&SectionId>,
        name: &str,
        query: &str,
    ) -> Result<(SectionId, WorkspaceSnapshot), String>;

    /// Atomically creates a garment in the authoritative shared catalog on disk (`CAT-04`)
    /// and returns its new [`GarmentId`] together with a fresh [`WorkspaceSnapshot`].
    ///
    /// # Errors
    ///
    /// Returns a human-readable Portuguese error message if validation or persistence fails.
    fn create_catalog_garment(
        &mut self,
        parent: &SectionId,
        name: &str,
        query: &str,
    ) -> Result<(GarmentId, WorkspaceSnapshot), String>;

    /// Atomically commits a reversible section creation draft (including optional representation,
    /// `CAT-04`/`CAT-05`) against the authoritative shared catalog on disk.
    ///
    /// # Errors
    ///
    /// Returns a human-readable Portuguese error message if validation or persistence fails.
    fn create_catalog_section_draft(
        &mut self,
        _draft: &SectionCreationDraft,
        _query: &str,
    ) -> Result<(SectionId, WorkspaceSnapshot), String> {
        Err("Criação de seção por rascunho não suportada neste adaptador.".to_string())
    }

    /// Atomically commits a reversible garment creation draft (including optional representation,
    /// `CAT-04`/`CAT-05`) against the authoritative shared catalog on disk.
    ///
    /// # Errors
    ///
    /// Returns a human-readable Portuguese error message if validation or persistence fails.
    fn create_catalog_garment_draft(
        &mut self,
        _draft: &GarmentCreationDraft,
        _query: &str,
    ) -> Result<(GarmentId, WorkspaceSnapshot), String> {
        Err("Criação de vestimenta por rascunho não suportada neste adaptador.".to_string())
    }

    /// Atomically validates and saves a section edit draft (`CAT-05`, `CAT-06`, `U03`)
    /// against the authoritative shared catalog on disk.
    ///
    /// # Errors
    ///
    /// Returns a human-readable Portuguese error message if validation or persistence fails.
    fn save_catalog_section_edit(
        &mut self,
        _draft: &SectionEditDraft,
        _query: &str,
    ) -> Result<WorkspaceSnapshot, String> {
        Err("Edição de seção não suportada neste adaptador.".to_string())
    }

    /// Atomically validates and saves a garment edit draft (`CAT-05`, `CAT-06`)
    /// against the authoritative shared catalog on disk.
    ///
    /// # Errors
    ///
    /// Returns a human-readable Portuguese error message if validation or persistence fails.
    fn save_catalog_garment_edit(
        &mut self,
        _draft: &GarmentEditDraft,
        _query: &str,
    ) -> Result<WorkspaceSnapshot, String> {
        Err("Edição de vestimenta não suportada neste adaptador.".to_string())
    }

    /// Permanently deletes an empty section after re-validating invariants on disk (`CAT-07`, `U04`).
    ///
    /// # Errors
    ///
    /// Returns a human-readable Portuguese error message if the section has children or fails to save.
    fn delete_catalog_section(
        &mut self,
        _section_id: &SectionId,
        _query: &str,
    ) -> Result<WorkspaceSnapshot, String> {
        Err("Exclusão de seção não suportada neste adaptador.".to_string())
    }

    /// Permanently deletes an unused, non-last garment after verifying all saved projects on disk (`CAT-07`, `U04`).
    ///
    /// # Errors
    ///
    /// Returns a human-readable Portuguese error message if the garment is in use, is the last
    /// garment, or if any saved project database cannot be inspected safely.
    fn delete_catalog_garment(
        &mut self,
        _garment_id: &GarmentId,
        _query: &str,
    ) -> Result<WorkspaceSnapshot, String> {
        Err("Exclusão de vestimenta não suportada neste adaptador.".to_string())
    }

    /// Reads, validates, and pre-decodes a custom PNG/JPEG/WebP catalog image file (<= 400 KB)
    /// off the UI thread (`CAT-05`, `§7.3`).
    ///
    /// # Errors
    ///
    /// Returns a human-readable Portuguese error message on invalid path, symlink, format, size, or decode error.
    fn load_catalog_image_file(
        &mut self,
        _path: &Path,
    ) -> Result<(CatalogImage, DecodedThumbnail), String> {
        Err("Carregamento de imagem não suportado neste adaptador.".to_string())
    }

    /// Reads the authoritative shared catalog on the worker thread so the UI never clones
    /// `Catalog` (and its embedded `CatalogImage` bytes) across threads (`§7.3` / M3).
    ///
    /// # Errors
    ///
    /// Returns a clear Portuguese message if reading the catalog fails.
    fn load_catalog(&mut self) -> Result<Catalog, String> {
        Ok(Catalog::empty())
    }

    /// Reads and parses a CSV or XLSX spreadsheet from disk strictly off the UI thread (`IMP-01`, `§7.3`).
    ///
    /// # Errors
    ///
    /// Returns a clear Portuguese message if the path is invalid, unreadable, unsafe, or has no usable data.
    fn load_spreadsheet_file(&mut self, _path: &Path) -> Result<ImportSession, String> {
        Err("Leitura de planilha não suportada neste adaptador.".to_string())
    }

    /// Applies a validated [`ImportSession`] to the target project and persists atomically in SQLite (`IMP-03`, `U07`, `G`).
    ///
    /// # Errors
    ///
    /// Returns [`ImportCommitFailure`] if mapping, conflict policy, or SQLite persistence fails.
    fn commit_project_import(
        &mut self,
        _project_id: &ProjectId,
        _session: &ImportSession,
        _policy: Option<ImportConflictPolicy>,
        _query: &str,
    ) -> Result<(OpenedProjectBundle, ImportOutcome, WorkspaceSnapshot), ImportCommitFailure> {
        Err(ImportCommitFailure {
            message: "Importação de planilha não suportada neste adaptador.".to_string(),
            refreshed_record_count: None,
        })
    }

    /// Adds a catalog garment to a project (`LIS-03`, `CAT-01`) and refreshes workspace usage counts.
    ///
    /// # Errors
    ///
    /// Returns a clear Portuguese message if the garment is unknown, already included, or persistence fails.
    fn add_project_garment(
        &mut self,
        _project_id: &ProjectId,
        _garment_id: &GarmentId,
        _query: &str,
    ) -> Result<(OpenedProjectBundle, WorkspaceSnapshot), String> {
        Err("Inclusão de vestimenta no projeto não suportada neste adaptador.".to_string())
    }

    /// Neutrally removes a garment from a project (`LIS-03`, `U04`), keeping existing records for
    /// batch re-association (`LIS-02`) and leaving the shared catalog intact.
    ///
    /// # Errors
    ///
    /// Returns a clear Portuguese message if removal or persistence fails.
    fn remove_project_garment(
        &mut self,
        _project_id: &ProjectId,
        _garment_id: &GarmentId,
        _query: &str,
    ) -> Result<(usize, OpenedProjectBundle, WorkspaceSnapshot), String> {
        Err("Retirada de vestimenta do projeto não suportada neste adaptador.".to_string())
    }

    /// Registers a new project-scoped variation on one garment of the project (`LIS-04`).
    ///
    /// # Errors
    ///
    /// Returns a clear Portuguese message if the name is empty/duplicate or persistence fails.
    fn add_project_variation(
        &mut self,
        _project_id: &ProjectId,
        _garment_id: &GarmentId,
        _name: &str,
    ) -> Result<(VariationId, OpenedProjectBundle), String> {
        Err("Cadastro de variação no projeto não suportado neste adaptador.".to_string())
    }

    /// Atomically registers a variation on `garment_id` and assigns it to `record_id` (`LIS-04`).
    ///
    /// # Errors
    ///
    /// Returns a clear Portuguese message if registration, assignment, or persistence fails.
    fn add_and_assign_project_variation(
        &mut self,
        _project_id: &ProjectId,
        _garment_id: &GarmentId,
        _record_id: &RecordId,
        _name: &str,
    ) -> Result<(VariationId, OpenedProjectBundle), String> {
        Err("Cadastro e associação de variação não suportados neste adaptador.".to_string())
    }

    /// Deletes a variation from a project garment, marking affected records for review (`LIS-04`).
    ///
    /// # Errors
    ///
    /// Returns a clear Portuguese message if deletion or persistence fails.
    fn delete_project_variation(
        &mut self,
        _project_id: &ProjectId,
        _garment_id: &GarmentId,
        _variation_id: &VariationId,
    ) -> Result<OpenedProjectBundle, String> {
        Err("Remoção de variação não suportada neste adaptador.".to_string())
    }

    /// Appends a new record inheriting `garment_id` (`LIS-01`).
    ///
    /// # Errors
    ///
    /// Returns a clear Portuguese message if the garment is not in the project or persistence fails.
    fn add_project_record(
        &mut self,
        _project_id: &ProjectId,
        _garment_id: &GarmentId,
    ) -> Result<(RecordId, OpenedProjectBundle), String> {
        Err("Inclusão de linha na demanda não suportada neste adaptador.".to_string())
    }

    /// Updates a record's optional name (`LIS-01`).
    ///
    /// # Errors
    ///
    /// Returns a clear Portuguese message if the record does not exist or persistence fails.
    fn set_project_record_name(
        &mut self,
        _project_id: &ProjectId,
        _record_id: &RecordId,
        _name: Option<String>,
    ) -> Result<OpenedProjectBundle, String> {
        Err("Edição de nome de linha não suportada neste adaptador.".to_string())
    }

    /// Updates a record's optional verbatim textual number preserving leading zeros (`LIS-01`).
    ///
    /// # Errors
    ///
    /// Returns a clear Portuguese message if the record does not exist or persistence fails.
    fn set_project_record_number(
        &mut self,
        _project_id: &ProjectId,
        _record_id: &RecordId,
        _number: Option<String>,
    ) -> Result<OpenedProjectBundle, String> {
        Err("Edição de número de linha não suportada neste adaptador.".to_string())
    }

    /// Updates a record's positive integer quantity (`LIS-01`).
    ///
    /// # Errors
    ///
    /// Returns a clear Portuguese message if quantity is `<= 0`/non-integer or persistence fails.
    fn set_project_record_quantity(
        &mut self,
        _project_id: &ProjectId,
        _record_id: &RecordId,
        _raw_quantity: &str,
    ) -> Result<OpenedProjectBundle, String> {
        Err("Edição de quantidade não suportada neste adaptador.".to_string())
    }

    /// Updates a record's size group, returning `size_cleared == true` when an existing size was
    /// cleared for review in the new group (`LIS-01`, `U05`).
    ///
    /// # Errors
    ///
    /// Returns a clear Portuguese message if group validation or persistence fails.
    fn set_project_record_group(
        &mut self,
        _project_id: &ProjectId,
        _record_id: &RecordId,
        _group_id: &SizeGroupId,
    ) -> Result<(bool, OpenedProjectBundle), String> {
        Err("Seleção de grupo não suportada neste adaptador.".to_string())
    }

    /// Updates a record's size within its active size group (`LIS-01`, `PRJ-03`).
    ///
    /// # Errors
    ///
    /// Returns a clear Portuguese message if size validation or persistence fails.
    fn set_project_record_size(
        &mut self,
        _project_id: &ProjectId,
        _record_id: &RecordId,
        _size_id: &SizeId,
    ) -> Result<OpenedProjectBundle, String> {
        Err("Seleção de tamanho não suportada neste adaptador.".to_string())
    }

    /// Updates or clears a record's project-scoped variation (`LIS-04`).
    ///
    /// # Errors
    ///
    /// Returns a clear Portuguese message if variation validation or persistence fails.
    fn set_project_record_variation(
        &mut self,
        _project_id: &ProjectId,
        _record_id: &RecordId,
        _variation_id: Option<&VariationId>,
    ) -> Result<OpenedProjectBundle, String> {
        Err("Seleção de variação não suportada neste adaptador.".to_string())
    }

    /// Deletes a confirmed production record and recalculates counts (`LIS-01`).
    ///
    /// # Errors
    ///
    /// Returns a clear Portuguese message if deletion or persistence fails.
    fn delete_project_record(
        &mut self,
        _project_id: &ProjectId,
        _record_id: &RecordId,
    ) -> Result<OpenedProjectBundle, String> {
        Err("Remoção de linha não suportada neste adaptador.".to_string())
    }

    /// Associates a batch of unresolved records (`LIS-02`, `U04`) to `target_garment`, optionally
    /// adding `target_garment` to the project first when selected/created via catalog search.
    ///
    /// # Errors
    ///
    /// Returns a clear Portuguese message if garment addition, association, or persistence fails.
    fn associate_project_records_to_garment(
        &mut self,
        _project_id: &ProjectId,
        _record_ids: &[RecordId],
        _target_garment: &GarmentId,
        _add_garment_if_missing: bool,
        _query: &str,
    ) -> Result<(usize, OpenedProjectBundle, WorkspaceSnapshot), String> {
        Err("Associação em lote de vestimenta não suportada neste adaptador.".to_string())
    }
}

struct TempWorkspaceDir {
    path: PathBuf,
    #[cfg(unix)]
    identity: (u64, u64),
}

impl TempWorkspaceDir {
    fn create() -> std::io::Result<Self> {
        let base = fs::canonicalize(std::env::temp_dir())?;
        for _ in 0..MAX_TEMP_DIR_ATTEMPTS {
            let seq = EPHEMERAL_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let path = base.join(format!(
                "grade-ui-workspace-{}-{seq}-{nanos:x}",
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
                            "ephemeral workspace dir failed symlink/reparse verification",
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
            "failed to allocate unique ephemeral workspace directory",
        ))
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempWorkspaceDir {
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

/// Real SQLite adapter backed by `grade-store::WorkspaceStore`.
pub struct SqliteWorkspacePort {
    // Dropped before `_ephemeral_dir` so SQLite handles close before directory removal.
    store: WorkspaceStore,
    _ephemeral_dir: Option<TempWorkspaceDir>,
}

impl SqliteWorkspacePort {
    /// Opens or initializes a persisted Grade SQLite workspace at `root_dir`.
    ///
    /// # Errors
    ///
    /// Returns an explicit error if the directory fails security checks or SQLite initialization fails.
    pub fn open_at(root_dir: PathBuf) -> Result<Self, String> {
        let store = WorkspaceStore::open(&root_dir)
            .map_err(|err| format!("Falha ao abrir banco local do Grade: {err}"))?;
        Ok(Self {
            store,
            _ephemeral_dir: None,
        })
    }

    /// Opens the user's persistent desktop workspace (`GRADE_DATA_DIR` or OS local data folder).
    ///
    /// # Errors
    ///
    /// Returns an explicit error if `GRADE_DATA_DIR` is relative or no OS user data path is available.
    pub fn default_user_workspace() -> Result<Self, String> {
        let root_dir = resolve_default_data_dir()?;
        Self::open_at(root_dir)
    }

    /// Opens a real, isolated ephemeral SQLite workspace cleaned up automatically on drop.
    ///
    /// Used by default headless/foundation window constructors so automated UI tests exercise
    /// genuine SQLite WAL durability without touching the user's home directory.
    ///
    /// # Errors
    ///
    /// Returns an explicit error if the temporary directory or SQLite database cannot be initialized.
    pub fn open_ephemeral() -> Result<Self, String> {
        let dir = TempWorkspaceDir::create()
            .map_err(|err| format!("Falha ao preparar diretório temporário de workspace: {err}"))?;
        let store = WorkspaceStore::open(dir.path())
            .map_err(|err| format!("Falha ao abrir banco temporário do Grade: {err}"))?;
        Ok(Self {
            store,
            _ephemeral_dir: Some(dir),
        })
    }

    fn build_opened_bundle(&self, project: Project, catalog: &Catalog) -> OpenedProjectBundle {
        let summary = project.summary(catalog);
        let garment_names = project
            .garments()
            .iter()
            .map(|gid| {
                catalog
                    .garment(gid)
                    .map(|g| g.name.clone())
                    .unwrap_or_else(|| format!("Vestimenta ({})", gid.as_str()))
            })
            .collect();
        let demand_rows = project
            .infer_demand(catalog)
            .into_iter()
            .map(|entry| {
                let garment_name = catalog
                    .garment(&entry.garment_id)
                    .map(|g| g.name.clone())
                    .unwrap_or_else(|| format!("Vestimenta ({})", entry.garment_id.as_str()));
                let group_label = entry
                    .group_id
                    .as_ref()
                    .and_then(|gid| catalog.size_group(&entry.garment_id, gid))
                    .map(|g| g.name.clone())
                    .unwrap_or_else(|| "Grupo pendente".to_string());
                ProjectedDemandRow {
                    garment_name,
                    group_label,
                    size_label: entry.size_label,
                    record_count: entry.line_count,
                    total_quantity: entry.total_quantity,
                    needs_review: matches!(entry.status, DemandStatus::NeedsReview(_)),
                }
            })
            .collect();
        let unresolved_garment_buckets_count = project.unresolved_garment_buckets().len();
        OpenedProjectBundle {
            project,
            summary,
            garment_names,
            demand_rows,
            unresolved_garment_buckets_count,
        }
    }

    fn update_last_project_id(&mut self, project_id: Option<ProjectId>) -> Result<(), String> {
        let mut settings = self
            .store
            .global()
            .load_settings()
            .map_err(|err| format!("Falha ao ler configurações do workspace: {err}"))?;
        settings.last_project_id = project_id;
        self.store
            .global_mut()
            .save_settings(&settings)
            .map_err(|err| format!("Falha ao registrar último projeto aberto: {err}"))
    }

    fn collect_occupied_project_targets(
        &self,
    ) -> Result<(HashSet<String>, HashSet<String>), String> {
        let entries = self
            .store
            .global()
            .list_projects()
            .map_err(|err| format!("Falha ao consultar projetos existentes: {err}"))?;
        let mut occupied_ids = HashSet::with_capacity(entries.len());
        let mut occupied_filenames = HashSet::with_capacity(entries.len());
        for entry in entries {
            occupied_ids.insert(entry.project_id.as_str().to_ascii_lowercase());
            occupied_filenames.insert(entry.db_filename.to_ascii_lowercase());
        }
        if let Ok(read_dir) = fs::read_dir(self.store.projects_dir()) {
            for item in read_dir.flatten() {
                if let Some(name) = item.file_name().to_str() {
                    occupied_filenames.insert(name.to_ascii_lowercase());
                }
            }
        }
        Ok((occupied_ids, occupied_filenames))
    }
}

impl WorkspacePersistencePort for SqliteWorkspacePort {
    fn load_snapshot(&mut self, query: &str) -> Result<WorkspaceSnapshot, String> {
        let catalog = self
            .store
            .global()
            .load_catalog()
            .map_err(|err| format!("Falha ao carregar catálogo compartilhado: {err}"))?;
        let all_entries = self
            .store
            .global()
            .list_projects()
            .map_err(|err| format!("Falha ao listar projetos salvos: {err}"))?;
        let total_project_count = all_entries.len();

        let normalized = normalize_search_key(query);
        let terms: Vec<&str> = normalized.split_whitespace().collect();

        // Compute authoritative garment usage across ALL saved projects (never restricted by search query).
        let mut garment_usage_counts: HashMap<GarmentId, usize> = HashMap::new();
        let mut unreadable_project_count = 0usize;
        let mut projects = Vec::new();

        for entry in &all_entries {
            let matches_query = terms.is_empty() || {
                let name_key = normalize_search_key(&entry.display_name);
                terms.iter().all(|term| name_key.contains(term))
            };
            match self.store.open_project(&entry.project_id) {
                Ok((project, _approvals)) => {
                    for gid in project.garments() {
                        *garment_usage_counts.entry(gid.clone()).or_insert(0) += 1;
                    }
                    if matches_query {
                        let summary = project.summary(&catalog);
                        projects.push(ProjectCardSummary {
                            project_id: entry.project_id.clone(),
                            display_name: entry.display_name.clone(),
                            client_reference: entry.client_reference.clone(),
                            description: entry.description.clone(),
                            editor_preference: entry.editor_preference,
                            garment_count: summary.garment_count,
                            record_count: summary.record_count,
                            total_units: summary.total_units,
                            pending_issue_count: summary.pending_issue_count(),
                            technical_context_unlocked: summary.technical_context_unlocked,
                            corrupted_reason: None,
                        });
                    }
                }
                Err(err) => {
                    unreadable_project_count = unreadable_project_count.saturating_add(1);
                    if matches_query {
                        projects.push(ProjectCardSummary {
                            project_id: entry.project_id.clone(),
                            display_name: entry.display_name.clone(),
                            client_reference: entry.client_reference.clone(),
                            description: entry.description.clone(),
                            editor_preference: entry.editor_preference,
                            garment_count: 0,
                            record_count: 0,
                            total_units: 0,
                            pending_issue_count: 0,
                            technical_context_unlocked: false,
                            corrupted_reason: Some(format!("Banco do projeto indisponível: {err}")),
                        });
                    }
                }
            }
        }

        let thumbnails = build_catalog_thumbnail_map(&catalog);

        Ok(WorkspaceSnapshot {
            projects,
            total_project_count,
            catalog,
            garment_usage_counts,
            unreadable_project_count,
            thumbnails,
        })
    }

    fn create_project(&mut self, draft: &ProjectDraft) -> Result<OpenedProjectBundle, String> {
        let (occupied_ids, occupied_filenames) = self.collect_occupied_project_targets()?;
        let max_attempts = occupied_ids
            .len()
            .saturating_add(occupied_filenames.len())
            .saturating_add(EXTRA_PROJECT_ID_RETRY_HEADROOM)
            .min(MAX_PROJECT_ID_ALLOCATION_ATTEMPTS);

        let mut created_entry: Option<ProjectIndexEntry> = None;
        for _ in 0..max_attempts {
            let candidate = draft
                .confirm()
                .map_err(|_| "Informe o nome do projeto para continuar (PRJ-02).".to_string())?;
            let id_lower = candidate.id().as_str().to_ascii_lowercase();
            let filename_lower = format!("{id_lower}.sqlite");
            if occupied_ids.contains(&id_lower) || occupied_filenames.contains(&filename_lower) {
                continue;
            }
            match self.store.create_project(&candidate) {
                Ok(entry) => {
                    created_entry = Some(entry);
                    break;
                }
                Err(StoreError::DuplicateProject(_) | StoreError::TargetAlreadyExists(_)) => {
                    continue;
                }
                Err(err) => {
                    return Err(format!("Não foi possível salvar o novo projeto: {err}"));
                }
            }
        }

        let entry = created_entry.ok_or_else(|| {
            "Não foi possível alocar um identificador livre para o novo projeto.".to_string()
        })?;
        self.update_last_project_id(Some(entry.project_id.clone()))?;
        let catalog = self
            .store
            .global()
            .load_catalog()
            .map_err(|err| format!("Falha ao ler catálogo após criar projeto: {err}"))?;
        let (reloaded, _approvals) = self
            .store
            .open_project(&entry.project_id)
            .map_err(|err| format!("Falha ao reabrir projeto recém-criado: {err}"))?;
        Ok(self.build_opened_bundle(reloaded, &catalog))
    }

    fn open_project(&mut self, project_id: &ProjectId) -> Result<OpenedProjectBundle, String> {
        let (project, _approvals) = self
            .store
            .open_project(project_id)
            .map_err(|err| format!("Não foi possível abrir o projeto selecionado: {err}"))?;
        self.update_last_project_id(Some(project_id.clone()))?;
        let catalog = self
            .store
            .global()
            .load_catalog()
            .map_err(|err| format!("Falha ao carregar catálogo ao abrir projeto: {err}"))?;
        Ok(self.build_opened_bundle(project, &catalog))
    }

    fn rename_project(&mut self, project_id: &ProjectId, new_name: &str) -> Result<String, String> {
        let updated = self
            .store
            .rename_project(project_id, new_name)
            .map_err(|err| format!("Não foi possível renomear o projeto: {err}"))?;
        Ok(updated.display_name)
    }

    fn delete_project(&mut self, project_id: &ProjectId) -> Result<(), String> {
        self.store
            .delete_project(project_id)
            .map_err(|err| format!("Não foi possível excluir o projeto: {err}"))?;
        let settings = self
            .store
            .global()
            .load_settings()
            .map_err(|err| format!("Falha ao verificar configurações após exclusão: {err}"))?;
        if settings.last_project_id.as_ref() == Some(project_id) {
            self.update_last_project_id(None)?;
        }
        Ok(())
    }

    fn create_catalog_section(
        &mut self,
        parent: Option<&SectionId>,
        name: &str,
        query: &str,
    ) -> Result<(SectionId, WorkspaceSnapshot), String> {
        let mut catalog = self
            .store
            .global()
            .load_catalog()
            .map_err(|err| format!("Falha ao carregar catálogo compartilhado: {err}"))?;
        let section_id = catalog
            .create_section(parent, name)
            .map_err(|err| catalog_error_message(&err))?;
        self.store
            .global_mut()
            .save_catalog(&catalog)
            .map_err(|err| format!("Falha ao salvar catálogo compartilhado: {err}"))?;
        let snapshot = self.load_snapshot(query)?;
        Ok((section_id, snapshot))
    }

    fn create_catalog_garment(
        &mut self,
        parent: &SectionId,
        name: &str,
        query: &str,
    ) -> Result<(GarmentId, WorkspaceSnapshot), String> {
        let mut catalog = self
            .store
            .global()
            .load_catalog()
            .map_err(|err| format!("Falha ao carregar catálogo compartilhado: {err}"))?;
        let garment_id = catalog
            .create_garment(parent, name)
            .map_err(|err| catalog_error_message(&err))?;
        self.store
            .global_mut()
            .save_catalog(&catalog)
            .map_err(|err| format!("Falha ao salvar catálogo compartilhado: {err}"))?;
        let snapshot = self.load_snapshot(query)?;
        Ok((garment_id, snapshot))
    }

    fn create_catalog_section_draft(
        &mut self,
        draft: &SectionCreationDraft,
        query: &str,
    ) -> Result<(SectionId, WorkspaceSnapshot), String> {
        let mut catalog = self
            .store
            .global()
            .load_catalog()
            .map_err(|err| format!("Falha ao carregar catálogo compartilhado: {err}"))?;
        let section_id = catalog
            .confirm_section_creation(draft.clone())
            .map_err(|err| catalog_error_message(&err))?;
        self.store
            .global_mut()
            .save_catalog(&catalog)
            .map_err(|err| format!("Falha ao salvar catálogo compartilhado: {err}"))?;
        let snapshot = self.load_snapshot(query)?;
        Ok((section_id, snapshot))
    }

    fn create_catalog_garment_draft(
        &mut self,
        draft: &GarmentCreationDraft,
        query: &str,
    ) -> Result<(GarmentId, WorkspaceSnapshot), String> {
        let mut catalog = self
            .store
            .global()
            .load_catalog()
            .map_err(|err| format!("Falha ao carregar catálogo compartilhado: {err}"))?;
        let garment_id = catalog
            .confirm_garment_creation(draft.clone())
            .map_err(|err| catalog_error_message(&err))?;
        self.store
            .global_mut()
            .save_catalog(&catalog)
            .map_err(|err| format!("Falha ao salvar catálogo compartilhado: {err}"))?;
        let snapshot = self.load_snapshot(query)?;
        Ok((garment_id, snapshot))
    }

    fn save_catalog_section_edit(
        &mut self,
        draft: &SectionEditDraft,
        query: &str,
    ) -> Result<WorkspaceSnapshot, String> {
        let mut catalog = self
            .store
            .global()
            .load_catalog()
            .map_err(|err| format!("Falha ao carregar catálogo compartilhado: {err}"))?;
        catalog
            .save_section_edit(draft.clone())
            .map_err(|err| catalog_error_message(&err))?;
        self.store
            .global_mut()
            .save_catalog(&catalog)
            .map_err(|err| format!("Falha ao salvar alterações da seção: {err}"))?;
        self.load_snapshot(query)
    }

    fn save_catalog_garment_edit(
        &mut self,
        draft: &GarmentEditDraft,
        query: &str,
    ) -> Result<WorkspaceSnapshot, String> {
        let mut catalog = self
            .store
            .global()
            .load_catalog()
            .map_err(|err| format!("Falha ao carregar catálogo compartilhado: {err}"))?;
        catalog
            .save_garment_edit(draft.clone())
            .map_err(|err| catalog_error_message(&err))?;
        self.store
            .global_mut()
            .save_catalog(&catalog)
            .map_err(|err| format!("Falha ao salvar alterações da vestimenta: {err}"))?;
        self.load_snapshot(query)
    }

    fn delete_catalog_section(
        &mut self,
        section_id: &SectionId,
        query: &str,
    ) -> Result<WorkspaceSnapshot, String> {
        let mut catalog = self
            .store
            .global()
            .load_catalog()
            .map_err(|err| format!("Falha ao carregar catálogo compartilhado: {err}"))?;
        let confirmation = catalog
            .request_delete_section(section_id)
            .map_err(|err| catalog_error_message(&err))?;
        catalog
            .confirm_delete_section(confirmation)
            .map_err(|err| catalog_error_message(&err))?;
        self.store
            .global_mut()
            .save_catalog(&catalog)
            .map_err(|err| format!("Falha ao persistir exclusão da seção: {err}"))?;
        self.load_snapshot(query)
    }

    fn delete_catalog_garment(
        &mut self,
        garment_id: &GarmentId,
        query: &str,
    ) -> Result<WorkspaceSnapshot, String> {
        let mut catalog = self
            .store
            .global()
            .load_catalog()
            .map_err(|err| format!("Falha ao carregar catálogo compartilhado: {err}"))?;
        let entries = self.store.global().list_projects().map_err(|err| {
            format!("Falha ao verificar projetos salvos antes da exclusão: {err}")
        })?;

        let mut opened_projects = Vec::with_capacity(entries.len());
        let mut unreadable_count = 0usize;
        for entry in &entries {
            match self.store.open_project(&entry.project_id) {
                Ok((project, _approvals)) => opened_projects.push(project),
                Err(_) => unreadable_count = unreadable_count.saturating_add(1),
            }
        }
        // Fail-safe: never delete a garment if any registered project DB cannot be inspected.
        if unreadable_count > 0 {
            return Err(format!(
                "Exclusão bloqueada: {unreadable_count} banco(s) de projeto indisponível(is) impedem verificar referências com segurança (CAT-07)."
            ));
        }
        let project_refs: Vec<&Project> = opened_projects.iter().collect();
        let confirmation = catalog
            .request_delete_garment(garment_id, &project_refs)
            .map_err(|err| catalog_error_message(&err))?;
        catalog
            .confirm_delete_garment(confirmation, &project_refs)
            .map_err(|err| catalog_error_message(&err))?;
        self.store
            .global_mut()
            .save_catalog(&catalog)
            .map_err(|err| format!("Falha ao persistir exclusão da vestimenta: {err}"))?;
        self.load_snapshot(query)
    }

    fn load_catalog_image_file(
        &mut self,
        path: &Path,
    ) -> Result<(CatalogImage, DecodedThumbnail), String> {
        let meta = fs::symlink_metadata(path)
            .map_err(|err| format!("Não foi possível acessar o arquivo de imagem: {err}"))?;
        if is_symlink_or_reparse(&meta) || !meta.file_type().is_file() {
            return Err(
                "Selecione um arquivo regular de imagem PNG, JPEG ou WebP (atalhos/symlinks não são permitidos · CAT-05)."
                    .to_string(),
            );
        }
        if meta.len() == 0 {
            return Err("O arquivo de imagem está vazio (CAT-05).".to_string());
        }
        if meta.len() > MAX_REPRESENTATION_IMAGE_BYTES as u64 {
            let size_kb = (meta.len() as f64) / 1024.0;
            return Err(format!(
                "Imagem excede o limite de 400 KB (arquivo atual: {size_kb:.1} KB · CAT-05)."
            ));
        }

        // Guard against TOCTOU symlink/reparse swaps between symlink_metadata and open (H6).
        let mut opts = OpenOptions::new();
        opts.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
            opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        }
        let file = opts
            .open(path)
            .map_err(|err| format!("Não foi possível ler o arquivo de imagem: {err}"))?;
        let opened_meta = file
            .metadata()
            .map_err(|err| format!("Falha ao verificar metadados do arquivo aberto: {err}"))?;
        if is_symlink_or_reparse(&opened_meta) || !opened_meta.file_type().is_file() {
            return Err(
                "Selecione um arquivo regular de imagem PNG, JPEG ou WebP (atalhos/symlinks não são permitidos · CAT-05)."
                    .to_string(),
            );
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if (meta.dev(), meta.ino()) != (opened_meta.dev(), opened_meta.ino()) {
                return Err(
                    "O arquivo de imagem foi substituído durante a leitura; tente selecionar novamente (CAT-05)."
                        .to_string(),
                );
            }
        }
        if opened_meta.len() == 0 {
            return Err("O arquivo de imagem está vazio (CAT-05).".to_string());
        }
        if opened_meta.len() > MAX_REPRESENTATION_IMAGE_BYTES as u64 {
            let size_kb = (opened_meta.len() as f64) / 1024.0;
            return Err(format!(
                "Imagem excede o limite de 400 KB (arquivo atual: {size_kb:.1} KB · CAT-05)."
            ));
        }

        let mut bytes = Vec::with_capacity(
            usize::try_from(opened_meta.len())
                .unwrap_or(MAX_REPRESENTATION_IMAGE_BYTES)
                .min(MAX_REPRESENTATION_IMAGE_BYTES + 1),
        );
        file.take((MAX_REPRESENTATION_IMAGE_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|err| format!("Falha durante a leitura do arquivo de imagem: {err}"))?;
        validate_and_decode_uploaded_image(bytes)
    }

    fn load_catalog(&mut self) -> Result<Catalog, String> {
        self.store
            .global()
            .load_catalog()
            .map_err(|err| format!("Falha ao carregar catálogo compartilhado: {err}"))
    }

    fn load_spreadsheet_file(&mut self, path: &Path) -> Result<ImportSession, String> {
        let meta = fs::symlink_metadata(path).map_err(|err| match err.kind() {
            ErrorKind::NotFound => {
                "Arquivo não encontrado no caminho informado (IMP-01).".to_string()
            }
            ErrorKind::PermissionDenied => {
                "Sem permissão para ler o arquivo informado (IMP-01).".to_string()
            }
            _ => format!("Não foi possível acessar a planilha informada: {err}"),
        })?;
        if is_symlink_or_reparse(&meta) || !meta.file_type().is_file() {
            return Err(
                "Selecione um arquivo regular CSV ou XLSX (pastas e atalhos/symlinks não são permitidos · IMP-01)."
                    .to_string(),
            );
        }

        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase());
        match ext.as_deref() {
            Some("xlsx") => grade_xlsx::open_xlsx(path).map_err(|err| format_xlsx_error(&err)),
            Some("csv") => read_validated_csv(path, &meta),
            _ => Err(
                "Formato não suportado. Escolha uma planilha CSV (.csv) ou Excel (.xlsx) (IMP-01)."
                    .to_string(),
            ),
        }
    }

    fn commit_project_import(
        &mut self,
        project_id: &ProjectId,
        session: &ImportSession,
        policy: Option<ImportConflictPolicy>,
        query: &str,
    ) -> Result<(OpenedProjectBundle, ImportOutcome, WorkspaceSnapshot), ImportCommitFailure> {
        let catalog = self
            .store
            .global()
            .load_catalog()
            .map_err(|err| ImportCommitFailure {
                message: format!("Falha ao carregar catálogo compartilhado: {err}"),
                refreshed_record_count: None,
            })?;
        let (mut project, approvals) =
            self.store
                .open_project(project_id)
                .map_err(|err| ImportCommitFailure {
                    message: format!("Falha ao abrir projeto para aplicar importação: {err}"),
                    refreshed_record_count: None,
                })?;
        let existing_count = project.record_count();
        let outcome = project
            .apply_import(&catalog, session, policy)
            .map_err(|err| ImportCommitFailure {
                message: format_import_error(&err),
                refreshed_record_count: matches!(err, ImportError::ExistingRecordsRequireDecision)
                    .then_some(existing_count),
            })?;
        if !outcome.cancelled {
            self.store
                .save_project(&project, &approvals)
                .map_err(|err| ImportCommitFailure {
                    message: format!("Falha ao salvar registros importados no projeto: {err}"),
                    refreshed_record_count: None,
                })?;
        }
        let opened = self.build_opened_bundle(project, &catalog);
        let snapshot = self
            .load_snapshot(query)
            .map_err(|msg| ImportCommitFailure {
                message: msg,
                refreshed_record_count: None,
            })?;
        Ok((opened, outcome, snapshot))
    }

    fn add_project_garment(
        &mut self,
        project_id: &ProjectId,
        garment_id: &GarmentId,
        query: &str,
    ) -> Result<(OpenedProjectBundle, WorkspaceSnapshot), String> {
        let opened = self.mutate_project(project_id, |project, catalog| {
            project
                .add_garment(catalog, garment_id)
                .map_err(|err| format_garment_selection_error(&err))
        })?;
        let snapshot = self.load_snapshot(query)?;
        Ok((opened.1, snapshot))
    }

    fn remove_project_garment(
        &mut self,
        project_id: &ProjectId,
        garment_id: &GarmentId,
        query: &str,
    ) -> Result<(usize, OpenedProjectBundle, WorkspaceSnapshot), String> {
        let (preserved, opened) = self.mutate_project(project_id, |project, catalog| {
            let confirmation = project
                .request_remove_garment(catalog, garment_id)
                .map_err(|err| format_record_error(&err))?;
            project
                .confirm_remove_garment(catalog, confirmation)
                .map_err(|err| format_record_error(&err))
        })?;
        let snapshot = self.load_snapshot(query)?;
        Ok((preserved, opened, snapshot))
    }

    fn add_project_variation(
        &mut self,
        project_id: &ProjectId,
        garment_id: &GarmentId,
        name: &str,
    ) -> Result<(VariationId, OpenedProjectBundle), String> {
        self.mutate_project(project_id, |project, _catalog| {
            project
                .add_variation(garment_id, name)
                .map_err(|err| format_record_error(&err))
        })
    }

    fn add_and_assign_project_variation(
        &mut self,
        project_id: &ProjectId,
        garment_id: &GarmentId,
        record_id: &RecordId,
        name: &str,
    ) -> Result<(VariationId, OpenedProjectBundle), String> {
        self.mutate_project(project_id, |project, _catalog| {
            let variation_id = project
                .add_variation(garment_id, name)
                .map_err(|err| format_record_error(&err))?;
            project
                .set_record_variation(record_id, Some(&variation_id))
                .map_err(|err| format_record_error(&err))?;
            Ok(variation_id)
        })
    }

    fn delete_project_variation(
        &mut self,
        project_id: &ProjectId,
        garment_id: &GarmentId,
        variation_id: &VariationId,
    ) -> Result<OpenedProjectBundle, String> {
        let (_, opened) = self.mutate_project(project_id, |project, _catalog| {
            let confirmation = project
                .request_delete_variation(garment_id, variation_id)
                .map_err(|err| format_record_error(&err))?;
            project
                .confirm_delete_variation(confirmation)
                .map_err(|err| format_record_error(&err))?;
            Ok(())
        })?;
        Ok(opened)
    }

    fn add_project_record(
        &mut self,
        project_id: &ProjectId,
        garment_id: &GarmentId,
    ) -> Result<(RecordId, OpenedProjectBundle), String> {
        self.mutate_project(project_id, |project, catalog| {
            project
                .add_record(catalog, garment_id)
                .map_err(|err| format_record_error(&err))
        })
    }

    fn set_project_record_name(
        &mut self,
        project_id: &ProjectId,
        record_id: &RecordId,
        name: Option<String>,
    ) -> Result<OpenedProjectBundle, String> {
        let (_, opened) = self.mutate_project(project_id, |project, _catalog| {
            project
                .set_record_name(record_id, name)
                .map_err(|err| format_record_error(&err))
        })?;
        Ok(opened)
    }

    fn set_project_record_number(
        &mut self,
        project_id: &ProjectId,
        record_id: &RecordId,
        number: Option<String>,
    ) -> Result<OpenedProjectBundle, String> {
        let (_, opened) = self.mutate_project(project_id, |project, _catalog| {
            project
                .set_record_number(record_id, number)
                .map_err(|err| format_record_error(&err))
        })?;
        Ok(opened)
    }

    fn set_project_record_quantity(
        &mut self,
        project_id: &ProjectId,
        record_id: &RecordId,
        raw_quantity: &str,
    ) -> Result<OpenedProjectBundle, String> {
        let (_, opened) = self.mutate_project(project_id, |project, _catalog| {
            project
                .set_record_quantity(record_id, raw_quantity)
                .map(|_| ())
                .map_err(|err| format_record_error(&err))
        })?;
        Ok(opened)
    }

    fn set_project_record_group(
        &mut self,
        project_id: &ProjectId,
        record_id: &RecordId,
        group_id: &SizeGroupId,
    ) -> Result<(bool, OpenedProjectBundle), String> {
        self.mutate_project(project_id, |project, catalog| {
            project
                .set_record_group(catalog, record_id, group_id)
                .map_err(|err| format_record_error(&err))
        })
    }

    fn set_project_record_size(
        &mut self,
        project_id: &ProjectId,
        record_id: &RecordId,
        size_id: &SizeId,
    ) -> Result<OpenedProjectBundle, String> {
        let (_, opened) = self.mutate_project(project_id, |project, catalog| {
            project
                .set_record_size(catalog, record_id, size_id)
                .map_err(|err| format_record_error(&err))
        })?;
        Ok(opened)
    }

    fn set_project_record_variation(
        &mut self,
        project_id: &ProjectId,
        record_id: &RecordId,
        variation_id: Option<&VariationId>,
    ) -> Result<OpenedProjectBundle, String> {
        let (_, opened) = self.mutate_project(project_id, |project, _catalog| {
            project
                .set_record_variation(record_id, variation_id)
                .map_err(|err| format_record_error(&err))
        })?;
        Ok(opened)
    }

    fn delete_project_record(
        &mut self,
        project_id: &ProjectId,
        record_id: &RecordId,
    ) -> Result<OpenedProjectBundle, String> {
        let (_, opened) = self.mutate_project(project_id, |project, _catalog| {
            let confirmation = project
                .request_delete_record(record_id)
                .map_err(|err| format_record_error(&err))?;
            project
                .confirm_delete_record(confirmation)
                .map_err(|err| format_record_error(&err))?;
            Ok(())
        })?;
        Ok(opened)
    }

    fn associate_project_records_to_garment(
        &mut self,
        project_id: &ProjectId,
        record_ids: &[RecordId],
        target_garment: &GarmentId,
        add_garment_if_missing: bool,
        query: &str,
    ) -> Result<(usize, OpenedProjectBundle, WorkspaceSnapshot), String> {
        let (count, opened) = self.mutate_project(project_id, |project, catalog| {
            if add_garment_if_missing && !project.garments().contains(target_garment) {
                project
                    .add_garment(catalog, target_garment)
                    .map_err(|err| format_garment_selection_error(&err))?;
            }
            project
                .associate_records_to_garment(catalog, record_ids, target_garment)
                .map_err(|err| format_record_error(&err))
        })?;
        let snapshot = self.load_snapshot(query)?;
        Ok((count, opened, snapshot))
    }
}

impl SqliteWorkspacePort {
    fn mutate_project<T, F>(
        &mut self,
        project_id: &ProjectId,
        f: F,
    ) -> Result<(T, OpenedProjectBundle), String>
    where
        F: FnOnce(&mut Project, &Catalog) -> Result<T, String>,
    {
        let catalog = self
            .store
            .global()
            .load_catalog()
            .map_err(|err| format!("Falha ao carregar catálogo compartilhado: {err}"))?;
        let (mut project, approvals) = self
            .store
            .open_project(project_id)
            .map_err(|err| format!("Falha ao abrir projeto para salvar alteração: {err}"))?;
        let value = f(&mut project, &catalog)?;
        self.store
            .save_project(&project, &approvals)
            .map_err(|err| format!("Falha ao persistir alteração no projeto: {err}"))?;
        let opened = self.build_opened_bundle(project, &catalog);
        Ok((value, opened))
    }
}

fn read_validated_csv(path: &Path, meta: &fs::Metadata) -> Result<ImportSession, String> {
    if meta.len() == 0 {
        return Err(
            "O arquivo CSV está vazio e não possui linhas utilizáveis (IMP-01).".to_string(),
        );
    }
    if meta.len() > MAX_CSV_FILE_BYTES {
        return Err(format!(
            "O arquivo CSV excede o limite de segurança de {} MiB (IMP-01).",
            MAX_CSV_FILE_BYTES / (1024 * 1024),
        ));
    }

    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Prevent TOCTOU symlink swaps and non-blocking protection against FIFOs (A3).
        #[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "x86")))]
        const OPEN_FLAGS: i32 = 0x20000 | 0x800; // O_NOFOLLOW | O_NONBLOCK
        #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
        const OPEN_FLAGS: i32 = 0x10000 | 0x800; // O_NOFOLLOW | O_NONBLOCK
        #[cfg(target_os = "macos")]
        const OPEN_FLAGS: i32 = 0x0100 | 0x0004; // O_NOFOLLOW | O_NONBLOCK
        #[cfg(any(
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "x86", target_arch = "aarch64")
            ),
            target_os = "macos"
        ))]
        opts.custom_flags(OPEN_FLAGS);
    }
    let file = opts.open(path).map_err(|err| {
        #[cfg(unix)]
        if matches!(err.raw_os_error(), Some(40 | 62)) {
            return "Selecione um arquivo regular CSV ou XLSX (pastas e atalhos/symlinks não são permitidos · IMP-01)."
                .to_string();
        }
        format!("Não foi possível abrir o arquivo CSV: {err}")
    })?;
    let opened_meta = file
        .metadata()
        .map_err(|err| format!("Falha ao verificar metadados do arquivo CSV: {err}"))?;
    if is_symlink_or_reparse(&opened_meta) || !opened_meta.file_type().is_file() {
        return Err(
            "Selecione um arquivo regular CSV ou XLSX (pastas e atalhos/symlinks não são permitidos · IMP-01)."
                .to_string(),
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (meta.dev(), meta.ino()) != (opened_meta.dev(), opened_meta.ino()) {
            return Err(
                "O arquivo CSV foi substituído durante a leitura; tente carregar novamente (IMP-01)."
                    .to_string(),
            );
        }
    }
    if opened_meta.len() == 0 {
        return Err(
            "O arquivo CSV está vazio e não possui linhas utilizáveis (IMP-01).".to_string(),
        );
    }
    if opened_meta.len() > MAX_CSV_FILE_BYTES {
        return Err(format!(
            "O arquivo CSV excede o limite de segurança de {} MiB (IMP-01).",
            MAX_CSV_FILE_BYTES / (1024 * 1024),
        ));
    }

    let mut bytes = Vec::with_capacity(
        usize::try_from(opened_meta.len())
            .unwrap_or(65_536)
            .min(1024 * 1024),
    );
    file.take(MAX_CSV_FILE_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|err| format!("Falha durante a leitura do arquivo CSV: {err}"))?;
    if (bytes.len() as u64) > MAX_CSV_FILE_BYTES {
        return Err(format!(
            "O arquivo CSV excede o limite de segurança de {} MiB (IMP-01).",
            MAX_CSV_FILE_BYTES / (1024 * 1024),
        ));
    }
    let content = String::from_utf8(bytes).map_err(|_| {
        "O arquivo CSV precisa estar codificado em UTF-8 válido. Converta ou escolha outro arquivo (IMP-01)."
            .to_string()
    })?;
    let source_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("planilha.csv")
        .to_string();
    let session = SpreadsheetWorkbook::from_csv(source_name, &content)
        .map_err(|err| format_import_error(&err))?;
    if session.headers().len() > MAX_CSV_COLUMNS {
        return Err(format!(
            "O arquivo CSV excede o limite de segurança de {MAX_CSV_COLUMNS} colunas (IMP-01)."
        ));
    }
    if session.row_count() > MAX_CSV_ROWS {
        return Err(format!(
            "O arquivo CSV excede o limite de segurança de {MAX_CSV_ROWS} linhas (IMP-01)."
        ));
    }
    Ok(session)
}

pub(crate) fn catalog_error_message(err: &CatalogError) -> String {
    match err {
        CatalogError::EmptyName => "Informe um nome não vazio para continuar.".to_string(),
        CatalogError::DuplicateName => {
            "Já existe um item do mesmo tipo com esse nome no nível de destino.".to_string()
        }
        CatalogError::GarmentRequiresParentSection => {
            "Uma vestimenta precisa pertencer a uma seção pai (CAT-04 / CAT-06).".to_string()
        }
        CatalogError::UnknownParentSection | CatalogError::UnknownSection => {
            "A seção de destino não está mais disponível no catálogo.".to_string()
        }
        CatalogError::UnknownGarment => {
            "A vestimenta selecionada não está mais disponível no catálogo.".to_string()
        }
        CatalogError::CannotMoveIntoSelf => {
            "Não é possível mover uma seção para dentro de si mesma (CAT-06).".to_string()
        }
        CatalogError::CannotMoveIntoDescendant => {
            "Não é possível mover uma seção para dentro de uma subseção descendente (CAT-06)."
                .to_string()
        }
        CatalogError::SectionNotEmpty => {
            "Exclusão bloqueada: remova ou mova todas as subseções e vestimentas desta seção antes de excluí-la (CAT-07)."
                .to_string()
        }
        CatalogError::CannotDeleteLastGarment => {
            "Exclusão bloqueada: o catálogo precisa manter ao menos uma vestimenta cadastrada (CAT-07)."
                .to_string()
        }
        CatalogError::GarmentInUseInProject => {
            "Exclusão bloqueada: esta vestimenta está em uso em um ou mais projetos salvos. Retire-a dos projetos antes de excluir (CAT-07)."
                .to_string()
        }
        CatalogError::Representation(rep_err) => representation_error_message(rep_err.clone()),
        _ => "Não foi possível atualizar o catálogo compartilhado.".to_string(),
    }
}

fn resolve_default_data_dir() -> Result<PathBuf, String> {
    if let Some(custom) = std::env::var_os(GRADE_DATA_DIR_ENV)
        && !custom.is_empty()
    {
        let path = PathBuf::from(custom);
        if !path.is_absolute() {
            return Err(format!(
                "A variável {GRADE_DATA_DIR_ENV} exige caminho absoluto."
            ));
        }
        return Ok(path);
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA")
            && !local.is_empty()
        {
            let path = PathBuf::from(local);
            if path.is_absolute() {
                return Ok(path.join("Grade"));
            }
        }
        if let Some(profile) = std::env::var_os("USERPROFILE")
            && !profile.is_empty()
        {
            let path = PathBuf::from(profile);
            if path.is_absolute() {
                return Ok(path.join("AppData").join("Local").join("Grade"));
            }
        }
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME")
            && !home.is_empty()
        {
            let path = PathBuf::from(home);
            if path.is_absolute() {
                return Ok(path
                    .join("Library")
                    .join("Application Support")
                    .join("Grade"));
            }
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME")
            && !xdg.is_empty()
        {
            let path = PathBuf::from(xdg);
            if path.is_absolute() {
                return Ok(path.join("grade"));
            }
        }
        if let Some(home) = std::env::var_os("HOME")
            && !home.is_empty()
        {
            let path = PathBuf::from(home);
            if path.is_absolute() {
                return Ok(path.join(".local").join("share").join("grade"));
            }
        }
    }

    Err(format!(
        "Não foi possível determinar o diretório local de dados do Grade. Defina {GRADE_DATA_DIR_ENV} com um caminho absoluto."
    ))
}
