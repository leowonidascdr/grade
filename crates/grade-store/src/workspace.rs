//! Unified local workspace manager coordinating the global store (`global.sqlite`), individual
//! per-project databases (`projects/<project_id>.sqlite`), and co-located batch checkpoint stores
//! (`D01`, `ADR-0003`, tech spec §6).

use std::fs;
use std::path::{Path, PathBuf};

use grade_batch_store::BatchStore;
use grade_core::approval::ApprovalBook;
use grade_core::art::PieceId;
use grade_core::bindings::MasterRelinkOutcome;
use grade_core::catalog::GarmentId;
use grade_core::project::{Project, ProjectId};

use crate::{GlobalStore, ProjectIndexEntry, ProjectStore, StoreError, security};

/// High-level coordinator over a Grade local data directory:
/// - `<root>/global.sqlite`: settings, shared catalog, reusable model library, project index
/// - `<root>/projects/<project_id>.sqlite`: per-project state, preview approvals, and batch jobs
pub struct WorkspaceStore {
    root_dir: PathBuf,
    projects_dir: PathBuf,
    global: GlobalStore,
}

impl WorkspaceStore {
    /// Opens or initializes a local Grade workspace at `root_dir`.
    ///
    /// Rejects symlinks, NTFS junctions/reparse points, and traversal segments on `root_dir` and
    /// its `projects/` subdirectory.
    pub fn open(root_dir: impl AsRef<Path>) -> Result<Self, StoreError> {
        let (root_dir, projects_dir) = security::prepare_workspace_dir(root_dir.as_ref())?;
        let global = GlobalStore::open(root_dir.join("global.sqlite"))?;
        Ok(Self {
            root_dir,
            projects_dir,
            global,
        })
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    pub fn projects_dir(&self) -> &Path {
        &self.projects_dir
    }

    pub fn global(&self) -> &GlobalStore {
        &self.global
    }

    pub fn global_mut(&mut self) -> &mut GlobalStore {
        &mut self.global
    }

    /// Creates a new persisted project at `projects/<project_id>.sqlite`, registers it in the
    /// global index, and records its referenced model revisions (`D01` Option 1 guard).
    pub fn create_project(&mut self, project: &Project) -> Result<ProjectIndexEntry, StoreError> {
        let validated = Project::restore(project.snapshot())?;
        let db_filename = format!("{}.sqlite", validated.id().as_str());
        security::validate_db_filename(&db_filename)?;

        if self.global.project_index_entry(validated.id())?.is_some() {
            return Err(StoreError::DuplicateProject(validated.id().clone()));
        }
        if let Some(owner) = self.global.db_filename_in_use(&db_filename)? {
            return Err(StoreError::InvalidInput(format!(
                "database filename '{db_filename}' collides (case-insensitively) with project '{}'",
                owner.as_str()
            )));
        }

        let referenced = validated.referenced_model_revisions();
        self.global.validate_revisions_exist(&referenced)?;

        security::verify_no_symlink_or_reparse_in_prefixes(&self.projects_dir)?;
        let db_path = self.projects_dir.join(&db_filename);
        match fs::symlink_metadata(&db_path) {
            Ok(meta) if security::is_symlink_or_reparse(&meta) => {
                return Err(StoreError::PathSecurity(format!(
                    "refusing symlink or reparse point at new project database path '{}'",
                    db_path.display()
                )));
            }
            Ok(_) => {
                return Err(StoreError::TargetAlreadyExists(
                    db_path.display().to_string(),
                ));
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(StoreError::Io(err)),
        }

        let entry = ProjectIndexEntry {
            project_id: validated.id().clone(),
            display_name: validated.name().to_owned(),
            client_reference: validated.client_reference().map(ToOwned::to_owned),
            description: validated.description().map(ToOwned::to_owned),
            editor_preference: validated.editor_preference(),
            db_filename,
        };

        let mut store = match ProjectStore::open(&db_path) {
            Ok(s) => s,
            Err(err) => {
                // Only clean up if `open` managed to create a brand-new regular file before failing.
                if fs::symlink_metadata(&db_path)
                    .is_ok_and(|m| !security::is_symlink_or_reparse(&m) && m.is_file())
                {
                    let _ = security::safe_remove_db_and_sidecars(&db_path);
                }
                return Err(err);
            }
        };
        if let Err(err) = store.save_project(&validated) {
            drop(store);
            let _ = security::safe_remove_db_and_sidecars(&db_path);
            return Err(err);
        }
        drop(store);

        if let Err(err) = self
            .global
            .register_project_with_references(&entry, &referenced)
        {
            let _ = security::safe_remove_db_and_sidecars(&db_path);
            return Err(err);
        }

        Ok(entry)
    }

    /// Opens the verified [`ProjectStore`] for `project_id`, rejecting missing projects, missing
    /// database files (without creating empty files on disk), or externally swapped database files.
    pub fn open_project_store(&self, project_id: &ProjectId) -> Result<ProjectStore, StoreError> {
        let entry = self
            .global
            .project_index_entry(project_id)?
            .ok_or_else(|| StoreError::ProjectNotFound(project_id.clone()))?;
        security::verify_no_symlink_or_reparse_in_prefixes(&self.projects_dir)?;
        let db_path = self.projects_dir.join(&entry.db_filename);
        match fs::symlink_metadata(&db_path) {
            Ok(meta) if security::is_symlink_or_reparse(&meta) || !meta.is_file() => {
                return Err(StoreError::PathSecurity(format!(
                    "project database '{}' is a symlink/reparse point or not a regular file",
                    db_path.display()
                )));
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(StoreError::CorruptedStore(format!(
                    "registered project '{}' database file '{}' is missing on disk",
                    project_id.as_str(),
                    db_path.display()
                )));
            }
            Err(err) => return Err(StoreError::Io(err)),
        }

        let store = ProjectStore::open(&db_path)?;
        let Some(stored_id) = store.stored_project_id()? else {
            return Err(StoreError::EmptyProjectStore);
        };
        if &stored_id != project_id {
            return Err(StoreError::ProjectIdentityMismatch {
                expected: project_id.clone(),
                found: stored_id,
            });
        }
        Ok(store)
    }

    /// Opens a saved project and its preview approvals after verifying project identity.
    pub fn open_project(
        &self,
        project_id: &ProjectId,
    ) -> Result<(Project, ApprovalBook), StoreError> {
        let store = self.open_project_store(project_id)?;
        let project = store.load_project()?;
        if project.id() != project_id {
            return Err(StoreError::ProjectIdentityMismatch {
                expected: project_id.clone(),
                found: project.id().clone(),
            });
        }
        let approvals = store.load_approvals()?;
        Ok((project, approvals))
    }

    /// Opens the co-located [`BatchStore`] inside `project_id`'s individual SQLite database.
    pub fn open_project_batch_store(
        &self,
        project_id: &ProjectId,
    ) -> Result<BatchStore, StoreError> {
        let store = self.open_project_store(project_id)?;
        store.open_batch_store()
    }

    /// Saves updated project state and approvals atomically, synchronizing metadata and model
    /// revision usage in the global store (`D01` Option 1 guard).
    ///
    /// Fail-safe ordering: newly referenced model revisions are locked in `global.sqlite` BEFORE
    /// committing `projects/<project_id>.sqlite`, so a concurrent revision deletion or crash
    /// mid-save can never expose an actively referenced revision to manual deletion.
    pub fn save_project(
        &mut self,
        project: &Project,
        approvals: &ApprovalBook,
    ) -> Result<(), StoreError> {
        let validated = Project::restore(project.snapshot())?;
        let validated_book = ApprovalBook::restore(approvals.snapshot())?;
        for entry in &validated_book.snapshot().entries {
            if &entry.evidence.project_id != validated.id() {
                return Err(StoreError::ProjectIdentityMismatch {
                    expected: validated.id().clone(),
                    found: entry.evidence.project_id.clone(),
                });
            }
        }
        let existing = self
            .global
            .project_index_entry(validated.id())?
            .ok_or_else(|| StoreError::ProjectNotFound(validated.id().clone()))?;

        let referenced = validated.referenced_model_revisions();
        // Phase 1: protect union of existing + newly referenced model revisions before writing DB.
        self.global
            .add_project_model_references(validated.id(), &referenced)?;

        // Phase 2: commit full project state + approvals atomically inside the project DB.
        let mut store = self.open_project_store(validated.id())?;
        store.save_project_and_approvals(&validated, &validated_book)?;
        drop(store);

        // Phase 3: update global metadata and prune any revisions no longer referenced.
        let updated_entry = ProjectIndexEntry {
            project_id: existing.project_id,
            display_name: validated.name().to_owned(),
            client_reference: validated.client_reference().map(ToOwned::to_owned),
            description: validated.description().map(ToOwned::to_owned),
            editor_preference: validated.editor_preference(),
            db_filename: existing.db_filename,
        };
        self.global
            .update_project_metadata_and_references(&updated_entry, &referenced)?;
        Ok(())
    }

    /// Renames a saved project's display name in BOTH its individual database and the global index
    /// WITHOUT renaming or moving `projects/<project_id>.sqlite` (`PRJ-01`, `D01`).
    pub fn rename_project(
        &mut self,
        project_id: &ProjectId,
        new_display_name: &str,
    ) -> Result<ProjectIndexEntry, StoreError> {
        let trimmed = new_display_name.trim();
        if trimmed.is_empty() {
            return Err(StoreError::InvalidInput(
                "project display_name cannot be blank".to_string(),
            ));
        }
        let existing = self
            .global
            .project_index_entry(project_id)?
            .ok_or_else(|| StoreError::ProjectNotFound(project_id.clone()))?;

        let mut store = self.open_project_store(project_id)?;
        store.rename_project(trimmed)?;
        if let Err(err) = self.global.rename_project(project_id, trimmed) {
            let _ = store.rename_project(&existing.display_name);
            return Err(err);
        }

        Ok(ProjectIndexEntry {
            display_name: trimmed.to_owned(),
            ..existing
        })
    }

    /// Relinks a moved or missing master artwork file for one piece of `project_id` strictly by
    /// real content SHA-256 on disk, persisting the result durably (`MOD-04`, `D01`).
    pub fn relink_project_master_file(
        &mut self,
        project_id: &ProjectId,
        garment_id: &GarmentId,
        piece_id: PieceId,
        candidate_path: impl AsRef<Path>,
    ) -> Result<MasterRelinkOutcome, StoreError> {
        let mut store = self.open_project_store(project_id)?;
        store.relink_piece_master_on_disk(garment_id, piece_id, candidate_path)
    }

    /// Deletes a saved project: verifies directory, database, and sidecar safety FIRST, stages
    /// file removal before touching `global.sqlite` (so symlink attacks or Windows open-handle
    /// locks never unregister metadata or drop `D01` model locks), then unregisters and cleans up.
    pub fn delete_project(&mut self, project_id: &ProjectId) -> Result<(), StoreError> {
        let entry = self
            .global
            .project_index_entry(project_id)?
            .ok_or_else(|| StoreError::ProjectNotFound(project_id.clone()))?;
        security::validate_db_filename(&entry.db_filename)?;
        let db_path = self.projects_dir.join(&entry.db_filename);

        // Verify directory chain, target DB, and all SQLite sidecars are safe BEFORE unregistering.
        security::verify_removable_db_and_sidecars(&db_path)?;

        // Stage the DB file to a sibling tombstone before mutating global.sqlite so locked files
        // on Windows fail cleanly without losing project_index or releasing model revision guards.
        let staged_tombstone = match fs::symlink_metadata(&db_path) {
            Ok(_) => {
                let tombstone = security::allocate_sibling_delete_marker(&db_path)?;
                fs::rename(&db_path, &tombstone)?;
                Some(tombstone)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(err) => return Err(StoreError::Io(err)),
        };

        if let Err(err) = self.global.unregister_project(project_id) {
            if let Some(ref tombstone) = staged_tombstone {
                let _ = fs::rename(tombstone, &db_path);
            }
            return Err(err);
        }

        if let Some(ref tombstone) = staged_tombstone {
            security::safe_remove_db_and_sidecars(tombstone)?;
        }
        // Clean up any leftover sidecars belonging to the original db_path.
        security::safe_remove_db_and_sidecars(&db_path)?;
        Ok(())
    }
}
