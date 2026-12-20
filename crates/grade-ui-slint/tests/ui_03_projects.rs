#![forbid(unsafe_code)]

use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, ThreadId};
use std::time::Duration;

use grade_core::catalog::{Catalog, GarmentId, SectionId};
use grade_core::project::{EditorPreference, ProjectDraft, ProjectId};
use grade_store::WorkspaceStore;
use grade_ui_slint::editor_port::IpcTraceDrawPort;
use grade_ui_slint::workspace_port::{
    OpenedProjectBundle, SqliteWorkspacePort, WorkspacePersistencePort, WorkspaceSnapshot,
};
use grade_ui_slint::{
    ActiveStage, AppBridge, AppControllerHandles, MainWindow, UiEditorKind, UiSessionState,
    UtilityView, create_main_window, create_main_window_with_ports,
};
use i_slint_backend_testing::{ElementHandle, mock_elapsed_time};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalSize, Model, SharedString};

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static TESTING_BACKEND_READY: Cell<bool> = const { Cell::new(false) };
}

fn ensure_testing_backend() {
    TESTING_BACKEND_READY.with(|ready| {
        if !ready.get() {
            i_slint_backend_testing::init_no_event_loop();
            ready.set(true);
        }
    });
}

struct TempWorkspaceDir {
    path: PathBuf,
}

impl TempWorkspaceDir {
    fn new(prefix: &str) -> Self {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "grade-ui03-test-{prefix}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create isolated test workspace dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempWorkspaceDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Ensures `MainWindow` and background SQLite handles drop strictly before `TempWorkspaceDir`
/// even if a test panics mid-flight (required for Windows file-handle safety).
struct WindowHarness {
    window: MainWindow,
    handles: AppControllerHandles,
}

impl WindowHarness {
    fn open_with_port(port: Box<dyn WorkspacePersistencePort>, wait_idle: bool) -> Self {
        ensure_testing_backend();
        let (window, handles) = create_main_window_with_ports(
            Box::new(IpcTraceDrawPort::with_binary_path(PathBuf::from(
                "/nonexistent/grade-connector-tracedraw-ui03-test",
            ))),
            port,
        )
        .expect("MainWindow should instantiate with workspace port");
        window.window().dispatch_event(WindowEvent::Resized {
            size: LogicalSize::new(1280.0, 720.0),
        });
        window
            .window()
            .dispatch_event(WindowEvent::WindowActiveChanged(true));
        mock_elapsed_time(Duration::from_millis(16));
        if wait_idle {
            handles
                .workspace
                .wait_until_idle(&window, Duration::from_secs(3));
        }
        Self { window, handles }
    }

    fn open_sqlite(dir: &Path) -> Self {
        let port = SqliteWorkspacePort::open_at(dir.to_path_buf())
            .expect("open isolated sqlite workspace");
        Self::open_with_port(Box::new(port), true)
    }

    fn wait_idle(&self) {
        self.handles
            .workspace
            .wait_until_idle(&self.window, Duration::from_secs(3));
    }
}

impl Drop for WindowHarness {
    fn drop(&mut self) {
        self.handles.shutdown();
    }
}

fn find_by_label(window: &MainWindow, label: &str) -> ElementHandle {
    ElementHandle::find_by_accessible_label(window, label)
        .next()
        .unwrap_or_else(|| panic!("expected accessible element with label {label:?}"))
}

fn send_key(window: &MainWindow, key: Key) {
    let text: SharedString = key.into();
    window
        .window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    window
        .window()
        .dispatch_event(WindowEvent::KeyReleased { text });
    mock_elapsed_time(Duration::from_millis(16));
}

fn send_text_key(window: &MainWindow, ch: &str) {
    let text = SharedString::from(ch);
    window
        .window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    window
        .window()
        .dispatch_event(WindowEvent::KeyReleased { text });
    mock_elapsed_time(Duration::from_millis(16));
}

fn send_shift_tab(window: &MainWindow) {
    let shift: SharedString = Key::Shift.into();
    let backtab: SharedString = Key::Backtab.into();
    window.window().dispatch_event(WindowEvent::KeyPressed {
        text: shift.clone(),
    });
    window.window().dispatch_event(WindowEvent::KeyPressed {
        text: backtab.clone(),
    });
    window
        .window()
        .dispatch_event(WindowEvent::KeyReleased { text: backtab });
    window
        .window()
        .dispatch_event(WindowEvent::KeyReleased { text: shift });
    mock_elapsed_time(Duration::from_millis(16));
}

fn send_ctrl_key(window: &MainWindow, shift: bool, ch: &str) {
    let ctrl: SharedString = Key::Control.into();
    let shift_key: SharedString = Key::Shift.into();
    let text = SharedString::from(ch);

    window
        .window()
        .dispatch_event(WindowEvent::KeyPressed { text: ctrl.clone() });
    if shift {
        window.window().dispatch_event(WindowEvent::KeyPressed {
            text: shift_key.clone(),
        });
    }
    window
        .window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    window
        .window()
        .dispatch_event(WindowEvent::KeyReleased { text });
    if shift {
        window
            .window()
            .dispatch_event(WindowEvent::KeyReleased { text: shift_key });
    }
    window
        .window()
        .dispatch_event(WindowEvent::KeyReleased { text: ctrl });
    mock_elapsed_time(Duration::from_millis(16));
}

fn seed_u01_catalog(dir: &Path) -> (SectionId, GarmentId, GarmentId) {
    let mut store = WorkspaceStore::open(dir).expect("open workspace for seeding");
    let mut catalog = Catalog::empty();
    let esportiva = catalog
        .create_section(None, "Esportiva")
        .expect("create Esportiva");
    let superior = catalog
        .create_section(Some(&esportiva), "Parte Superior")
        .expect("create Parte Superior");
    let inferior = catalog
        .create_section(Some(&esportiva), "Parte Inferior")
        .expect("create Parte Inferior");
    let camisa = catalog
        .create_garment(&superior, "Camisa esportiva")
        .expect("create Camisa esportiva");
    let _regata = catalog
        .create_garment(&superior, "Regata")
        .expect("create Regata");
    let calcao = catalog
        .create_garment(&inferior, "Calção")
        .expect("create Calção");
    store
        .global_mut()
        .save_catalog(&catalog)
        .expect("save U01 catalog");
    (esportiva, camisa, calcao)
}

#[test]
fn u01_new_project_draft_selection_removal_and_sqlite_persistence_roundtrip() {
    let dir = TempWorkspaceDir::new("u01-roundtrip");
    let (_esportiva, _camisa, calcao_id) = seed_u01_catalog(dir.path());

    {
        let h = WindowHarness::open_sqlite(dir.path());
        let bridge = h.window.global::<AppBridge>();

        // App starts on Projects screen with empty list and technical stages locked.
        assert_eq!(bridge.get_active_utility(), UtilityView::Projects);
        assert_eq!(bridge.get_projects_list().row_count(), 0);
        assert!(!bridge.get_technical_stages_unlocked());

        // Open New Project dialog.
        find_by_label(&h.window, "Criar novo projeto").mock_single_click(PointerEventButton::Left);
        assert!(bridge.get_new_project_dialog_open());

        // Submitting blank name must keep draft open with explicit inline error (PRJ-02 / U01).
        find_by_label(&h.window, "Confirmar criação do projeto")
            .mock_single_click(PointerEventButton::Left);
        assert!(bridge.get_new_project_dialog_open());
        assert!(
            !bridge.get_new_project_error().is_empty(),
            "blank project name must produce inline error"
        );

        // Editing the project name clears the inline validation error immediately (M1).
        bridge.invoke_request_clear_new_project_error();
        assert!(bridge.get_new_project_error().is_empty());

        // Fill metadata including TraceDraw preferred editor (must NOT start automation session).
        bridge.set_new_project_name("Uniforme Copa 2026".into());
        bridge.set_new_project_client("Liga Huelva".into());
        bridge.set_new_project_description("Lote inaugural 2026".into());
        bridge.invoke_request_set_new_project_editor(1);

        // Browse shared catalog: Raiz -> Esportiva -> Parte Superior -> select Camisa esportiva.
        find_by_label(&h.window, "Entrar na seção Esportiva")
            .mock_single_click(PointerEventButton::Left);
        find_by_label(&h.window, "Entrar na seção Parte Superior")
            .mock_single_click(PointerEventButton::Left);
        find_by_label(&h.window, "Alternar vestimenta Camisa esportiva")
            .mock_single_click(PointerEventButton::Left);
        assert_eq!(bridge.get_draft_selected_garments().row_count(), 1);

        // Go back one level to Esportiva -> Parte Inferior -> select Calção.
        find_by_label(&h.window, "Voltar ao nível anterior do catálogo")
            .mock_single_click(PointerEventButton::Left);
        find_by_label(&h.window, "Entrar na seção Parte Inferior")
            .mock_single_click(PointerEventButton::Left);
        find_by_label(&h.window, "Alternar vestimenta Calção")
            .mock_single_click(PointerEventButton::Left);
        assert_eq!(bridge.get_draft_selected_garments().row_count(), 2);

        // Remove Camisa esportiva directly from selected pill (U01): only Calção remains.
        find_by_label(&h.window, "Remover Camisa esportiva do rascunho")
            .mock_single_click(PointerEventButton::Left);
        assert_eq!(bridge.get_draft_selected_garments().row_count(), 1);
        assert_eq!(
            bridge
                .get_draft_selected_garments()
                .row_data(0)
                .expect("remaining garment")
                .name,
            "Calção"
        );

        // Confirm creation -> saves to SQLite, opens Demand stage, keeps stages 2-4 locked (PRJ-03),
        // and does NOT open an editor automation session (PRJ-02).
        find_by_label(&h.window, "Confirmar criação do projeto")
            .mock_single_click(PointerEventButton::Left);
        h.wait_idle();

        assert!(!bridge.get_new_project_dialog_open());
        assert_eq!(bridge.get_active_utility(), UtilityView::None);
        assert_eq!(bridge.get_active_stage(), ActiveStage::Demand);
        assert_eq!(bridge.get_active_project_name(), "Uniforme Copa 2026");
        assert!(!bridge.get_technical_stages_unlocked());
        assert_eq!(bridge.get_session_state(), UiSessionState::Disconnected);
        assert_eq!(bridge.get_selected_editor(), UiEditorKind::Tracedraw);
    }

    // Verify real SQLite persistence on disk across restarts (D01 / ADR-0003).
    let reopened = WorkspaceStore::open(dir.path()).expect("reopen workspace");
    let entries = reopened.global().list_projects().expect("list projects");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].display_name, "Uniforme Copa 2026");
    assert_eq!(entries[0].client_reference.as_deref(), Some("Liga Huelva"));
    assert_eq!(
        entries[0].editor_preference,
        Some(EditorPreference::TraceDraw)
    );
    let (loaded, _approvals) = reopened
        .open_project(&entries[0].project_id)
        .expect("open persisted project");
    assert_eq!(loaded.garments(), &[calcao_id]);
    assert_eq!(
        reopened
            .global()
            .load_catalog()
            .expect("catalog intact")
            .sections()
            .len(),
        1
    );
}

