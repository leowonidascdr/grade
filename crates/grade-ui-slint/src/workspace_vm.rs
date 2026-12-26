#![forbid(unsafe_code)]
//! Off-UI-thread coordinator and ViewModel for `UI-03` (Projects screen, New Project dialog,
//! shared catalog browsing & contextual creation, safe rename/delete, and live `PRJ-03` stage lock).
//!
//! Hexagonal & concurrency guarantees (§7):
//! - All `WorkspaceStore` SQLite operations execute exclusively on the dedicated
//!   `grade-workspace-io` background worker thread.
//! - Catalog contextual mutations (`CAT-04`) and project ID allocation (`PRJ-02`) execute
//!   atomically against the authoritative SQLite store on the worker thread (zero optimistic
//!   full-catalog overwrites and zero premature UI-thread sequence allocation).
//! - Generation counters, in-flight mutation guards, search coalescing, `catch_unwind` panic
//!   isolation, and automatic `Drop` worker shutdown prevent races, deadlocks, and temp leaks.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use grade_core::catalog::{
    Catalog, CatalogImage, GarmentCreationDraft, GarmentEditDraft, GarmentId, SectionCreationDraft,
    SectionEditDraft, SectionId,
};
use grade_core::import::{ColumnTarget, ImportConflictPolicy, ImportOutcome};
use grade_core::project::{EditorPreference, ProjectDraft, ProjectId};
use slint::{ComponentHandle, Model, ModelRc, VecModel};

use crate::catalog_icons::{DecodedThumbnail, project_representation_cached};
use crate::catalog_vm::{
    CatalogDeleteTarget, CatalogDraftState, CatalogUiState, evaluate_delete_guard,
    move_tree_search_highlight_in_place, project_catalog_view, project_draft_panel,
    project_tree_search, propose_draft_parent,
};
use crate::editor_port::sanitize_metadata_field;
use crate::import_vm::{
    ImportPreviewSnapshot, ImportWizardUiState, PendingTargetMove, WorkerImportSession,
    code_to_target, column_display_label, project_demand_rows, project_import_wizard,
};
use crate::shell_vm::{
    TECHNICAL_STAGE_LOCK_NO_PROJECT_REASON, TECHNICAL_STAGE_LOCK_REASON, any_modal_open,
    apply_stage_copy, apply_utility_copy, clear_notice,
};
use crate::workspace_port::{
    ImportCommitFailure, OpenedProjectBundle, ProjectCardSummary, WorkspacePersistencePort,
    WorkspaceSnapshot,
};
use crate::{
    ActiveStage, AppBridge, DemandSummaryRow, DraftGarmentItem, DraftSectionItem, MainWindow,
    ProjectListItem, SelectedGarmentPill, StatusPopoverKind, UtilityView,
};

enum WorkspaceCommand {
    LoadSnapshot {
        query: String,
    },
    CreateProject {
        draft: ProjectDraft,
        dialog_gen: u64,
        query: String,
    },
    OpenProject {
        project_id: ProjectId,
        open_gen: u64,
        query: String,
    },
    RenameProject {
        project_id: ProjectId,
        new_name: String,
        dialog_gen: u64,
        query: String,
    },
    DeleteProject {
        project_id: ProjectId,
        dialog_gen: u64,
        query: String,
    },
    CreateCatalogSection {
        parent: Option<SectionId>,
        name: String,
        dialog_gen: u64,
        query: String,
    },
    CreateCatalogGarment {
        parent: SectionId,
        name: String,
        dialog_gen: u64,
        query: String,
    },
    CreateCatalogSectionDraft {
        draft: SectionCreationDraft,
        draft_gen: u64,
        query: String,
    },
    CreateCatalogGarmentDraft {
        draft: GarmentCreationDraft,
        draft_gen: u64,
        query: String,
    },
    SaveCatalogSectionEdit {
        draft: SectionEditDraft,
        draft_gen: u64,
        query: String,
    },
    SaveCatalogGarmentEdit {
        draft: GarmentEditDraft,
        draft_gen: u64,
        query: String,
    },
    DeleteCatalogSection {
        section_id: SectionId,
        delete_gen: u64,
        query: String,
    },
    DeleteCatalogGarment {
        garment_id: GarmentId,
        delete_gen: u64,
        query: String,
    },
    LoadCatalogImage {
        path: PathBuf,
        draft_gen: u64,
    },
    LoadSpreadsheetFile {
        path: PathBuf,
        dialog_gen: u64,
    },
    SelectImportSheet {
        sheet_index: usize,
        dialog_gen: u64,
    },
    SetImportColumnTarget {
        column_index: usize,
        target: ColumnTarget,
        dialog_gen: u64,
    },
    MoveImportColumnTarget {
        from_column: usize,
        to_column: usize,
        target: ColumnTarget,
        dialog_gen: u64,
    },
    CommitProjectImport {
        project_id: ProjectId,
        policy: Option<ImportConflictPolicy>,
        dialog_gen: u64,
        query: String,
    },
    DiscardImportSession,
}

enum WorkspaceEvent {
    SnapshotLoaded {
        query: String,
        outcome: Result<WorkspaceSnapshot, String>,
    },
    ProjectCreated {
        dialog_gen: u64,
        query: String,
        outcome: Result<(OpenedProjectBundle, WorkspaceSnapshot), String>,
    },
    ProjectOpened {
        open_gen: u64,
        query: String,
        outcome: Result<(OpenedProjectBundle, WorkspaceSnapshot), String>,
    },
    ProjectRenamed {
        project_id: ProjectId,
        dialog_gen: u64,
        query: String,
        outcome: Result<(String, WorkspaceSnapshot), String>,
    },
    ProjectDeleted {
        project_id: ProjectId,
        dialog_gen: u64,
        query: String,
        outcome: Result<WorkspaceSnapshot, String>,
    },
    CatalogSectionCreated {
        dialog_gen: u64,
        query: String,
        outcome: Result<(SectionId, WorkspaceSnapshot), String>,
    },
    CatalogGarmentCreated {
        dialog_gen: u64,
        query: String,
        outcome: Result<(GarmentId, WorkspaceSnapshot), String>,
    },
    CatalogDraftSaved {
        draft_gen: u64,
        query: String,
        outcome: Result<WorkspaceSnapshot, String>,
    },
    CatalogItemDeleted {
        delete_gen: u64,
        query: String,
        outcome: Result<WorkspaceSnapshot, String>,
    },
    CatalogImageLoaded {
        draft_gen: u64,
        outcome: Result<(CatalogImage, DecodedThumbnail), String>,
    },
    ImportPreviewUpdated {
        dialog_gen: u64,
        advance_to_step2: bool,
        outcome: Result<ImportPreviewSnapshot, String>,
    },
    ProjectImportCommitted {
        dialog_gen: u64,
        query: String,
        outcome:
            Result<(OpenedProjectBundle, ImportOutcome, WorkspaceSnapshot), ImportCommitFailure>,
    },
    ImportSessionDiscarded,
}

struct SharedWorkspaceRuntime {
    queue: VecDeque<WorkspaceCommand>,
    running: bool,
    shutdown: bool,
    inbox: VecDeque<WorkspaceEvent>,
    /// Shared monotonic generation for `ImportWizardDialog` so superseded commits never run (C1).
    import_dialog_gen: Arc<AtomicU64>,
}

struct WorkspaceWorkerGuard {
    shared: Arc<(Mutex<SharedWorkspaceRuntime>, Condvar)>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl WorkspaceWorkerGuard {
    fn shutdown(&self) {
        let (lock, cvar) = &*self.shared;
        {
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            guard.shutdown = true;
            guard.queue.clear();
            cvar.notify_all();
        }
        if let Ok(mut slot) = self.worker.lock()
            && let Some(handle) = slot.take()
        {
            let _ = handle.join();
        }
    }
}

impl Drop for WorkspaceWorkerGuard {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// UI-thread cache holding pure `grade-core` structures for interactive draft editing
/// without performing any disk I/O on the UI thread.
struct UiWorkspaceState {
    catalog: Catalog,
    catalog_ui: CatalogUiState,
    draft: ProjectDraft,
    draft_section_stack: Vec<SectionId>,
    active_project_id: Option<ProjectId>,
    active_project_name: String,
    active_project_garment_ids: Vec<GarmentId>,
    active_project_record_count: usize,
    import_ui: ImportWizardUiState,
    active_query: String,
    rename_target_id: Option<ProjectId>,
    delete_target_id: Option<ProjectId>,
    in_flight_mutation: bool,
    new_dialog_gen: u64,
    rename_dialog_gen: u64,
    delete_dialog_gen: u64,
    open_gen: u64,
}

impl Default for UiWorkspaceState {
    fn default() -> Self {
        Self {
            catalog: Catalog::empty(),
            catalog_ui: CatalogUiState::default(),
            draft: ProjectDraft::new(""),
            draft_section_stack: Vec::new(),
            active_project_id: None,
            active_project_name: String::new(),
            active_project_garment_ids: Vec::new(),
            active_project_record_count: 0,
            import_ui: ImportWizardUiState::default(),
            active_query: String::new(),
            rename_target_id: None,
            delete_target_id: None,
            in_flight_mutation: false,
            new_dialog_gen: 0,
            rename_dialog_gen: 0,
            delete_dialog_gen: 0,
            open_gen: 0,
        }
    }
}

/// Handle to the background SQLite workspace worker thread.
///
/// The underlying worker is joined automatically when both this handle and `MainWindow` drop,
/// and [`Self::shutdown`] can also be invoked explicitly at any time (idempotent).
#[derive(Clone)]
pub struct WorkspaceControllerHandle {
    guard: Arc<WorkspaceWorkerGuard>,
    ui_state: Rc<RefCell<UiWorkspaceState>>,
}

impl WorkspaceControllerHandle {
    /// Waits until all queued background workspace commands complete and applies resulting events
    /// onto `window`. Intended for deterministic headless tests without an active GUI event loop.
    ///
    /// # Panics
    ///
    /// Panics if the background worker does not settle within `timeout`.
    pub fn wait_until_idle(&self, window: &MainWindow, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        let (lock, cvar) = &*self.guard.shared;
        loop {
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            while guard.running || !guard.queue.is_empty() {
                let now = Instant::now();
                assert!(
                    now < deadline,
                    "workspace background worker did not become idle within {timeout:?}"
                );
                let remaining = deadline.saturating_duration_since(now);
                let (next_guard, wait_res) = cvar
                    .wait_timeout(guard, remaining)
                    .unwrap_or_else(|e| e.into_inner());
                guard = next_guard;
                if wait_res.timed_out() && (guard.running || !guard.queue.is_empty()) {
                    panic!("workspace background worker timed out waiting for idle");
                }
            }
            drop(guard);

            drain_events_onto_window(window, &self.guard.shared, &self.ui_state);

            // Draining an event with a stale search query may enqueue one follow-up LoadSnapshot;
            // loop until both queue and inbox have completely settled.
            let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            if !guard.running && guard.queue.is_empty() && guard.inbox.is_empty() {
                break;
            }
        }
    }

    /// Signals the background SQLite worker thread to exit cleanly and joins it before process exit.
    pub fn shutdown(&self) {
        self.guard.shutdown();
    }
}

/// Wires `UI-03` Projects screen, New Project dialog, Rename/Delete dialogs, and `PRJ-03` stage lock
/// to a dedicated background worker thread owning `port`.
///
/// # Panics
///
/// Panics if the OS refuses to spawn the background workspace I/O thread.
pub fn bind_workspace_callbacks(
    window: &MainWindow,
    mut port: Box<dyn WorkspacePersistencePort>,
) -> WorkspaceControllerHandle {
    let import_dialog_gen = Arc::new(AtomicU64::new(0));
    let shared = Arc::new((
        Mutex::new(SharedWorkspaceRuntime {
            queue: VecDeque::new(),
            running: false,
            shutdown: false,
            inbox: VecDeque::new(),
            import_dialog_gen: Arc::clone(&import_dialog_gen),
        }),
        Condvar::new(),
    ));
    let ui_state = Rc::new(RefCell::new(UiWorkspaceState::default()));

    let worker_shared = Arc::clone(&shared);

    let ui_state_for_loop = Rc::clone(&ui_state);
    let drain_trigger: Arc<dyn Fn() + Send + Sync> = {
        let slot_id = register_ui_state_slot(ui_state_for_loop);
        let shared_clone = Arc::clone(&shared);
        let weak_clone = window.as_weak();
        Arc::new(move || {
            let shared_inner = Arc::clone(&shared_clone);
            let weak_inner = weak_clone.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(window) = weak_inner.upgrade()
                    && let Some(state) = lookup_ui_state_slot(slot_id)
                {
                    drain_events_onto_window(&window, &shared_inner, &state);
                }
            });
        })
    };

    let trigger_for_worker = Arc::clone(&drain_trigger);
    let join_handle = thread::Builder::new()
        .name("grade-workspace-io".to_string())
        .spawn(move || {
            let mut worker_import: Option<WorkerImportSession> = None;
            let mut worker_catalog = Catalog::empty();
            loop {
                let cmd = {
                    let (lock, cvar) = &*worker_shared;
                    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                    while guard.queue.is_empty() && !guard.shutdown {
                        guard = cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
                    }
                    if guard.shutdown {
                        break;
                    }
                    let cmd = guard.queue.pop_front().expect("queue checked non-empty");
                    guard.running = true;
                    cmd
                };

                let event = execute_workspace_command(
                    port.as_mut(),
                    &mut worker_import,
                    &mut worker_catalog,
                    &import_dialog_gen,
                    cmd,
                );
                publish_workspace_event(event, &worker_shared, &trigger_for_worker);
            }
        })
        .expect("spawn grade-workspace-io worker thread");

    let worker_guard = Arc::new(WorkspaceWorkerGuard {
        shared: Arc::clone(&shared),
        worker: Mutex::new(Some(join_handle)),
    });

    // Initialize clean default state and trigger initial background snapshot load.
    {
        let bridge = window.global::<AppBridge>();
        bridge.set_has_active_project(false);
        bridge.set_active_project_name("Nenhum projeto aberto".into());
        bridge.set_technical_stages_unlocked(false);
        bridge.set_technical_stage_lock_reason(TECHNICAL_STAGE_LOCK_NO_PROJECT_REASON.into());
        bridge.set_projects_search_active(false);
        bridge.set_projects_busy(true);
    }
    enqueue_load_snapshot(&shared, String::new());

