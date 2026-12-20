#![forbid(unsafe_code)]
//! Hexagonal persistence port and SQLite adapter wrapping `grade-store::WorkspaceStore` (`UI-03`).
//!
//! All SQLite I/O runs exclusively on the dedicated `grade-workspace-io` background thread (§7.3).
//! `grade-core` stays 100% pure, and `.slint` receives only validated display projections.

use std::collections::HashSet;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use grade_core::catalog::{Catalog, CatalogError, GarmentId, SectionId, normalize_search_key};
use grade_core::project::{EditorPreference, Project, ProjectDraft, ProjectId, ProjectSummary};
use grade_store::{ProjectIndexEntry, StoreError, WorkspaceStore};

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

/// Consistent snapshot of project cards, total persisted count, and authoritative shared catalog.
#[derive(Debug, Clone)]
pub struct WorkspaceSnapshot {
    pub projects: Vec<ProjectCardSummary>,
    pub total_project_count: usize,
    pub catalog: Catalog,
}

/// Complete domain summary returned when opening or creating a project.
#[derive(Debug, Clone)]
pub struct OpenedProjectBundle {
    pub project: Project,
    pub summary: ProjectSummary,
    pub garment_names: Vec<String>,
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

    fn summarize_entry(&self, entry: &ProjectIndexEntry, catalog: &Catalog) -> ProjectCardSummary {
        match self.store.open_project(&entry.project_id) {
            Ok((project, _approvals)) => {
                let summary = project.summary(catalog);
                ProjectCardSummary {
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
                }
            }
            Err(err) => ProjectCardSummary {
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
            },
        }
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
        OpenedProjectBundle {
            project,
            summary,
            garment_names,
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
        let matched_entries: Vec<ProjectIndexEntry> = if terms.is_empty() {
            all_entries
        } else {
            all_entries
                .into_iter()
                .filter(|entry| {
                    let name_key = normalize_search_key(&entry.display_name);
                    terms.iter().all(|term| name_key.contains(term))
                })
                .collect()
        };

        let projects = matched_entries
            .iter()
            .map(|entry| self.summarize_entry(entry, &catalog))
            .collect();

        Ok(WorkspaceSnapshot {
            projects,
            total_project_count,
            catalog,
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
            .map_err(|err| catalog_error_message(&err).to_string())?;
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
            .map_err(|err| catalog_error_message(&err).to_string())?;
        self.store
            .global_mut()
            .save_catalog(&catalog)
            .map_err(|err| format!("Falha ao salvar catálogo compartilhado: {err}"))?;
        let snapshot = self.load_snapshot(query)?;
        Ok((garment_id, snapshot))
    }
}

pub(crate) fn catalog_error_message(err: &CatalogError) -> &'static str {
    match err {
        CatalogError::EmptyName => "Informe um nome não vazio para continuar.",
        CatalogError::DuplicateName => "Já existe um item com esse nome neste nível do catálogo.",
        CatalogError::GarmentRequiresParentSection => {
            "Entre em uma seção antes de cadastrar uma vestimenta (CAT-04)."
        }
        CatalogError::UnknownParentSection | CatalogError::UnknownSection => {
            "A seção de destino não está mais disponível no catálogo."
        }
        _ => "Não foi possível atualizar o catálogo compartilhado.",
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