#[test]
fn prj_01_and_prj_03_search_open_unlocks_sized_project_and_safe_rename_preserves_identity_and_file()
{
    let dir = TempWorkspaceDir::new("prj01-prj03");
    let (_esportiva, camisa_id, calcao_id) = seed_u01_catalog(dir.path());

    // Seed two real projects: one with a sized record (unlocks PRJ-03), one empty (stays locked).
    let (sized_id, empty_id, empty_db_filename) = {
        let mut store = WorkspaceStore::open(dir.path()).expect("open workspace");
        let catalog = store.global().load_catalog().expect("load catalog");

        let mut d1 = ProjectDraft::new("Uniforme Copa 2026");
        d1.set_client_reference(Some("Liga Huelva"));
        d1.set_editor_preference(Some(EditorPreference::TraceDraw));
        d1.toggle_garment(&catalog, &camisa_id)
            .expect("select camisa");
        let mut p1 = d1.confirm().expect("confirm p1");
        let group = &catalog.garment(&camisa_id).unwrap().size_groups[0];
        let group_id = group.id.clone();
        let size_id = group.sizes()[0].id.clone();
        let rec_id = p1.add_record(&catalog, &camisa_id).expect("add record");
        p1.set_record_name(&rec_id, Some("Gabriel".to_string()))
            .unwrap();
        p1.set_record_group(&catalog, &rec_id, &group_id).unwrap();
        p1.set_record_size(&catalog, &rec_id, &size_id).unwrap();
        p1.set_record_quantity(&rec_id, "2").unwrap();
        let e1 = store.create_project(&p1).expect("create p1");

        let mut d2 = ProjectDraft::new("Torneio Juvenil");
        d2.set_client_reference(Some("Escola Sul"));
        d2.toggle_garment(&catalog, &calcao_id)
            .expect("select calcao");
        let p2 = d2.confirm().expect("confirm p2");
        let e2 = store.create_project(&p2).expect("create p2");
        (e1.project_id, e2.project_id, e2.db_filename)
    };

    {
        let h = WindowHarness::open_sqlite(dir.path());
        let bridge = h.window.global::<AppBridge>();

        // Both saved projects load into the list with honest real summaries,
        // and the name-search input renders with full visible width (never collapsed).
        assert_eq!(bridge.get_projects_list().row_count(), 2);
        let search_box = find_by_label(&h.window, "Buscar projetos por nome");
        assert!(
            search_box.size().width >= 400.0,
            "Projects search input must stretch cleanly across the toolbar, got width={}",
            search_box.size().width
        );

        // Whitespace-only query does not trigger fake search-active state (L2).
        bridge.invoke_request_search_projects("   ".into());
        h.wait_idle();
        assert!(!bridge.get_projects_search_active());
        assert_eq!(bridge.get_projects_list().row_count(), 2);

        // Search filters by name ignoring case/accents (PRJ-01).
        bridge.invoke_request_search_projects("copa".into());
        h.wait_idle();
        assert!(bridge.get_projects_search_active());
        assert_eq!(bridge.get_projects_list().row_count(), 1);
        assert_eq!(
            bridge
                .get_projects_list()
                .row_data(0)
                .expect("filtered row")
                .name,
            "Uniforme Copa 2026"
        );

        // Empty search result offers Limpar busca and restores full list + window shortcuts (H5).
        bridge.invoke_request_search_projects("sem-correspondencia".into());
        h.wait_idle();
        assert_eq!(bridge.get_projects_list().row_count(), 0);
        find_by_label(&h.window, "Limpar busca de projetos")
            .mock_single_click(PointerEventButton::Left);
        h.wait_idle();
        assert_eq!(bridge.get_projects_list().row_count(), 2);
        send_ctrl_key(&h.window, true, "P");
        assert!(
            bridge.get_drawer_open(),
            "Ctrl+Shift+P must keep working immediately after clicking Limpar busca"
        );
        send_key(&h.window, Key::Escape);
        assert!(!bridge.get_drawer_open());

        // Trigger a PRJ-03 lock notice before opening -> opening sized project must clear stale notice (M3).
        find_by_label(&h.window, "Etapa 2: Peças e Regras (bloqueada)")
            .mock_single_click(PointerEventButton::Left);
        assert!(!bridge.get_stage_notice_message().is_empty());

        // Opening project with a sized record unlocks stages 2–4 (PRJ-03) and clears stale notice.
        find_by_label(&h.window, "Abrir projeto Uniforme Copa 2026")
            .mock_single_click(PointerEventButton::Left);
        h.wait_idle();
        assert!(
            bridge.get_stage_notice_message().is_empty(),
            "stale PRJ-03 lock notice must clear upon opening a project"
        );
        assert_eq!(bridge.get_active_utility(), UtilityView::None);
        assert_eq!(bridge.get_active_stage(), ActiveStage::Demand);
        assert_eq!(bridge.get_active_project_name(), "Uniforme Copa 2026");
        assert!(bridge.get_technical_stages_unlocked());
        find_by_label(&h.window, "Etapa 2: Peças e Regras")
            .mock_single_click(PointerEventButton::Left);
        assert_eq!(bridge.get_active_stage(), ActiveStage::Pieces);

        // Switch back to Projects via SideRail, rename inactive card while filtered, verify list refreshes.
        find_by_label(&h.window, "Projetos").mock_single_click(PointerEventButton::Left);
        bridge.invoke_request_search_projects("juvenil".into());
        h.wait_idle();
        assert_eq!(bridge.get_projects_list().row_count(), 1);
        find_by_label(&h.window, "Renomear projeto Torneio Juvenil")
            .mock_single_click(PointerEventButton::Left);
        bridge.set_rename_project_input("Copa Inverno".into());
        find_by_label(&h.window, "Confirmar renomeação do projeto")
            .mock_single_click(PointerEventButton::Left);
        h.wait_idle();
        assert_eq!(
            bridge.get_projects_list().row_count(),
            0,
            "renamed project no longer matches active search 'juvenil'"
        );
        find_by_label(&h.window, "Limpar busca de projetos")
            .mock_single_click(PointerEventButton::Left);
        h.wait_idle();

        // Open the empty project -> stages 2–4 lock again.
        find_by_label(&h.window, "Abrir projeto Copa Inverno")
            .mock_single_click(PointerEventButton::Left);
        h.wait_idle();
        assert_eq!(bridge.get_active_project_name(), "Copa Inverno");
        assert!(!bridge.get_technical_stages_unlocked());

        // Rename active project via TopBar Rename button (PRJ-01): blank blocked, valid persists.
        find_by_label(&h.window, "Renomear projeto ativo")
            .mock_single_click(PointerEventButton::Left);
        assert!(bridge.get_rename_project_dialog_open());
        bridge.set_rename_project_input("   ".into());
        find_by_label(&h.window, "Confirmar renomeação do projeto")
            .mock_single_click(PointerEventButton::Left);
        assert!(bridge.get_rename_project_dialog_open());
        assert!(!bridge.get_rename_project_error().is_empty());

        bridge.set_rename_project_input("Torneio Juvenil 2027".into());
        find_by_label(&h.window, "Confirmar renomeação do projeto")
            .mock_single_click(PointerEventButton::Left);
        h.wait_idle();
        assert!(!bridge.get_rename_project_dialog_open());
        assert_eq!(bridge.get_active_project_name(), "Torneio Juvenil 2027");
        assert!(bridge.get_drawer_title().contains("Torneio Juvenil 2027"));
    }

    // Verify stable project_id and untouched db_filename on disk (D01 / PRJ-01).
    let reopened = WorkspaceStore::open(dir.path()).expect("reopen");
    let renamed = reopened
        .global()
        .project_index_entry(&empty_id)
        .expect("query renamed")
        .expect("entry exists");
    assert_eq!(renamed.display_name, "Torneio Juvenil 2027");
    assert_eq!(renamed.db_filename, empty_db_filename);
    assert!(
        reopened
            .global()
            .project_index_entry(&sized_id)
            .unwrap()
            .is_some()
    );
}