    // Search projects by name (PRJ-01) — holds `worker_guard` clone so dropping MainWindow
    // joins the worker thread and deletes any ephemeral workspace directory even if caller
    // discarded `WorkspaceControllerHandle`.
    {
        let weak = window.as_weak();
        let guard_ref = Arc::clone(&worker_guard);
        let state = Rc::clone(&ui_state);
        window
            .global::<AppBridge>()
            .on_request_search_projects(move |query| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let raw = query.to_string();
                let trimmed = raw.trim().to_string();
                bridge.set_projects_search_query(query);
                bridge.set_projects_search_active(!trimmed.is_empty());
                bridge.set_projects_error("".into());
                bridge.set_projects_busy(true);
                state.borrow_mut().active_query.clone_from(&trimmed);
                enqueue_load_snapshot(&guard_ref.shared, trimmed);
            });
    }

    // Clear search (PRJ-01) + recover focus after unmounting the Clear button
    {
        let weak = window.as_weak();
        let shared = Arc::clone(&shared);
        let state = Rc::clone(&ui_state);
        window
            .global::<AppBridge>()
            .on_request_clear_project_search(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                bridge.set_projects_search_query("".into());
                bridge.set_projects_search_active(false);
                bridge.set_projects_error("".into());
                bridge.set_projects_busy(true);
                state.borrow_mut().active_query.clear();
                enqueue_load_snapshot(&shared, String::new());
                window.invoke_restore_window_focus();
            });
    }

    // Retry loading projects after an explicit workspace I/O failure (M5)
    {
        let weak = window.as_weak();
        let shared = Arc::clone(&shared);
        let state = Rc::clone(&ui_state);
        window
            .global::<AppBridge>()
            .on_request_retry_load_projects(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                bridge.set_projects_error("".into());
                bridge.set_projects_busy(true);
                let query = state.borrow().active_query.clone();
                enqueue_load_snapshot(&shared, query);
            });
    }

    // Open saved project (PRJ-01 / PRJ-03)
    {
        let weak = window.as_weak();
        let shared = Arc::clone(&shared);
        let state = Rc::clone(&ui_state);
        window
            .global::<AppBridge>()
            .on_request_open_project(move |project_id_str| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let (open_gen, query) = {
                    let mut st = state.borrow_mut();
                    if st.in_flight_mutation {
                        return;
                    }
                    st.in_flight_mutation = true;
                    st.open_gen = st.open_gen.wrapping_add(1);
                    (st.open_gen, st.active_query.clone())
                };
                let bridge = window.global::<AppBridge>();
                bridge.set_projects_error("".into());
                bridge.set_projects_busy(true);
                enqueue_workspace_command(
                    &shared,
                    WorkspaceCommand::OpenProject {
                        project_id: ProjectId::new(project_id_str.to_string()),
                        open_gen,
                        query,
                    },
                );
            });
    }

    // Open New Project dialog (PRJ-02 / U01)
    {
        let weak = window.as_weak();
        let state = Rc::clone(&ui_state);
        window
            .global::<AppBridge>()
            .on_request_open_new_project_dialog(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                if any_modal_open(&bridge) {
                    return;
                }
                bridge.set_status_popover(StatusPopoverKind::None);
                {
                    let mut st = state.borrow_mut();
                    st.new_dialog_gen = st.new_dialog_gen.wrapping_add(1);
                    st.draft = ProjectDraft::new("");
                    st.draft_section_stack.clear();
                }
                bridge.set_new_project_name("".into());
                bridge.set_new_project_client("".into());
                bridge.set_new_project_description("".into());
                bridge.set_new_project_editor_index(0);
                bridge.set_new_project_error("".into());
                bridge.set_contextual_item_name("".into());
                bridge.set_contextual_item_error("".into());
                bridge.set_draft_catalog_notice("".into());
                project_draft_catalog_view(&bridge, &state.borrow());
                bridge.set_new_project_dialog_open(true);
            });
    }

    // Close New Project dialog (Cancel invalidates pending generation and discards draft)
    {
        let weak = window.as_weak();
        let state = Rc::clone(&ui_state);
        window
            .global::<AppBridge>()
            .on_request_close_new_project_dialog(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                {
                    let mut st = state.borrow_mut();
                    st.new_dialog_gen = st.new_dialog_gen.wrapping_add(1);
                    st.draft = ProjectDraft::new("");
                    st.draft_section_stack.clear();
                }
                bridge.set_new_project_dialog_open(false);
                bridge.set_new_project_error("".into());
                bridge.set_contextual_item_error("".into());
                bridge.set_draft_catalog_notice("".into());
                window.invoke_restore_window_focus();
            });
    }

    // Clear inline New Project error on edit (M1)
    {
        let weak = window.as_weak();
        window
            .global::<AppBridge>()
            .on_request_clear_new_project_error(move || {
                if let Some(window) = weak.upgrade() {
                    window
                        .global::<AppBridge>()
                        .set_new_project_error("".into());
                }
            });
    }

    // Set preferred editor in New Project draft (saves preference only; never opens session)
    {
        let weak = window.as_weak();
        let state = Rc::clone(&ui_state);
        window
            .global::<AppBridge>()
            .on_request_set_new_project_editor(move |idx| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let clamped = idx.clamp(0, 3);
                let pref = editor_preference_from_index(clamped);
                state.borrow_mut().draft.set_editor_preference(pref);
                window
                    .global::<AppBridge>()
                    .set_new_project_editor_index(clamped);
            });
    }

    // Enter catalog section inside New Project browser (CAT-02)
    {
        let weak = window.as_weak();
        let state = Rc::clone(&ui_state);
        window
            .global::<AppBridge>()
            .on_request_draft_enter_section(move |section_id| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let target = SectionId::new(section_id.to_string());
                {
                    let mut st = state.borrow_mut();
                    if st.catalog.section(&target).is_some() {
                        st.draft_section_stack.push(target);
                    }
                }
                bridge.set_contextual_item_error("".into());
                bridge.set_draft_catalog_notice("".into());
                project_draft_catalog_view(&bridge, &state.borrow());
            });
    }

    // Go back one level in New Project catalog browser (CAT-02)
    {
        let weak = window.as_weak();
        let state = Rc::clone(&ui_state);
        window
            .global::<AppBridge>()
            .on_request_draft_go_back(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                state.borrow_mut().draft_section_stack.pop();
                bridge.set_contextual_item_error("".into());
                bridge.set_draft_catalog_notice("".into());
                project_draft_catalog_view(&bridge, &state.borrow());
            });
    }

    // Toggle garment selection in New Project draft (PRJ-02 / U01)
    {
        let weak = window.as_weak();
        let state = Rc::clone(&ui_state);
        window
            .global::<AppBridge>()
            .on_request_draft_toggle_garment(move |garment_id| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let gid = GarmentId::new(garment_id.to_string());
                {
                    let mut st = state.borrow_mut();
                    let catalog = st.catalog.clone();
                    let _ = st.draft.toggle_garment(&catalog, &gid);
                }
                bridge.set_draft_catalog_notice("".into());
                project_draft_catalog_view(&bridge, &state.borrow());
            });
    }

    // Remove single selected garment pill from New Project draft (PRJ-02 / U01)
    {
        let weak = window.as_weak();
        let state = Rc::clone(&ui_state);
        window
            .global::<AppBridge>()
            .on_request_draft_remove_garment(move |garment_id| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let gid = GarmentId::new(garment_id.to_string());
                state.borrow_mut().draft.remove_garment(&gid);
                project_draft_catalog_view(&bridge, &state.borrow());
            });
    }

    // Clear contextual catalog input error on edit (M1)
    {
        let weak = window.as_weak();
        window
            .global::<AppBridge>()
            .on_request_clear_contextual_error(move || {
                if let Some(window) = weak.upgrade() {
                    let bridge = window.global::<AppBridge>();
                    bridge.set_contextual_item_error("".into());
                    bridge.set_draft_catalog_notice("".into());
                }
            });
    }

    // Display non-input blocked catalog hints (e.g. `< Voltar` or `+ Vestimenta` at root) cleanly via Rust (M4)
    {
        let weak = window.as_weak();
        window
            .global::<AppBridge>()
            .on_request_set_draft_catalog_notice(move |notice| {
                if let Some(window) = weak.upgrade() {
                    window
                        .global::<AppBridge>()
                        .set_draft_catalog_notice(sanitize_metadata_field(&notice).into());
                }
            });
    }

    // Atomic contextual section creation against authoritative SQLite catalog (C1 / CAT-04)
    {
        let weak = window.as_weak();
        let shared = Arc::clone(&shared);
        let state = Rc::clone(&ui_state);
        window
            .global::<AppBridge>()
            .on_request_draft_create_section(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let raw_name = bridge.get_contextual_item_name().to_string();
                let validated_name = match validate_user_name(
                    &raw_name,
                    "Informe um nome não vazio para continuar.",
                ) {
                    Ok(v) => v,
                    Err(msg) => {
                        bridge.set_contextual_item_error(msg.into());
                        return;
                    }
                };
                let (parent, dialog_gen, query) = {
                    let mut st = state.borrow_mut();
                    if st.in_flight_mutation {
                        return;
                    }
                    st.in_flight_mutation = true;
                    (
                        st.draft_section_stack.last().cloned(),
                        st.new_dialog_gen,
                        st.active_query.clone(),
                    )
                };
                bridge.set_contextual_item_error("".into());
                bridge.set_draft_catalog_notice("".into());
                bridge.set_projects_busy(true);
                enqueue_workspace_command(
                    &shared,
                    WorkspaceCommand::CreateCatalogSection {
                        parent,
                        name: validated_name,
                        dialog_gen,
                        query,
                    },
                );
            });
    }

    // Atomic contextual garment creation inside current section, auto-selected ONLY after SQLite save succeeds (C1 / CAT-04)
    {
        let weak = window.as_weak();
        let shared = Arc::clone(&shared);
        let state = Rc::clone(&ui_state);
        window
            .global::<AppBridge>()
            .on_request_draft_create_garment(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let parent = {
                    let st = state.borrow();
                    if st.in_flight_mutation {
                        return;
                    }
                    match st.draft_section_stack.last().cloned() {
                        Some(pid) => pid,
                        None => {
                            bridge.set_draft_catalog_notice(
                                "Entre em uma seção antes de criar uma vestimenta (CAT-04).".into(),
                            );
                            return;
                        }
                    }
                };
                let raw_name = bridge.get_contextual_item_name().to_string();
                let validated_name = match validate_user_name(
                    &raw_name,
                    "Informe um nome não vazio para continuar.",
                ) {
                    Ok(v) => v,
                    Err(msg) => {
                        bridge.set_contextual_item_error(msg.into());
                        return;
                    }
                };
                let (dialog_gen, query) = {
                    let mut st = state.borrow_mut();
                    if st.in_flight_mutation {
                        return;
                    }
                    st.in_flight_mutation = true;
                    (st.new_dialog_gen, st.active_query.clone())
                };
                bridge.set_contextual_item_error("".into());
                bridge.set_draft_catalog_notice("".into());
                bridge.set_projects_busy(true);
                enqueue_workspace_command(
                    &shared,
                    WorkspaceCommand::CreateCatalogGarment {
                        parent,
                        name: validated_name,
                        dialog_gen,
                        query,
                    },
                );
            });
    }

    // Confirm New Project creation (C2 / H1 / PRJ-02 / U01)
    {
        let weak = window.as_weak();
        let shared = Arc::clone(&shared);
        let state = Rc::clone(&ui_state);
        window
            .global::<AppBridge>()
            .on_request_confirm_new_project(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let raw_name = bridge.get_new_project_name().to_string();
                let validated_name = match validate_user_name(
                    &raw_name,
                    "Informe o nome do projeto para continuar (PRJ-02).",
                ) {
                    Ok(v) => v,
                    Err(msg) => {
                        bridge.set_new_project_error(msg.into());
                        return;
                    }
                };
                let client_clean = sanitize_optional_text(&bridge.get_new_project_client());
                let desc_clean = sanitize_optional_text(&bridge.get_new_project_description());

                let (draft, dialog_gen, query) = {
                    let mut st = state.borrow_mut();
                    if st.in_flight_mutation {
                        return;
                    }
                    st.draft.set_name(validated_name);
                    st.draft.set_client_reference(client_clean.as_deref());
                    st.draft.set_description(desc_clean.as_deref());
                    st.draft.set_editor_preference(editor_preference_from_index(
                        bridge.get_new_project_editor_index(),
                    ));
                    st.in_flight_mutation = true;
                    (st.draft.clone(), st.new_dialog_gen, st.active_query.clone())
                };
                bridge.set_new_project_error("".into());
                bridge.set_projects_busy(true);
                enqueue_workspace_command(
                    &shared,
                    WorkspaceCommand::CreateProject {
                        draft,
                        dialog_gen,
                        query,
                    },
                );
            });
    }

    // Open Rename dialog for a specific project card (PRJ-01)
    {
        let weak = window.as_weak();
        let state = Rc::clone(&ui_state);
        window
            .global::<AppBridge>()
            .on_request_open_rename_project_dialog(move |project_id_str, current_name| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                if any_modal_open(&bridge) {
                    return;
                }
                bridge.set_status_popover(StatusPopoverKind::None);
                {
                    let mut st = state.borrow_mut();
                    st.rename_dialog_gen = st.rename_dialog_gen.wrapping_add(1);
                    st.rename_target_id = Some(ProjectId::new(project_id_str.to_string()));
                }
                bridge.set_rename_project_target_name(current_name.clone());
                bridge.set_rename_project_input(current_name);
                bridge.set_rename_project_error("".into());
                bridge.set_rename_project_dialog_open(true);
            });
    }

    // Open Rename dialog for the active project from TopBar (PRJ-01)
    {
        let weak = window.as_weak();
        let state = Rc::clone(&ui_state);
        window
            .global::<AppBridge>()
            .on_request_open_rename_active_project(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                if any_modal_open(&bridge) {
                    return;
                }
                let target = {
                    let st = state.borrow();
                    st.active_project_id
                        .clone()
                        .map(|id| (id, st.active_project_name.clone()))
                };
                let Some((id, name)) = target else {
                    return;
                };
                bridge.set_status_popover(StatusPopoverKind::None);
                {
                    let mut st = state.borrow_mut();
                    st.rename_dialog_gen = st.rename_dialog_gen.wrapping_add(1);
                    st.rename_target_id = Some(id);
                }
                bridge.set_rename_project_target_name(name.clone().into());
                bridge.set_rename_project_input(name.into());
                bridge.set_rename_project_error("".into());
                bridge.set_rename_project_dialog_open(true);
            });
    }

    // Close Rename dialog
    {
        let weak = window.as_weak();
        let state = Rc::clone(&ui_state);
        window
            .global::<AppBridge>()
            .on_request_close_rename_project_dialog(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                {
                    let mut st = state.borrow_mut();
                    st.rename_dialog_gen = st.rename_dialog_gen.wrapping_add(1);
                    st.rename_target_id = None;
                }
                let bridge = window.global::<AppBridge>();
                bridge.set_rename_project_dialog_open(false);
                bridge.set_rename_project_error("".into());
                window.invoke_restore_window_focus();
            });
    }

    // Clear inline Rename error on edit (M1)
    {
        let weak = window.as_weak();
        window
            .global::<AppBridge>()
            .on_request_clear_rename_error(move || {
                if let Some(window) = weak.upgrade() {
                    window
                        .global::<AppBridge>()
                        .set_rename_project_error("".into());
                }
            });
    }

    // Confirm Rename (PRJ-01 / H1 / M2)
    {
        let weak = window.as_weak();
        let shared = Arc::clone(&shared);
        let state = Rc::clone(&ui_state);
        window
            .global::<AppBridge>()
            .on_request_confirm_rename_project(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let candidate = bridge.get_rename_project_input().to_string();
                let validated_name = match validate_user_name(
                    &candidate,
                    "Informe um nome válido para o projeto (PRJ-01).",
                ) {
                    Ok(v) => v,
                    Err(msg) => {
                        bridge.set_rename_project_error(msg.into());
                        return;
                    }
                };
                let (project_id, dialog_gen, query) = {
                    let mut st = state.borrow_mut();
                    if st.in_flight_mutation {
                        return;
                    }
                    let Some(id) = st.rename_target_id.clone() else {
                        return;
                    };
                    st.in_flight_mutation = true;
                    (id, st.rename_dialog_gen, st.active_query.clone())
                };
                bridge.set_rename_project_error("".into());
                bridge.set_projects_busy(true);
                enqueue_workspace_command(
                    &shared,
                    WorkspaceCommand::RenameProject {
                        project_id,
                        new_name: validated_name,
                        dialog_gen,
                        query,
                    },
                );
            });
    }

    // Open Delete confirmation dialog
    {
        let weak = window.as_weak();
        let state = Rc::clone(&ui_state);
        window
            .global::<AppBridge>()
            .on_request_open_delete_project_dialog(move |project_id_str, project_name| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                if any_modal_open(&bridge) {
                    return;
                }
                bridge.set_status_popover(StatusPopoverKind::None);
                {
                    let mut st = state.borrow_mut();
                    st.delete_dialog_gen = st.delete_dialog_gen.wrapping_add(1);
                    st.delete_target_id = Some(ProjectId::new(project_id_str.to_string()));
                }
                bridge.set_delete_project_target_name(project_name);
                bridge.set_delete_project_error("".into());
                bridge.set_delete_project_dialog_open(true);
            });
    }

    // Cancel Delete confirmation dialog
    {
        let weak = window.as_weak();
        let state = Rc::clone(&ui_state);
        window
            .global::<AppBridge>()
            .on_request_close_delete_project_dialog(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                {
                    let mut st = state.borrow_mut();
                    st.delete_dialog_gen = st.delete_dialog_gen.wrapping_add(1);
                    st.delete_target_id = None;
                }
                let bridge = window.global::<AppBridge>();
                bridge.set_delete_project_dialog_open(false);
                bridge.set_delete_project_error("".into());
                window.invoke_restore_window_focus();
            });
    }

    // Confirm Delete (irreversible, explicit, guarded against double submit)
    {
        let weak = window.as_weak();
        let shared = Arc::clone(&shared);
        let state = Rc::clone(&ui_state);
        window
            .global::<AppBridge>()
            .on_request_confirm_delete_project(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let (project_id, dialog_gen, query) = {
                    let mut st = state.borrow_mut();
                    if st.in_flight_mutation {
                        return;
                    }
                    let Some(id) = st.delete_target_id.clone() else {
                        return;
                    };
                    st.in_flight_mutation = true;
                    (id, st.delete_dialog_gen, st.active_query.clone())
                };
                bridge.set_delete_project_error("".into());
                bridge.set_projects_busy(true);
                enqueue_workspace_command(
                    &shared,
                    WorkspaceCommand::DeleteProject {
                        project_id,
                        dialog_gen,
                        query,
                    },
                );
            });
    }

    // Bind UI-04 Shared Hierarchical Catalog & GTreeSearchSelect callbacks.
    bind_catalog_callbacks(window, &shared, &ui_state);

    // Bind UI-05 2-Step CSV/XLSX Spreadsheet Import Wizard callbacks.
    bind_import_callbacks(window, &shared, &ui_state);

    WorkspaceControllerHandle {
        guard: worker_guard,
        ui_state,
    }
}

