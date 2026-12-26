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
    SectionEditDraft, SectionId, normalize_search_key,
};
use grade_core::import::{ColumnTarget, ImportConflictPolicy, ImportOutcome};
use grade_core::parse_quantity;
use grade_core::project::{EditorPreference, Project, ProjectDraft, ProjectId, ProjectSummary};
use grade_core::records::{RecordId, VariationId};
use grade_core::sizing::{SizeGroupId, SizeId};
use slint::{ComponentHandle, Model, ModelRc, VecModel};

use crate::catalog_icons::{DecodedThumbnail, project_representation_cached};
use crate::catalog_vm::{
    CatalogDeleteTarget, CatalogDraftState, CatalogUiState, evaluate_delete_guard,
    move_tree_search_highlight_in_place, project_catalog_view, project_draft_panel,
    project_tree_search, propose_draft_parent,
};
use crate::demand_vm::{
    DemandCellPickerState, DemandConfirmTarget, DemandUiState, clear_add_garment_modal_props,
    clear_add_variation_props, clear_cell_picker_props, clear_confirm_props,
    move_add_garment_tree_highlight, project_add_garment_modal, project_cell_picker,
    project_demand_view, record_display_name,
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
    ActiveStage, AppBridge, DemandConfirmKind, DemandPendingIssueRow, DemandSummaryRow,
    DemandUnresolvedBucketRow, DemandVirtualRow, DraftGarmentItem, DraftSectionItem, MainWindow,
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
    DemandAddGarment {
        project_id: ProjectId,
        garment_id: GarmentId,
        project_gen: u64,
        modal_gen: u64,
        query: String,
    },
    DemandRemoveGarment {
        project_id: ProjectId,
        garment_id: GarmentId,
        project_gen: u64,
        confirm_gen: u64,
        query: String,
    },
    DemandAssociateBucket {
        project_id: ProjectId,
        record_ids: Vec<RecordId>,
        target_garment: GarmentId,
        add_garment_if_missing: bool,
        close_add_garment: bool,
        project_gen: u64,
        modal_gen: u64,
        query: String,
    },
    DemandCreateCatalogGarment {
        parent: SectionId,
        name: String,
        project_gen: u64,
        modal_gen: u64,
        query: String,
    },
    DemandAddVariation {
        project_id: ProjectId,
        garment_id: GarmentId,
        name: String,
        project_gen: u64,
        variation_gen: u64,
    },
    DemandAddAndAssignVariation {
        project_id: ProjectId,
        garment_id: GarmentId,
        record_id: RecordId,
        name: String,
        project_gen: u64,
    },
    DemandDeleteVariation {
        project_id: ProjectId,
        garment_id: GarmentId,
        variation_id: VariationId,
        project_gen: u64,
        confirm_gen: u64,
    },
    DemandAddRecord {
        project_id: ProjectId,
        garment_id: GarmentId,
        project_gen: u64,
    },
    DemandSetRecordName {
        project_id: ProjectId,
        record_id: RecordId,
        name: Option<String>,
        project_gen: u64,
    },
    DemandSetRecordNumber {
        project_id: ProjectId,
        record_id: RecordId,
        number: Option<String>,
        project_gen: u64,
    },
    DemandSetRecordQuantity {
        project_id: ProjectId,
        record_id: RecordId,
        raw_quantity: String,
        project_gen: u64,
    },
    DemandSetRecordGroup {
        project_id: ProjectId,
        record_id: RecordId,
        group_id: SizeGroupId,
        project_gen: u64,
    },
    DemandSetRecordSize {
        project_id: ProjectId,
        record_id: RecordId,
        size_id: SizeId,
        project_gen: u64,
    },
    DemandSetRecordVariation {
        project_id: ProjectId,
        record_id: RecordId,
        variation_id: Option<VariationId>,
        project_gen: u64,
    },
    DemandDeleteRecord {
        project_id: ProjectId,
        record_id: RecordId,
        project_gen: u64,
        confirm_gen: u64,
    },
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
    DemandProjectUpdated {
        project_gen: u64,
        focus_new_record: Option<RecordId>,
        open_size_picker_for: Option<RecordId>,
        variation_gen: Option<u64>,
        confirm_gen: Option<u64>,
        outcome: Result<OpenedProjectBundle, String>,
    },
    DemandProjectAndSnapshotUpdated {
        project_gen: u64,
        query: String,
        add_garment_gen: Option<u64>,
        confirm_gen: Option<u64>,
        from_bucket_apply: bool,
        outcome: Result<(OpenedProjectBundle, WorkspaceSnapshot), String>,
    },
    DemandCatalogGarmentCreated {
        project_gen: u64,
        modal_gen: u64,
        query: String,
        outcome: Result<(GarmentId, WorkspaceSnapshot), String>,
    },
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
    active_project: Option<Project>,
    active_project_summary: Option<ProjectSummary>,
    demand_ui: DemandUiState,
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
            active_project: None,
            active_project_summary: None,
            demand_ui: DemandUiState::default(),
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

    // Bind UI-06 Stage 1 Demand virtualized list, batch association (LIS-02), variations (LIS-04),
    // neutral garment removal (LIS-03), and GDrawer pending jump (PRJ-04) callbacks.
    bind_demand_callbacks(window, &shared, &ui_state);

    WorkspaceControllerHandle {
        guard: worker_guard,
        ui_state,
    }
}