#[test]
fn cat_04_contextual_section_and_garment_creation_preserves_new_project_draft() {
    let dir = TempWorkspaceDir::new("cat04-contextual");
    {
        let h = WindowHarness::open_sqlite(dir.path());
        let bridge = h.window.global::<AppBridge>();

        find_by_label(&h.window, "Criar novo projeto").mock_single_click(PointerEventButton::Left);
        bridge.set_new_project_name("Pedido Escola Sul".into());
        bridge.set_new_project_client("Colégio Sul".into());

        // Clicking blocked + Vestimenta at root explains CAT-04 via draft-catalog-notice
        // without turning the contextual input red (M4).
        find_by_label(&h.window, "Criar nova vestimenta neste nível")
            .mock_single_click(PointerEventButton::Left);
        assert!(bridge.get_draft_catalog_notice().contains("CAT-04"));
        assert!(bridge.get_contextual_item_error().is_empty());

        // Create section contextually at root without losing draft fields.
        bridge.set_contextual_item_name("Esportiva".into());
        find_by_label(&h.window, "Criar nova seção neste nível")
            .mock_single_click(PointerEventButton::Left);
        h.wait_idle();
        assert_eq!(bridge.get_new_project_name(), "Pedido Escola Sul");
        assert_eq!(bridge.get_new_project_client(), "Colégio Sul");

        // Duplicate section name at same level is rejected inline with clear Portuguese message.
        bridge.set_contextual_item_name("Esportiva".into());
        find_by_label(&h.window, "Criar nova seção neste nível")
            .mock_single_click(PointerEventButton::Left);
        h.wait_idle();
        assert!(bridge.get_contextual_item_error().contains("Já existe"));
        assert_eq!(bridge.get_contextual_item_name(), "Esportiva");

        // Enter Esportiva and create a garment contextually -> auto-selected in draft!
        find_by_label(&h.window, "Entrar na seção Esportiva")
            .mock_single_click(PointerEventButton::Left);

        bridge.set_contextual_item_name("".into());
        find_by_label(&h.window, "Criar nova vestimenta neste nível")
            .mock_single_click(PointerEventButton::Left);
        assert!(
            !bridge.get_contextual_item_error().is_empty(),
            "blank garment name must fail inline without losing draft"
        );
        assert_eq!(bridge.get_new_project_name(), "Pedido Escola Sul");

        bridge.set_contextual_item_name("Camisa Goleiro".into());
        find_by_label(&h.window, "Criar nova vestimenta neste nível")
            .mock_single_click(PointerEventButton::Left);
        h.wait_idle();

        assert!(bridge.get_contextual_item_error().is_empty());
        assert_eq!(bridge.get_new_project_name(), "Pedido Escola Sul");
        assert_eq!(bridge.get_new_project_client(), "Colégio Sul");
        assert_eq!(bridge.get_draft_selected_garments().row_count(), 1);
        assert_eq!(
            bridge
                .get_draft_selected_garments()
                .row_data(0)
                .expect("auto-selected garment")
                .name,
            "Camisa Goleiro"
        );

        // Cancel New Project -> no project created, but shared catalog keeps Esportiva / Camisa Goleiro.
        find_by_label(&h.window, "Cancelar criação de projeto")
            .mock_single_click(PointerEventButton::Left);
        assert!(!bridge.get_new_project_dialog_open());
        assert_eq!(bridge.get_projects_list().row_count(), 0);
    }

    let reopened = WorkspaceStore::open(dir.path()).expect("reopen");
    assert!(reopened.global().list_projects().unwrap().is_empty());
    let catalog = reopened.global().load_catalog().expect("load catalog");
    assert_eq!(catalog.garment_count(), 1);
}