fn bind_catalog_callbacks(
    window: &MainWindow,
    shared: &Arc<(Mutex<SharedWorkspaceRuntime>, Condvar)>,
    ui_state: &Rc<RefCell<UiWorkspaceState>>,
) {
    // 1. GTreeSearchSelect open / close / query / clear / keyboard arrows / select (CAT-03 / U02)
    {
        let weak = window.as_weak();
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_catalog_tree_search_open(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let mut st = state.borrow_mut();
                let UiWorkspaceState {
                    catalog,
                    catalog_ui,
                    ..
                } = &mut *st;
                if !catalog_ui.tree_search.open {
                    catalog_ui.tree_search.previous_selected_garment_id =
                        catalog_ui.tree_search.selected_garment_id.clone();
                    catalog_ui.tree_search.open = true;
                    catalog_ui.tree_search.highlighted_garment_id =
                        catalog_ui.tree_search.selected_garment_id.clone();
                }
                project_tree_search(
                    &bridge,
                    catalog,
                    &catalog_ui.thumb_cache,
                    &mut catalog_ui.tree_search,
                );
            });
    }

    {
        let weak = window.as_weak();
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_catalog_tree_search_close(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let mut st = state.borrow_mut();
                let UiWorkspaceState {
                    catalog,
                    catalog_ui,
                    ..
                } = &mut *st;
                // Escape / Close restores the selection active before opening the search and clears
                // the transient filter so the restored selection label is immediately visible (CAT-03 / H5).
                catalog_ui.tree_search.open = false;
                catalog_ui.tree_search.query.clear();
                catalog_ui.tree_search.selected_garment_id =
                    catalog_ui.tree_search.previous_selected_garment_id.clone();
                project_tree_search(
                    &bridge,
                    catalog,
                    &catalog_ui.thumb_cache,
                    &mut catalog_ui.tree_search,
                );
                window.invoke_restore_window_focus();
            });
    }

    {
        let weak = window.as_weak();
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_catalog_tree_search_query(move |query| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let mut st = state.borrow_mut();
                let UiWorkspaceState {
                    catalog,
                    catalog_ui,
                    ..
                } = &mut *st;
                if !catalog_ui.tree_search.open {
                    catalog_ui.tree_search.previous_selected_garment_id =
                        catalog_ui.tree_search.selected_garment_id.clone();
                    catalog_ui.tree_search.open = true;
                }
                catalog_ui.tree_search.query = query.to_string();
                catalog_ui.tree_search.highlighted_garment_id = None;
                project_tree_search(
                    &bridge,
                    catalog,
                    &catalog_ui.thumb_cache,
                    &mut catalog_ui.tree_search,
                );
            });
    }

    {
        let weak = window.as_weak();
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_catalog_tree_search_clear(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let mut st = state.borrow_mut();
                let UiWorkspaceState {
                    catalog,
                    catalog_ui,
                    ..
                } = &mut *st;
                catalog_ui.tree_search.query.clear();
                catalog_ui.tree_search.highlighted_garment_id = None;
                project_tree_search(
                    &bridge,
                    catalog,
                    &catalog_ui.thumb_cache,
                    &mut catalog_ui.tree_search,
                );
            });
    }

    {
        let weak = window.as_weak();
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_catalog_tree_search_move(move |delta| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let mut st = state.borrow_mut();
                move_tree_search_highlight_in_place(&bridge, &mut st.catalog_ui.tree_search, delta);
            });
    }

    {
        let weak = window.as_weak();
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_catalog_tree_search_confirm_highlighted(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let mut st = state.borrow_mut();
                if st.in_flight_mutation {
                    return;
                }
                let UiWorkspaceState {
                    catalog,
                    catalog_ui,
                    ..
                } = &mut *st;
                let Some(gid) = catalog_ui.tree_search.highlighted_garment_id.clone() else {
                    return;
                };
                select_garment_from_tree_search(&bridge, catalog, catalog_ui, &gid);
                window.invoke_restore_window_focus();
            });
    }

    {
        let weak = window.as_weak();
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_catalog_tree_search_select(move |garment_id_str| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let gid = GarmentId::new(garment_id_str.to_string());
                let mut st = state.borrow_mut();
                if st.in_flight_mutation {
                    return;
                }
                let UiWorkspaceState {
                    catalog,
                    catalog_ui,
                    ..
                } = &mut *st;
                select_garment_from_tree_search(&bridge, catalog, catalog_ui, &gid);
                window.invoke_restore_window_focus();
            });
    }

    // 2. Strict level-by-level navigation, breadcrumbs & < Voltar (CAT-02)
    {
        let weak = window.as_weak();
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_catalog_enter_section(move |section_id| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let sid = SectionId::new(section_id.to_string());
                let mut st = state.borrow_mut();
                let UiWorkspaceState {
                    catalog,
                    catalog_ui,
                    ..
                } = &mut *st;
                if let Some(path) = catalog.section_path(&sid) {
                    catalog_ui.section_stack = path.into_iter().map(|s| s.id.clone()).collect();
                    clear_notice(&bridge);
                    project_catalog_view(&bridge, catalog, catalog_ui);
                    window.invoke_restore_window_focus();
                }
            });
    }

    {
        let weak = window.as_weak();
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_catalog_go_back(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let mut st = state.borrow_mut();
                let UiWorkspaceState {
                    catalog,
                    catalog_ui,
                    ..
                } = &mut *st;
                catalog_ui.section_stack.pop();
                clear_notice(&bridge);
                project_catalog_view(&bridge, catalog, catalog_ui);
                window.invoke_restore_window_focus();
            });
    }

    {
        let weak = window.as_weak();
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_catalog_jump_breadcrumb(move |section_id| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let mut st = state.borrow_mut();
                let UiWorkspaceState {
                    catalog,
                    catalog_ui,
                    ..
                } = &mut *st;
                if section_id.is_empty() {
                    catalog_ui.section_stack.clear();
                } else {
                    let target = SectionId::new(section_id.to_string());
                    if let Some(path) = catalog.section_path(&target) {
                        catalog_ui.section_stack = path.into_iter().map(|s| s.id.clone()).collect();
                    }
                }
                clear_notice(&bridge);
                project_catalog_view(&bridge, catalog, catalog_ui);
                window.invoke_restore_window_focus();
            });
    }

    // 3. Start reversible Creation / Edit drafts (CAT-02, CAT-04, CAT-05, CAT-06)
    {
        let weak = window.as_weak();
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_catalog_start_create_section(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let mut st = state.borrow_mut();
                if st.in_flight_mutation {
                    return;
                }
                let UiWorkspaceState {
                    catalog,
                    catalog_ui,
                    ..
                } = &mut *st;
                clear_notice(&bridge);
                catalog_ui.open_create_section(&bridge, catalog);
            });
    }

    {
        let weak = window.as_weak();
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_catalog_start_create_garment(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let mut st = state.borrow_mut();
                if st.in_flight_mutation {
                    return;
                }
                let UiWorkspaceState {
                    catalog,
                    catalog_ui,
                    ..
                } = &mut *st;
                clear_notice(&bridge);
                if let Err(reason) = catalog_ui.open_create_garment(&bridge, catalog) {
                    bridge.set_stage_notice_title("Vestimenta exige seção pai".into());
                    bridge.set_stage_notice_message(reason.into());
                }
            });
    }

    {
        let weak = window.as_weak();
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_catalog_start_edit_section(move |section_id| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let sid = SectionId::new(section_id.to_string());
                let mut st = state.borrow_mut();
                if st.in_flight_mutation {
                    return;
                }
                let UiWorkspaceState {
                    catalog,
                    catalog_ui,
                    ..
                } = &mut *st;
                clear_notice(&bridge);
                catalog_ui.open_edit_section(&bridge, catalog, &sid);
            });
    }

    {
        let weak = window.as_weak();
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_catalog_start_edit_garment(move |garment_id| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let gid = GarmentId::new(garment_id.to_string());
                let mut st = state.borrow_mut();
                if st.in_flight_mutation {
                    return;
                }
                let UiWorkspaceState {
                    catalog,
                    catalog_ui,
                    ..
                } = &mut *st;
                clear_notice(&bridge);
                catalog_ui.open_edit_garment(&bridge, catalog, &gid);
            });
    }

    // 4. Draft property edits: name, Lucide icon search/expand/select, custom image load/remove, parent move
    {
        let weak = window.as_weak();
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_catalog_draft_name_changed(move |name| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let mut st = state.borrow_mut();
                st.catalog_ui.set_draft_name(name.to_string());
                st.catalog_ui.unsaved_warning = false;
                bridge.set_catalog_draft_error("".into());
                bridge.set_catalog_draft_dirty(st.catalog_ui.is_draft_dirty());
                bridge.set_catalog_draft_unsaved_warning(false);
            });
    }

    {
        let weak = window.as_weak();
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_catalog_draft_set_rep_tab(move |tab| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let mut st = state.borrow_mut();
                let UiWorkspaceState {
                    catalog,
                    catalog_ui,
                    ..
                } = &mut *st;
                let clamped = tab.clamp(0, 2);
                catalog_ui.rep_tab = clamped;
                if clamped == 0 {
                    catalog_ui.remove_draft_representation();
                }
                catalog_ui.unsaved_warning = false;
                bridge.set_catalog_draft_error("".into());
                project_draft_panel(&bridge, catalog, catalog_ui);
            });
    }

    {
        let weak = window.as_weak();
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_catalog_icon_search(move |query| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let mut st = state.borrow_mut();
                let UiWorkspaceState {
                    catalog,
                    catalog_ui,
                    ..
                } = &mut *st;
                catalog_ui.icon_search_query = query.to_string();
                project_draft_panel(&bridge, catalog, catalog_ui);
            });
    }

    {
        let weak = window.as_weak();
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_catalog_icon_expand(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let mut st = state.borrow_mut();
                let UiWorkspaceState {
                    catalog,
                    catalog_ui,
                    ..
                } = &mut *st;
                catalog_ui.icon_expanded = true;
                project_draft_panel(&bridge, catalog, catalog_ui);
                // Recover focus after unmounting the "Ampliar resultados" button (M3).
                window.invoke_restore_window_focus();
            });
    }

    {
        let weak = window.as_weak();
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_catalog_draft_select_icon(move |slug| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let mut st = state.borrow_mut();
                let UiWorkspaceState {
                    catalog,
                    catalog_ui,
                    ..
                } = &mut *st;
                match catalog_ui.set_draft_lucide_icon(slug.as_str()) {
                    Ok(()) => {
                        catalog_ui.rep_tab = 1;
                        catalog_ui.unsaved_warning = false;
                        bridge.set_catalog_draft_error("".into());
                    }
                    Err(msg) => {
                        bridge.set_catalog_draft_error(msg.into());
                    }
                }
                project_draft_panel(&bridge, catalog, catalog_ui);
            });
    }

    {
        let weak = window.as_weak();
        let shared = Arc::clone(shared);
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_catalog_draft_load_image(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let raw_path = bridge.get_catalog_draft_image_path().to_string();
                let clean_path = match validate_file_path(
                    &raw_path,
                    "Informe o caminho de um arquivo PNG, JPEG ou WebP (até 400 KB).",
                ) {
                    Ok(p) => p,
                    Err(msg) => {
                        bridge.set_catalog_draft_error(msg.into());
                        return;
                    }
                };
                let draft_gen = {
                    let mut st = state.borrow_mut();
                    if st.in_flight_mutation
                        || matches!(st.catalog_ui.draft, CatalogDraftState::None)
                    {
                        return;
                    }
                    st.in_flight_mutation = true;
                    st.catalog_ui.draft_gen
                };
                bridge.set_catalog_draft_error("".into());
                bridge.set_projects_busy(true);
                enqueue_workspace_command(
                    &shared,
                    WorkspaceCommand::LoadCatalogImage {
                        path: PathBuf::from(clean_path),
                        draft_gen,
                    },
                );
            });
    }

    {
        let weak = window.as_weak();
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_catalog_draft_remove_rep(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let mut st = state.borrow_mut();
                let UiWorkspaceState {
                    catalog,
                    catalog_ui,
                    ..
                } = &mut *st;
                catalog_ui.remove_draft_representation();
                catalog_ui.rep_tab = 0;
                catalog_ui.unsaved_warning = false;
                bridge.set_catalog_draft_error("".into());
                project_draft_panel(&bridge, catalog, catalog_ui);
                // Recover focus after unmounting the "Remover" button (M3).
                window.invoke_restore_window_focus();
            });
    }

    {
        let weak = window.as_weak();
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_catalog_draft_select_parent(move |target_id| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let mut st = state.borrow_mut();
                let UiWorkspaceState {
                    catalog,
                    catalog_ui,
                    ..
                } = &mut *st;
                match propose_draft_parent(catalog, catalog_ui, target_id.as_str()) {
                    Ok(()) => {
                        catalog_ui.unsaved_warning = false;
                        bridge.set_catalog_draft_error("".into());
                    }
                    Err(msg) => {
                        bridge.set_catalog_draft_error(msg.into());
                    }
                }
                project_draft_panel(&bridge, catalog, catalog_ui);
            });
    }

    // 5. Save / Cancel / Dirty-Esc on catalog draft (CAT-04, CAT-05, CAT-06, U03)
    {
        let weak = window.as_weak();
        let shared = Arc::clone(shared);
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_catalog_draft_save(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let raw_name = bridge.get_catalog_draft_name().to_string();
                let validated_name = match validate_user_name(
                    &raw_name,
                    "Informe um nome não vazio para continuar.",
                ) {
                    Ok(v) => v,
                    Err(msg) => {
                        bridge.set_catalog_draft_error(msg.into());
                        return;
                    }
                };
                let cmd = {
                    let mut st = state.borrow_mut();
                    if st.in_flight_mutation {
                        return;
                    }
                    st.catalog_ui.set_draft_name(validated_name);
                    let draft_gen = st.catalog_ui.draft_gen;
                    let query = st.active_query.clone();
                    let next_cmd = match &st.catalog_ui.draft {
                        CatalogDraftState::None => return,
                        CatalogDraftState::CreateSection(d) => {
                            WorkspaceCommand::CreateCatalogSectionDraft {
                                draft: d.clone(),
                                draft_gen,
                                query,
                            }
                        }
                        CatalogDraftState::CreateGarment(d) => {
                            WorkspaceCommand::CreateCatalogGarmentDraft {
                                draft: d.clone(),
                                draft_gen,
                                query,
                            }
                        }
                        CatalogDraftState::EditSection { draft, .. } => {
                            WorkspaceCommand::SaveCatalogSectionEdit {
                                draft: draft.clone(),
                                draft_gen,
                                query,
                            }
                        }
                        CatalogDraftState::EditGarment { draft, .. } => {
                            WorkspaceCommand::SaveCatalogGarmentEdit {
                                draft: draft.clone(),
                                draft_gen,
                                query,
                            }
                        }
                    };
                    st.in_flight_mutation = true;
                    next_cmd
                };
                bridge.set_catalog_draft_error("".into());
                bridge.set_projects_busy(true);
                enqueue_workspace_command(&shared, cmd);
            });
    }

    {
        let weak = window.as_weak();
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_catalog_draft_cancel(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let mut st = state.borrow_mut();
                let UiWorkspaceState {
                    catalog,
                    catalog_ui,
                    ..
                } = &mut *st;
                catalog_ui.close_draft(&bridge, catalog);
                window.invoke_restore_window_focus();
            });
    }

    {
        let weak = window.as_weak();
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_catalog_draft_escape(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let mut st = state.borrow_mut();
                let UiWorkspaceState {
                    catalog,
                    catalog_ui,
                    ..
                } = &mut *st;
                if matches!(catalog_ui.draft, CatalogDraftState::None) {
                    return;
                }
                if catalog_ui.is_draft_dirty() {
                    // Highlight Save vs Discard without silently losing edits (§2.4).
                    catalog_ui.unsaved_warning = true;
                    bridge.set_catalog_draft_unsaved_warning(true);
                } else {
                    catalog_ui.close_draft(&bridge, catalog);
                    window.invoke_restore_window_focus();
                }
            });
    }

    {
        let weak = window.as_weak();
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_catalog_draft_dismiss_unsaved_warning(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                state.borrow_mut().catalog_ui.unsaved_warning = false;
                window
                    .global::<AppBridge>()
                    .set_catalog_draft_unsaved_warning(false);
                // Recover focus after unmounting the unsaved-warning banner button (M3).
                window.invoke_restore_window_focus();
            });
    }

    // 6. Protected permanent deletion (CAT-07 / U04)
    {
        let weak = window.as_weak();
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_catalog_request_delete(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                if any_modal_open(&bridge) {
                    return;
                }
                let mut st = state.borrow_mut();
                if st.in_flight_mutation {
                    return;
                }
                match evaluate_delete_guard(&st.catalog, &st.catalog_ui) {
                    Ok((target, kind, name, scope_summary)) => {
                        bridge.set_status_popover(StatusPopoverKind::None);
                        st.catalog_ui.delete_gen = st.catalog_ui.delete_gen.wrapping_add(1);
                        st.catalog_ui.delete_target = Some(target);
                        bridge.set_catalog_delete_target_kind(kind.into());
                        bridge.set_catalog_delete_target_name(name.into());
                        bridge.set_catalog_delete_scope_summary(scope_summary.into());
                        bridge.set_catalog_delete_error("".into());
                        bridge.set_catalog_delete_dialog_open(true);
                    }
                    Err(reason) => {
                        bridge.set_stage_notice_title("Exclusão bloqueada (CAT-07)".into());
                        bridge.set_stage_notice_message(reason.into());
                    }
                }
            });
    }

    {
        let weak = window.as_weak();
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_catalog_cancel_delete(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                {
                    let mut st = state.borrow_mut();
                    st.catalog_ui.delete_gen = st.catalog_ui.delete_gen.wrapping_add(1);
                    st.catalog_ui.delete_target = None;
                }
                let bridge = window.global::<AppBridge>();
                bridge.set_catalog_delete_dialog_open(false);
                bridge.set_catalog_delete_error("".into());
                window.invoke_restore_window_focus();
            });
    }

    {
        let weak = window.as_weak();
        let shared = Arc::clone(shared);
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_catalog_confirm_delete(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let cmd = {
                    let mut st = state.borrow_mut();
                    if st.in_flight_mutation {
                        return;
                    }
                    let Some(target) = st.catalog_ui.delete_target.clone() else {
                        return;
                    };
                    let delete_gen = st.catalog_ui.delete_gen;
                    let query = st.active_query.clone();
                    st.in_flight_mutation = true;
                    match target {
                        CatalogDeleteTarget::Section(section_id) => {
                            WorkspaceCommand::DeleteCatalogSection {
                                section_id,
                                delete_gen,
                                query,
                            }
                        }
                        CatalogDeleteTarget::Garment(garment_id) => {
                            WorkspaceCommand::DeleteCatalogGarment {
                                garment_id,
                                delete_gen,
                                query,
                            }
                        }
                    }
                };
                bridge.set_catalog_delete_error("".into());
                bridge.set_projects_busy(true);
                enqueue_workspace_command(&shared, cmd);
            });
    }
}