fn bind_demand_callbacks(
    window: &MainWindow,
    shared: &Arc<(Mutex<SharedWorkspaceRuntime>, Condvar)>,
    ui_state: &Rc<RefCell<UiWorkspaceState>>,
) {
    // Empty-state "Preencher manualmente" (LIS-01): adds first line in first garment, or opens Add Garment modal if none exist.
    {
        let weak = window.as_weak();
        let shared = Arc::clone(shared);
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_start_manual(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let action = {
                    let mut st = ui_state.borrow_mut();
                    let Some(project_id) = st.active_project_id.clone() else {
                        return;
                    };
                    if let Some(first_gid) = st.active_project_garment_ids.first().cloned() {
                        st.demand_ui.collapsed_garments.remove(&first_gid);
                        st.demand_ui.last_active_garment_id = Some(first_gid.clone());
                        st.demand_ui.in_flight_demand_ops += 1;
                        let pgen = st.demand_ui.project_gen;
                        bridge.set_demand_busy(true);
                        Some(WorkspaceCommand::DemandAddRecord {
                            project_id,
                            garment_id: first_gid,
                            project_gen: pgen,
                        })
                    } else {
                        None
                    }
                };
                if let Some(cmd) = action {
                    enqueue_workspace_command(&shared, cmd);
                } else {
                    open_add_garment_dialog(&bridge, &ui_state, None);
                }
            });
    }

    // Dismiss Demand inline error banner
    {
        let weak = window.as_weak();
        window
            .global::<AppBridge>()
            .on_request_demand_dismiss_error(move || {
                if let Some(window) = weak.upgrade() {
                    window.global::<AppBridge>().set_demand_error("".into());
                }
            });
    }

    // Toggle collapsible LIS-02 unresolved buckets panel
    {
        let weak = window.as_weak();
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_toggle_buckets(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let mut st = ui_state.borrow_mut();
                st.demand_ui.buckets_expanded = !st.demand_ui.buckets_expanded;
                bridge.set_demand_buckets_expanded(st.demand_ui.buckets_expanded);
            });
    }

    // Open inline project-garment picker for LIS-02 bucket
    {
        let weak = window.as_weak();
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_open_bucket_picker(move |bucket_idx| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let Ok(idx) = usize::try_from(bucket_idx) else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let mut st = ui_state.borrow_mut();
                let source_label = {
                    let Some(ref project) = st.active_project else {
                        return;
                    };
                    let buckets = project.unresolved_garment_buckets();
                    let Some(bucket) = buckets.get(idx) else {
                        return;
                    };
                    bucket.source_label.clone()
                };
                st.demand_ui.cell_picker = DemandCellPickerState::BucketGarment {
                    bucket_index: idx,
                    source_label,
                };
                if let Some(ref project) = st.active_project {
                    project_cell_picker(&bridge, project, &st.catalog, &st.demand_ui);
                }
            });
    }

    // Apply LIS-02 batch association using the selected project garment
    {
        let weak = window.as_weak();
        let shared = Arc::clone(shared);
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_apply_bucket(move |bucket_idx| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let Ok(idx) = usize::try_from(bucket_idx) else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let cmd = {
                    let mut st = ui_state.borrow_mut();
                    let (Some(project_id), Some(project)) =
                        (st.active_project_id.clone(), st.active_project.as_ref())
                    else {
                        return;
                    };
                    let buckets = project.unresolved_garment_buckets();
                    let Some(bucket) = buckets.get(idx) else {
                        return;
                    };
                    let key = normalize_search_key(&bucket.source_label);
                    let Some(target_garment) = st.demand_ui.bucket_selected_garments.get(&key).cloned()
                    else {
                        bridge.set_demand_error(
                            "Escolha uma vestimenta destino antes de aplicar a associação em lote (LIS-02)."
                                .into(),
                        );
                        return;
                    };
                    st.demand_ui.cell_picker = DemandCellPickerState::None;
                    clear_cell_picker_props(&bridge);
                    st.demand_ui.in_flight_demand_ops += 1;
                    let pgen = st.demand_ui.project_gen;
                    let query = st.active_query.clone();
                    bridge.set_demand_busy(true);
                    bridge.set_demand_error("".into());
                    WorkspaceCommand::DemandAssociateBucket {
                        project_id,
                        record_ids: bucket.record_ids.clone(),
                        target_garment,
                        add_garment_if_missing: false,
                        close_add_garment: false,
                        project_gen: pgen,
                        modal_gen: 0,
                        query,
                    }
                };
                enqueue_workspace_command(&shared, cmd);
            });
    }

    // Open AddProjectGarmentDialog in LIS-02 bucket association mode
    {
        let weak = window.as_weak();
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_open_bucket_add_garment(move |bucket_idx| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let Ok(idx) = usize::try_from(bucket_idx) else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                if any_modal_open(&bridge) {
                    return;
                }
                let bucket_info = {
                    let st = ui_state.borrow();
                    st.active_project.as_ref().and_then(|project| {
                        project
                            .unresolved_garment_buckets()
                            .get(idx)
                            .map(|b| (b.source_label.clone(), b.record_ids.clone()))
                    })
                };
                if let Some(info) = bucket_info {
                    open_add_garment_dialog(&bridge, &ui_state, Some(info));
                }
            });
    }

    // Toggle collapse/expand garment block
    {
        let weak = window.as_weak();
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_toggle_garment_block(move |gid_str| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let gid = GarmentId::new(gid_str.to_string());
                let mut st = ui_state.borrow_mut();
                if st.demand_ui.collapsed_garments.contains(&gid) {
                    st.demand_ui.collapsed_garments.remove(&gid);
                    st.demand_ui.last_active_garment_id = Some(gid);
                } else {
                    st.demand_ui.collapsed_garments.insert(gid);
                }
                reproject_active_demand(&bridge, &mut st);
                drop(st);
                window.invoke_restore_window_focus();
            });
    }

    // Add record to garment block (LIS-01)
    {
        let weak = window.as_weak();
        let shared = Arc::clone(shared);
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_add_record(move |gid_str| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let gid = GarmentId::new(gid_str.to_string());
                let cmd = {
                    let mut st = ui_state.borrow_mut();
                    let Some(project_id) = st.active_project_id.clone() else {
                        return;
                    };
                    st.demand_ui.collapsed_garments.remove(&gid);
                    st.demand_ui.last_active_garment_id = Some(gid.clone());
                    st.demand_ui.in_flight_demand_ops += 1;
                    let pgen = st.demand_ui.project_gen;
                    bridge.set_demand_busy(true);
                    bridge.set_demand_error("".into());
                    WorkspaceCommand::DemandAddRecord {
                        project_id,
                        garment_id: gid,
                        project_gen: pgen,
                    }
                };
                enqueue_workspace_command(&shared, cmd);
            });
    }

    // Alt+N shortcut: add record to last active (or first) garment block; if 0 garments, open Add Garment modal (#22).
    {
        let weak = window.as_weak();
        let shared = Arc::clone(shared);
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_add_record_shortcut(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let action = {
                    let mut st = ui_state.borrow_mut();
                    let Some(project_id) = st.active_project_id.clone() else {
                        return;
                    };
                    let target_gid = st
                        .demand_ui
                        .last_active_garment_id
                        .clone()
                        .filter(|g| st.active_project_garment_ids.contains(g))
                        .or_else(|| st.active_project_garment_ids.first().cloned());
                    if let Some(gid) = target_gid {
                        st.demand_ui.collapsed_garments.remove(&gid);
                        st.demand_ui.last_active_garment_id = Some(gid.clone());
                        st.demand_ui.in_flight_demand_ops += 1;
                        let pgen = st.demand_ui.project_gen;
                        bridge.set_demand_busy(true);
                        bridge.set_demand_error("".into());
                        Some(WorkspaceCommand::DemandAddRecord {
                            project_id,
                            garment_id: gid,
                            project_gen: pgen,
                        })
                    } else {
                        None
                    }
                };
                if let Some(cmd) = action {
                    enqueue_workspace_command(&shared, cmd);
                } else if !any_modal_open(&bridge) {
                    open_add_garment_dialog(&bridge, &ui_state, None);
                }
            });
    }

    // Inline Name edited (LIS-01)
    {
        let weak = window.as_weak();
        let shared = Arc::clone(shared);
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_record_name_edited(move |rid_str, raw_val| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let rid = RecordId::new(rid_str.to_string());
                if raw_val.chars().any(is_disallowed_control_or_bidi) {
                    bridge.set_demand_error(
                        "O nome da linha não pode conter caracteres de controle ou formatação invisível."
                            .into(),
                    );
                    return;
                }
                let cleaned = {
                    let trimmed = raw_val.trim();
                    (!trimmed.is_empty()).then(|| trimmed.to_string())
                };
                let cmd = {
                    let mut st = ui_state.borrow_mut();
                    let Some(project_id) = st.active_project_id.clone() else {
                        return;
                    };
                    if let Some(gid) = st
                        .active_project
                        .as_ref()
                        .and_then(|p| p.record(&rid))
                        .and_then(|r| r.garment_id.clone())
                    {
                        st.demand_ui.last_active_garment_id = Some(gid);
                    }
                    st.demand_ui.in_flight_demand_ops += 1;
                    let pgen = st.demand_ui.project_gen;
                    if st.demand_ui.invalid_qty_drafts.is_empty() {
                        bridge.set_demand_error("".into());
                    }
                    WorkspaceCommand::DemandSetRecordName {
                        project_id,
                        record_id: rid,
                        name: cleaned,
                        project_gen: pgen,
                    }
                };
                enqueue_workspace_command(&shared, cmd);
            });
    }

    // Inline Number edited (LIS-01 — verbatim text preserving leading zeros like "07")
    {
        let weak = window.as_weak();
        let shared = Arc::clone(shared);
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_record_number_edited(move |rid_str, raw_val| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let rid = RecordId::new(rid_str.to_string());
                if raw_val.chars().any(is_disallowed_control_or_bidi) {
                    bridge.set_demand_error(
                        "O número da linha não pode conter caracteres de controle ou formatação invisível."
                            .into(),
                    );
                    return;
                }
                let cleaned = {
                    let trimmed = raw_val.trim();
                    (!trimmed.is_empty()).then(|| trimmed.to_string())
                };
                let cmd = {
                    let mut st = ui_state.borrow_mut();
                    let Some(project_id) = st.active_project_id.clone() else {
                        return;
                    };
                    if let Some(gid) = st
                        .active_project
                        .as_ref()
                        .and_then(|p| p.record(&rid))
                        .and_then(|r| r.garment_id.clone())
                    {
                        st.demand_ui.last_active_garment_id = Some(gid);
                    }
                    st.demand_ui.in_flight_demand_ops += 1;
                    let pgen = st.demand_ui.project_gen;
                    if st.demand_ui.invalid_qty_drafts.is_empty() {
                        bridge.set_demand_error("".into());
                    }
                    WorkspaceCommand::DemandSetRecordNumber {
                        project_id,
                        record_id: rid,
                        number: cleaned,
                        project_gen: pgen,
                    }
                };
                enqueue_workspace_command(&shared, cmd);
            });
    }

    // Inline Quantity edited (LIS-01 — blocks <= 0 or non-integer inline without silent 1)
    {
        let weak = window.as_weak();
        let shared = Arc::clone(shared);
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_record_quantity_edited(move |rid_str, raw_val| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let rid = RecordId::new(rid_str.to_string());
                let raw_str = raw_val.to_string();
                if raw_str.chars().any(is_disallowed_control_or_bidi) {
                    let mut st = ui_state.borrow_mut();
                    st.demand_ui
                        .invalid_qty_drafts
                        .insert(rid, sanitize_metadata_field(&raw_str));
                    bridge.set_demand_error(
                        "A quantidade não pode conter caracteres de controle ou formatação invisível (LIS-01)."
                            .into(),
                    );
                    reproject_active_demand(&bridge, &mut st);
                    return;
                }
                let trimmed = raw_str.trim();
                if parse_quantity(trimmed).is_err() {
                    let mut st = ui_state.borrow_mut();
                    if let Some(gid) = st
                        .active_project
                        .as_ref()
                        .and_then(|p| p.record(&rid))
                        .and_then(|r| r.garment_id.clone())
                    {
                        st.demand_ui.last_active_garment_id = Some(gid);
                    }
                    st.demand_ui
                        .invalid_qty_drafts
                        .insert(rid, sanitize_metadata_field(&raw_str));
                    bridge.set_demand_error(
                        "Quantidade inválida: informe um número inteiro positivo (maior que zero · LIS-01)."
                            .into(),
                    );
                    reproject_active_demand(&bridge, &mut st);
                    return;
                }
                let cmd = {
                    let mut st = ui_state.borrow_mut();
                    let Some(project_id) = st.active_project_id.clone() else {
                        return;
                    };
                    if let Some(gid) = st
                        .active_project
                        .as_ref()
                        .and_then(|p| p.record(&rid))
                        .and_then(|r| r.garment_id.clone())
                    {
                        st.demand_ui.last_active_garment_id = Some(gid);
                    }
                    st.demand_ui.invalid_qty_drafts.remove(&rid);
                    st.demand_ui.in_flight_demand_ops += 1;
                    let pgen = st.demand_ui.project_gen;
                    if st.demand_ui.invalid_qty_drafts.is_empty() {
                        bridge.set_demand_error("".into());
                    }
                    WorkspaceCommand::DemandSetRecordQuantity {
                        project_id,
                        record_id: rid,
                        raw_quantity: trimmed.to_string(),
                        project_gen: pgen,
                    }
                };
                enqueue_workspace_command(&shared, cmd);
            });
    }

    // Enter on Quantity cell: if last row in block & quantity valid, inserts a new line inheriting garment (LIS-01, U05)
    {
        let weak = window.as_weak();
        let shared = Arc::clone(shared);
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_record_quantity_enter(move |rid_str, gid_str, is_last| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let rid = RecordId::new(rid_str.to_string());
                let gid = GarmentId::new(gid_str.to_string());
                if !is_last {
                    return;
                }
                let cmd = {
                    let mut st = ui_state.borrow_mut();
                    let missing_saved_qty = st
                        .active_project
                        .as_ref()
                        .and_then(|p| p.record(&rid))
                        .is_some_and(|r| r.quantity.is_none());
                    if st.demand_ui.invalid_qty_drafts.contains_key(&rid) || missing_saved_qty {
                        bridge.set_demand_error(
                            "Corrija a quantidade (inteiro positivo) antes de inserir uma nova linha (LIS-01)."
                                .into(),
                        );
                        return;
                    }
                    let Some(project_id) = st.active_project_id.clone() else {
                        return;
                    };
                    st.demand_ui.last_active_garment_id = Some(gid.clone());
                    st.demand_ui.in_flight_demand_ops += 1;
                    let pgen = st.demand_ui.project_gen;
                    bridge.set_demand_busy(true);
                    bridge.set_demand_error("".into());
                    WorkspaceCommand::DemandAddRecord {
                        project_id,
                        garment_id: gid,
                        project_gen: pgen,
                    }
                };
                enqueue_workspace_command(&shared, cmd);
            });
    }

    // Open contextual Group picker (LIS-01)
    {
        let weak = window.as_weak();
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_open_group_picker(move |rid_str| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let rid = RecordId::new(rid_str.to_string());
                let mut st = ui_state.borrow_mut();
                if let Some(gid) = st
                    .active_project
                    .as_ref()
                    .and_then(|p| p.record(&rid))
                    .and_then(|r| r.garment_id.clone())
                {
                    st.demand_ui.last_active_garment_id = Some(gid);
                }
                st.demand_ui.highlighted_record_id = Some(rid.clone());
                st.demand_ui.cell_picker = DemandCellPickerState::Group { record_id: rid };
                reproject_active_demand(&bridge, &mut st);
            });
    }

    // Open contextual Size picker (LIS-01 — if group missing, explains and opens Group picker instead of silent disable)
    {
        let weak = window.as_weak();
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_open_size_picker(move |rid_str| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let rid = RecordId::new(rid_str.to_string());
                let mut st = ui_state.borrow_mut();
                if let Some(gid) = st
                    .active_project
                    .as_ref()
                    .and_then(|p| p.record(&rid))
                    .and_then(|r| r.garment_id.clone())
                {
                    st.demand_ui.last_active_garment_id = Some(gid);
                }
                let has_group = st
                    .active_project
                    .as_ref()
                    .and_then(|p| p.record(&rid))
                    .is_some_and(|r| r.group_id.is_some());
                st.demand_ui.highlighted_record_id = Some(rid.clone());
                if !has_group {
                    bridge.set_demand_error(
                        "Escolha primeiro o grupo de tamanhos desta linha para ver os tamanhos válidos (LIS-01)."
                            .into(),
                    );
                    st.demand_ui.cell_picker = DemandCellPickerState::Group { record_id: rid };
                } else {
                    if st.demand_ui.invalid_qty_drafts.is_empty() {
                        bridge.set_demand_error("".into());
                    }
                    st.demand_ui.cell_picker = DemandCellPickerState::Size {
                        record_id: rid,
                        after_group_change: false,
                    };
                }
                reproject_active_demand(&bridge, &mut st);
            });
    }

    // Open contextual Variation picker (LIS-04 — scoped strictly to this garment in this project)
    {
        let weak = window.as_weak();
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_open_variation_picker(move |rid_str| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let rid = RecordId::new(rid_str.to_string());
                let mut st = ui_state.borrow_mut();
                if let Some(gid) = st
                    .active_project
                    .as_ref()
                    .and_then(|p| p.record(&rid))
                    .and_then(|r| r.garment_id.clone())
                {
                    st.demand_ui.last_active_garment_id = Some(gid);
                }
                st.demand_ui.highlighted_record_id = Some(rid.clone());
                st.demand_ui.cell_picker = DemandCellPickerState::Variation { record_id: rid };
                reproject_active_demand(&bridge, &mut st);
            });
    }

    // Close contextual cell picker
    {
        let weak = window.as_weak();
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_close_cell_picker(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let mut st = ui_state.borrow_mut();
                st.demand_ui.cell_picker = DemandCellPickerState::None;
                clear_cell_picker_props(&bridge);
            });
    }

    // Choose option from contextual cell picker (Group / Size / Variation / Bucket Garment)
    {
        let weak = window.as_weak();
        let shared = Arc::clone(shared);
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_choose_cell_picker_option(move |opt_id, action_kind| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let cmd_opt = {
                    let mut st = ui_state.borrow_mut();
                    let Some(project_id) = st.active_project_id.clone() else {
                        return;
                    };
                    let pgen = st.demand_ui.project_gen;
                    match st.demand_ui.cell_picker.clone() {
                        DemandCellPickerState::None => None,
                        DemandCellPickerState::Group { record_id } => {
                            st.demand_ui.cell_picker = DemandCellPickerState::None;
                            clear_cell_picker_props(&bridge);
                            st.demand_ui.in_flight_demand_ops += 1;
                            bridge.set_demand_busy(true);
                            if st.demand_ui.invalid_qty_drafts.is_empty() {
                                bridge.set_demand_error("".into());
                            }
                            Some(WorkspaceCommand::DemandSetRecordGroup {
                                project_id,
                                record_id,
                                group_id: SizeGroupId::new(opt_id.to_string()),
                                project_gen: pgen,
                            })
                        }
                        DemandCellPickerState::Size { record_id, .. } => {
                            st.demand_ui.cell_picker = DemandCellPickerState::None;
                            clear_cell_picker_props(&bridge);
                            st.demand_ui.in_flight_demand_ops += 1;
                            bridge.set_demand_busy(true);
                            if st.demand_ui.invalid_qty_drafts.is_empty() {
                                bridge.set_demand_error("".into());
                            }
                            Some(WorkspaceCommand::DemandSetRecordSize {
                                project_id,
                                record_id,
                                size_id: SizeId::new(opt_id.to_string()),
                                project_gen: pgen,
                            })
                        }
                        DemandCellPickerState::Variation { record_id } => {
                            let garment_id = st
                                .active_project
                                .as_ref()
                                .and_then(|p| p.record(&record_id))
                                .and_then(|r| r.garment_id.clone());
                            // Validate garment_id BEFORE bumping in_flight_demand_ops / demand_busy (#5).
                            if action_kind == 2 && garment_id.is_none() {
                                st.demand_ui.cell_picker = DemandCellPickerState::None;
                                clear_cell_picker_props(&bridge);
                                None
                            } else {
                                st.demand_ui.cell_picker = DemandCellPickerState::None;
                                clear_cell_picker_props(&bridge);
                                st.demand_ui.in_flight_demand_ops += 1;
                                bridge.set_demand_busy(true);
                                if st.demand_ui.invalid_qty_drafts.is_empty() {
                                    bridge.set_demand_error("".into());
                                }
                                if action_kind == 1 {
                                    Some(WorkspaceCommand::DemandSetRecordVariation {
                                        project_id,
                                        record_id,
                                        variation_id: None,
                                        project_gen: pgen,
                                    })
                                } else if action_kind == 2 {
                                    Some(WorkspaceCommand::DemandAddAndAssignVariation {
                                        project_id,
                                        garment_id: garment_id.expect("checked Some above"),
                                        record_id,
                                        name: opt_id.to_string(),
                                        project_gen: pgen,
                                    })
                                } else {
                                    Some(WorkspaceCommand::DemandSetRecordVariation {
                                        project_id,
                                        record_id,
                                        variation_id: Some(VariationId::new(opt_id.to_string())),
                                        project_gen: pgen,
                                    })
                                }
                            }
                        }
                        DemandCellPickerState::BucketGarment { source_label, .. } => {
                            let key = normalize_search_key(&source_label);
                            st.demand_ui
                                .bucket_selected_garments
                                .insert(key, GarmentId::new(opt_id.to_string()));
                            st.demand_ui.cell_picker = DemandCellPickerState::None;
                            clear_cell_picker_props(&bridge);
                            reproject_active_demand(&bridge, &mut st);
                            None
                        }
                    }
                };
                // Always recover focus after unmounting the clicked cell-picker button (#10).
                window.invoke_restore_window_focus();
                if let Some(cmd) = cmd_opt {
                    enqueue_workspace_command(&shared, cmd);
                }
            });
    }

    // Request record deletion confirmation (LIS-01)
    {
        let weak = window.as_weak();
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_request_delete_record(move |rid_str| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                if any_modal_open(&bridge) {
                    return;
                }
                let rid = RecordId::new(rid_str.to_string());
                let mut st = ui_state.borrow_mut();
                let Some(rec) = st
                    .active_project
                    .as_ref()
                    .and_then(|p| p.record(&rid))
                    .cloned()
                else {
                    return;
                };
                let label = record_display_name(&rec);
                let qty_txt = rec
                    .quantity
                    .map(|q| plural(q.get(), "unidade", "unidades"))
                    .unwrap_or_else(|| "quantidade em revisão".to_string());
                st.demand_ui.confirm_target =
                    Some(DemandConfirmTarget::DeleteRecord { record_id: rid });
                st.demand_ui.confirm_gen = st.demand_ui.confirm_gen.wrapping_add(1);
                st.demand_ui.confirm_in_flight = false;
                bridge.set_status_popover(StatusPopoverKind::None);
                bridge.set_demand_confirm_kind(DemandConfirmKind::DeleteRecord);
                bridge.set_demand_confirm_title(format!("Remover linha \"{label}\"?").into());
                bridge.set_demand_confirm_body(
                    format!(
                        "Esta linha ({qty_txt}) será removida da lista do projeto e todas as contagens de registros, unidades e demanda (TAM-04) serão recalculadas."
                    )
                    .into(),
                );
                bridge.set_demand_confirm_detail(
                    "As vestimentas e os grupos do catálogo compartilhado não são alterados."
                        .into(),
                );
                bridge.set_demand_confirm_action_label("Remover linha".into());
                bridge.set_demand_confirm_is_neutral(false);
                bridge.set_demand_confirm_error("".into());
            });
    }

    // Open Add Variation modal (LIS-04)
    {
        let weak = window.as_weak();
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_open_add_variation(move |gid_str| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                if any_modal_open(&bridge) {
                    return;
                }
                let gid = GarmentId::new(gid_str.to_string());
                let mut st = ui_state.borrow_mut();
                let garment_name = st
                    .catalog
                    .garment(&gid)
                    .map(|g| sanitize_metadata_field(&g.name))
                    .unwrap_or_else(|| format!("Vestimenta ({})", gid.as_str()));
                st.demand_ui.add_variation_garment_id = Some(gid);
                st.demand_ui.add_variation_gen = st.demand_ui.add_variation_gen.wrapping_add(1);
                st.demand_ui.add_variation_in_flight = false;
                bridge.set_status_popover(StatusPopoverKind::None);
                bridge.set_demand_add_variation_garment_name(garment_name.into());
                bridge.set_demand_add_variation_input("".into());
                bridge.set_demand_add_variation_error("".into());
                bridge.set_demand_add_variation_open(true);
            });
    }

    // Close Add Variation modal
    {
        let weak = window.as_weak();
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_close_add_variation(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let mut st = ui_state.borrow_mut();
                st.demand_ui.add_variation_garment_id = None;
                st.demand_ui.add_variation_gen = st.demand_ui.add_variation_gen.wrapping_add(1);
                st.demand_ui.add_variation_in_flight = false;
                clear_add_variation_props(&bridge);
            });
    }

    // Explain blocked button inside Add Variation modal (#14)
    {
        let weak = window.as_weak();
        window
            .global::<AppBridge>()
            .on_request_demand_add_variation_explain_blocked(move |reason| {
                if let Some(window) = weak.upgrade() {
                    window
                        .global::<AppBridge>()
                        .set_demand_add_variation_error(sanitize_metadata_field(&reason).into());
                }
            });
    }

    // Clear Add Variation error on input edit
    {
        let weak = window.as_weak();
        window
            .global::<AppBridge>()
            .on_request_demand_clear_add_variation_error(move || {
                if let Some(window) = weak.upgrade() {
                    window
                        .global::<AppBridge>()
                        .set_demand_add_variation_error("".into());
                }
            });
    }

    // Confirm Add Variation (LIS-04 — guarded by variation_gen & in_flight #6)
    {
        let weak = window.as_weak();
        let shared = Arc::clone(shared);
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_confirm_add_variation(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let raw = bridge.get_demand_add_variation_input().to_string();
                let valid_name = match validate_user_name(
                    &raw,
                    "Informe o nome da variação para cadastrar nesta vestimenta (LIS-04).",
                ) {
                    Ok(name) => name,
                    Err(msg) => {
                        bridge.set_demand_add_variation_error(msg.into());
                        return;
                    }
                };
                let cmd = {
                    let mut st = ui_state.borrow_mut();
                    if st.demand_ui.add_variation_in_flight {
                        return;
                    }
                    let (Some(project_id), Some(garment_id)) = (
                        st.active_project_id.clone(),
                        st.demand_ui.add_variation_garment_id.clone(),
                    ) else {
                        return;
                    };
                    st.demand_ui.add_variation_in_flight = true;
                    st.demand_ui.in_flight_demand_ops += 1;
                    let pgen = st.demand_ui.project_gen;
                    let vgen = st.demand_ui.add_variation_gen;
                    bridge.set_demand_busy(true);
                    bridge.set_demand_add_variation_error("".into());
                    WorkspaceCommand::DemandAddVariation {
                        project_id,
                        garment_id,
                        name: valid_name,
                        project_gen: pgen,
                        variation_gen: vgen,
                    }
                };
                enqueue_workspace_command(&shared, cmd);
            });
    }

    // Request Delete Variation confirmation (LIS-04)
    {
        let weak = window.as_weak();
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_request_delete_variation(move |gid_str, vid_str| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                if any_modal_open(&bridge) {
                    return;
                }
                let gid = GarmentId::new(gid_str.to_string());
                let vid = VariationId::new(vid_str.to_string());
                let mut st = ui_state.borrow_mut();
                let confirmation = st
                    .active_project
                    .as_ref()
                    .and_then(|p| p.request_delete_variation(&gid, &vid).ok());
                let Some(conf) = confirmation else {
                    return;
                };
                let var_name = sanitize_metadata_field(conf.variation_name());
                let affected = conf.affected_record_count();
                conf.cancel();
                st.demand_ui.confirm_target = Some(DemandConfirmTarget::DeleteVariation {
                    garment_id: gid,
                    variation_id: vid,
                });
                st.demand_ui.confirm_gen = st.demand_ui.confirm_gen.wrapping_add(1);
                st.demand_ui.confirm_in_flight = false;
                bridge.set_status_popover(StatusPopoverKind::None);
                bridge.set_demand_confirm_kind(DemandConfirmKind::DeleteVariation);
                bridge.set_demand_confirm_title(format!("Remover variação \"{var_name}\"?").into());
                bridge.set_demand_confirm_body(
                    format!(
                        "A variação \"{var_name}\" será removida desta vestimenta do projeto ({}).",
                        plural(affected as u64, "linha afetada", "linhas afetadas"),
                    )
                    .into(),
                );
                bridge.set_demand_confirm_detail(
                    "As linhas que usam esta variação permanecem no projeto marcadas para revisão com o texto preservado (LIS-04)."
                        .into(),
                );
                bridge.set_demand_confirm_action_label("Remover variação".into());
                bridge.set_demand_confirm_is_neutral(false);
                bridge.set_demand_confirm_error("".into());
            });
    }

    // Request Neutral Garment Removal confirmation (LIS-03, U04 — NEVER destructive red!)
    {
        let weak = window.as_weak();
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_request_remove_garment(move |gid_str| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                if any_modal_open(&bridge) {
                    return;
                }
                let gid = GarmentId::new(gid_str.to_string());
                let mut st = ui_state.borrow_mut();
                let confirmation = st
                    .active_project
                    .as_ref()
                    .and_then(|p| p.request_remove_garment(&st.catalog, &gid).ok());
                let Some(conf) = confirmation else {
                    return;
                };
                let g_name = sanitize_metadata_field(conf.garment_name());
                let affected = conf.affected_record_count();
                let vars = conf.variation_count();
                conf.cancel();
                st.demand_ui.confirm_target =
                    Some(DemandConfirmTarget::RemoveGarment { garment_id: gid });
                st.demand_ui.confirm_gen = st.demand_ui.confirm_gen.wrapping_add(1);
                st.demand_ui.confirm_in_flight = false;
                bridge.set_status_popover(StatusPopoverKind::None);
                bridge.set_demand_confirm_kind(DemandConfirmKind::RemoveGarment);
                bridge.set_demand_confirm_title(
                    format!("Retirar \"{g_name}\" deste projeto?").into(),
                );
                bridge.set_demand_confirm_body(
                    format!(
                        "Ação neutra e reversível (LIS-03): {} permanecem preservados para reorganização em lote (LIS-02) e a vestimenta continua intacta no catálogo global (sem exclusão definitiva CAT-07).",
                        plural(affected as u64, "registro existente", "registros existentes"),
                    )
                    .into(),
                );
                bridge.set_demand_confirm_detail(
                    if vars > 0 {
                        format!(
                            "As {} cadastradas nesta vestimenta do projeto deixam de ficar ativas neste bloco e podem ser reassociadas depois.",
                            plural(vars as u64, "variação", "variações")
                        )
                    } else {
                        "Você pode incluir esta vestimenta novamente no projeto a qualquer momento via \"+ Adicionar vestimenta\"."
                            .to_string()
                    }
                    .into(),
                );
                bridge.set_demand_confirm_action_label("Retirar do projeto".into());
                bridge.set_demand_confirm_is_neutral(true);
                bridge.set_demand_confirm_error("".into());
            });
    }

    // Cancel confirmation modal
    {
        let weak = window.as_weak();
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_cancel_confirm(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let mut st = ui_state.borrow_mut();
                st.demand_ui.confirm_target = None;
                st.demand_ui.confirm_gen = st.demand_ui.confirm_gen.wrapping_add(1);
                st.demand_ui.confirm_in_flight = false;
                clear_confirm_props(&bridge);
            });
    }

    // Explain blocked button inside DemandConfirmDialog (#14)
    {
        let weak = window.as_weak();
        window
            .global::<AppBridge>()
            .on_request_demand_confirm_explain_blocked(move |reason| {
                if let Some(window) = weak.upgrade() {
                    window
                        .global::<AppBridge>()
                        .set_demand_confirm_error(sanitize_metadata_field(&reason).into());
                }
            });
    }

    // Accept confirmation modal (RemoveGarment / DeleteVariation / DeleteRecord — guarded by confirm_gen & in_flight #6)
    {
        let weak = window.as_weak();
        let shared = Arc::clone(shared);
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_accept_confirm(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let cmd = {
                    let mut st = ui_state.borrow_mut();
                    if st.demand_ui.confirm_in_flight {
                        return;
                    }
                    let (Some(project_id), Some(target)) = (
                        st.active_project_id.clone(),
                        st.demand_ui.confirm_target.clone(),
                    ) else {
                        return;
                    };
                    st.demand_ui.confirm_in_flight = true;
                    st.demand_ui.in_flight_demand_ops += 1;
                    let pgen = st.demand_ui.project_gen;
                    let cgen = st.demand_ui.confirm_gen;
                    let query = st.active_query.clone();
                    bridge.set_demand_busy(true);
                    bridge.set_demand_confirm_error("".into());
                    match target {
                        DemandConfirmTarget::RemoveGarment { garment_id } => {
                            WorkspaceCommand::DemandRemoveGarment {
                                project_id,
                                garment_id,
                                project_gen: pgen,
                                confirm_gen: cgen,
                                query,
                            }
                        }
                        DemandConfirmTarget::DeleteVariation {
                            garment_id,
                            variation_id,
                        } => WorkspaceCommand::DemandDeleteVariation {
                            project_id,
                            garment_id,
                            variation_id,
                            project_gen: pgen,
                            confirm_gen: cgen,
                        },
                        DemandConfirmTarget::DeleteRecord { record_id } => {
                            WorkspaceCommand::DemandDeleteRecord {
                                project_id,
                                record_id,
                                project_gen: pgen,
                                confirm_gen: cgen,
                            }
                        }
                    }
                };
                enqueue_workspace_command(&shared, cmd);
            });
    }

    // Open AddProjectGarmentDialog (normal LIS-03 mode)
    {
        let weak = window.as_weak();
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_open_add_garment(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                if any_modal_open(&bridge) {
                    return;
                }
                open_add_garment_dialog(&bridge, &ui_state, None);
            });
    }

    // Close AddProjectGarmentDialog
    {
        let weak = window.as_weak();
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_close_add_garment(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let mut st = ui_state.borrow_mut();
                st.demand_ui.add_garment_modal.open = false;
                st.demand_ui.add_garment_modal.in_flight = false;
                st.demand_ui.add_garment_modal.modal_gen =
                    st.demand_ui.add_garment_modal.modal_gen.wrapping_add(1);
                clear_add_garment_modal_props(&bridge);
            });
    }

    // Layered Esc inside AddProjectGarmentDialog (#9): close create panel -> restore tree -> close modal.
    {
        let weak = window.as_weak();
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_add_garment_escape(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let mut st = ui_state.borrow_mut();
                if st.demand_ui.add_garment_modal.create_open {
                    st.demand_ui.add_garment_modal.create_open = false;
                    st.demand_ui.add_garment_modal.tree_search.open = true;
                    bridge.set_demand_add_garment_create_error("".into());
                    reproject_add_garment_modal(&bridge, &mut st);
                    bridge.set_demand_modal_focus_tick(
                        bridge.get_demand_modal_focus_tick().wrapping_add(1),
                    );
                    return;
                }
                if st.demand_ui.add_garment_modal.tree_search.open
                    && !st.demand_ui.add_garment_modal.tree_search.query.is_empty()
                {
                    st.demand_ui.add_garment_modal.tree_search.query.clear();
                    st.demand_ui
                        .add_garment_modal
                        .tree_search
                        .selected_garment_id = st
                        .demand_ui
                        .add_garment_modal
                        .tree_search
                        .previous_selected_garment_id
                        .clone();
                    reproject_add_garment_modal(&bridge, &mut st);
                    return;
                }
                st.demand_ui.add_garment_modal.open = false;
                st.demand_ui.add_garment_modal.in_flight = false;
                st.demand_ui.add_garment_modal.modal_gen =
                    st.demand_ui.add_garment_modal.modal_gen.wrapping_add(1);
                clear_add_garment_modal_props(&bridge);
            });
    }

    // Blocked button explanations rendered INSIDE AddProjectGarmentDialog (#8)
    {
        let weak = window.as_weak();
        window
            .global::<AppBridge>()
            .on_request_demand_add_garment_explain_blocked(move |reason| {
                if let Some(window) = weak.upgrade() {
                    window
                        .global::<AppBridge>()
                        .set_demand_add_garment_error(sanitize_metadata_field(&reason).into());
                }
            });
    }
    {
        let weak = window.as_weak();
        window
            .global::<AppBridge>()
            .on_request_demand_add_garment_create_explain_blocked(move |reason| {
                if let Some(window) = weak.upgrade() {
                    window
                        .global::<AppBridge>()
                        .set_demand_add_garment_create_error(
                            sanitize_metadata_field(&reason).into(),
                        );
                }
            });
    }

    // AddProjectGarmentDialog GTreeSearchSelect callbacks
    {
        let weak = window.as_weak();
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_add_garment_tree_open(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let mut st = ui_state.borrow_mut();
                st.demand_ui.add_garment_modal.create_open = false;
                st.demand_ui
                    .add_garment_modal
                    .tree_search
                    .previous_selected_garment_id = st
                    .demand_ui
                    .add_garment_modal
                    .tree_search
                    .selected_garment_id
                    .clone();
                st.demand_ui.add_garment_modal.tree_search.open = true;
                reproject_add_garment_modal(&bridge, &mut st);
            });
    }
    {
        let weak = window.as_weak();
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_add_garment_tree_close(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let mut st = ui_state.borrow_mut();
                st.demand_ui.add_garment_modal.tree_search.open = false;
                st.demand_ui.add_garment_modal.tree_search.query.clear();
                st.demand_ui
                    .add_garment_modal
                    .tree_search
                    .selected_garment_id = st
                    .demand_ui
                    .add_garment_modal
                    .tree_search
                    .previous_selected_garment_id
                    .clone();
                reproject_add_garment_modal(&bridge, &mut st);
            });
    }
    {
        let weak = window.as_weak();
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_add_garment_tree_query(move |q| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let mut st = ui_state.borrow_mut();
                st.demand_ui.add_garment_modal.create_open = false;
                st.demand_ui.add_garment_modal.tree_search.open = true;
                st.demand_ui.add_garment_modal.tree_search.query = q.to_string();
                reproject_add_garment_modal(&bridge, &mut st);
            });
    }
    {
        let weak = window.as_weak();
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_add_garment_tree_clear(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let mut st = ui_state.borrow_mut();
                st.demand_ui.add_garment_modal.tree_search.query.clear();
                reproject_add_garment_modal(&bridge, &mut st);
            });
    }
    {
        let weak = window.as_weak();
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_add_garment_tree_move(move |delta| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let mut st = ui_state.borrow_mut();
                move_add_garment_tree_highlight(
                    &bridge,
                    &mut st.demand_ui.add_garment_modal,
                    delta,
                );
            });
    }
    {
        let weak = window.as_weak();
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_add_garment_tree_confirm_highlighted(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let mut st = ui_state.borrow_mut();
                if let Some(hid) = st
                    .demand_ui
                    .add_garment_modal
                    .tree_search
                    .highlighted_garment_id
                    .clone()
                {
                    st.demand_ui
                        .add_garment_modal
                        .tree_search
                        .selected_garment_id = Some(hid.clone());
                    st.demand_ui
                        .add_garment_modal
                        .tree_search
                        .previous_selected_garment_id = Some(hid);
                    bridge.set_demand_add_garment_error("".into());
                    reproject_add_garment_modal(&bridge, &mut st);
                }
            });
    }
    {
        let weak = window.as_weak();
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_add_garment_tree_select(move |gid_str| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let gid = GarmentId::new(gid_str.to_string());
                let mut st = ui_state.borrow_mut();
                st.demand_ui
                    .add_garment_modal
                    .tree_search
                    .selected_garment_id = Some(gid.clone());
                st.demand_ui
                    .add_garment_modal
                    .tree_search
                    .previous_selected_garment_id = Some(gid.clone());
                st.demand_ui
                    .add_garment_modal
                    .tree_search
                    .highlighted_garment_id = Some(gid);
                bridge.set_demand_add_garment_error("".into());
                reproject_add_garment_modal(&bridge, &mut st);
            });
    }

    // Contextual garment creation inside AddProjectGarmentDialog (CAT-04)
    {
        let weak = window.as_weak();
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_add_garment_toggle_create(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let mut st = ui_state.borrow_mut();
                st.demand_ui.add_garment_modal.create_open =
                    !st.demand_ui.add_garment_modal.create_open;
                bridge.set_demand_add_garment_create_error("".into());
                reproject_add_garment_modal(&bridge, &mut st);
            });
    }
    {
        let weak = window.as_weak();
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_add_garment_select_create_parent(move |sid_str| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let mut st = ui_state.borrow_mut();
                st.demand_ui.add_garment_modal.create_parent_id =
                    Some(SectionId::new(sid_str.to_string()));
                bridge.set_demand_add_garment_create_error("".into());
                reproject_add_garment_modal(&bridge, &mut st);
            });
    }
    {
        let weak = window.as_weak();
        window
            .global::<AppBridge>()
            .on_request_demand_add_garment_clear_create_error(move || {
                if let Some(window) = weak.upgrade() {
                    window
                        .global::<AppBridge>()
                        .set_demand_add_garment_create_error("".into());
                }
            });
    }
    {
        let weak = window.as_weak();
        let shared = Arc::clone(shared);
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_add_garment_confirm_create(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let raw_name = bridge.get_demand_add_garment_create_name().to_string();
                let valid_name = match validate_user_name(
                    &raw_name,
                    "Informe o nome da nova vestimenta para cadastrar no catálogo (CAT-04).",
                ) {
                    Ok(name) => name,
                    Err(msg) => {
                        bridge.set_demand_add_garment_create_error(msg.into());
                        return;
                    }
                };
                let cmd = {
                    let mut st = ui_state.borrow_mut();
                    if st.demand_ui.add_garment_modal.in_flight {
                        return;
                    }
                    let Some(parent) = st.demand_ui.add_garment_modal.create_parent_id.clone()
                    else {
                        bridge.set_demand_add_garment_create_error(
                            "Selecione uma seção pai no catálogo antes de criar a vestimenta (CAT-04)."
                                .into(),
                        );
                        return;
                    };
                    st.demand_ui.add_garment_modal.in_flight = true;
                    st.demand_ui.in_flight_demand_ops += 1;
                    let pgen = st.demand_ui.project_gen;
                    let modal_gen = st.demand_ui.add_garment_modal.modal_gen;
                    let query = st.active_query.clone();
                    bridge.set_demand_busy(true);
                    bridge.set_demand_add_garment_create_error("".into());
                    WorkspaceCommand::DemandCreateCatalogGarment {
                        parent,
                        name: valid_name,
                        project_gen: pgen,
                        modal_gen,
                        query,
                    }
                };
                enqueue_workspace_command(&shared, cmd);
            });
    }

    // Confirm AddProjectGarmentDialog (either add garment LIS-03 OR associate LIS-02 bucket — guarded by modal_gen & in_flight #6)
    {
        let weak = window.as_weak();
        let shared = Arc::clone(shared);
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_confirm_add_garment(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let cmd = {
                    let mut st = ui_state.borrow_mut();
                    if st.demand_ui.add_garment_modal.in_flight {
                        return;
                    }
                    let Some(project_id) = st.active_project_id.clone() else {
                        return;
                    };
                    let Some(selected_gid) = st
                        .demand_ui
                        .add_garment_modal
                        .tree_search
                        .selected_garment_id
                        .clone()
                    else {
                        bridge.set_demand_add_garment_error(
                            "Selecione uma vestimenta no catálogo antes de confirmar.".into(),
                        );
                        return;
                    };
                    let pgen = st.demand_ui.project_gen;
                    let mgen = st.demand_ui.add_garment_modal.modal_gen;
                    let query = st.active_query.clone();
                    if st.demand_ui.add_garment_modal.bucket_source_label.is_some() {
                        let record_ids = st.demand_ui.add_garment_modal.bucket_record_ids.clone();
                        st.demand_ui.add_garment_modal.in_flight = true;
                        st.demand_ui.in_flight_demand_ops += 1;
                        bridge.set_demand_busy(true);
                        bridge.set_demand_add_garment_error("".into());
                        WorkspaceCommand::DemandAssociateBucket {
                            project_id,
                            record_ids,
                            target_garment: selected_gid,
                            add_garment_if_missing: true,
                            close_add_garment: true,
                            project_gen: pgen,
                            modal_gen: mgen,
                            query,
                        }
                    } else {
                        if st.active_project_garment_ids.contains(&selected_gid) {
                            bridge.set_demand_add_garment_error(
                                "Esta vestimenta já está incluída no projeto; inclusão duplicada não é permitida (LIS-03)."
                                    .into(),
                            );
                            return;
                        }
                        st.demand_ui.add_garment_modal.in_flight = true;
                        st.demand_ui.in_flight_demand_ops += 1;
                        bridge.set_demand_busy(true);
                        bridge.set_demand_add_garment_error("".into());
                        WorkspaceCommand::DemandAddGarment {
                            project_id,
                            garment_id: selected_gid,
                            project_gen: pgen,
                            modal_gen: mgen,
                            query,
                        }
                    }
                };
                enqueue_workspace_command(&shared, cmd);
            });
    }

    // Jump to pending record from GDrawer [Ir para linha] (PRJ-04 — navigates without auto-resolving)
    {
        let weak = window.as_weak();
        let ui_state = Rc::clone(ui_state);
        window
            .global::<AppBridge>()
            .on_request_demand_jump_to_record(move |rid_str| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let rid = RecordId::new(rid_str.to_string());

                // Navigate to Stage 1 Demand if currently elsewhere.
                bridge.set_status_popover(StatusPopoverKind::None);
                bridge.set_active_utility(UtilityView::None);
                bridge.set_active_stage(ActiveStage::Demand);
                apply_stage_copy(&bridge, ActiveStage::Demand);
                clear_notice(&bridge);

                let mut st = ui_state.borrow_mut();
                let target_garment = st
                    .active_project
                    .as_ref()
                    .and_then(|p| p.record(&rid))
                    .and_then(|r| r.garment_id.clone());

                if let Some(gid) = target_garment {
                    st.demand_ui.collapsed_garments.remove(&gid);
                    st.demand_ui.last_active_garment_id = Some(gid);
                } else {
                    // Unresolved garment bucket -> expand LIS-02 panel.
                    st.demand_ui.buckets_expanded = true;
                }
                st.demand_ui.highlighted_record_id = Some(rid.clone());
                reproject_active_demand(&bridge, &mut st);

                if let Some(&y_px) = st.demand_ui.record_y_offsets.get(&rid) {
                    bridge.set_demand_scroll_target_y_px(y_px);
                    bridge.set_demand_scroll_tick(bridge.get_demand_scroll_tick().wrapping_add(1));
                    bridge.set_demand_focus_record_id(rid.as_str().into());
                    bridge.set_demand_focus_cell(0);
                    bridge.set_demand_focus_tick(bridge.get_demand_focus_tick().wrapping_add(1));
                }
            });
    }
}