#[test]
fn c1_atomic_catalog_creation_preserves_existing_catalog_on_startup_race_and_rolls_back_on_error() {
    let dir = TempWorkspaceDir::new("c1-atomic-catalog");
    let (esportiva_id, _camisa_id, _calcao_id) = seed_u01_catalog(dir.path());

    // 1. Startup race: open NewProjectDialog and create a section BEFORE draining initial LoadSnapshot.
    // Because create_catalog_section mutates the authoritative catalog on disk (never overwriting from
    // an empty UI cache), the pre-existing "Esportiva" section and its 3 garments MUST survive!
    {
        let port =
            SqliteWorkspacePort::open_at(dir.path().to_path_buf()).expect("open sqlite port");
        let h = WindowHarness::open_with_port(Box::new(port), false);
        let bridge = h.window.global::<AppBridge>();

        find_by_label(&h.window, "Criar novo projeto").mock_single_click(PointerEventButton::Left);
        bridge.set_contextual_item_name("Social".into());
        bridge.invoke_request_draft_create_section();
        h.wait_idle();
        assert!(bridge.get_contextual_item_error().is_empty());
    }

    let reopened = WorkspaceStore::open(dir.path()).expect("reopen after startup race");
    let catalog = reopened.global().load_catalog().expect("load catalog");
    assert_eq!(
        catalog.sections().len(),
        2,
        "pre-existing Esportiva section must NEVER be wiped by contextual creation during startup"
    );
    assert_eq!(
        catalog.garment_count(),
        3,
        "all 3 pre-existing garments must remain intact"
    );
    drop(reopened);

    // 2. Persistence failure on contextual garment creation: must NOT leave phantom GarmentId in draft.
    struct FailingGarmentPort {
        inner: SqliteWorkspacePort,
    }

    impl WorkspacePersistencePort for FailingGarmentPort {
        fn load_snapshot(&mut self, query: &str) -> Result<WorkspaceSnapshot, String> {
            self.inner.load_snapshot(query)
        }
        fn create_project(&mut self, draft: &ProjectDraft) -> Result<OpenedProjectBundle, String> {
            self.inner.create_project(draft)
        }
        fn open_project(&mut self, id: &ProjectId) -> Result<OpenedProjectBundle, String> {
            self.inner.open_project(id)
        }
        fn rename_project(&mut self, id: &ProjectId, name: &str) -> Result<String, String> {
            self.inner.rename_project(id, name)
        }
        fn delete_project(&mut self, id: &ProjectId) -> Result<(), String> {
            self.inner.delete_project(id)
        }
        fn create_catalog_section(
            &mut self,
            parent: Option<&SectionId>,
            name: &str,
            query: &str,
        ) -> Result<(SectionId, WorkspaceSnapshot), String> {
            self.inner.create_catalog_section(parent, name, query)
        }
        fn create_catalog_garment(
            &mut self,
            _parent: &SectionId,
            _name: &str,
            _query: &str,
        ) -> Result<(GarmentId, WorkspaceSnapshot), String> {
            Err("Disco cheio ao salvar catálogo compartilhado.".to_string())
        }
    }

    let inner = SqliteWorkspacePort::open_at(dir.path().to_path_buf()).expect("open sqlite");
    let h = WindowHarness::open_with_port(Box::new(FailingGarmentPort { inner }), true);
    let bridge = h.window.global::<AppBridge>();

    find_by_label(&h.window, "Criar novo projeto").mock_single_click(PointerEventButton::Left);
    bridge.invoke_request_draft_enter_section(esportiva_id.as_str().into());
    bridge.set_contextual_item_name("Jaqueta".into());
    find_by_label(&h.window, "Criar nova vestimenta neste nível")
        .mock_single_click(PointerEventButton::Left);
    h.wait_idle();

    assert!(bridge.get_contextual_item_error().contains("Disco cheio"));
    assert_eq!(
        bridge.get_contextual_item_name(),
        "Jaqueta",
        "failed save must preserve typed input for retry"
    );
    assert_eq!(
        bridge.get_draft_selected_garments().row_count(),
        0,
        "failed garment save must never leave a phantom garment selected in draft"
    );
}