fn bind_import_callbacks(
    window: &MainWindow,
    shared: &Arc<(Mutex<SharedWorkspaceRuntime>, Condvar)>,
    ui_state: &Rc<RefCell<UiWorkspaceState>>,
) {
    // Open 2-step Import Wizard (IMP-01..03)
    {
        let weak = window.as_weak();
        let shared = Arc::clone(shared);
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_open_import_dialog(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                if any_modal_open(&bridge) {
                    return;
                }
                let (existing, in_flight) = {
                    let mut st = state.borrow_mut();
                    if st.in_flight_mutation {
                        bridge.set_stage_notice_title("Operação em andamento".into());
                        bridge.set_stage_notice_message(
                            "Aguarde a conclusão da operação anterior no workspace antes de abrir o assistente de importação (IMP-03)."
                                .into(),
                        );
                        return;
                    }
                    if st.active_project_id.is_none() {
                        bridge.set_stage_notice_title("Nenhum projeto ativo".into());
                        bridge.set_stage_notice_message(
                            "Crie ou abra um projeto em Projetos antes de importar uma planilha (PRJ-01 / IMP-01)."
                                .into(),
                        );
                        return;
                    }
                    st.import_ui.reset_for_open();
                    sync_shared_import_gen(&shared, st.import_ui.dialog_gen);
                    (st.active_project_record_count, st.in_flight_mutation)
                };
                bridge.set_status_popover(StatusPopoverKind::None);
                enqueue_workspace_command(&shared, WorkspaceCommand::DiscardImportSession);
                {
                    let mut st = state.borrow_mut();
                    project_import_wizard(&bridge, &mut st.import_ui, existing, in_flight);
                }
                bump_import_focus_tick(&bridge);
            });
    }

    // Cancel / close Import Wizard without side effects (IMP-01 / IMP-03; blocked while committing — C1)
    {
        let weak = window.as_weak();
        let shared = Arc::clone(shared);
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_close_import_dialog(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let closed = {
                    let mut st = state.borrow_mut();
                    if st.import_ui.committing {
                        st.import_ui.error_message =
                            "Salvando importação no banco de dados. Aguarde a conclusão para evitar inconsistência (IMP-03)."
                                .to_string();
                        let existing = st.active_project_record_count;
                        let in_flight = st.in_flight_mutation;
                        project_import_wizard(&bridge, &mut st.import_ui, existing, in_flight);
                        false
                    } else {
                        st.import_ui.close_and_invalidate();
                        sync_shared_import_gen(&shared, st.import_ui.dialog_gen);
                        let existing = st.active_project_record_count;
                        let in_flight = st.in_flight_mutation;
                        project_import_wizard(&bridge, &mut st.import_ui, existing, in_flight);
                        true
                    }
                };
                if closed {
                    enqueue_workspace_command(&shared, WorkspaceCommand::DiscardImportSession);
                    window.invoke_restore_window_focus();
                }
            });
    }

    // Layered Escape: cancel target move -> close column picker -> close wizard cleanly (blocked while committing)
    {
        let weak = window.as_weak();
        let shared = Arc::clone(shared);
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_import_escape(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let (closed, restore_modal_focus) = {
                    let mut st = state.borrow_mut();
                    if !st.import_ui.open {
                        return;
                    }
                    if st.import_ui.committing {
                        st.import_ui.error_message =
                            "Salvando importação no banco de dados. Aguarde a conclusão para evitar inconsistência (IMP-03)."
                                .to_string();
                        let existing = st.active_project_record_count;
                        let in_flight = st.in_flight_mutation;
                        project_import_wizard(&bridge, &mut st.import_ui, existing, in_flight);
                        (false, false)
                    } else if st.import_ui.pending_move.is_some() {
                        st.import_ui.pending_move = None;
                        let existing = st.active_project_record_count;
                        let in_flight = st.in_flight_mutation;
                        project_import_wizard(&bridge, &mut st.import_ui, existing, in_flight);
                        (false, true)
                    } else if st.import_ui.editing_column.is_some() {
                        st.import_ui.editing_column = None;
                        let existing = st.active_project_record_count;
                        let in_flight = st.in_flight_mutation;
                        project_import_wizard(&bridge, &mut st.import_ui, existing, in_flight);
                        (false, true)
                    } else {
                        st.import_ui.close_and_invalidate();
                        sync_shared_import_gen(&shared, st.import_ui.dialog_gen);
                        let existing = st.active_project_record_count;
                        let in_flight = st.in_flight_mutation;
                        project_import_wizard(&bridge, &mut st.import_ui, existing, in_flight);
                        (true, false)
                    }
                };
                if closed {
                    enqueue_workspace_command(&shared, WorkspaceCommand::DiscardImportSession);
                    window.invoke_restore_window_focus();
                } else if restore_modal_focus {
                    bump_import_focus_tick(&bridge);
                }
            });
    }

    // Surface clear inline explanation whenever a blocked wizard button is clicked (zero silent buttons — M2)
    {
        let weak = window.as_weak();
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_import_explain_blocked(move |reason| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let msg = sanitize_metadata_field(reason.as_str());
                if msg.is_empty() {
                    return;
                }
                let mut st = state.borrow_mut();
                if !st.import_ui.open {
                    return;
                }
                st.import_ui.error_message = msg;
                let existing = st.active_project_record_count;
                let in_flight = st.in_flight_mutation;
                project_import_wizard(&bridge, &mut st.import_ui, existing, in_flight);
            });
    }

    // Switch between Step 1 (Arquivo e aba) and Step 2 (Mapear colunas sobre a amostra)
    {
        let weak = window.as_weak();
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_import_set_step(move |step| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let step_changed = {
                    let mut st = state.borrow_mut();
                    if !st.import_ui.open || st.import_ui.busy {
                        return;
                    }
                    let prev_step = st.import_ui.step;
                    if step == 1 {
                        st.import_ui.step = 1;
                        st.import_ui.editing_column = None;
                        st.import_ui.pending_move = None;
                        st.import_ui.error_message.clear();
                    } else if step == 2 {
                        if st.import_ui.preview.is_some() {
                            st.import_ui.step = 2;
                            st.import_ui.error_message.clear();
                        } else {
                            st.import_ui.error_message =
                                "Carregue uma planilha CSV ou XLSX válida antes de avançar (IMP-01)."
                                    .to_string();
                        }
                    }
                    let existing = st.active_project_record_count;
                    let in_flight = st.in_flight_mutation;
                    let changed = st.import_ui.step != prev_step;
                    project_import_wizard(&bridge, &mut st.import_ui, existing, in_flight);
                    changed
                };
                if step_changed {
                    bump_import_focus_tick(&bridge);
                }
            });
    }

    // Track file path edits and clear stale error banners without overwriting two-way binding (B1)
    {
        let weak = window.as_weak();
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_import_file_path_edited(move |raw| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                {
                    let mut st = state.borrow_mut();
                    st.import_ui.file_path_input = raw.to_string();
                    st.import_ui.path_edited_via_callback = true;
                    st.import_ui.error_message.clear();
                }
                bridge.set_import_error("".into());
            });
    }

    // Load CSV/XLSX strictly on the background worker thread (§7.3; zero UI-thread Catalog clone — M3)
    {
        let weak = window.as_weak();
        let shared = Arc::clone(shared);
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_import_load_file(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let cmd_opt = {
                    let mut st = state.borrow_mut();
                    if !st.import_ui.open || st.import_ui.busy {
                        return;
                    }
                    // Honor callback edits first (cursor-safe without mutating the two-way binding
                    // during typing) while still accepting direct `AppBridge.set_import_file_path` updates (B1).
                    let path_raw = if st.import_ui.path_edited_via_callback {
                        st.import_ui.path_edited_via_callback = false;
                        st.import_ui.file_path_input.clone()
                    } else {
                        let bridge_path = bridge.get_import_file_path().to_string();
                        if !bridge_path.is_empty() {
                            bridge_path
                        } else {
                            st.import_ui.file_path_input.clone()
                        }
                    };
                    let cmd = match validate_file_path(
                        &path_raw,
                        "Informe o caminho de uma planilha CSV ou XLSX para carregar (IMP-01).",
                    ) {
                        Ok(valid_path) => {
                            st.import_ui.file_path_input.clone_from(&valid_path);
                            st.import_ui.error_message.clear();
                            st.import_ui.editing_column = None;
                            st.import_ui.pending_move = None;
                            st.import_ui.set_preview(None);
                            st.import_ui.busy = true;
                            let dialog_gen = st.import_ui.dialog_gen;
                            Some(WorkspaceCommand::LoadSpreadsheetFile {
                                path: PathBuf::from(valid_path),
                                dialog_gen,
                            })
                        }
                        Err(msg) => {
                            st.import_ui.error_message = msg.to_string();
                            None
                        }
                    };
                    let existing = st.active_project_record_count;
                    let in_flight = st.in_flight_mutation;
                    project_import_wizard(&bridge, &mut st.import_ui, existing, in_flight);
                    cmd
                };
                if let Some(cmd) = cmd_opt {
                    enqueue_workspace_command(&shared, cmd);
                }
            });
    }

    // Switch active sheet inside loaded multi-sheet XLSX (IMP-01)
    {
        let weak = window.as_weak();
        let shared = Arc::clone(shared);
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_import_select_sheet(move |sheet_idx| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let Ok(sheet_index) = usize::try_from(sheet_idx) else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let dialog_gen = {
                    let mut st = state.borrow_mut();
                    if !st.import_ui.open || st.import_ui.busy || st.import_ui.preview.is_none() {
                        return;
                    }
                    st.import_ui.busy = true;
                    st.import_ui.error_message.clear();
                    st.import_ui.editing_column = None;
                    st.import_ui.pending_move = None;
                    let existing = st.active_project_record_count;
                    let in_flight = st.in_flight_mutation;
                    let dialog_gen = st.import_ui.dialog_gen;
                    project_import_wizard(&bridge, &mut st.import_ui, existing, in_flight);
                    dialog_gen
                };
                enqueue_workspace_command(
                    &shared,
                    WorkspaceCommand::SelectImportSheet {
                        sheet_index,
                        dialog_gen,
                    },
                );
            });
    }

    // Open / toggle inline target selector for one spreadsheet column (IMP-02)
    {
        let weak = window.as_weak();
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_import_open_column_picker(move |col_idx| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let Ok(idx) = usize::try_from(col_idx) else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let mut st = state.borrow_mut();
                if !st.import_ui.open || st.import_ui.busy {
                    return;
                }
                let col_count = st
                    .import_ui
                    .preview
                    .as_ref()
                    .map(|p| p.headers.len())
                    .unwrap_or(0);
                if idx >= col_count {
                    return;
                }
                st.import_ui.pending_move = None;
                st.import_ui.error_message.clear();
                if st.import_ui.editing_column == Some(idx) {
                    st.import_ui.editing_column = None;
                } else {
                    st.import_ui.editing_column = Some(idx);
                }
                let existing = st.active_project_record_count;
                let in_flight = st.in_flight_mutation;
                project_import_wizard(&bridge, &mut st.import_ui, existing, in_flight);
            });
    }

    // Close column target picker (restores safe modal focus when Fechar seletor unmounts — A1)
    {
        let weak = window.as_weak();
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_import_close_column_picker(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                {
                    let mut st = state.borrow_mut();
                    st.import_ui.editing_column = None;
                    st.import_ui.pending_move = None;
                    let existing = st.active_project_record_count;
                    let in_flight = st.in_flight_mutation;
                    project_import_wizard(&bridge, &mut st.import_ui, existing, in_flight);
                }
                bump_import_focus_tick(&bridge);
            });
    }

    // Choose destination target for editing column (prompts explicit move when occupied — IMP-02)
    {
        let weak = window.as_weak();
        let shared = Arc::clone(shared);
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_import_choose_target(move |target_code| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let Some(target) = code_to_target(target_code) else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let (cmd_opt, restore_modal_focus) = {
                    let mut st = state.borrow_mut();
                    if !st.import_ui.open || st.import_ui.busy {
                        return;
                    }
                    let Some(col_idx) = st.import_ui.editing_column else {
                        return;
                    };
                    let Some(preview) = st.import_ui.preview.as_ref() else {
                        return;
                    };
                    if col_idx >= preview.headers.len() {
                        return;
                    }
                    let occupied_other = if target == ColumnTarget::Ignore {
                        None
                    } else {
                        preview
                            .mapping
                            .iter()
                            .enumerate()
                            .find(|&(idx, &t)| idx != col_idx && t == target)
                            .map(|(idx, _)| idx)
                    };
                    let cmd = if let Some(other_idx) = occupied_other {
                        let from_label = column_display_label(&preview.headers, other_idx);
                        let to_label = column_display_label(&preview.headers, col_idx);
                        st.import_ui.pending_move = Some(PendingTargetMove {
                            target,
                            from_column: other_idx,
                            from_label,
                            to_column: col_idx,
                            to_label,
                        });
                        None
                    } else {
                        st.import_ui.pending_move = None;
                        st.import_ui.editing_column = None;
                        st.import_ui.error_message.clear();
                        st.import_ui.busy = true;
                        let dialog_gen = st.import_ui.dialog_gen;
                        Some(WorkspaceCommand::SetImportColumnTarget {
                            column_index: col_idx,
                            target,
                            dialog_gen,
                        })
                    };
                    let existing = st.active_project_record_count;
                    let in_flight = st.in_flight_mutation;
                    project_import_wizard(&bridge, &mut st.import_ui, existing, in_flight);
                    // Picker unmounts both when moving to conflict banner (A4) and when applying directly.
                    (cmd, true)
                };
                if restore_modal_focus {
                    bump_import_focus_tick(&bridge);
                }
                if let Some(cmd) = cmd_opt {
                    enqueue_workspace_command(&shared, cmd);
                }
            });
    }

    // Confirm moving an exclusive target from another column to the active column (IMP-02)
    {
        let weak = window.as_weak();
        let shared = Arc::clone(shared);
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_import_confirm_move_target(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let cmd_opt = {
                    let mut st = state.borrow_mut();
                    if !st.import_ui.open || st.import_ui.busy {
                        return;
                    }
                    let Some(pending) = st.import_ui.pending_move.take() else {
                        return;
                    };
                    st.import_ui.editing_column = None;
                    st.import_ui.error_message.clear();
                    st.import_ui.busy = true;
                    let dialog_gen = st.import_ui.dialog_gen;
                    let existing = st.active_project_record_count;
                    let in_flight = st.in_flight_mutation;
                    project_import_wizard(&bridge, &mut st.import_ui, existing, in_flight);
                    Some(WorkspaceCommand::MoveImportColumnTarget {
                        from_column: pending.from_column,
                        to_column: pending.to_column,
                        target: pending.target,
                        dialog_gen,
                    })
                };
                bump_import_focus_tick(&bridge);
                if let Some(cmd) = cmd_opt {
                    enqueue_workspace_command(&shared, cmd);
                }
            });
    }

    // Cancel moving an occupied exclusive target (preserves existing mapping & modal focus — A1)
    {
        let weak = window.as_weak();
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_import_cancel_move_target(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                {
                    let mut st = state.borrow_mut();
                    st.import_ui.pending_move = None;
                    let existing = st.active_project_record_count;
                    let in_flight = st.in_flight_mutation;
                    project_import_wizard(&bridge, &mut st.import_ui, existing, in_flight);
                }
                bump_import_focus_tick(&bridge);
            });
    }

    // Select conflict policy (0 = Append, 1 = Replace) when project already has records (IMP-03, U07)
    {
        let weak = window.as_weak();
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_import_set_conflict_policy(move |pol| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                if pol != 0 && pol != 1 {
                    return;
                }
                let bridge = window.global::<AppBridge>();
                let mut st = state.borrow_mut();
                if !st.import_ui.open || st.import_ui.busy {
                    return;
                }
                st.import_ui.conflict_policy = pol;
                st.import_ui.error_message.clear();
                let existing = st.active_project_record_count;
                let in_flight = st.in_flight_mutation;
                project_import_wizard(&bridge, &mut st.import_ui, existing, in_flight);
            });
    }

    // Confirm import: validate mapping, commit atomically to SQLite off-UI-thread (IMP-02, IMP-03, C1)
    {
        let weak = window.as_weak();
        let shared = Arc::clone(shared);
        let state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_import_confirm(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let cmd_opt = {
                    let mut st = state.borrow_mut();
                    if !st.import_ui.open {
                        return;
                    }
                    if st.import_ui.committing {
                        st.import_ui.error_message =
                            "Salvando importação no banco de dados. Aguarde a conclusão."
                                .to_string();
                        let existing = st.active_project_record_count;
                        let in_flight = st.in_flight_mutation;
                        project_import_wizard(&bridge, &mut st.import_ui, existing, in_flight);
                        return;
                    }
                    if st.import_ui.busy || st.in_flight_mutation {
                        st.import_ui.error_message =
                            "Aguarde a conclusão da operação em andamento antes de confirmar."
                                .to_string();
                        let existing = st.active_project_record_count;
                        let in_flight = st.in_flight_mutation;
                        project_import_wizard(&bridge, &mut st.import_ui, existing, in_flight);
                        return;
                    }
                    let Some(project_id) = st.active_project_id.clone() else {
                        st.import_ui.error_message =
                            "Nenhum projeto ativo para receber a importação.".to_string();
                        let existing = st.active_project_record_count;
                        let in_flight = st.in_flight_mutation;
                        project_import_wizard(&bridge, &mut st.import_ui, existing, in_flight);
                        return;
                    };
                    let Some(preview) = st.import_ui.preview.as_ref() else {
                        st.import_ui.error_message =
                            "Carregue uma planilha CSV ou XLSX válida antes de confirmar (IMP-01)."
                                .to_string();
                        let existing = st.active_project_record_count;
                        let in_flight = st.in_flight_mutation;
                        project_import_wizard(&bridge, &mut st.import_ui, existing, in_flight);
                        return;
                    };
                    if let Some(mapping_err) = preview.mapping_error.clone() {
                        st.import_ui.error_message = mapping_err;
                        let existing = st.active_project_record_count;
                        let in_flight = st.in_flight_mutation;
                        project_import_wizard(&bridge, &mut st.import_ui, existing, in_flight);
                        return;
                    }
                    let policy = if st.active_project_record_count > 0 {
                        Some(if st.import_ui.conflict_policy == 1 {
                            ImportConflictPolicy::Replace
                        } else {
                            ImportConflictPolicy::Append
                        })
                    } else {
                        None
                    };
                    st.in_flight_mutation = true;
                    st.import_ui.busy = true;
                    st.import_ui.committing = true;
                    st.import_ui.error_message.clear();
                    st.import_ui.editing_column = None;
                    st.import_ui.pending_move = None;
                    let dialog_gen = st.import_ui.dialog_gen;
                    let query = st.active_query.clone();
                    let existing = st.active_project_record_count;
                    project_import_wizard(&bridge, &mut st.import_ui, existing, true);
                    Some(WorkspaceCommand::CommitProjectImport {
                        project_id,
                        policy,
                        dialog_gen,
                        query,
                    })
                };
                if let Some(cmd) = cmd_opt {
                    bridge.set_projects_busy(true);
                    enqueue_workspace_command(&shared, cmd);
                }
            });
    }

    // Dismiss post-import success banner on Stage 1 Demand
    {
        let weak = window.as_weak();
        window
            .global::<AppBridge>()
            .on_request_dismiss_import_banner(move || {
                if let Some(window) = weak.upgrade() {
                    window
                        .global::<AppBridge>()
                        .set_active_project_import_banner("".into());
                }
            });
    }
}