fn open_add_garment_dialog(
    bridge: &AppBridge<'_>,
    ui_state: &Rc<RefCell<UiWorkspaceState>>,
    bucket: Option<(String, Vec<RecordId>)>,
) {
    let mut st = ui_state.borrow_mut();
    if st.active_project.is_none() {
        return;
    }
    st.demand_ui.add_garment_modal.open = true;
    st.demand_ui.add_garment_modal.in_flight = false;
    st.demand_ui.add_garment_modal.modal_gen =
        st.demand_ui.add_garment_modal.modal_gen.wrapping_add(1);
    st.demand_ui.add_garment_modal.tree_search.open = true;
    st.demand_ui.add_garment_modal.tree_search.query.clear();
    st.demand_ui
        .add_garment_modal
        .tree_search
        .selected_garment_id = None;
    st.demand_ui
        .add_garment_modal
        .tree_search
        .previous_selected_garment_id = None;
    st.demand_ui
        .add_garment_modal
        .tree_search
        .highlighted_garment_id = None;
    st.demand_ui.add_garment_modal.create_open = false;
    match bucket {
        Some((label, ids)) => {
            st.demand_ui.add_garment_modal.bucket_source_label = Some(label);
            st.demand_ui.add_garment_modal.bucket_record_ids = ids;
        }
        None => {
            st.demand_ui.add_garment_modal.bucket_source_label = None;
            st.demand_ui.add_garment_modal.bucket_record_ids.clear();
        }
    }
    bridge.set_status_popover(StatusPopoverKind::None);
    bridge.set_demand_add_garment_error("".into());
    bridge.set_demand_add_garment_create_name("".into());
    bridge.set_demand_add_garment_create_error("".into());
    reproject_add_garment_modal(bridge, &mut st);
}