#[test]
fn c2_and_m2_corrupted_db_and_orphaned_file_never_block_new_project_and_control_chars_are_rejected()
{
    let dir = TempWorkspaceDir::new("c2-corrupted-db");
    let corrupted_id = {
        let mut store = WorkspaceStore::open(dir.path()).expect("open store");
        let p = ProjectDraft::new("Projeto Danificado")
            .confirm()
            .expect("confirm");
        let entry = store.create_project(&p).expect("create project");
        // Corrupt the per-project DB file and plant an orphaned file at the next sequential name.
        let db_path = store.projects_dir().join(&entry.db_filename);
        fs::write(&db_path, b"not-a-valid-sqlite-database\x1b[31m\n").expect("corrupt db");
        fs::write(store.projects_dir().join("project-2.sqlite"), b"orphan")
            .expect("create orphan file");
        entry.project_id
    };

    let h = WindowHarness::open_sqlite(dir.path());
    let bridge = h.window.global::<AppBridge>();

    assert_eq!(bridge.get_projects_list().row_count(), 1);
    let row = bridge.get_projects_list().row_data(0).expect("row 0");
    assert!(row.has_error);
    assert_eq!(row.status_badge, "[ERRO NO BANCO]");
    assert!(
        !row.error_detail.chars().any(char::is_control),
        "corrupted DB diagnostic must be sanitized against control characters"
    );

    // Clicking blocked Abrir and Renomear must explain why (zero silent disabled buttons).
    find_by_label(&h.window, "Abrir projeto Projeto Danificado")
        .mock_single_click(PointerEventButton::Left);
    assert!(bridge.get_stage_notice_title().contains("indisponível"));
    assert!(!bridge.get_stage_notice_message().is_empty());

    find_by_label(&h.window, "Renomear projeto Projeto Danificado")
        .mock_single_click(PointerEventButton::Left);
    assert!(!bridge.get_rename_project_dialog_open());
    assert!(bridge.get_stage_notice_title().contains("Renomeação"));

    // Control characters and Bidi override in New Project name must be rejected inline (M2).
    find_by_label(&h.window, "Criar novo projeto").mock_single_click(PointerEventButton::Left);
    bridge.set_new_project_name("Uniforme \u{202E}2026".into());
    find_by_label(&h.window, "Confirmar criação do projeto")
        .mock_single_click(PointerEventButton::Left);
    assert!(bridge.get_new_project_dialog_open());
    assert!(bridge.get_new_project_error().contains("controle"));

    // Creating a valid new project MUST allocate a collision-free ID past the corrupted DB & orphan (C2).
    bridge.set_new_project_name("Projeto Saudável".into());
    find_by_label(&h.window, "Confirmar criação do projeto")
        .mock_single_click(PointerEventButton::Left);
    h.wait_idle();
    assert!(!bridge.get_new_project_dialog_open());
    assert_eq!(bridge.get_active_project_name(), "Projeto Saudável");

    // Excluir still works on the corrupted project entry cleanly.
    find_by_label(&h.window, "Projetos").mock_single_click(PointerEventButton::Left);
    find_by_label(&h.window, "Excluir projeto Projeto Danificado")
        .mock_single_click(PointerEventButton::Left);
    find_by_label(&h.window, "Confirmar exclusão definitiva do projeto")
        .mock_single_click(PointerEventButton::Left);
    h.wait_idle();
    assert_eq!(bridge.get_projects_list().row_count(), 1);
    let _ = corrupted_id;
}

#[test]
fn h1_h2_m5_busy_double_submit_cancel_during_flight_panic_recovery_and_load_retry() {
    let dir = TempWorkspaceDir::new("h1-h2-busy");

    struct GatedWorkspacePort {
        inner: SqliteWorkspacePort,
        create_calls: Arc<AtomicUsize>,
        gate: Arc<(Mutex<bool>, Condvar)>,
        entered_create: Arc<(Mutex<bool>, Condvar)>,
        fail_next_load: Arc<AtomicBool>,
        panic_next_rename: Arc<AtomicBool>,
    }

    impl WorkspacePersistencePort for GatedWorkspacePort {
        fn load_snapshot(&mut self, query: &str) -> Result<WorkspaceSnapshot, String> {
            if self.fail_next_load.swap(false, Ordering::SeqCst) {
                return Err("Falha simulada de leitura em global.sqlite".to_string());
            }
            self.inner.load_snapshot(query)
        }
        fn create_project(&mut self, draft: &ProjectDraft) -> Result<OpenedProjectBundle, String> {
            self.create_calls.fetch_add(1, Ordering::SeqCst);
            {
                let (lock, cvar) = &*self.entered_create;
                let mut entered = lock.lock().unwrap();
                *entered = true;
                cvar.notify_all();
            }
            {
                let (lock, cvar) = &*self.gate;
                let mut open = lock.lock().unwrap();
                while !*open {
                    open = cvar.wait(open).unwrap();
                }
            }
            self.inner.create_project(draft)
        }
        fn open_project(&mut self, id: &ProjectId) -> Result<OpenedProjectBundle, String> {
            self.inner.open_project(id)
        }
        fn rename_project(&mut self, id: &ProjectId, name: &str) -> Result<String, String> {
            if self.panic_next_rename.swap(false, Ordering::SeqCst) {
                panic!("simulated worker panic during rename");
            }
            self.inner.rename_project(id, name)
        }
        fn delete_project(&mut self, id: &ProjectId) -> Result<(), String> {
            self.inner.delete_project(id)
        }
        fn create_catalog_section(
            &mut self,
            parent: Option<&SectionId>,
            name: &str,
            query: &str,
        ) -> Result<(SectionId, WorkspaceSnapshot), String> {
            self.inner.create_catalog_section(parent, name, query)
        }
        fn create_catalog_garment(
            &mut self,
            parent: &SectionId,
            name: &str,
            query: &str,
        ) -> Result<(GarmentId, WorkspaceSnapshot), String> {
            self.inner.create_catalog_garment(parent, name, query)
        }
    }

    let create_calls = Arc::new(AtomicUsize::new(0));
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let entered_create = Arc::new((Mutex::new(false), Condvar::new()));
    let fail_next_load = Arc::new(AtomicBool::new(true));
    let panic_next_rename = Arc::new(AtomicBool::new(true));

    let port = GatedWorkspacePort {
        inner: SqliteWorkspacePort::open_at(dir.path().to_path_buf()).expect("open sqlite"),
        create_calls: Arc::clone(&create_calls),
        gate: Arc::clone(&gate),
        entered_create: Arc::clone(&entered_create),
        fail_next_load: Arc::clone(&fail_next_load),
        panic_next_rename: Arc::clone(&panic_next_rename),
    };

    let h = WindowHarness::open_with_port(Box::new(port), true);
    let bridge = h.window.global::<AppBridge>();

    // Initial load failure must show error + retry button, NOT empty-workspace card (M5).
    assert!(bridge.get_projects_error().contains("Falha simulada"));
    assert!(
        ElementHandle::find_by_accessible_label(&h.window, "Criar primeiro projeto")
            .next()
            .is_none(),
        "empty-workspace card must not appear when workspace load failed"
    );
    find_by_label(&h.window, "Tentar carregar projetos novamente")
        .mock_single_click(PointerEventButton::Left);
    h.wait_idle();
    assert!(bridge.get_projects_error().is_empty());

    // Open NewProjectDialog, submit once, wait until worker enters create_project while gated.
    find_by_label(&h.window, "Criar novo projeto").mock_single_click(PointerEventButton::Left);
    bridge.set_new_project_name("Projeto Único".into());
    find_by_label(&h.window, "Confirmar criação do projeto")
        .mock_single_click(PointerEventButton::Left);

    {
        let (lock, cvar) = &*entered_create;
        let mut entered = lock.lock().unwrap();
        while !*entered {
            entered = cvar.wait(entered).unwrap();
        }
    }
    assert!(bridge.get_projects_busy());

    // Second submit while busy MUST be ignored (H1 — zero duplicate SQLite projects).
    bridge.invoke_request_confirm_new_project();

    // Cancel dialog while write is in flight and navigate to Editor -> late event must NOT hijack view (H2).
    send_key(&h.window, Key::Escape);
    assert!(!bridge.get_new_project_dialog_open());
    find_by_label(&h.window, "Editor e Diagnóstico").mock_single_click(PointerEventButton::Left);
    assert_eq!(bridge.get_active_utility(), UtilityView::Editor);

    // Release gate and settle.
    {
        let (lock, cvar) = &*gate;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
    }
    h.wait_idle();

    assert_eq!(
        create_calls.load(Ordering::SeqCst),
        1,
        "double submit while busy must execute create_project exactly once"
    );
    assert_eq!(
        bridge.get_active_utility(),
        UtilityView::Editor,
        "late ProjectCreated after user cancelled must not hijack the active Editor view"
    );
    assert_eq!(
        bridge.get_projects_list().row_count(),
        1,
        "persisted project list still refreshes truthfully"
    );

    // Worker panic isolation (catch_unwind): panicking rename surfaces clean error and worker stays alive!
    find_by_label(&h.window, "Projetos").mock_single_click(PointerEventButton::Left);
    find_by_label(&h.window, "Renomear projeto Projeto Único")
        .mock_single_click(PointerEventButton::Left);
    bridge.set_rename_project_input("Renomeado Pós-Pânico".into());
    find_by_label(&h.window, "Confirmar renomeação do projeto")
        .mock_single_click(PointerEventButton::Left);
    h.wait_idle();
    assert!(bridge.get_rename_project_dialog_open());
    assert!(bridge.get_rename_project_error().contains("inesperado"));

    // Next rename succeeds on the same worker thread (worker was not wedged!).
    find_by_label(&h.window, "Confirmar renomeação do projeto")
        .mock_single_click(PointerEventButton::Left);
    h.wait_idle();
    assert!(!bridge.get_rename_project_dialog_open());
    assert_eq!(
        bridge.get_projects_list().row_data(0).unwrap().name,
        "Renomeado Pós-Pânico"
    );
}