fn bump_import_focus_tick(bridge: &AppBridge<'_>) {
    bridge.set_import_focus_tick(bridge.get_import_focus_tick().wrapping_add(1));
}

fn sync_shared_import_gen(shared: &Arc<(Mutex<SharedWorkspaceRuntime>, Condvar)>, dialog_gen: u64) {
    let (lock, _) = &**shared;
    let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    guard.import_dialog_gen.store(dialog_gen, Ordering::SeqCst);
}

fn select_garment_from_tree_search(
    bridge: &AppBridge<'_>,
    catalog: &Catalog,
    cat_ui: &mut CatalogUiState,
    gid: &GarmentId,
) {
    let Some((ancestors, _garment)) = catalog.garment_path(gid) else {
        return;
    };
    cat_ui.tree_search.selected_garment_id = Some(gid.clone());
    cat_ui.tree_search.previous_selected_garment_id = Some(gid.clone());
    cat_ui.tree_search.open = false;
    // Clear query so the closed input reveals the active selection label cleanly (H5).
    cat_ui.tree_search.query.clear();
    cat_ui.section_stack = ancestors.into_iter().map(|s| s.id.clone()).collect();
    clear_notice(bridge);
    cat_ui.open_edit_garment(bridge, catalog, gid);
}

thread_local! {
    static UI_STATE_SLOTS: RefCell<Vec<(u64, std::rc::Weak<RefCell<UiWorkspaceState>>)>> =
        const { RefCell::new(Vec::new()) };
    static NEXT_UI_SLOT_ID: RefCell<u64> = const { RefCell::new(1) };
}

fn register_ui_state_slot(state: Rc<RefCell<UiWorkspaceState>>) -> u64 {
    let id = NEXT_UI_SLOT_ID.with(|seq| {
        let mut s = seq.borrow_mut();
        let current = *s;
        *s = current.saturating_add(1);
        current
    });
    UI_STATE_SLOTS.with(|slots| {
        let mut vec = slots.borrow_mut();
        vec.retain(|(_, w)| w.strong_count() > 0);
        vec.push((id, Rc::downgrade(&state)));
    });
    id
}

fn lookup_ui_state_slot(id: u64) -> Option<Rc<RefCell<UiWorkspaceState>>> {
    UI_STATE_SLOTS.with(|slots| {
        slots
            .borrow()
            .iter()
            .find(|(slot_id, _)| *slot_id == id)
            .and_then(|(_, weak)| weak.upgrade())
    })
}

