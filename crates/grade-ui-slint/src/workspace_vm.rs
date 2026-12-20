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
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use grade_core::catalog::{Catalog, GarmentId, SectionId};
use grade_core::project::{EditorPreference, ProjectDraft, ProjectId};
use slint::{ComponentHandle, Model, ModelRc, VecModel};

use crate::editor_port::sanitize_metadata_field;
use crate::shell_vm::{
    TECHNICAL_STAGE_LOCK_NO_PROJECT_REASON, TECHNICAL_STAGE_LOCK_REASON, any_modal_open,
    apply_stage_copy, apply_utility_copy, clear_notice,
};
use crate::workspace_port::{
    OpenedProjectBundle, ProjectCardSummary, WorkspacePersistencePort, WorkspaceSnapshot,
};
use crate::{
    ActiveStage, AppBridge, DraftGarmentItem, DraftSectionItem, MainWindow, ProjectListItem,
    SelectedGarmentPill, StatusPopoverKind, UtilityView,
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
}

struct SharedWorkspaceRuntime {
    queue: VecDeque<WorkspaceCommand>,
    running: bool,
    shutdown: bool,
    inbox: VecDeque<WorkspaceEvent>,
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
    draft: ProjectDraft,
    draft_section_stack: Vec<SectionId>,
    active_project_id: Option<ProjectId>,
    active_project_name: String,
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
            draft: ProjectDraft::new(""),
            draft_section_stack: Vec::new(),
            active_project_id: None,
            active_project_name: String::new(),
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
    let shared = Arc::new((
        Mutex::new(SharedWorkspaceRuntime {
            queue: VecDeque::new(),
            running: false,
            shutdown: false,
            inbox: VecDeque::new(),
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

                let event = execute_workspace_command(port.as_mut(), cmd);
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

    WorkspaceControllerHandle {
        guard: worker_guard,
        ui_state,
    }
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
        }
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
        let UiWorkspaceState {
            catalog,
            draft_section_stack,
            active_project_id,
            ..
        } = &mut *st;
        draft_section_stack.retain(|sid| catalog.section(sid).is_some());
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
    {
        let mut st = ui_state.borrow_mut();
        st.active_project_id = Some(opened.project.id().clone());
        st.active_project_name.clone_from(&clean_name);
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

    // Update GDrawer contextual summary honestly from `ProjectSummary`.
    bridge.set_drawer_title(format!("Resumo · {clean_name}").into());
    let drawer_body = if summary.technical_context_unlocked {
        format!(
            "{stats_text}. Etapas técnicas (Peças, Conferência e Produção) liberadas conforme PRJ-03. Pendências abertas: {}.",
            summary.pending_issue_count(),
        )
    } else {
        format!(
            "{stats_text}. Etapas técnicas bloqueadas até existir ao menos 1 registro com tamanho informado (PRJ-03).",
        )
    };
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
        .map(|sec| DraftSectionItem {
            id: sec.id.as_str().into(),
            name: sanitize_metadata_field(&sec.name).into(),
            child_summary: format!(
                "{} · {}",
                plural(sec.sections.len() as u64, "subseção", "subseções"),
                plural(sec.garments.len() as u64, "vestimenta", "vestimentas"),
            )
            .into(),
        })
        .collect();
    bridge.set_draft_sections(ModelRc::from(Rc::new(VecModel::from(section_rows))));

    let garment_rows: Vec<DraftGarmentItem> = garments
        .iter()
        .map(|g| DraftGarmentItem {
            id: g.id.as_str().into(),
            name: sanitize_metadata_field(&g.name).into(),
            selected: st.draft.garments().contains(&g.id),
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