#[test]
fn h3_h5_delete_active_project_resets_stage_and_all_modals_trap_tab_and_recover_focus() {
    let dir = TempWorkspaceDir::new("h3-h5-focus");
    let (_esp, camisa_id, _calcao_id) = seed_u01_catalog(dir.path());

    // Seed a sized project so Stage 2–4 unlock.
    {
        let mut store = WorkspaceStore::open(dir.path()).expect("open workspace");
        let catalog = store.global().load_catalog().expect("load catalog");
        let mut d = ProjectDraft::new("Projeto Ativo");
        d.toggle_garment(&catalog, &camisa_id).unwrap();
        let mut p = d.confirm().unwrap();
        let group = &catalog.garment(&camisa_id).unwrap().size_groups[0];
        let gid = group.id.clone();
        let sid = group.sizes()[0].id.clone();
        let rec = p.add_record(&catalog, &camisa_id).unwrap();
        p.set_record_group(&catalog, &rec, &gid).unwrap();
        p.set_record_size(&catalog, &rec, &sid).unwrap();
        store.create_project(&p).unwrap();
    }

    let h = WindowHarness::open_sqlite(dir.path());
    let bridge = h.window.global::<AppBridge>();

    // Open project, verify "Voltar para Projetos" recovers focus for Ctrl+Shift+P (H5).
    find_by_label(&h.window, "Abrir projeto Projeto Ativo")
        .mock_single_click(PointerEventButton::Left);
    h.wait_idle();
    assert!(bridge.get_technical_stages_unlocked());

    find_by_label(&h.window, "Voltar para tela de Projetos")
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(bridge.get_active_utility(), UtilityView::Projects);
    send_ctrl_key(&h.window, true, "P");
    assert!(
        bridge.get_drawer_open(),
        "Ctrl+Shift+P must keep working after clicking Voltar para Projetos"
    );
    send_key(&h.window, Key::Escape);

    // Test NewProjectDialog Tab traversal ACTUALLY advances focus across inputs (R1),
    // keeps focus alive when toggling a garment via keyboard, and wraps Shift+Tab cleanly
    // without escaping behind the backdrop.
    find_by_label(&h.window, "Criar novo projeto").mock_single_click(PointerEventButton::Left);
    // Initial focus is on name-input -> pressing Tab MUST advance to client input.
    send_key(&h.window, Key::Tab);
    send_text_key(&h.window, "X");
    assert_eq!(
        bridge.get_new_project_client(),
        "X",
        "Tab from name-input inside NewProjectDialog must advance focus into client input (R1)"
    );
    assert!(
        bridge.get_new_project_name().is_empty(),
        "keystroke after Tab must not stay stuck in name-input"
    );

    // Shift+Tab twice from client-input -> name-input -> header-close; one more Shift+Tab wraps
    // to confirm-btn (never escaping to TopBar/SideRail) so Return tries to submit blank name.
    send_shift_tab(&h.window); // back to name-input
    send_shift_tab(&h.window); // back to header-close
    send_shift_tab(&h.window); // wrap to confirm-btn
    send_key(&h.window, Key::Return);
    assert!(
        bridge.get_new_project_dialog_open(),
        "wrapped Shift+Tab must land on confirm-btn inside modal, not escape behind backdrop"
    );
    assert!(
        !bridge.get_new_project_error().is_empty(),
        "Return on wrapped confirm-btn with blank name must trigger inline validation error"
    );

    // Drill into catalog, toggle garment twice via Space (focus stays on row in-place!), then remove pill.
    find_by_label(&h.window, "Entrar na seção Esportiva")
        .mock_single_click(PointerEventButton::Left);
    find_by_label(&h.window, "Entrar na seção Parte Superior")
        .mock_single_click(PointerEventButton::Left);
    find_by_label(&h.window, "Alternar vestimenta Camisa esportiva")
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(bridge.get_draft_selected_garments().row_count(), 1);
    send_text_key(&h.window, " ");
    assert_eq!(
        bridge.get_draft_selected_garments().row_count(),
        0,
        "toggling garment via Space must keep keyboard focus on the garment row (R1)"
    );
    send_text_key(&h.window, " ");
    assert_eq!(bridge.get_draft_selected_garments().row_count(), 1);
    find_by_label(&h.window, "Remover Camisa esportiva do rascunho")
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(bridge.get_draft_selected_garments().row_count(), 0);
    // Attempting to open About while NewProjectDialog is open must be rejected (zero stacked modals).
    bridge.invoke_request_open_about();
    assert!(!bridge.get_about_dialog_open());
    send_key(&h.window, Key::Escape);
    assert!(!bridge.get_new_project_dialog_open());

    // Verify RenameProjectDialog traps Tab/Shift+Tab cleanly (header-close <-> input <-> cancel <-> confirm).
    find_by_label(&h.window, "Renomear projeto ativo").mock_single_click(PointerEventButton::Left);
    assert!(bridge.get_rename_project_dialog_open());
    for _ in 0..4 {
        send_key(&h.window, Key::Tab);
    }
    send_shift_tab(&h.window);
    assert!(bridge.get_rename_project_dialog_open());
    send_key(&h.window, Key::Escape);
    assert!(!bridge.get_rename_project_dialog_open());

    // Enter Stage 2 (Peças e Regras), return to Projects, then verify DeleteProjectDialog
    // defaults initial focus to Cancel (Return cancels safely!) and traps Tab/Shift+Tab.
    find_by_label(&h.window, "Etapa 2: Peças e Regras").mock_single_click(PointerEventButton::Left);
    assert_eq!(bridge.get_active_stage(), ActiveStage::Pieces);
    find_by_label(&h.window, "Projetos").mock_single_click(PointerEventButton::Left);

    find_by_label(&h.window, "Excluir projeto Projeto Ativo")
        .mock_single_click(PointerEventButton::Left);
    assert!(bridge.get_delete_project_dialog_open());
    // Immediate Return on DeleteProjectDialog must activate Cancel, NOT delete!
    send_key(&h.window, Key::Return);
    assert!(!bridge.get_delete_project_dialog_open());
    assert_eq!(bridge.get_projects_list().row_count(), 1);

    // Reopen DeleteProjectDialog, cycle Tab x3 (lands back on Cancel) + Shift+Tab x3 (Cancel), then confirm delete.
    find_by_label(&h.window, "Excluir projeto Projeto Ativo")
        .mock_single_click(PointerEventButton::Left);
    for _ in 0..3 {
        send_key(&h.window, Key::Tab);
    }
    for _ in 0..3 {
        send_shift_tab(&h.window);
    }
    assert!(bridge.get_delete_project_dialog_open());
    find_by_label(&h.window, "Confirmar exclusão definitiva do projeto")
        .mock_single_click(PointerEventButton::Left);
    h.wait_idle();

    // Deleting active project must reset active_stage to Demand and lock technical stages (H3).
    assert_eq!(bridge.get_projects_list().row_count(), 0);
    assert!(!bridge.get_has_active_project());
    assert!(!bridge.get_technical_stages_unlocked());
    assert_eq!(
        bridge.get_active_stage(),
        ActiveStage::Demand,
        "deleting active project must reset active_stage back to Demand"
    );
}