fn execute_workspace_command(
    port: &mut dyn WorkspacePersistencePort,
    worker_import: &mut Option<WorkerImportSession>,
    worker_catalog: &mut Catalog,
    import_dialog_gen: &AtomicU64,
    cmd: WorkspaceCommand,
) -> WorkspaceEvent {
    match cmd {
        WorkspaceCommand::LoadSnapshot { query } => {
            let outcome = match catch_unwind(AssertUnwindSafe(|| port.load_snapshot(&query))) {
                Ok(res) => res,
                Err(_) => Err("Erro interno inesperado ao carregar projetos.".to_string()),
            };
            WorkspaceEvent::SnapshotLoaded { query, outcome }
        }
        WorkspaceCommand::CreateProject {
            draft,
            dialog_gen,
            query,
        } => {
            let outcome = match catch_unwind(AssertUnwindSafe(|| {
                let opened = port.create_project(&draft)?;
                let snapshot = port.load_snapshot(&query)?;
                Ok((opened, snapshot))
            })) {
                Ok(res) => res,
                Err(_) => Err("Erro interno inesperado ao criar projeto.".to_string()),
            };
            WorkspaceEvent::ProjectCreated {
                dialog_gen,
                query,
                outcome,
            }
        }
        WorkspaceCommand::OpenProject {
            project_id,
            open_gen,
            query,
        } => {
            let outcome = match catch_unwind(AssertUnwindSafe(|| {
                let opened = port.open_project(&project_id)?;
                let snapshot = port.load_snapshot(&query)?;
                Ok((opened, snapshot))
            })) {
                Ok(res) => res,
                Err(_) => Err("Erro interno inesperado ao abrir projeto.".to_string()),
            };
            WorkspaceEvent::ProjectOpened {
                open_gen,
                query,
                outcome,
            }
        }
        WorkspaceCommand::RenameProject {
            project_id,
            new_name,
            dialog_gen,
            query,
        } => {
            let outcome = match catch_unwind(AssertUnwindSafe(|| {
                let updated = port.rename_project(&project_id, &new_name)?;
                let snapshot = port.load_snapshot(&query)?;
                Ok((updated, snapshot))
            })) {
                Ok(res) => res,
                Err(_) => Err("Erro interno inesperado ao renomear projeto.".to_string()),
            };
            WorkspaceEvent::ProjectRenamed {
                project_id,
                dialog_gen,
                query,
                outcome,
            }
        }
        WorkspaceCommand::DeleteProject {
            project_id,
            dialog_gen,
            query,
        } => {
            let outcome = match catch_unwind(AssertUnwindSafe(|| {
                port.delete_project(&project_id)?;
                port.load_snapshot(&query)
            })) {
                Ok(res) => res,
                Err(_) => Err("Erro interno inesperado ao excluir projeto.".to_string()),
            };
            WorkspaceEvent::ProjectDeleted {
                project_id,
                dialog_gen,
                query,
                outcome,
            }
        }
        WorkspaceCommand::CreateCatalogSection {
            parent,
            name,
            dialog_gen,
            query,
        } => {
            let outcome = match catch_unwind(AssertUnwindSafe(|| {
                port.create_catalog_section(parent.as_ref(), &name, &query)
            })) {
                Ok(res) => res,
                Err(_) => Err("Erro interno inesperado ao criar seção no catálogo.".to_string()),
            };
            WorkspaceEvent::CatalogSectionCreated {
                dialog_gen,
                query,
                outcome,
            }
        }
        WorkspaceCommand::CreateCatalogGarment {
            parent,
            name,
            dialog_gen,
            query,
        } => {
            let outcome = match catch_unwind(AssertUnwindSafe(|| {
                port.create_catalog_garment(&parent, &name, &query)
            })) {
                Ok(res) => res,
                Err(_) => {
                    Err("Erro interno inesperado ao criar vestimenta no catálogo.".to_string())
                }
            };
            WorkspaceEvent::CatalogGarmentCreated {
                dialog_gen,
                query,
                outcome,
            }
        }
        WorkspaceCommand::CreateCatalogSectionDraft {
            draft,
            draft_gen,
            query,
        } => {
            let outcome = match catch_unwind(AssertUnwindSafe(|| {
                port.create_catalog_section_draft(&draft, &query)
                    .map(|(_, snapshot)| snapshot)
            })) {
                Ok(res) => res,
                Err(_) => Err("Erro interno inesperado ao criar seção no catálogo.".to_string()),
            };
            WorkspaceEvent::CatalogDraftSaved {
                draft_gen,
                query,
                outcome,
            }
        }
        WorkspaceCommand::CreateCatalogGarmentDraft {
            draft,
            draft_gen,
            query,
        } => {
            let outcome = match catch_unwind(AssertUnwindSafe(|| {
                port.create_catalog_garment_draft(&draft, &query)
                    .map(|(_, snapshot)| snapshot)
            })) {
                Ok(res) => res,
                Err(_) => {
                    Err("Erro interno inesperado ao criar vestimenta no catálogo.".to_string())
                }
            };
            WorkspaceEvent::CatalogDraftSaved {
                draft_gen,
                query,
                outcome,
            }
        }
        WorkspaceCommand::SaveCatalogSectionEdit {
            draft,
            draft_gen,
            query,
        } => {
            let outcome = match catch_unwind(AssertUnwindSafe(|| {
                port.save_catalog_section_edit(&draft, &query)
            })) {
                Ok(res) => res,
                Err(_) => Err("Erro interno inesperado ao salvar seção do catálogo.".to_string()),
            };
            WorkspaceEvent::CatalogDraftSaved {
                draft_gen,
                query,
                outcome,
            }
        }
        WorkspaceCommand::SaveCatalogGarmentEdit {
            draft,
            draft_gen,
            query,
        } => {
            let outcome = match catch_unwind(AssertUnwindSafe(|| {
                port.save_catalog_garment_edit(&draft, &query)
            })) {
                Ok(res) => res,
                Err(_) => {
                    Err("Erro interno inesperado ao salvar vestimenta do catálogo.".to_string())
                }
            };
            WorkspaceEvent::CatalogDraftSaved {
                draft_gen,
                query,
                outcome,
            }
        }
        WorkspaceCommand::DeleteCatalogSection {
            section_id,
            delete_gen,
            query,
        } => {
            let outcome = match catch_unwind(AssertUnwindSafe(|| {
                port.delete_catalog_section(&section_id, &query)
            })) {
                Ok(res) => res,
                Err(_) => Err("Erro interno inesperado ao excluir seção do catálogo.".to_string()),
            };
            WorkspaceEvent::CatalogItemDeleted {
                delete_gen,
                query,
                outcome,
            }
        }
        WorkspaceCommand::DeleteCatalogGarment {
            garment_id,
            delete_gen,
            query,
        } => {
            let outcome = match catch_unwind(AssertUnwindSafe(|| {
                port.delete_catalog_garment(&garment_id, &query)
            })) {
                Ok(res) => res,
                Err(_) => {
                    Err("Erro interno inesperado ao excluir vestimenta do catálogo.".to_string())
                }
            };
            WorkspaceEvent::CatalogItemDeleted {
                delete_gen,
                query,
                outcome,
            }
        }
        WorkspaceCommand::LoadCatalogImage { path, draft_gen } => {
            let outcome =
                match catch_unwind(AssertUnwindSafe(|| port.load_catalog_image_file(&path))) {
                    Ok(res) => res,
                    Err(_) => Err("Erro interno inesperado ao ler arquivo de imagem.".to_string()),
                };
            WorkspaceEvent::CatalogImageLoaded { draft_gen, outcome }
        }
        WorkspaceCommand::LoadSpreadsheetFile { path, dialog_gen } => {
            *worker_import = None;
            let source_format = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_uppercase())
                .filter(|e| e == "CSV" || e == "XLSX")
                .unwrap_or_else(|| "PLANILHA".to_string());
            let outcome = match catch_unwind(AssertUnwindSafe(|| {
                let catalog = port.load_catalog()?;
                let session = port.load_spreadsheet_file(&path)?;
                let loaded = WorkerImportSession::from_loaded(session, source_format);
                let preview = loaded.build_preview(&catalog);
                Ok((loaded, catalog, preview))
            })) {
                Ok(Ok((loaded, catalog, preview))) => {
                    *worker_catalog = catalog;
                    *worker_import = Some(loaded);
                    Ok(preview)
                }
                Ok(Err(err)) => Err(err),
                Err(_) => Err("Erro interno inesperado ao ler a planilha selecionada.".to_string()),
            };
            WorkspaceEvent::ImportPreviewUpdated {
                dialog_gen,
                advance_to_step2: true,
                outcome,
            }
        }
        WorkspaceCommand::SelectImportSheet {
            sheet_index,
            dialog_gen,
        } => {
            let outcome = match worker_import.as_mut() {
                None => Err("Nenhuma planilha carregada para trocar de aba (IMP-01).".to_string()),
                Some(session) => match catch_unwind(AssertUnwindSafe(|| {
                    session.select_sheet(sheet_index)?;
                    Ok(session.build_preview(worker_catalog))
                })) {
                    Ok(res) => res,
                    Err(_) => Err("Erro interno inesperado ao trocar de aba.".to_string()),
                },
            };
            WorkspaceEvent::ImportPreviewUpdated {
                dialog_gen,
                advance_to_step2: false,
                outcome,
            }
        }
        WorkspaceCommand::SetImportColumnTarget {
            column_index,
            target,
            dialog_gen,
        } => {
            let outcome = match worker_import.as_mut() {
                None => Err("Nenhuma planilha carregada para mapear colunas (IMP-02).".to_string()),
                Some(session) => match catch_unwind(AssertUnwindSafe(|| {
                    session.set_column_target(column_index, target)?;
                    Ok(session.build_preview(worker_catalog))
                })) {
                    Ok(res) => res,
                    Err(_) => Err("Erro interno inesperado ao mapear coluna.".to_string()),
                },
            };
            WorkspaceEvent::ImportPreviewUpdated {
                dialog_gen,
                advance_to_step2: false,
                outcome,
            }
        }
        WorkspaceCommand::MoveImportColumnTarget {
            from_column,
            to_column,
            target,
            dialog_gen,
        } => {
            let outcome = match worker_import.as_mut() {
                None => Err("Nenhuma planilha carregada para mover destino (IMP-02).".to_string()),
                Some(session) => match catch_unwind(AssertUnwindSafe(|| {
                    session.move_column_target(from_column, to_column, target)?;
                    Ok(session.build_preview(worker_catalog))
                })) {
                    Ok(res) => res,
                    Err(_) => {
                        Err("Erro interno inesperado ao mover destino de coluna.".to_string())
                    }
                },
            };
            WorkspaceEvent::ImportPreviewUpdated {
                dialog_gen,
                advance_to_step2: false,
                outcome,
            }
        }
        WorkspaceCommand::CommitProjectImport {
            project_id,
            policy,
            dialog_gen,
            query,
        } => {
            let outcome = if import_dialog_gen.load(Ordering::SeqCst) != dialog_gen {
                Err(ImportCommitFailure {
                    message: "Importação cancelada antes da gravação (IMP-03).".to_string(),
                    refreshed_record_count: None,
                })
            } else {
                match worker_import.as_ref() {
                    None => Err(ImportCommitFailure {
                        message: "Nenhuma planilha carregada para confirmar importação (IMP-01)."
                            .to_string(),
                        refreshed_record_count: None,
                    }),
                    Some(loaded) => match catch_unwind(AssertUnwindSafe(|| {
                        port.commit_project_import(&project_id, loaded.session(), policy, &query)
                    })) {
                        Ok(res) => res,
                        Err(_) => Err(ImportCommitFailure {
                            message: "Erro interno inesperado ao salvar registros importados."
                                .to_string(),
                            refreshed_record_count: None,
                        }),
                    },
                }
            };
            if outcome.is_ok() {
                *worker_import = None;
            }
            WorkspaceEvent::ProjectImportCommitted {
                dialog_gen,
                query,
                outcome,
            }
        }
        WorkspaceCommand::DiscardImportSession => {
            *worker_import = None;
            WorkspaceEvent::ImportSessionDiscarded
        }
    }
}

fn publish_workspace_event(
    event: WorkspaceEvent,
    shared: &Arc<(Mutex<SharedWorkspaceRuntime>, Condvar)>,
    trigger: &Arc<dyn Fn() + Send + Sync>,
) {
    let (lock, cvar) = &**shared;
    {
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.inbox.push_back(event);
        guard.running = false;
        cvar.notify_all();
    }
    trigger();
}