fn reproject_add_garment_modal(bridge: &AppBridge<'_>, st: &mut UiWorkspaceState) {
    let UiWorkspaceState {
        catalog,
        catalog_ui,
        active_project,
        demand_ui,
        ..
    } = st;
    if let Some(project) = active_project.as_ref() {
        project_add_garment_modal(bridge, project, catalog, catalog_ui, demand_ui);
    }
}

fn reproject_active_demand(bridge: &AppBridge<'_>, st: &mut UiWorkspaceState) {
    let UiWorkspaceState {
        catalog,
        catalog_ui,
        active_project,
        active_project_summary,
        demand_ui,
        ..
    } = st;
    if let (Some(project), Some(summary)) =
        (active_project.as_ref(), active_project_summary.as_ref())
    {
        project_demand_view(bridge, project, summary, catalog, catalog_ui, demand_ui);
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
        WorkspaceCommand::DemandAddGarment {
            project_id,
            garment_id,
            project_gen,
            modal_gen,
            query,
        } => {
            let outcome = match catch_unwind(AssertUnwindSafe(|| {
                port.add_project_garment(&project_id, &garment_id, &query)
            })) {
                Ok(res) => res,
                Err(_) => {
                    Err("Erro interno inesperado ao adicionar vestimenta ao projeto.".to_string())
                }
            };
            WorkspaceEvent::DemandProjectAndSnapshotUpdated {
                project_gen,
                query,
                add_garment_gen: Some(modal_gen),
                confirm_gen: None,
                from_bucket_apply: false,
                outcome,
            }
        }
        WorkspaceCommand::DemandRemoveGarment {
            project_id,
            garment_id,
            project_gen,
            confirm_gen,
            query,
        } => {
            let outcome = match catch_unwind(AssertUnwindSafe(|| {
                port.remove_project_garment(&project_id, &garment_id, &query)
                    .map(|(_, opened, snapshot)| (opened, snapshot))
            })) {
                Ok(res) => res,
                Err(_) => {
                    Err("Erro interno inesperado ao retirar vestimenta do projeto.".to_string())
                }
            };
            WorkspaceEvent::DemandProjectAndSnapshotUpdated {
                project_gen,
                query,
                add_garment_gen: None,
                confirm_gen: Some(confirm_gen),
                from_bucket_apply: false,
                outcome,
            }
        }
        WorkspaceCommand::DemandAssociateBucket {
            project_id,
            record_ids,
            target_garment,
            add_garment_if_missing,
            close_add_garment,
            project_gen,
            modal_gen,
            query,
        } => {
            let outcome = match catch_unwind(AssertUnwindSafe(|| {
                port.associate_project_records_to_garment(
                    &project_id,
                    &record_ids,
                    &target_garment,
                    add_garment_if_missing,
                    &query,
                )
                .map(|(_, opened, snapshot)| (opened, snapshot))
            })) {
                Ok(res) => res,
                Err(_) => Err("Erro interno inesperado ao associar conjunto em lote.".to_string()),
            };
            WorkspaceEvent::DemandProjectAndSnapshotUpdated {
                project_gen,
                query,
                add_garment_gen: close_add_garment.then_some(modal_gen),
                confirm_gen: None,
                from_bucket_apply: !close_add_garment,
                outcome,
            }
        }
        WorkspaceCommand::DemandCreateCatalogGarment {
            parent,
            name,
            project_gen,
            modal_gen,
            query,
        } => {
            let outcome = match catch_unwind(AssertUnwindSafe(|| {
                port.create_catalog_garment(&parent, &name, &query)
            })) {
                Ok(res) => res,
                Err(_) => {
                    Err("Erro interno inesperado ao cadastrar vestimenta no catálogo.".to_string())
                }
            };
            WorkspaceEvent::DemandCatalogGarmentCreated {
                project_gen,
                modal_gen,
                query,
                outcome,
            }
        }
        WorkspaceCommand::DemandAddVariation {
            project_id,
            garment_id,
            name,
            project_gen,
            variation_gen,
        } => {
            let outcome = match catch_unwind(AssertUnwindSafe(|| {
                port.add_project_variation(&project_id, &garment_id, &name)
                    .map(|(_, opened)| opened)
            })) {
                Ok(res) => res,
                Err(_) => Err("Erro interno inesperado ao cadastrar variação.".to_string()),
            };
            WorkspaceEvent::DemandProjectUpdated {
                project_gen,
                focus_new_record: None,
                open_size_picker_for: None,
                variation_gen: Some(variation_gen),
                confirm_gen: None,
                outcome,
            }
        }
        WorkspaceCommand::DemandAddAndAssignVariation {
            project_id,
            garment_id,
            record_id,
            name,
            project_gen,
        } => {
            let outcome = match catch_unwind(AssertUnwindSafe(|| {
                port.add_and_assign_project_variation(&project_id, &garment_id, &record_id, &name)
                    .map(|(_, opened)| opened)
            })) {
                Ok(res) => res,
                Err(_) => {
                    Err("Erro interno inesperado ao cadastrar e associar variação.".to_string())
                }
            };
            WorkspaceEvent::DemandProjectUpdated {
                project_gen,
                focus_new_record: None,
                open_size_picker_for: None,
                variation_gen: None,
                confirm_gen: None,
                outcome,
            }
        }
        WorkspaceCommand::DemandDeleteVariation {
            project_id,
            garment_id,
            variation_id,
            project_gen,
            confirm_gen,
        } => {
            let outcome = match catch_unwind(AssertUnwindSafe(|| {
                port.delete_project_variation(&project_id, &garment_id, &variation_id)
            })) {
                Ok(res) => res,
                Err(_) => Err("Erro interno inesperado ao remover variação.".to_string()),
            };
            WorkspaceEvent::DemandProjectUpdated {
                project_gen,
                focus_new_record: None,
                open_size_picker_for: None,
                variation_gen: None,
                confirm_gen: Some(confirm_gen),
                outcome,
            }
        }
        WorkspaceCommand::DemandAddRecord {
            project_id,
            garment_id,
            project_gen,
        } => {
            let (focus_new_record, outcome) = match catch_unwind(AssertUnwindSafe(|| {
                port.add_project_record(&project_id, &garment_id)
            })) {
                Ok(Ok((rid, opened))) => (Some(rid), Ok(opened)),
                Ok(Err(err)) => (None, Err(err)),
                Err(_) => (
                    None,
                    Err("Erro interno inesperado ao adicionar linha.".to_string()),
                ),
            };
            WorkspaceEvent::DemandProjectUpdated {
                project_gen,
                focus_new_record,
                open_size_picker_for: None,
                variation_gen: None,
                confirm_gen: None,
                outcome,
            }
        }
        WorkspaceCommand::DemandSetRecordName {
            project_id,
            record_id,
            name,
            project_gen,
        } => {
            let outcome = match catch_unwind(AssertUnwindSafe(|| {
                port.set_project_record_name(&project_id, &record_id, name)
            })) {
                Ok(res) => res,
                Err(_) => Err("Erro interno inesperado ao salvar nome da linha.".to_string()),
            };
            WorkspaceEvent::DemandProjectUpdated {
                project_gen,
                focus_new_record: None,
                open_size_picker_for: None,
                variation_gen: None,
                confirm_gen: None,
                outcome,
            }
        }
        WorkspaceCommand::DemandSetRecordNumber {
            project_id,
            record_id,
            number,
            project_gen,
        } => {
            let outcome = match catch_unwind(AssertUnwindSafe(|| {
                port.set_project_record_number(&project_id, &record_id, number)
            })) {
                Ok(res) => res,
                Err(_) => Err("Erro interno inesperado ao salvar número da linha.".to_string()),
            };
            WorkspaceEvent::DemandProjectUpdated {
                project_gen,
                focus_new_record: None,
                open_size_picker_for: None,
                variation_gen: None,
                confirm_gen: None,
                outcome,
            }
        }
        WorkspaceCommand::DemandSetRecordQuantity {
            project_id,
            record_id,
            raw_quantity,
            project_gen,
        } => {
            let outcome = match catch_unwind(AssertUnwindSafe(|| {
                port.set_project_record_quantity(&project_id, &record_id, &raw_quantity)
            })) {
                Ok(res) => res,
                Err(_) => Err("Erro interno inesperado ao salvar quantidade.".to_string()),
            };
            WorkspaceEvent::DemandProjectUpdated {
                project_gen,
                focus_new_record: None,
                open_size_picker_for: None,
                variation_gen: None,
                confirm_gen: None,
                outcome,
            }
        }
        WorkspaceCommand::DemandSetRecordGroup {
            project_id,
            record_id,
            group_id,
            project_gen,
        } => {
            let (open_size_picker_for, outcome) = match catch_unwind(AssertUnwindSafe(|| {
                port.set_project_record_group(&project_id, &record_id, &group_id)
            })) {
                Ok(Ok((size_cleared, opened))) => (size_cleared.then_some(record_id), Ok(opened)),
                Ok(Err(err)) => (None, Err(err)),
                Err(_) => (
                    None,
                    Err("Erro interno inesperado ao alterar grupo da linha.".to_string()),
                ),
            };
            WorkspaceEvent::DemandProjectUpdated {
                project_gen,
                focus_new_record: None,
                open_size_picker_for,
                variation_gen: None,
                confirm_gen: None,
                outcome,
            }
        }
        WorkspaceCommand::DemandSetRecordSize {
            project_id,
            record_id,
            size_id,
            project_gen,
        } => {
            let outcome = match catch_unwind(AssertUnwindSafe(|| {
                port.set_project_record_size(&project_id, &record_id, &size_id)
            })) {
                Ok(res) => res,
                Err(_) => Err("Erro interno inesperado ao salvar tamanho.".to_string()),
            };
            WorkspaceEvent::DemandProjectUpdated {
                project_gen,
                focus_new_record: None,
                open_size_picker_for: None,
                variation_gen: None,
                confirm_gen: None,
                outcome,
            }
        }
        WorkspaceCommand::DemandSetRecordVariation {
            project_id,
            record_id,
            variation_id,
            project_gen,
        } => {
            let outcome = match catch_unwind(AssertUnwindSafe(|| {
                port.set_project_record_variation(&project_id, &record_id, variation_id.as_ref())
            })) {
                Ok(res) => res,
                Err(_) => Err("Erro interno inesperado ao salvar variação.".to_string()),
            };
            WorkspaceEvent::DemandProjectUpdated {
                project_gen,
                focus_new_record: None,
                open_size_picker_for: None,
                variation_gen: None,
                confirm_gen: None,
                outcome,
            }
        }
        WorkspaceCommand::DemandDeleteRecord {
            project_id,
            record_id,
            project_gen,
            confirm_gen,
        } => {
            let outcome = match catch_unwind(AssertUnwindSafe(|| {
                port.delete_project_record(&project_id, &record_id)
            })) {
                Ok(res) => res,
                Err(_) => Err("Erro interno inesperado ao remover linha.".to_string()),
            };
            WorkspaceEvent::DemandProjectUpdated {
                project_gen,
                focus_new_record: None,
                open_size_picker_for: None,
                variation_gen: None,
                confirm_gen: Some(confirm_gen),
                outcome,
            }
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
                            apply_opened_project(&bridge, ui_state, opened);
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
                            apply_opened_project(&bridge, ui_state, opened);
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
                                st.active_project = None;
                                st.active_project_summary = None;
                                st.demand_ui.reset_for_project_switch(&bridge);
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
                            let total_units = opened.summary.total_units;
                            apply_opened_project(&bridge, ui_state, opened);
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
                                    plural(total_units, "unidade", "unidades"),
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
            WorkspaceEvent::DemandProjectUpdated {
                project_gen,
                focus_new_record,
                open_size_picker_for,
                variation_gen,
                confirm_gen,
                outcome,
            } => {
                // Only decrement in_flight_demand_ops & modal flags when project_gen matches (#4, #6).
                let (is_current, var_matches, conf_matches) = {
                    let mut st = ui_state.borrow_mut();
                    let cur = st.demand_ui.project_gen == project_gen;
                    if !cur {
                        (false, false, false)
                    } else {
                        st.demand_ui.in_flight_demand_ops =
                            st.demand_ui.in_flight_demand_ops.saturating_sub(1);
                        bridge.set_demand_busy(st.demand_ui.in_flight_demand_ops > 0);
                        let vm = variation_gen.is_some_and(|g| st.demand_ui.add_variation_gen == g);
                        if vm {
                            st.demand_ui.add_variation_in_flight = false;
                        }
                        let cm = confirm_gen.is_some_and(|g| st.demand_ui.confirm_gen == g);
                        if cm {
                            st.demand_ui.confirm_in_flight = false;
                        }
                        (true, vm, cm)
                    }
                };
                if !is_current {
                    continue;
                }
                match outcome {
                    Ok(opened) => {
                        if var_matches {
                            ui_state.borrow_mut().demand_ui.add_variation_garment_id = None;
                            clear_add_variation_props(&bridge);
                            should_restore_focus = true;
                        }
                        if conf_matches {
                            ui_state.borrow_mut().demand_ui.confirm_target = None;
                            clear_confirm_props(&bridge);
                            should_restore_focus = true;
                        }
                        if let Some(ref rid) = open_size_picker_for {
                            let mut st = ui_state.borrow_mut();
                            st.demand_ui.highlighted_record_id = Some(rid.clone());
                            st.demand_ui.cell_picker = DemandCellPickerState::Size {
                                record_id: rid.clone(),
                                after_group_change: true,
                            };
                        }
                        if let Some(ref new_rid) = focus_new_record {
                            ui_state.borrow_mut().demand_ui.highlighted_record_id =
                                Some(new_rid.clone());
                        }
                        if ui_state.borrow().demand_ui.invalid_qty_drafts.is_empty() {
                            bridge.set_demand_error("".into());
                        }
                        apply_opened_project(&bridge, ui_state, opened);
                        if let Some(new_rid) = focus_new_record {
                            let y_opt = ui_state
                                .borrow()
                                .demand_ui
                                .record_y_offsets
                                .get(&new_rid)
                                .copied();
                            if let Some(y_px) = y_opt {
                                bridge.set_demand_scroll_target_y_px(y_px);
                                bridge.set_demand_scroll_tick(
                                    bridge.get_demand_scroll_tick().wrapping_add(1),
                                );
                            }
                            bridge.set_demand_focus_record_id(new_rid.as_str().into());
                            bridge.set_demand_focus_cell(0);
                            bridge.set_demand_focus_tick(
                                bridge.get_demand_focus_tick().wrapping_add(1),
                            );
                        }
                    }
                    Err(err) => {
                        let clean = sanitize_metadata_field(&err);
                        if var_matches && bridge.get_demand_add_variation_open() {
                            bridge.set_demand_add_variation_error(clean.into());
                        } else if conf_matches
                            && bridge.get_demand_confirm_kind() != DemandConfirmKind::None
                        {
                            bridge.set_demand_confirm_error(clean.into());
                        } else {
                            bridge.set_demand_error(clean.into());
                        }
                    }
                }
            }
            WorkspaceEvent::DemandProjectAndSnapshotUpdated {
                project_gen,
                query,
                add_garment_gen,
                confirm_gen,
                from_bucket_apply,
                outcome,
            } => {
                // Only decrement counters & update modals when project_gen & modal_gen match (#4, #6).
                let (is_current, ag_matches, conf_matches) = {
                    let mut st = ui_state.borrow_mut();
                    let cur = st.demand_ui.project_gen == project_gen;
                    if !cur {
                        (false, false, false)
                    } else {
                        st.demand_ui.in_flight_demand_ops =
                            st.demand_ui.in_flight_demand_ops.saturating_sub(1);
                        bridge.set_demand_busy(st.demand_ui.in_flight_demand_ops > 0);
                        let agm = add_garment_gen
                            .is_some_and(|g| st.demand_ui.add_garment_modal.modal_gen == g);
                        if agm {
                            st.demand_ui.add_garment_modal.in_flight = false;
                        }
                        let cm = confirm_gen.is_some_and(|g| st.demand_ui.confirm_gen == g);
                        if cm {
                            st.demand_ui.confirm_in_flight = false;
                        }
                        (true, agm, cm)
                    }
                };
                match outcome {
                    Ok((opened, snapshot)) => {
                        let query_matches = ui_state.borrow().active_query == query;
                        if is_current {
                            if ag_matches {
                                ui_state.borrow_mut().demand_ui.add_garment_modal.open = false;
                                clear_add_garment_modal_props(&bridge);
                                should_restore_focus = true;
                            }
                            if conf_matches {
                                ui_state.borrow_mut().demand_ui.confirm_target = None;
                                clear_confirm_props(&bridge);
                                should_restore_focus = true;
                            }
                            if from_bucket_apply {
                                // Recover focus when the LIS-02 bucket row/panel unmounts (#10).
                                should_restore_focus = true;
                            }
                            if ui_state.borrow().demand_ui.invalid_qty_drafts.is_empty() {
                                bridge.set_demand_error("".into());
                            }
                            apply_opened_project(&bridge, ui_state, opened);
                        }
                        apply_snapshot(&bridge, ui_state, snapshot, query_matches);
                        if !query_matches {
                            refresh_query_needed = Some(ui_state.borrow().active_query.clone());
                        }
                    }
                    Err(err) => {
                        let clean = sanitize_metadata_field(&err);
                        if is_current {
                            if ag_matches && bridge.get_demand_add_garment_open() {
                                bridge.set_demand_add_garment_error(clean.into());
                            } else if conf_matches
                                && bridge.get_demand_confirm_kind() != DemandConfirmKind::None
                            {
                                bridge.set_demand_confirm_error(clean.into());
                            } else {
                                bridge.set_demand_error(clean.into());
                            }
                        }
                    }
                }
            }
            WorkspaceEvent::DemandCatalogGarmentCreated {
                project_gen,
                modal_gen,
                query,
                outcome,
            } => {
                let is_current = {
                    let mut st = ui_state.borrow_mut();
                    let same_project = st.demand_ui.project_gen == project_gen;
                    if same_project {
                        st.demand_ui.in_flight_demand_ops =
                            st.demand_ui.in_flight_demand_ops.saturating_sub(1);
                        bridge.set_demand_busy(st.demand_ui.in_flight_demand_ops > 0);
                        if st.demand_ui.add_garment_modal.modal_gen == modal_gen {
                            st.demand_ui.add_garment_modal.in_flight = false;
                        }
                    }
                    same_project
                        && st.demand_ui.add_garment_modal.open
                        && st.demand_ui.add_garment_modal.modal_gen == modal_gen
                };
                match outcome {
                    Ok((garment_id, snapshot)) => {
                        let query_matches = ui_state.borrow().active_query == query;
                        if is_current {
                            let mut st = ui_state.borrow_mut();
                            st.demand_ui.add_garment_modal.create_open = false;
                            st.demand_ui.add_garment_modal.tree_search.open = true;
                            st.demand_ui.add_garment_modal.tree_search.query.clear();
                            st.demand_ui
                                .add_garment_modal
                                .tree_search
                                .selected_garment_id = Some(garment_id.clone());
                            st.demand_ui
                                .add_garment_modal
                                .tree_search
                                .previous_selected_garment_id = Some(garment_id.clone());
                            st.demand_ui
                                .add_garment_modal
                                .tree_search
                                .highlighted_garment_id = Some(garment_id);
                            bridge.set_demand_add_garment_create_name("".into());
                            bridge.set_demand_add_garment_create_error("".into());
                            // Restore focus inside modal after unmounting contextual create input (#9).
                            bridge.set_demand_modal_focus_tick(
                                bridge.get_demand_modal_focus_tick().wrapping_add(1),
                            );
                        }
                        apply_snapshot(&bridge, ui_state, snapshot, query_matches);
                        if !query_matches {
                            refresh_query_needed = Some(ui_state.borrow().active_query.clone());
                        }
                    }
                    Err(err) => {
                        if is_current {
                            bridge.set_demand_add_garment_create_error(
                                sanitize_metadata_field(&err).into(),
                            );
                        }
                    }
                }
            }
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
        reproject_active_demand(bridge, &mut st);
        st.active_project_id.clone()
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
    opened: OpenedProjectBundle,
) {
    let clean_name = sanitize_metadata_field(opened.project.name());
    let project_id = opened.project.id().clone();
    let client_text = opened
        .project
        .client_reference()
        .map(sanitize_metadata_field)
        .unwrap_or_else(|| "Sem cliente informado".to_string());
    let description_text = opened
        .project
        .description()
        .map(sanitize_metadata_field)
        .unwrap_or_else(|| "Sem descrição adicional.".to_string());
    let editor_label = editor_preference_label(opened.project.editor_preference());
    let stats_text = format!(
        "{} · {} · {}",
        plural(opened.summary.record_count as u64, "registro", "registros"),
        plural(opened.summary.total_units, "unidade", "unidades"),
        plural(
            opened.summary.garment_count as u64,
            "vestimenta",
            "vestimentas",
        ),
    );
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

    let unlocked = opened.summary.technical_context_unlocked;
    let pending_records = opened.summary.pending_record_count;
    let pending_issues = opened.summary.pending_issue_count();
    let unresolved_buckets = opened.unresolved_garment_buckets_count;
    let demand_rows = opened.demand_rows;

    let switched_project = {
        let mut st = ui_state.borrow_mut();
        let switched = st.active_project_id.as_ref() != Some(&project_id);
        st.active_project_id = Some(project_id.clone());
        st.active_project_name.clone_from(&clean_name);
        st.active_project_garment_ids = opened.project.garments().to_vec();
        st.active_project_record_count = opened.summary.record_count;
        st.active_project = Some(opened.project);
        st.active_project_summary = Some(opened.summary);
        if switched {
            st.demand_ui.reset_for_project_switch(bridge);
        }
        switched
    };
    if switched_project {
        bridge.set_active_project_import_banner("".into());
    }

    bridge.set_has_active_project(true);
    bridge.set_active_project_name(clean_name.clone().into());
    bridge.set_active_project_client(client_text.into());
    bridge.set_active_project_description(description_text.into());
    bridge.set_active_project_editor_label(editor_label.into());
    bridge.set_active_project_stats_label(stats_text.clone().into());
    bridge.set_active_project_garments_label(garments_text.into());

    // Real PRJ-03 gate computed directly by `grade-core` (`Project::has_sized_records()`).
    bridge.set_technical_stages_unlocked(unlocked);
    bridge.set_technical_stage_lock_reason(TECHNICAL_STAGE_LOCK_REASON.into());
    bridge.set_active_project_review_count(i32::try_from(pending_records).unwrap_or(i32::MAX));
    bridge.set_active_project_unresolved_buckets_count(
        i32::try_from(unresolved_buckets).unwrap_or(i32::MAX),
    );
    project_demand_rows(bridge, &demand_rows);

    // Keep active project's card in `ProjectsView` synchronized in-place with zero extra I/O (#16).
    sync_active_project_card_in_place(bridge, &project_id, &stats_text, pending_issues, unlocked);

    {
        let mut st = ui_state.borrow_mut();
        reproject_active_demand(bridge, &mut st);
    }

    // Update GDrawer contextual summary honestly from `ProjectSummary` and `TAM-04` demand.
    bridge.set_drawer_title(format!("Resumo · {clean_name}").into());
    let mut drawer_body = if unlocked {
        format!(
            "{stats_text}. Etapas técnicas (Peças, Conferência e Produção) liberadas conforme PRJ-03. Registros em revisão: {pending_records}.",
        )
    } else {
        format!(
            "{stats_text}. Etapas técnicas bloqueadas até existir ao menos 1 registro com tamanho informado (PRJ-03).",
        )
    };
    if !demand_rows.is_empty() {
        drawer_body.push_str("\n\nDemanda contextualizada (TAM-04):");
        for row in demand_rows.iter().take(12) {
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

fn sync_active_project_card_in_place(
    bridge: &AppBridge<'_>,
    project_id: &ProjectId,
    stats_text: &str,
    pending_issue_count: usize,
    unlocked: bool,
) {
    let model = bridge.get_projects_list();
    let target = project_id.as_str();
    for idx in 0..model.row_count() {
        if let Some(mut item) = model.row_data(idx)
            && item.id.as_str() == target
            && !item.has_error
        {
            item.stats_label = stats_text.into();
            let (badge, kind) = if pending_issue_count > 0 {
                (
                    format!(
                        "[{}]",
                        plural(pending_issue_count as u64, "pendência", "pendências")
                    ),
                    2,
                )
            } else if unlocked {
                ("[ETAPAS LIBERADAS]".to_string(), 1)
            } else {
                ("[AGUARDANDO DEMANDA]".to_string(), 0)
            };
            item.status_badge = badge.into();
            item.status_kind = kind;
            item.is_active = true;
            model.set_row_data(idx, item);
            break;
        }
    }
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
    bridge.set_active_project_record_count(0);
    bridge.set_active_project_total_units(0);
    bridge.set_active_project_garment_count(0);
    bridge.set_active_project_demand_rows(ModelRc::from(Rc::new(
        VecModel::<DemandSummaryRow>::default(),
    )));
    bridge.set_demand_pending_issues(ModelRc::from(Rc::new(
        VecModel::<DemandPendingIssueRow>::default(),
    )));
    bridge.set_demand_unresolved_buckets(ModelRc::from(Rc::new(VecModel::<
        DemandUnresolvedBucketRow,
    >::default())));
    bridge.set_demand_virtual_rows(ModelRc::from(Rc::new(
        VecModel::<DemandVirtualRow>::default(),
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