#[test]
fn workspace_io_runs_off_ui_thread_and_project_modals_block_background_shortcuts_and_restore_focus()
{
    let ui_thread_id = thread::current().id();
    let dir = TempWorkspaceDir::new("off-thread");
    let worker_threads: Arc<Mutex<Vec<ThreadId>>> = Arc::new(Mutex::new(Vec::new()));

    struct TracingWorkspacePort {
        inner: SqliteWorkspacePort,
        threads: Arc<Mutex<Vec<ThreadId>>>,
    }

    impl WorkspacePersistencePort for TracingWorkspacePort {
        fn load_snapshot(&mut self, query: &str) -> Result<WorkspaceSnapshot, String> {
            self.threads.lock().unwrap().push(thread::current().id());
            self.inner.load_snapshot(query)
        }
        fn create_project(&mut self, draft: &ProjectDraft) -> Result<OpenedProjectBundle, String> {
            self.threads.lock().unwrap().push(thread::current().id());
            self.inner.create_project(draft)
        }
        fn open_project(&mut self, project_id: &ProjectId) -> Result<OpenedProjectBundle, String> {
            self.threads.lock().unwrap().push(thread::current().id());
            self.inner.open_project(project_id)
        }
        fn rename_project(
            &mut self,
            project_id: &ProjectId,
            new_name: &str,
        ) -> Result<String, String> {
            self.threads.lock().unwrap().push(thread::current().id());
            self.inner.rename_project(project_id, new_name)
        }
        fn delete_project(&mut self, project_id: &ProjectId) -> Result<(), String> {
            self.threads.lock().unwrap().push(thread::current().id());
            self.inner.delete_project(project_id)
        }
        fn create_catalog_section(
            &mut self,
            parent: Option<&SectionId>,
            name: &str,
            query: &str,
        ) -> Result<(SectionId, WorkspaceSnapshot), String> {
            self.threads.lock().unwrap().push(thread::current().id());
            self.inner.create_catalog_section(parent, name, query)
        }
        fn create_catalog_garment(
            &mut self,
            parent: &SectionId,
            name: &str,
            query: &str,
        ) -> Result<(GarmentId, WorkspaceSnapshot), String> {
            self.threads.lock().unwrap().push(thread::current().id());
            self.inner.create_catalog_garment(parent, name, query)
        }
    }

    let inner = SqliteWorkspacePort::open_at(dir.path().to_path_buf()).expect("open sqlite");
    let h = WindowHarness::open_with_port(
        Box::new(TracingWorkspacePort {
            inner,
            threads: Arc::clone(&worker_threads),
        }),
        true,
    );
    let bridge = h.window.global::<AppBridge>();

    // Open New Project modal -> background Ctrl+Shift+P must be blocked while modal is open.
    find_by_label(&h.window, "Criar novo projeto").mock_single_click(PointerEventButton::Left);
    assert!(bridge.get_new_project_dialog_open());
    send_ctrl_key(&h.window, true, "P");
    assert!(
        !bridge.get_drawer_open(),
        "Ctrl+Shift+P must not open GDrawer behind NewProjectDialog"
    );

    // Esc closes NewProjectDialog and restores focus so Ctrl+Shift+P works immediately.
    send_key(&h.window, Key::Escape);
    assert!(!bridge.get_new_project_dialog_open());
    send_ctrl_key(&h.window, true, "P");
    assert!(
        bridge.get_drawer_open(),
        "Ctrl+Shift+P must work immediately after closing NewProjectDialog via Escape"
    );

    // Confirm all SQLite calls ran strictly off the UI thread (§7.3).
    let ids = worker_threads.lock().unwrap().clone();
    assert!(!ids.is_empty());
    assert!(
        ids.iter().all(|id| *id != ui_thread_id),
        "all SQLite workspace operations must run on dedicated background worker thread"
    );
}