fn drain_events_onto_window(
    window: &MainWindow,
    shared: &Arc<(Mutex<SharedWorkspaceRuntime>, Condvar)>,
    ui_state: &Rc<RefCell<UiWorkspaceState>>,
) {
    let (lock, _) = &**shared;
    let events: Vec<WorkspaceEvent> = {
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.inbox.drain(..).collect()
    };

    let bridge = window.global::<AppBridge>();
    let mut should_restore_focus = false;
    let mut refresh_query_needed: Option<String> = None;
    let mut discard_import_session = false;

    for event in events {
        match event {
            WorkspaceEvent::SnapshotLoaded { query, outcome } => {
                if ui_state.borrow().active_query != query {
                    continue;
                }
                match outcome {
                    Ok(snapshot) => {
                        bridge.set_projects_error("".into());
                        apply_snapshot(&bridge, ui_state, snapshot, true);
                    }
                    Err(err) => {
                        bridge.set_projects_error(sanitize_metadata_field(&err).into());
                    }
                }
            }
            WorkspaceEvent::ProjectCreated {
                dialog_gen,
                query,
                outcome,
            } => {
                ui_state.borrow_mut().in_flight_mutation = false;
                let still_current = ui_state.borrow().new_dialog_gen == dialog_gen
                    && bridge.get_new_project_dialog_open();
                match outcome {
                    Ok((opened, snapshot)) => {
                        let query_matches = ui_state.borrow().active_query == query;
                        if still_current {
                            apply_opened_project(&bridge, ui_state, &opened);
                            apply_snapshot(&bridge, ui_state, snapshot, query_matches);
                            bridge.set_new_project_dialog_open(false);
                            bridge.set_new_project_error("".into());
                            bridge.set_draft_catalog_notice("".into());
                            clear_notice(&bridge);
                            bridge.set_active_utility(UtilityView::None);
                            bridge.set_active_stage(ActiveStage::Demand);
                            apply_stage_copy(&bridge, ActiveStage::Demand);
                            should_restore_focus = true;
                        } else {
                            // Dialog was closed/cancelled before completion: keep persisted list
                            // accurate without hijacking navigation or clobbering another modal.
                            apply_snapshot(&bridge, ui_state, snapshot, query_matches);
                        }
                        if !query_matches {
                            refresh_query_needed = Some(ui_state.borrow().active_query.clone());
                        }
                    }
                    Err(err) => {
                        if still_current {
                            bridge.set_new_project_error(sanitize_metadata_field(&err).into());
                        }
                    }
                }
            }
            WorkspaceEvent::ProjectOpened {
                open_gen,
                query,
                outcome,
            } => {
                ui_state.borrow_mut().in_flight_mutation = false;
                let still_current = ui_state.borrow().open_gen == open_gen;
                match outcome {
                    Ok((opened, snapshot)) => {
                        let query_matches = ui_state.borrow().active_query == query;
                        if still_current
                            && !any_modal_open(&bridge)
                            && bridge.get_active_utility() == UtilityView::Projects
                        {
                            apply_opened_project(&bridge, ui_state, &opened);
                            apply_snapshot(&bridge, ui_state, snapshot, query_matches);
                            bridge.set_projects_error("".into());
                            clear_notice(&bridge);
                            bridge.set_active_utility(UtilityView::None);
                            bridge.set_active_stage(ActiveStage::Demand);
                            apply_stage_copy(&bridge, ActiveStage::Demand);
                            should_restore_focus = true;
                        } else {
                            apply_snapshot(&bridge, ui_state, snapshot, query_matches);
                        }
                        if !query_matches {
                            refresh_query_needed = Some(ui_state.borrow().active_query.clone());
                        }
                    }
                    Err(err) => {
                        if still_current {
                            bridge.set_projects_error(sanitize_metadata_field(&err).into());
                        }
                    }
                }
            }
            WorkspaceEvent::ProjectRenamed {
                project_id,
                dialog_gen,
                query,
                outcome,
            } => {
                ui_state.borrow_mut().in_flight_mutation = false;
                let still_current = ui_state.borrow().rename_dialog_gen == dialog_gen
                    && bridge.get_rename_project_dialog_open();
                match outcome {
                    Ok((updated_name, snapshot)) => {
                        let clean_name = sanitize_metadata_field(&updated_name);
                        {
                            let mut st = ui_state.borrow_mut();
                            if still_current {
                                st.rename_target_id = None;
                            }
                            if st.active_project_id.as_ref() == Some(&project_id) {
                                st.active_project_name.clone_from(&clean_name);
                                bridge.set_active_project_name(clean_name.clone().into());
                                bridge.set_drawer_title(format!("Resumo · {clean_name}").into());
                            }
                        }
                        let query_matches = ui_state.borrow().active_query == query;
                        apply_snapshot(&bridge, ui_state, snapshot, query_matches);
                        if !query_matches {
                            refresh_query_needed = Some(ui_state.borrow().active_query.clone());
                        }
                        if still_current {
                            bridge.set_rename_project_dialog_open(false);
                            bridge.set_rename_project_error("".into());
                            should_restore_focus = true;
                        }
                    }
                    Err(err) => {
                        if still_current {
                            bridge.set_rename_project_error(sanitize_metadata_field(&err).into());
                        }
                    }
                }
            }
            WorkspaceEvent::ProjectDeleted {
                project_id,
                dialog_gen,
                query,
                outcome,
            } => {
                ui_state.borrow_mut().in_flight_mutation = false;
                let still_current = ui_state.borrow().delete_dialog_gen == dialog_gen
                    && bridge.get_delete_project_dialog_open();
                match outcome {
                    Ok(snapshot) => {
                        let cleared_active = {
                            let mut st = ui_state.borrow_mut();
                            if still_current {
                                st.delete_target_id = None;
                            }
                            if st.active_project_id.as_ref() == Some(&project_id) {
                                st.active_project_id = None;
                                st.active_project_name.clear();
                                st.active_project_garment_ids.clear();
                                st.active_project_record_count = 0;
                                if st.import_ui.open {
                                    st.import_ui.close_and_invalidate();
                                    sync_shared_import_gen(shared, st.import_ui.dialog_gen);
                                    let in_flight = st.in_flight_mutation;
                                    project_import_wizard(&bridge, &mut st.import_ui, 0, in_flight);
                                    discard_import_session = true;
                                    should_restore_focus = true;
                                }
                                true
                            } else {
                                false
                            }
                        };
                        if cleared_active {
                            should_restore_focus |= clear_active_project_projection(&bridge);
                        }
                        let query_matches = ui_state.borrow().active_query == query;
                        apply_snapshot(&bridge, ui_state, snapshot, query_matches);
                        if !query_matches {
                            refresh_query_needed = Some(ui_state.borrow().active_query.clone());
                        }
                        if still_current {
                            bridge.set_delete_project_dialog_open(false);
                            bridge.set_delete_project_error("".into());
                            should_restore_focus = true;
                        }
                    }
                    Err(err) => {
                        if still_current {
                            bridge.set_delete_project_error(sanitize_metadata_field(&err).into());
                        }
                    }
                }
            }
            WorkspaceEvent::CatalogSectionCreated {
                dialog_gen,
                query,
                outcome,
            } => {
                ui_state.borrow_mut().in_flight_mutation = false;
                let still_current = ui_state.borrow().new_dialog_gen == dialog_gen
                    && bridge.get_new_project_dialog_open();
                match outcome {
                    Ok((_section_id, snapshot)) => {
                        let query_matches = ui_state.borrow().active_query == query;
                        apply_snapshot(&bridge, ui_state, snapshot, query_matches);
                        if !query_matches {
                            refresh_query_needed = Some(ui_state.borrow().active_query.clone());
                        }
                        if still_current {
                            bridge.set_contextual_item_name("".into());
                            bridge.set_contextual_item_error("".into());
                            bridge.set_draft_catalog_notice("".into());
                            project_draft_catalog_view(&bridge, &ui_state.borrow());
                        }
                    }
                    Err(err) => {
                        if still_current {
                            bridge.set_contextual_item_error(sanitize_metadata_field(&err).into());
                        }
                    }
                }
            }
            WorkspaceEvent::CatalogGarmentCreated {
                dialog_gen,
                query,
                outcome,
            } => {
                ui_state.borrow_mut().in_flight_mutation = false;
                let still_current = ui_state.borrow().new_dialog_gen == dialog_gen
                    && bridge.get_new_project_dialog_open();
                match outcome {
                    Ok((garment_id, snapshot)) => {
                        let query_matches = ui_state.borrow().active_query == query;
                        apply_snapshot(&bridge, ui_state, snapshot, query_matches);
                        if !query_matches {
                            refresh_query_needed = Some(ui_state.borrow().active_query.clone());
                        }
                        if still_current {
                            {
                                let mut st = ui_state.borrow_mut();
                                let catalog_snapshot = st.catalog.clone();
                                if !st.draft.garments().contains(&garment_id) {
                                    let _ = st.draft.toggle_garment(&catalog_snapshot, &garment_id);
                                }
                            }
                            bridge.set_contextual_item_name("".into());
                            bridge.set_contextual_item_error("".into());
                            bridge.set_draft_catalog_notice("".into());
                            project_draft_catalog_view(&bridge, &ui_state.borrow());
                        }
                    }
                    Err(err) => {
                        if still_current {
                            bridge.set_contextual_item_error(sanitize_metadata_field(&err).into());
                        }
                    }
                }
            }
            WorkspaceEvent::CatalogDraftSaved {
                draft_gen,
                query,
                outcome,
            } => {
                ui_state.borrow_mut().in_flight_mutation = false;
                let still_current = ui_state.borrow().catalog_ui.draft_gen == draft_gen
                    && !matches!(ui_state.borrow().catalog_ui.draft, CatalogDraftState::None);
                match outcome {
                    Ok(snapshot) => {
                        let query_matches = ui_state.borrow().active_query == query;
                        if still_current {
                            let mut st = ui_state.borrow_mut();
                            let UiWorkspaceState {
                                catalog,
                                catalog_ui,
                                ..
                            } = &mut *st;
                            catalog_ui.close_draft(&bridge, catalog);
                            should_restore_focus = true;
                        }
                        apply_snapshot(&bridge, ui_state, snapshot, query_matches);
                        if !query_matches {
                            refresh_query_needed = Some(ui_state.borrow().active_query.clone());
                        }
                    }
                    Err(err) => {
                        if still_current {
                            bridge.set_catalog_draft_error(sanitize_metadata_field(&err).into());
                        }
                    }
                }
            }
            WorkspaceEvent::CatalogItemDeleted {
                delete_gen,
                query,
                outcome,
            } => {
                ui_state.borrow_mut().in_flight_mutation = false;
                let still_current = ui_state.borrow().catalog_ui.delete_gen == delete_gen
                    && bridge.get_catalog_delete_dialog_open();
                match outcome {
                    Ok(snapshot) => {
                        if still_current {
                            {
                                let mut st = ui_state.borrow_mut();
                                st.catalog_ui.delete_target = None;
                                let UiWorkspaceState {
                                    catalog,
                                    catalog_ui,
                                    ..
                                } = &mut *st;
                                catalog_ui.close_draft(&bridge, catalog);
                            }
                            bridge.set_catalog_delete_dialog_open(false);
                            bridge.set_catalog_delete_error("".into());
                            should_restore_focus = true;
                        }
                        let query_matches = ui_state.borrow().active_query == query;
                        apply_snapshot(&bridge, ui_state, snapshot, query_matches);
                        if !query_matches {
                            refresh_query_needed = Some(ui_state.borrow().active_query.clone());
                        }
                    }
                    Err(err) => {
                        if still_current {
                            bridge.set_catalog_delete_error(sanitize_metadata_field(&err).into());
                        }
                    }
                }
            }
            WorkspaceEvent::CatalogImageLoaded { draft_gen, outcome } => {
                ui_state.borrow_mut().in_flight_mutation = false;
                let still_current = ui_state.borrow().catalog_ui.draft_gen == draft_gen
                    && !matches!(ui_state.borrow().catalog_ui.draft, CatalogDraftState::None);
                if !still_current {
                    continue;
                }
                match outcome {
                    Ok((img, decoded_thumb)) => {
                        let mut st = ui_state.borrow_mut();
                        let UiWorkspaceState {
                            catalog,
                            catalog_ui,
                            ..
                        } = &mut *st;
                        match catalog_ui.set_draft_image(img, &decoded_thumb) {
                            Ok(()) => {
                                catalog_ui.rep_tab = 2;
                                catalog_ui.unsaved_warning = false;
                                bridge.set_catalog_draft_error("".into());
                            }
                            Err(msg) => {
                                bridge.set_catalog_draft_error(msg.into());
                            }
                        }
                        project_draft_panel(&bridge, catalog, catalog_ui);
                    }
                    Err(err) => {
                        bridge.set_catalog_draft_error(sanitize_metadata_field(&err).into());
                    }
                }
            }
            WorkspaceEvent::ImportPreviewUpdated {
                dialog_gen,
                advance_to_step2,
                outcome,
            } => {
                let focus_modal = {
                    let mut st = ui_state.borrow_mut();
                    if st.import_ui.dialog_gen != dialog_gen || !st.import_ui.open {
                        continue;
                    }
                    let prev_step = st.import_ui.step;
                    st.import_ui.busy = false;
                    match outcome {
                        Ok(preview) => {
                            st.import_ui.error_message.clear();
                            st.import_ui.editing_column = None;
                            st.import_ui.pending_move = None;
                            st.import_ui.set_preview(Some(preview));
                            if advance_to_step2 {
                                st.import_ui.step = 2;
                            }
                        }
                        Err(err) => {
                            st.import_ui.error_message = sanitize_metadata_field(&err);
                        }
                    }
                    let existing = st.active_project_record_count;
                    let in_flight = st.in_flight_mutation;
                    let step_changed = st.import_ui.step != prev_step;
                    project_import_wizard(&bridge, &mut st.import_ui, existing, in_flight);
                    step_changed
                };
                if focus_modal {
                    bump_import_focus_tick(&bridge);
                }
            }
            WorkspaceEvent::ProjectImportCommitted {
                dialog_gen,
                query,
                outcome,
            } => {
                ui_state.borrow_mut().in_flight_mutation = false;
                let still_current = {
                    let st = ui_state.borrow();
                    st.import_ui.dialog_gen == dialog_gen && st.import_ui.open
                };
                match outcome {
                    Ok((opened, import_outcome, snapshot)) => {
                        let query_matches = ui_state.borrow().active_query == query;
                        let same_active_project = ui_state.borrow().active_project_id.as_ref()
                            == Some(opened.project.id());
                        if same_active_project {
                            apply_opened_project(&bridge, ui_state, &opened);
                            if !import_outcome.cancelled {
                                let imported_count = import_outcome.imported_records.len() as u64;
                                let added_garments =
                                    import_outcome.added_project_garments.len() as u64;
                                let mut banner = format!(
                                    "Importação aplicada: {} ({} no projeto).",
                                    plural(
                                        imported_count,
                                        "registro importado",
                                        "registros importados",
                                    ),
                                    plural(opened.summary.total_units, "unidade", "unidades"),
                                );
                                if added_garments > 0 {
                                    let integrated_phrase = if added_garments == 1 {
                                        "1 vestimenta integrada ao projeto.".to_string()
                                    } else {
                                        format!(
                                            "{added_garments} vestimentas integradas ao projeto."
                                        )
                                    };
                                    banner.push(' ');
                                    banner.push_str(&integrated_phrase);
                                }
                                if import_outcome.records_needing_review > 0 {
                                    let review_phrase =
                                        if import_outcome.records_needing_review == 1 {
                                            "1 registro aguarda revisão.".to_string()
                                        } else {
                                            format!(
                                                "{} registros aguardam revisão.",
                                                import_outcome.records_needing_review
                                            )
                                        };
                                    banner.push(' ');
                                    banner.push_str(&review_phrase);
                                }
                                bridge.set_active_project_import_banner(banner.into());
                            }
                        }
                        apply_snapshot(&bridge, ui_state, snapshot, query_matches);
                        if still_current {
                            let mut st = ui_state.borrow_mut();
                            st.import_ui.close_and_invalidate();
                            sync_shared_import_gen(shared, st.import_ui.dialog_gen);
                            let existing = st.active_project_record_count;
                            let in_flight = st.in_flight_mutation;
                            project_import_wizard(&bridge, &mut st.import_ui, existing, in_flight);
                            clear_notice(&bridge);
                            // Navigate to Stage 1 Demand so operator sees the import banner, TAM-04 demand, and review items (M4 / IMP-03).
                            if same_active_project && !import_outcome.cancelled {
                                bridge.set_active_utility(UtilityView::None);
                                bridge.set_active_stage(ActiveStage::Demand);
                                apply_stage_copy(&bridge, ActiveStage::Demand);
                            }
                            should_restore_focus = true;
                        } else {
                            let mut st = ui_state.borrow_mut();
                            st.import_ui.committing = false;
                            if st.import_ui.open {
                                let existing = st.active_project_record_count;
                                let in_flight = st.in_flight_mutation;
                                project_import_wizard(
                                    &bridge,
                                    &mut st.import_ui,
                                    existing,
                                    in_flight,
                                );
                            }
                        }
                        if !query_matches {
                            refresh_query_needed = Some(ui_state.borrow().active_query.clone());
                        }
                    }
                    Err(failure) => {
                        let mut st = ui_state.borrow_mut();
                        if let Some(real_count) = failure.refreshed_record_count {
                            st.active_project_record_count = real_count;
                        }
                        if still_current {
                            st.import_ui.busy = false;
                            st.import_ui.committing = false;
                            st.import_ui.error_message = sanitize_metadata_field(&failure.message);
                            let existing = st.active_project_record_count;
                            let in_flight = st.in_flight_mutation;
                            project_import_wizard(&bridge, &mut st.import_ui, existing, in_flight);
                        } else if st.import_ui.open {
                            st.import_ui.committing = false;
                            let existing = st.active_project_record_count;
                            let in_flight = st.in_flight_mutation;
                            project_import_wizard(&bridge, &mut st.import_ui, existing, in_flight);
                        }
                    }
                }
            }
            WorkspaceEvent::ImportSessionDiscarded => {}
        }
    }

    if discard_import_session {
        enqueue_workspace_command(shared, WorkspaceCommand::DiscardImportSession);
    }

    if let Some(q) = refresh_query_needed {
        enqueue_load_snapshot(shared, q);
    }

    let has_pending_work = {
        let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.running || !guard.queue.is_empty()
    };
    bridge.set_projects_busy(has_pending_work);

    if should_restore_focus {
        window.invoke_restore_window_focus();
    }
}