#[test]
fn r2_r3_late_open_never_hijacks_other_utility_and_async_delete_from_stage_2_redirects_cleanly() {
    let dir = TempWorkspaceDir::new("r2-r3-async");
    let (_esp, camisa_id, _calcao_id) = seed_u01_catalog(dir.path());
    let project_id = {
        let mut store = WorkspaceStore::open(dir.path()).expect("open store");
        let catalog = store.global().load_catalog().expect("load catalog");
        let mut d = ProjectDraft::new("Projeto Concorrência");
        d.toggle_garment(&catalog, &camisa_id).unwrap();
        let mut p = d.confirm().unwrap();
        let grp = &catalog.garment(&camisa_id).unwrap().size_groups[0];
        let gid = grp.id.clone();
        let sid = grp.sizes()[0].id.clone();
        let rec = p.add_record(&catalog, &camisa_id).unwrap();
        p.set_record_group(&catalog, &rec, &gid).unwrap();
        p.set_record_size(&catalog, &rec, &sid).unwrap();
        store.create_project(&p).unwrap().project_id
    };

    struct AsyncRacePort {
        inner: SqliteWorkspacePort,
        hold_open: Arc<AtomicBool>,
        open_gate: Arc<(Mutex<bool>, Condvar)>,
        entered_open: Arc<(Mutex<bool>, Condvar)>,
        hold_delete: Arc<AtomicBool>,
        delete_gate: Arc<(Mutex<bool>, Condvar)>,
        entered_delete: Arc<(Mutex<bool>, Condvar)>,
    }

    impl WorkspacePersistencePort for AsyncRacePort {
        fn load_snapshot(&mut self, query: &str) -> Result<WorkspaceSnapshot, String> {
            self.inner.load_snapshot(query)
        }
        fn create_project(&mut self, draft: &ProjectDraft) -> Result<OpenedProjectBundle, String> {
            self.inner.create_project(draft)
        }
        fn open_project(&mut self, id: &ProjectId) -> Result<OpenedProjectBundle, String> {
            if self.hold_open.swap(false, Ordering::SeqCst) {
                {
                    let (lock, cvar) = &*self.entered_open;
                    *lock.lock().unwrap() = true;
                    cvar.notify_all();
                }
                let (lock, cvar) = &*self.open_gate;
                let mut open = lock.lock().unwrap();
                while !*open {
                    open = cvar.wait(open).unwrap();
                }
            }
            self.inner.open_project(id)
        }
        fn rename_project(&mut self, id: &ProjectId, name: &str) -> Result<String, String> {
            self.inner.rename_project(id, name)
        }
        fn delete_project(&mut self, id: &ProjectId) -> Result<(), String> {
            if self.hold_delete.swap(false, Ordering::SeqCst) {
                {
                    let (lock, cvar) = &*self.entered_delete;
                    *lock.lock().unwrap() = true;
                    cvar.notify_all();
                }
                let (lock, cvar) = &*self.delete_gate;
                let mut open = lock.lock().unwrap();
                while !*open {
                    open = cvar.wait(open).unwrap();
                }
            }
            self.inner.delete_project(id)
        }
        fn create_catalog_section(
            &mut self,
            parent: Option<&SectionId>,
            name: &str,
            query: &str,
        ) -> Result<(SectionId, WorkspaceSnapshot), String> {
            self.inner.create_catalog_section(parent, name, query)
        }
        fn create_catalog_garment(
            &mut self,
            parent: &SectionId,
            name: &str,
            query: &str,
        ) -> Result<(GarmentId, WorkspaceSnapshot), String> {
            self.inner.create_catalog_garment(parent, name, query)
        }
    }

    let hold_open = Arc::new(AtomicBool::new(true));
    let open_gate = Arc::new((Mutex::new(false), Condvar::new()));
    let entered_open = Arc::new((Mutex::new(false), Condvar::new()));
    let hold_delete = Arc::new(AtomicBool::new(true));
    let delete_gate = Arc::new((Mutex::new(false), Condvar::new()));
    let entered_delete = Arc::new((Mutex::new(false), Condvar::new()));

    let port = AsyncRacePort {
        inner: SqliteWorkspacePort::open_at(dir.path().to_path_buf()).expect("open sqlite"),
        hold_open: Arc::clone(&hold_open),
        open_gate: Arc::clone(&open_gate),
        entered_open: Arc::clone(&entered_open),
        hold_delete: Arc::clone(&hold_delete),
        delete_gate: Arc::clone(&delete_gate),
        entered_delete: Arc::clone(&entered_delete),
    };

    let h = WindowHarness::open_with_port(Box::new(port), true);
    let bridge = h.window.global::<AppBridge>();

    // R2: Start opening project, immediately navigate away to Editor -> late OpenProject must NOT hijack Editor!
    find_by_label(&h.window, "Abrir projeto Projeto Concorrência")
        .mock_single_click(PointerEventButton::Left);
    {
        let (lock, cvar) = &*entered_open;
        let mut entered = lock.lock().unwrap();
        while !*entered {
            entered = cvar.wait(entered).unwrap();
        }
    }
    find_by_label(&h.window, "Editor e Diagnóstico").mock_single_click(PointerEventButton::Left);
    assert_eq!(bridge.get_active_utility(), UtilityView::Editor);
    {
        let (lock, cvar) = &*open_gate;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
    }
    h.wait_idle();
    assert_eq!(
        bridge.get_active_utility(),
        UtilityView::Editor,
        "late ProjectOpened must not yank user away from Editor (R2)"
    );

    // Now actually open the project from Projects, verify unlocked Stage 2, then confirm delete
    // while escaping back to Stage 2 before delete completes -> must redirect cleanly to Projects + restore focus (R3)!
    find_by_label(&h.window, "Projetos").mock_single_click(PointerEventButton::Left);
    find_by_label(&h.window, "Abrir projeto Projeto Concorrência")
        .mock_single_click(PointerEventButton::Left);
    h.wait_idle();
    assert!(bridge.get_technical_stages_unlocked());

    find_by_label(&h.window, "Projetos").mock_single_click(PointerEventButton::Left);
    find_by_label(&h.window, "Excluir projeto Projeto Concorrência")
        .mock_single_click(PointerEventButton::Left);
    find_by_label(&h.window, "Confirmar exclusão definitiva do projeto")
        .mock_single_click(PointerEventButton::Left);
    {
        let (lock, cvar) = &*entered_delete;
        let mut entered = lock.lock().unwrap();
        while !*entered {
            entered = cvar.wait(entered).unwrap();
        }
    }
    send_key(&h.window, Key::Escape);
    send_ctrl_key(&h.window, false, "2");
    assert_eq!(bridge.get_active_utility(), UtilityView::None);
    assert_eq!(bridge.get_active_stage(), ActiveStage::Pieces);

    {
        let (lock, cvar) = &*delete_gate;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
    }
    h.wait_idle();

    assert_eq!(
        bridge.get_active_utility(),
        UtilityView::Projects,
        "deleting active project while on Stage 2 must redirect cleanly to Projects (H3/R3)"
    );
    assert_eq!(bridge.get_active_stage(), ActiveStage::Demand);
    assert!(!bridge.get_has_active_project());
    send_ctrl_key(&h.window, true, "P");
    assert!(
        bridge.get_drawer_open(),
        "focus must be restored so Ctrl+Shift+P works immediately after async redirect (R3)"
    );
    let _ = project_id;
}

#[test]
fn h4_ephemeral_workspace_temp_dir_is_cleaned_up_when_main_window_drops() {
    ensure_testing_backend();
    let prefix = format!("grade-ui-workspace-{}-", std::process::id());
    let temp_root = fs::canonicalize(std::env::temp_dir()).expect("canonical temp dir");

    let count_ephemeral_dirs = || -> usize {
        fs::read_dir(&temp_root)
            .expect("read temp dir")
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_str()
                    .is_some_and(|name| name.starts_with(&prefix))
            })
            .count()
    };

    let before = count_ephemeral_dirs();
    {
        let window = create_main_window().expect("instantiate MainWindow with ephemeral sqlite");
        let during = count_ephemeral_dirs();
        assert!(
            during > before,
            "ephemeral workspace dir should exist while MainWindow is alive"
        );
        drop(window);
    }
    let after = count_ephemeral_dirs();
    assert_eq!(
        after, before,
        "dropping MainWindow must join grade-workspace-io and delete its ephemeral SQLite dir (H4)"
    );
}