fn apply_snapshot(
    bridge: &AppBridge<'_>,
    ui_state: &Rc<RefCell<UiWorkspaceState>>,
    snapshot: WorkspaceSnapshot,
    update_project_rows: bool,
) {
    let active_id = {
        let mut st = ui_state.borrow_mut();
        st.catalog = snapshot.catalog;
        st.catalog_ui.garment_usage_counts = snapshot.garment_usage_counts;
        st.catalog_ui.unreadable_project_count = snapshot.unreadable_project_count;
        st.catalog_ui.install_worker_thumbnails(snapshot.thumbnails);
        let UiWorkspaceState {
            catalog,
            catalog_ui,
            draft_section_stack,
            active_project_id,
            active_project_garment_ids,
            ..
        } = &mut *st;
        // Reconcile NewProjectDialog catalog breadcrumb with authoritative paths after moves/deletions.
        if let Some(last_sid) = draft_section_stack.last().cloned() {
            if let Some(path) = catalog.section_path(&last_sid) {
                *draft_section_stack = path.into_iter().map(|s| s.id.clone()).collect();
            } else {
                draft_section_stack.retain(|sid| catalog.section(sid).is_some());
            }
        }
        // Keep active project garment names synchronized when garments are renamed in CatalogView (CAT-05).
        if active_project_id.is_some() {
            let garments_text = if active_project_garment_ids.is_empty() {
                "Nenhuma vestimenta inicial selecionada (pode adicionar na etapa Demanda)."
                    .to_string()
            } else {
                active_project_garment_ids
                    .iter()
                    .map(|gid| {
                        catalog
                            .garment(gid)
                            .map(|g| sanitize_metadata_field(&g.name))
                            .unwrap_or_else(|| format!("Vestimenta ({})", gid.as_str()))
                    })
                    .collect::<Vec<_>>()
                    .join(" · ")
            };
            bridge.set_active_project_garments_label(garments_text.into());
        }
        project_catalog_view(bridge, catalog, catalog_ui);
        active_project_id.clone()
    };

    if update_project_rows {
        bridge.set_projects_total_count(
            i32::try_from(snapshot.total_project_count).unwrap_or(i32::MAX),
        );
        let rows: Vec<ProjectListItem> = snapshot
            .projects
            .iter()
            .map(|card| map_project_list_item(card, active_id.as_ref()))
            .collect();
        bridge.set_projects_list(ModelRc::from(Rc::new(VecModel::from(rows))));
    }

    if bridge.get_new_project_dialog_open() {
        project_draft_catalog_view(bridge, &ui_state.borrow());
    }
}

fn apply_opened_project(
    bridge: &AppBridge<'_>,
    ui_state: &Rc<RefCell<UiWorkspaceState>>,
    opened: &OpenedProjectBundle,
) {
    let clean_name = sanitize_metadata_field(opened.project.name());
    let switched_project = {
        let mut st = ui_state.borrow_mut();
        let switched = st.active_project_id.as_ref() != Some(opened.project.id());
        st.active_project_id = Some(opened.project.id().clone());
        st.active_project_name.clone_from(&clean_name);
        st.active_project_garment_ids = opened.project.garments().to_vec();
        st.active_project_record_count = opened.summary.record_count;
        switched
    };
    if switched_project {
        bridge.set_active_project_import_banner("".into());
    }

    let summary = &opened.summary;
    bridge.set_has_active_project(true);
    bridge.set_active_project_name(clean_name.clone().into());
    bridge.set_active_project_client(
        opened
            .project
            .client_reference()
            .map(sanitize_metadata_field)
            .unwrap_or_else(|| "Sem cliente informado".to_string())
            .into(),
    );
    bridge.set_active_project_description(
        opened
            .project
            .description()
            .map(sanitize_metadata_field)
            .unwrap_or_else(|| "Sem descrição adicional.".to_string())
            .into(),
    );
    bridge.set_active_project_editor_label(
        editor_preference_label(opened.project.editor_preference()).into(),
    );
    let stats_text = format!(
        "{} · {} · {}",
        plural(summary.record_count as u64, "registro", "registros"),
        plural(summary.total_units, "unidade", "unidades"),
        plural(summary.garment_count as u64, "vestimenta", "vestimentas"),
    );
    bridge.set_active_project_stats_label(stats_text.clone().into());
    let garments_text = if opened.garment_names.is_empty() {
        "Nenhuma vestimenta inicial selecionada (pode adicionar na etapa Demanda).".to_string()
    } else {
        opened
            .garment_names
            .iter()
            .map(|name| sanitize_metadata_field(name))
            .collect::<Vec<_>>()
            .join(" · ")
    };
    bridge.set_active_project_garments_label(garments_text.into());

    // Real PRJ-03 gate computed directly by `grade-core` (`Project::has_sized_records()`).
    bridge.set_technical_stages_unlocked(summary.technical_context_unlocked);
    bridge.set_technical_stage_lock_reason(TECHNICAL_STAGE_LOCK_REASON.into());
    bridge.set_active_project_review_count(
        i32::try_from(summary.pending_record_count).unwrap_or(i32::MAX),
    );
    bridge.set_active_project_unresolved_buckets_count(
        i32::try_from(opened.unresolved_garment_buckets_count).unwrap_or(i32::MAX),
    );
    project_demand_rows(bridge, &opened.demand_rows);

    // Update GDrawer contextual summary honestly from `ProjectSummary` and `TAM-04` demand.
    bridge.set_drawer_title(format!("Resumo · {clean_name}").into());
    let mut drawer_body = if summary.technical_context_unlocked {
        format!(
            "{stats_text}. Etapas técnicas (Peças, Conferência e Produção) liberadas conforme PRJ-03. Registros em revisão: {}.",
            summary.pending_record_count,
        )
    } else {
        format!(
            "{stats_text}. Etapas técnicas bloqueadas até existir ao menos 1 registro com tamanho informado (PRJ-03).",
        )
    };
    if !opened.demand_rows.is_empty() {
        drawer_body.push_str("\n\nDemanda contextualizada (TAM-04):");
        for row in opened.demand_rows.iter().take(12) {
            drawer_body.push_str(&format!(
                "\n• {} · {} · {} — {}",
                sanitize_metadata_field(&row.garment_name),
                sanitize_metadata_field(&row.group_label),
                sanitize_metadata_field(&row.size_label),
                plural(row.total_quantity, "unidade", "unidades"),
            ));
        }
    }
    bridge.set_drawer_body(drawer_body.into());
}

fn clear_active_project_projection(bridge: &AppBridge<'_>) -> bool {
    bridge.set_has_active_project(false);
    bridge.set_active_project_name("Nenhum projeto aberto".into());
    bridge.set_active_project_client("".into());
    bridge.set_active_project_description("".into());
    bridge.set_active_project_editor_label("Sem editor definido".into());
    bridge.set_active_project_stats_label("".into());
    bridge.set_active_project_garments_label("".into());
    bridge.set_active_project_import_banner("".into());
    bridge.set_active_project_review_count(0);
    bridge.set_active_project_unresolved_buckets_count(0);
    bridge.set_active_project_demand_rows(ModelRc::from(Rc::new(
        VecModel::<DemandSummaryRow>::default(),
    )));
    bridge.set_technical_stages_unlocked(false);
    bridge.set_technical_stage_lock_reason(TECHNICAL_STAGE_LOCK_NO_PROJECT_REASON.into());
    bridge.set_active_stage(ActiveStage::Demand);
    clear_notice(bridge);
    // Prevent stranding on a now-locked stage 2-4 (H3).
    let redirected = if bridge.get_active_utility() == UtilityView::None {
        bridge.set_active_utility(UtilityView::Projects);
        apply_utility_copy(bridge, UtilityView::Projects);
        true
    } else {
        false
    };
    bridge.set_drawer_title("Resumo e pendências".into());
    bridge.set_drawer_body(
        "Nenhum projeto aberto. Crie ou abra um projeto em Projetos para acompanhar demanda e pendências."
            .into(),
    );
    redirected
}

fn project_draft_catalog_view(bridge: &AppBridge<'_>, st: &UiWorkspaceState) {
    let mut path_parts = vec!["Raiz".to_string()];
    for sid in &st.draft_section_stack {
        if let Some(sec) = st.catalog.section(sid) {
            path_parts.push(sanitize_metadata_field(&sec.name));
        }
    }
    bridge.set_draft_catalog_path(path_parts.join(" / ").into());
    bridge.set_draft_can_go_back(!st.draft_section_stack.is_empty());

    let (sections, garments) = match st.draft_section_stack.last() {
        Some(sid) => match st.catalog.section(sid) {
            Some(sec) => (sec.sections.as_slice(), sec.garments.as_slice()),
            None => (st.catalog.sections(), &[][..]),
        },
        None => (st.catalog.sections(), &[][..]),
    };

    let section_rows: Vec<DraftSectionItem> = sections
        .iter()
        .map(|sec| {
            let (rep_kind, icon_name, thumb, _) = project_representation_cached(
                &sec.representation,
                st.catalog_ui.cached_section_thumb(&sec.id),
            );
            DraftSectionItem {
                id: sec.id.as_str().into(),
                name: sanitize_metadata_field(&sec.name).into(),
                child_summary: format!(
                    "{} · {}",
                    plural(sec.sections.len() as u64, "subseção", "subseções"),
                    plural(sec.garments.len() as u64, "vestimenta", "vestimentas"),
                )
                .into(),
                rep_kind,
                icon_name: icon_name.into(),
                image: thumb,
            }
        })
        .collect();
    bridge.set_draft_sections(ModelRc::from(Rc::new(VecModel::from(section_rows))));

    let garment_rows: Vec<DraftGarmentItem> = garments
        .iter()
        .map(|g| {
            let (rep_kind, icon_name, thumb, _) = project_representation_cached(
                &g.representation,
                st.catalog_ui.cached_garment_thumb(&g.id),
            );
            DraftGarmentItem {
                id: g.id.as_str().into(),
                name: sanitize_metadata_field(&g.name).into(),
                selected: st.draft.garments().contains(&g.id),
                rep_kind,
                icon_name: icon_name.into(),
                image: thumb,
            }
        })
        .collect();
    // Update `draft-garments` in place when the same level's rows are already mounted so toggling
    // a garment via keyboard preserves focus on the toggled row instead of destroying it (R1).
    let existing_garments = bridge.get_draft_garments();
    let same_garment_ids = existing_garments.row_count() == garment_rows.len()
        && garment_rows.iter().enumerate().all(|(idx, row)| {
            existing_garments
                .row_data(idx)
                .is_some_and(|prev| prev.id == row.id)
        });
    if same_garment_ids {
        for (idx, row) in garment_rows.into_iter().enumerate() {
            if existing_garments.row_data(idx).as_ref() != Some(&row) {
                existing_garments.set_row_data(idx, row);
            }
        }
    } else {
        bridge.set_draft_garments(ModelRc::from(Rc::new(VecModel::from(garment_rows))));
    }

    let selected_pills: Vec<SelectedGarmentPill> = st
        .draft
        .garments()
        .iter()
        .filter_map(|gid| {
            st.catalog.garment(gid).map(|g| SelectedGarmentPill {
                id: gid.as_str().into(),
                name: sanitize_metadata_field(&g.name).into(),
            })
        })
        .collect();
    bridge.set_draft_selected_garments(ModelRc::from(Rc::new(VecModel::from(selected_pills))));
}

fn map_project_list_item(
    card: &ProjectCardSummary,
    active_id: Option<&ProjectId>,
) -> ProjectListItem {
    let display_name = sanitize_metadata_field(&card.display_name);
    let client_label = card
        .client_reference
        .as_deref()
        .map(|c| format!("Cliente: {}", sanitize_metadata_field(c)))
        .unwrap_or_else(|| "Sem cliente informado".to_string());
    let description = card
        .description
        .as_deref()
        .map(sanitize_metadata_field)
        .unwrap_or_default();
    let editor_label = editor_preference_label(card.editor_preference);
    let stats_label = format!(
        "{} · {} · {}",
        plural(card.record_count as u64, "registro", "registros"),
        plural(card.total_units, "unidade", "unidades"),
        plural(card.garment_count as u64, "vestimenta", "vestimentas"),
    );

    let sanitized_corrupted = card
        .corrupted_reason
        .as_deref()
        .map(sanitize_metadata_field);

    let (status_badge, status_kind) = if sanitized_corrupted.is_some() {
        ("[ERRO NO BANCO]".to_string(), 3)
    } else if card.pending_issue_count > 0 {
        (
            format!(
                "[{}]",
                plural(card.pending_issue_count as u64, "pendência", "pendências")
            ),
            2,
        )
    } else if card.technical_context_unlocked {
        ("[ETAPAS LIBERADAS]".to_string(), 1)
    } else {
        ("[AGUARDANDO DEMANDA]".to_string(), 0)
    };

    ProjectListItem {
        id: card.project_id.as_str().into(),
        name: display_name.into(),
        client_label: client_label.into(),
        description: description.into(),
        editor_label: editor_label.into(),
        stats_label: stats_label.into(),
        status_badge: status_badge.into(),
        status_kind,
        is_active: active_id == Some(&card.project_id),
        has_error: sanitized_corrupted.is_some(),
        error_detail: sanitized_corrupted.unwrap_or_default().into(),
    }
}

fn validate_user_name(raw: &str, empty_msg: &'static str) -> Result<String, &'static str> {
    if raw.chars().any(is_disallowed_control_or_bidi) {
        return Err("O nome não pode conter caracteres de controle ou formatação invisível.");
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(empty_msg);
    }
    Ok(trimmed.to_string())
}

fn validate_file_path(raw: &str, empty_msg: &'static str) -> Result<String, &'static str> {
    if raw.chars().any(is_disallowed_control_or_bidi) {
        return Err(
            "O caminho do arquivo não pode conter caracteres de controle ou formatação invisível.",
        );
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(empty_msg);
    }
    Ok(trimmed.to_string())
}

fn sanitize_optional_text(raw: &str) -> Option<String> {
    let cleaned = sanitize_metadata_field(raw);
    let trimmed = cleaned.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn is_disallowed_control_or_bidi(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}'
        )
}

fn editor_preference_from_index(idx: i32) -> Option<EditorPreference> {
    match idx {
        1 => Some(EditorPreference::TraceDraw),
        2 => Some(EditorPreference::CorelDraw),
        3 => Some(EditorPreference::AdobeIllustrator),
        _ => None,
    }
}

fn editor_preference_label(pref: Option<EditorPreference>) -> &'static str {
    match pref {
        Some(EditorPreference::TraceDraw) => "TraceDraw (pref.)",
        Some(EditorPreference::CorelDraw) => "CorelDRAW (pref.)",
        Some(EditorPreference::AdobeIllustrator) => "Adobe Illustrator (pref.)",
        None => "Sem editor definido",
    }
}

fn plural(count: u64, singular: &str, plural_word: &str) -> String {
    if count == 1 {
        format!("{count} {singular}")
    } else {
        format!("{count} {plural_word}")
    }
}

fn enqueue_load_snapshot(shared: &Arc<(Mutex<SharedWorkspaceRuntime>, Condvar)>, query: String) {
    let (lock, cvar) = &**shared;
    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    if guard.shutdown {
        return;
    }
    // Coalesce superseded queued snapshots to prevent search storms (H2).
    guard
        .queue
        .retain(|cmd| !matches!(cmd, WorkspaceCommand::LoadSnapshot { .. }));
    guard
        .queue
        .push_back(WorkspaceCommand::LoadSnapshot { query });
    cvar.notify_all();
}

fn enqueue_workspace_command(
    shared: &Arc<(Mutex<SharedWorkspaceRuntime>, Condvar)>,
    cmd: WorkspaceCommand,
) {
    let (lock, cvar) = &**shared;
    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    if guard.shutdown {
        return;
    }
    guard.queue.push_back(cmd);
    cvar.notify_all();
}
