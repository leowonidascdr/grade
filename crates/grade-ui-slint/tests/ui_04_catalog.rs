#![forbid(unsafe_code)]

use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, ThreadId};
use std::time::Duration;

use grade_core::catalog::{
    Catalog, CatalogImage, GarmentCreationDraft, GarmentEditDraft, GarmentId, ItemRepresentation,
    MAX_REPRESENTATION_IMAGE_BYTES, SectionCreationDraft, SectionEditDraft, SectionId,
};
use grade_core::project::{ProjectDraft, ProjectId};
use grade_store::WorkspaceStore;
use grade_ui_slint::catalog_icons::DecodedThumbnail;
use grade_ui_slint::editor_port::IpcTraceDrawPort;
use grade_ui_slint::workspace_port::{
    OpenedProjectBundle, SqliteWorkspacePort, WorkspacePersistencePort, WorkspaceSnapshot,
};
use grade_ui_slint::{
    AppBridge, AppControllerHandles, CatalogEditorMode, MainWindow, MotionProfile, Tokens,
    UtilityView, create_main_window_with_ports,
};
use i_slint_backend_testing::{ElementHandle, mock_elapsed_time};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, Model, SharedString};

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
            "grade-ui04-test-{prefix}-{}-{seq}",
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

struct WindowHarness {
    window: MainWindow,
    handles: AppControllerHandles,
}

impl WindowHarness {
    fn open_with_port(port: Box<dyn WorkspacePersistencePort>, wait_idle: bool) -> Self {
        ensure_testing_backend();
        let (window, handles) = create_main_window_with_ports(
            Box::new(IpcTraceDrawPort::with_binary_path(PathBuf::from(
                "/nonexistent/grade-connector-tracedraw-ui04-test",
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

fn element_center(el: &ElementHandle) -> LogicalPosition {
    let pos = el.absolute_position();
    let size = el.size();
    LogicalPosition::new(pos.x + size.width / 2.0, pos.y + size.height / 2.0)
}

/// Real minimal valid 1x1 RGBA PNG (69 bytes).
fn valid_1x1_png() -> Vec<u8> {
    vec![
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90,
        0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08, 0xD7, 0x63, 0xF8,
        0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D, 0xB0, 0x00, 0x00, 0x00,
        0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ]
}

struct SeededCatalog {
    esportiva: SectionId,
    casual: SectionId,
    superior: SectionId,
    vazia: SectionId,
    camisa: GarmentId,
    regata: GarmentId,
    top: GarmentId,
    calcao: GarmentId,
}

fn seed_rich_catalog(dir: &Path) -> SeededCatalog {
    let mut store = WorkspaceStore::open(dir).expect("open workspace for seeding");
    let mut catalog = Catalog::empty();
    let esportiva = catalog.create_section(None, "Esportiva").unwrap();
    let casual = catalog.create_section(None, "Casual").unwrap();
    let vazia = catalog.create_section(None, "Vazia").unwrap();

    let superior = catalog
        .create_section(Some(&esportiva), "Parte Superior")
        .unwrap();
    let inferior = catalog
        .create_section(Some(&esportiva), "Parte Inferior")
        .unwrap();
    let casual_superior = catalog
        .create_section(Some(&casual), "Parte Superior")
        .unwrap();

    let camisa = catalog
        .create_garment(&superior, "Camisa esportiva")
        .unwrap();
    let regata = catalog.create_garment(&superior, "Regata").unwrap();
    let top = catalog.create_garment(&superior, "Top").unwrap();
    let calcao = catalog.create_garment(&inferior, "Calção").unwrap();
    let _casual_tshirt = catalog
        .create_garment(&casual_superior, "Camiseta casual")
        .unwrap();

    store
        .global_mut()
        .save_catalog(&catalog)
        .expect("save seeded catalog");
    SeededCatalog {
        esportiva,
        casual,
        superior,
        vazia,
        camisa,
        regata,
        top,
        calcao,
    }
}

#[test]
fn u02_tree_search_preserves_ancestors_without_duplicating_branches_and_handles_keyboard_nav() {
    let dir = TempWorkspaceDir::new("u02-tree-search");
    let seeded = seed_rich_catalog(dir.path());

    let h = WindowHarness::open_sqlite(dir.path());
    let bridge = h.window.global::<AppBridge>();

    // Open Catalog utility from SideRail.
    find_by_label(&h.window, "Catálogo de Vestimentas").mock_single_click(PointerEventButton::Left);
    assert_eq!(bridge.get_active_utility(), UtilityView::Catalog);

    // Open GTreeSearchSelect without filter (blank query -> all garments grouped under unique ancestors).
    find_by_label(&h.window, "Abrir busca hierárquica no catálogo")
        .mock_single_click(PointerEventButton::Left);
    assert!(bridge.get_catalog_tree_search_open());

    let all_rows = bridge.get_catalog_tree_search_rows();
    let esportiva_headers = (0..all_rows.row_count())
        .filter_map(|i| all_rows.row_data(i))
        .filter(|r| r.is_section && r.id == seeded.esportiva.as_str())
        .count();
    let superior_headers = (0..all_rows.row_count())
        .filter_map(|i| all_rows.row_data(i))
        .filter(|r| r.is_section && r.id == seeded.superior.as_str())
        .count();
    assert_eq!(
        esportiva_headers, 1,
        "Esportiva ancestor must appear exactly once per branch identity (U02)"
    );
    assert_eq!(
        superior_headers, 1,
        "Parte Superior under Esportiva must appear once grouping Camisa, Regata, Top (U02)"
    );

    // Homonymous "Parte Superior" under Casual must remain distinct by branch identity.
    let total_parte_superior = (0..all_rows.row_count())
        .filter_map(|i| all_rows.row_data(i))
        .filter(|r| r.is_section && r.label == "Parte Superior")
        .count();
    assert_eq!(
        total_parte_superior, 2,
        "homonymous sections in distinct branches must preserve separate branch identities (CAT-03)"
    );

    // Search "top" -> Esportiva (once) -> Parte Superior (once) -> Top (once).
    bridge.invoke_request_catalog_tree_search_query("top".into());
    let top_rows = bridge.get_catalog_tree_search_rows();
    let top_labels: Vec<(bool, String)> = (0..top_rows.row_count())
        .filter_map(|i| top_rows.row_data(i))
        .map(|r| (r.is_section, r.label.to_string()))
        .collect();
    assert_eq!(
        top_labels,
        vec![
            (true, "Esportiva".to_string()),
            (true, "Parte Superior".to_string()),
            (false, "Top".to_string()),
        ],
        "searching 'top' must preserve Esportiva and Parte Superior once each (U02)"
    );

    // Accent-insensitive and out-of-order multi-term search: "calcao esportiva" matches Calção!
    bridge.invoke_request_catalog_tree_search_query("calcao esportiva".into());
    let calcao_rows = bridge.get_catalog_tree_search_rows();
    assert_eq!(calcao_rows.row_count(), 3);
    assert_eq!(calcao_rows.row_data(2).unwrap().id, seeded.calcao.as_str());

    // Clear query back to "" so multiple garments are visible; verify arrow navigation skips section headers!
    bridge.invoke_request_catalog_tree_search_query("".into());
    // First highlight is the 1st garment (Camisa esportiva). Press Down -> Regata, Down -> Top, Up -> Regata.
    assert_eq!(
        bridge.get_catalog_tree_search_highlighted_id(),
        seeded.camisa.as_str()
    );
    send_key(&h.window, Key::DownArrow);
    assert_eq!(
        bridge.get_catalog_tree_search_highlighted_id(),
        seeded.regata.as_str(),
        "Down arrow must advance exclusively across garments (CAT-03)"
    );
    send_key(&h.window, Key::DownArrow);
    assert_eq!(
        bridge.get_catalog_tree_search_highlighted_id(),
        seeded.top.as_str()
    );
    send_key(&h.window, Key::UpArrow);
    assert_eq!(
        bridge.get_catalog_tree_search_highlighted_id(),
        seeded.regata.as_str()
    );

    // Press Enter -> selects Regata and opens its edit draft in Parte Superior.
    send_key(&h.window, Key::Return);
    assert!(!bridge.get_catalog_tree_search_open());
    assert_eq!(
        bridge.get_catalog_tree_search_selected_id(),
        seeded.regata.as_str()
    );
    assert_eq!(
        bridge.get_catalog_editor_mode(),
        CatalogEditorMode::EditGarment
    );
    assert_eq!(bridge.get_catalog_draft_name(), "Regata");

    // Reopen search, move highlight to Camisa esportiva, then press Escape -> restores previous selection (Regata)!
    find_by_label(&h.window, "Abrir busca hierárquica no catálogo")
        .mock_single_click(PointerEventButton::Left);
    assert!(bridge.get_catalog_tree_search_open());
    send_key(&h.window, Key::UpArrow);
    assert_eq!(
        bridge.get_catalog_tree_search_highlighted_id(),
        seeded.camisa.as_str()
    );
    send_key(&h.window, Key::Escape);
    assert!(!bridge.get_catalog_tree_search_open());
    assert_eq!(
        bridge.get_catalog_tree_search_selected_id(),
        seeded.regata.as_str(),
        "Escape must close GTreeSearchSelect and restore the previous selection (CAT-03)"
    );

    // No-match query shows empty state and Clear restores results.
    find_by_label(&h.window, "Abrir busca hierárquica no catálogo")
        .mock_single_click(PointerEventButton::Left);
    bridge.invoke_request_catalog_tree_search_query("termo_que_nao_existe".into());
    assert_eq!(bridge.get_catalog_tree_search_rows().row_count(), 0);
    find_by_label(&h.window, "Limpar busca hierárquica")
        .mock_single_click(PointerEventButton::Left);
    assert!(bridge.get_catalog_tree_search_rows().row_count() > 0);
}

#[test]
fn cat_02_cat_04_level_navigation_breadcrumbs_separate_enter_from_edit_and_validate_creation() {
    let dir = TempWorkspaceDir::new("cat02-cat04-nav");
    let seeded = seed_rich_catalog(dir.path());

    let h = WindowHarness::open_sqlite(dir.path());
    let bridge = h.window.global::<AppBridge>();

    find_by_label(&h.window, "Catálogo de Vestimentas").mock_single_click(PointerEventButton::Left);

    // At root: only top-level sections appear, 0 garments, + Nova vestimenta is blocked with explanation.
    assert_eq!(bridge.get_catalog_breadcrumbs().row_count(), 1);
    assert_eq!(bridge.get_catalog_level_sections().row_count(), 3);
    assert_eq!(bridge.get_catalog_level_garments().row_count(), 0);
    assert!(!bridge.get_catalog_can_go_back());

    find_by_label(&h.window, "Criar nova vestimenta neste nível")
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(bridge.get_catalog_editor_mode(), CatalogEditorMode::None);
    assert!(
        bridge.get_stage_notice_message().contains("seção"),
        "blocked + Nova vestimenta at root must explain CAT-04 rule"
    );

    // Clicking [Editar] on Esportiva opens draft WITHOUT entering Esportiva (CAT-02).
    find_by_label(&h.window, "Editar seção Esportiva").mock_single_click(PointerEventButton::Left);
    assert_eq!(
        bridge.get_catalog_editor_mode(),
        CatalogEditorMode::EditSection
    );
    assert_eq!(bridge.get_catalog_draft_name(), "Esportiva");
    assert_eq!(
        bridge.get_catalog_breadcrumbs().row_count(),
        1,
        "editing a section must NOT navigate inside it (CAT-02)"
    );

    // Close clean draft, then enter Esportiva -> Parte Superior.
    find_by_label(&h.window, "Cancelar edição do catálogo")
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(bridge.get_catalog_editor_mode(), CatalogEditorMode::None);

    find_by_label(&h.window, "Abrir seção Esportiva").mock_single_click(PointerEventButton::Left);
    assert_eq!(bridge.get_catalog_breadcrumbs().row_count(), 2);
    assert!(bridge.get_catalog_can_go_back());

    find_by_label(&h.window, "Abrir seção Parte Superior")
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(bridge.get_catalog_breadcrumbs().row_count(), 3);
    assert_eq!(bridge.get_catalog_level_garments().row_count(), 3);

    // Create subsection "Treino técnico" inside Parte Superior (U02 + CAT-04).
    find_by_label(&h.window, "Criar nova seção neste nível")
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(
        bridge.get_catalog_editor_mode(),
        CatalogEditorMode::CreateSection
    );

    // Blank name refused inline.
    find_by_label(&h.window, "Salvar alterações do catálogo")
        .mock_single_click(PointerEventButton::Left);
    assert!(!bridge.get_catalog_draft_error().is_empty());

    // Valid subsection creation commits to SQLite.
    bridge.set_catalog_draft_name("Treino técnico".into());
    find_by_label(&h.window, "Salvar alterações do catálogo")
        .mock_single_click(PointerEventButton::Left);
    h.wait_idle();
    assert_eq!(bridge.get_catalog_editor_mode(), CatalogEditorMode::None);
    assert_eq!(bridge.get_catalog_level_sections().row_count(), 1);

    // Enter new subsection and create garment "Camisa de treino" -> gets default Padrão (PP..GG).
    find_by_label(&h.window, "Abrir seção Treino técnico")
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(bridge.get_catalog_breadcrumbs().row_count(), 4);

    find_by_label(&h.window, "Criar nova vestimenta neste nível")
        .mock_single_click(PointerEventButton::Left);
    bridge.set_catalog_draft_name("Camisa de treino".into());
    find_by_label(&h.window, "Salvar alterações do catálogo")
        .mock_single_click(PointerEventButton::Left);
    h.wait_idle();

    // Duplicate garment name (accent/case insensitive) refused cleanly.
    find_by_label(&h.window, "Criar nova vestimenta neste nível")
        .mock_single_click(PointerEventButton::Left);
    bridge.set_catalog_draft_name("camísa de treino".into());
    find_by_label(&h.window, "Salvar alterações do catálogo")
        .mock_single_click(PointerEventButton::Left);
    h.wait_idle();
    assert!(
        !bridge.get_catalog_draft_error().is_empty(),
        "duplicate garment name in same section must be rejected"
    );
    find_by_label(&h.window, "Cancelar edição do catálogo")
        .mock_single_click(PointerEventButton::Left);

    // Verify U02 rule applies in the newly created deep level via GTreeSearchSelect.
    bridge.invoke_request_catalog_tree_search_open();
    bridge.invoke_request_catalog_tree_search_query("treino tecnico camisa".into());
    let deep_rows = bridge.get_catalog_tree_search_rows();
    assert_eq!(deep_rows.row_count(), 4);
    assert_eq!(deep_rows.row_data(0).unwrap().label, "Esportiva");
    assert_eq!(deep_rows.row_data(1).unwrap().label, "Parte Superior");
    assert_eq!(deep_rows.row_data(2).unwrap().label, "Treino técnico");
    assert_eq!(deep_rows.row_data(3).unwrap().label, "Camisa de treino");
    bridge.invoke_request_catalog_tree_search_close();

    // Verify breadcrumb jump directly back to Esportiva (CAT-02) and < Voltar back to Raiz.
    find_by_label(&h.window, "Ir para ancestral Esportiva")
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(bridge.get_catalog_breadcrumbs().row_count(), 2);
    find_by_label(&h.window, "Voltar um nível no catálogo")
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(bridge.get_catalog_breadcrumbs().row_count(), 1);
    assert!(!bridge.get_catalog_can_go_back());

    // Confirm persisted garment received default Padrão group with PP..GG.
    let store = WorkspaceStore::open(dir.path()).expect("reopen store");
    let catalog = store.global().load_catalog().expect("load catalog");
    let created_garment = catalog
        .search_garments("Camisa de treino")
        .into_iter()
        .flat_map(|s| s.sections)
        .flat_map(|s| s.sections)
        .flat_map(|s| s.garments)
        .next()
        .expect("Camisa de treino must be persisted");
    assert_eq!(created_garment.size_groups.len(), 1);
    assert_eq!(created_garment.size_groups[0].name, "Padrão");
    assert_eq!(
        created_garment.size_groups[0].size_labels(),
        ["PP", "P", "M", "G", "GG"]
    );
    let _ = seeded;
}

#[test]
fn u03_cat_05_cat_06_reversible_edit_icons_images_move_and_cycle_prevention() {
    let dir = TempWorkspaceDir::new("u03-cat05-cat06");
    let seeded = seed_rich_catalog(dir.path());

    // Prepare test image fixtures on disk (outside git, inside isolated temp dir).
    let valid_png_path = dir.path().join("badge.png");
    fs::write(&valid_png_path, valid_1x1_png()).unwrap();
    let gif_path = dir.path().join("unsupported.gif");
    fs::write(&gif_path, b"GIF89a\x01\x00\x01\x00\x00\x00\x00;").unwrap();
    let oversized_path = dir.path().join("too-big.png");
    let mut big_png = valid_1x1_png();
    big_png.resize(MAX_REPRESENTATION_IMAGE_BYTES + 1, 0);
    fs::write(&oversized_path, &big_png).unwrap();

    // Add a subsection under Parte Superior so we can test descendant cycle blocking!
    let treino_id = {
        let mut store = WorkspaceStore::open(dir.path()).unwrap();
        let mut catalog = store.global().load_catalog().unwrap();
        let id = catalog
            .create_section(Some(&seeded.superior), "Treino")
            .unwrap();
        store.global_mut().save_catalog(&catalog).unwrap();
        id
    };

    {
        let h = WindowHarness::open_sqlite(dir.path());
        let bridge = h.window.global::<AppBridge>();

        find_by_label(&h.window, "Catálogo de Vestimentas")
            .mock_single_click(PointerEventButton::Left);
        find_by_label(&h.window, "Abrir seção Esportiva")
            .mock_single_click(PointerEventButton::Left);

        // Edit Parte Superior (CAT-05 / CAT-06 / U03).
        find_by_label(&h.window, "Editar seção Parte Superior")
            .mock_single_click(PointerEventButton::Left);
        assert_eq!(
            bridge.get_catalog_editor_mode(),
            CatalogEditorMode::EditSection
        );

        // Verify cycle prevention in move destinations: Parte Superior (self) & Treino (descendant) are blocked!
        let dests = bridge.get_catalog_move_destinations();
        let self_dest = (0..dests.row_count())
            .filter_map(|i| dests.row_data(i))
            .find(|d| d.id == seeded.superior.as_str())
            .expect("self section should appear as blocked destination");
        assert!(
            self_dest.blocked,
            "moving section into itself must be blocked"
        );
        assert!(!self_dest.blocked_reason.is_empty());

        let child_dest = (0..dests.row_count())
            .filter_map(|i| dests.row_data(i))
            .find(|d| d.id == treino_id.as_str())
            .expect("descendant section should appear as blocked destination");
        assert!(
            child_dest.blocked,
            "moving section into descendant must be blocked (CAT-06 / U03)"
        );

        // Attempting to drop/select descendant destination refuses and shows explicit reason.
        bridge.invoke_request_catalog_draft_select_parent(treino_id.as_str().into());
        assert!(!bridge.get_catalog_draft_error().is_empty());

        // U03 Part 1: Select icon + propose moving to Casual (via drag/move callback) -> then CANCEL!
        bridge.invoke_request_catalog_draft_set_rep_tab(1); // Lucide icons
        assert!(
            bridge.get_catalog_icon_has_more(),
            "icon picker should offer expanding results (CAT-05)"
        );
        let initial_icons = bridge.get_catalog_icon_options().row_count();
        bridge.invoke_request_catalog_icon_expand();
        assert!(
            bridge.get_catalog_icon_options().row_count() > initial_icons,
            "expanding icon picker must reveal additional Lucide icons (CAT-05)"
        );
        bridge.invoke_request_catalog_icon_search("shirt".into());
        assert!(bridge.get_catalog_icon_options().row_count() >= 1);
        bridge.invoke_request_catalog_draft_select_icon("shirt".into());
        bridge.invoke_request_catalog_draft_select_parent(seeded.casual.as_str().into());
        assert!(bridge.get_catalog_draft_dirty());

        // Cancel reverts BOTH icon and parent!
        find_by_label(&h.window, "Cancelar edição do catálogo")
            .mock_single_click(PointerEventButton::Left);
        assert_eq!(bridge.get_catalog_editor_mode(), CatalogEditorMode::None);

        let store = WorkspaceStore::open(dir.path()).unwrap();
        let catalog = store.global().load_catalog().unwrap();
        assert_eq!(
            catalog.section(&seeded.superior).unwrap().representation,
            ItemRepresentation::None
        );
        let path_ids: Vec<_> = catalog
            .section_path(&seeded.superior)
            .unwrap()
            .into_iter()
            .map(|s| s.id.clone())
            .collect();
        assert_eq!(
            path_ids,
            vec![seeded.esportiva.clone(), seeded.superior.clone()]
        );

        // U03 Part 2: Repeat move to Vazia (no name collision with Casual's "Parte Superior") + Lucide icon "shirt" and SAVE!
        find_by_label(&h.window, "Editar seção Parte Superior")
            .mock_single_click(PointerEventButton::Left);
        bridge.invoke_request_catalog_draft_select_icon("shirt".into());
        bridge.invoke_request_catalog_draft_select_parent(seeded.vazia.as_str().into());
        find_by_label(&h.window, "Salvar alterações do catálogo")
            .mock_single_click(PointerEventButton::Left);
        h.wait_idle();
        assert_eq!(bridge.get_catalog_editor_mode(), CatalogEditorMode::None);

        // Verify saved icon and new ancestor path propagated to GTreeSearchSelect immediately!
        bridge.invoke_request_catalog_tree_search_open();
        bridge.invoke_request_catalog_tree_search_query("top".into());
        let rows = bridge.get_catalog_tree_search_rows();
        assert_eq!(rows.row_count(), 3);
        assert_eq!(rows.row_data(0).unwrap().label, "Vazia");
        assert_eq!(rows.row_data(1).unwrap().label, "Parte Superior");
        assert_eq!(rows.row_data(1).unwrap().icon_name, "shirt");
        assert_eq!(rows.row_data(2).unwrap().label, "Top");
        bridge.invoke_request_catalog_tree_search_close();

        // Also verify propagation into NewProjectDialog shared selector (CAT-01 / U03)!
        find_by_label(&h.window, "Projetos").mock_single_click(PointerEventButton::Left);
        find_by_label(&h.window, "Criar novo projeto").mock_single_click(PointerEventButton::Left);
        find_by_label(&h.window, "Entrar na seção Vazia")
            .mock_single_click(PointerEventButton::Left);
        let draft_secs = bridge.get_draft_sections();
        assert_eq!(draft_secs.row_count(), 1);
        assert_eq!(draft_secs.row_data(0).unwrap().name, "Parte Superior");
        assert_eq!(draft_secs.row_data(0).unwrap().icon_name, "shirt");
        send_key(&h.window, Key::Escape);

        // Test CAT-05 custom image validation & removal on garment Top.
        find_by_label(&h.window, "Catálogo de Vestimentas")
            .mock_single_click(PointerEventButton::Left);
        // Navigate via search directly to Top and open its edit draft!
        bridge.invoke_request_catalog_tree_search_open();
        bridge.invoke_request_catalog_tree_search_query("top".into());
        send_key(&h.window, Key::Return);
        assert_eq!(
            bridge.get_catalog_editor_mode(),
            CatalogEditorMode::EditGarment
        );
        assert_eq!(bridge.get_catalog_draft_name(), "Top");

        // Verify Raiz is blocked as move destination for a garment (CAT-06).
        let gar_dests = bridge.get_catalog_move_destinations();
        let root_dest = gar_dests
            .row_data(0)
            .expect("root row in move destinations");
        assert!(root_dest.id.is_empty());
        assert!(root_dest.blocked, "garment cannot move to root (CAT-06)");

        // Unsupported GIF rejected with clear error.
        bridge.set_catalog_draft_image_path(gif_path.to_string_lossy().to_string().into());
        bridge.invoke_request_catalog_draft_load_image();
        h.wait_idle();
        assert!(
            bridge.get_catalog_draft_error().contains("PNG")
                || bridge.get_catalog_draft_error().contains("formato"),
            "GIF image must be rejected with format explanation, got: {}",
            bridge.get_catalog_draft_error()
        );

        // >400 KB PNG rejected with clear error.
        bridge.set_catalog_draft_image_path(oversized_path.to_string_lossy().to_string().into());
        bridge.invoke_request_catalog_draft_load_image();
        h.wait_idle();
        assert!(
            bridge.get_catalog_draft_error().contains("400 KB"),
            "oversized image must mention 400 KB limit, got: {}",
            bridge.get_catalog_draft_error()
        );

        // Valid 1x1 PNG accepted in draft and persisted on Save.
        bridge.set_catalog_draft_image_path(valid_png_path.to_string_lossy().to_string().into());
        bridge.invoke_request_catalog_draft_load_image();
        h.wait_idle();
        assert!(bridge.get_catalog_draft_error().is_empty());
        assert_eq!(bridge.get_catalog_draft_rep_kind(), 2);

        find_by_label(&h.window, "Salvar alterações do catálogo")
            .mock_single_click(PointerEventButton::Left);
        h.wait_idle();
        assert_eq!(bridge.get_catalog_editor_mode(), CatalogEditorMode::None);
    }

    // Reopen fresh window from disk -> verify custom PNG image & moved section persisted cleanly!
    let store = WorkspaceStore::open(dir.path()).unwrap();
    let catalog = store.global().load_catalog().unwrap();
    assert!(matches!(
        catalog.garment(&seeded.top).unwrap().representation,
        ItemRepresentation::Image(_)
    ));
    assert_eq!(
        catalog.section(&seeded.superior).unwrap().representation,
        ItemRepresentation::LucideIcon("shirt".to_string())
    );
}

#[test]
fn u04_cat_07_protected_permanent_deletion_and_hold_confirm_button() {
    let dir = TempWorkspaceDir::new("u04-cat07-delete");
    let seeded = seed_rich_catalog(dir.path());

    // Reference Camisa esportiva inside a saved project so CAT-07 blocks its deletion!
    {
        let mut store = WorkspaceStore::open(dir.path()).unwrap();
        let catalog = store.global().load_catalog().unwrap();
        let mut draft = ProjectDraft::new("Pedido Ativo");
        draft.toggle_garment(&catalog, &seeded.camisa).unwrap();
        let project = draft.confirm().unwrap();
        store.create_project(&project).unwrap();
    }

    let h = WindowHarness::open_sqlite(dir.path());
    let bridge = h.window.global::<AppBridge>();
    h.window
        .global::<Tokens>()
        .set_motion_profile(MotionProfile::Full);

    find_by_label(&h.window, "Catálogo de Vestimentas").mock_single_click(PointerEventButton::Left);

    // 1. Non-empty section (Esportiva) -> delete button is blocked with explicit explanation!
    find_by_label(&h.window, "Editar seção Esportiva").mock_single_click(PointerEventButton::Left);
    assert!(bridge.get_catalog_draft_delete_blocked());
    assert!(
        !bridge.get_catalog_draft_delete_blocked_reason().is_empty(),
        "blocked section deletion must explain non-empty guard"
    );
    find_by_label(&h.window, "Excluir definitivamente do catálogo")
        .mock_single_click(PointerEventButton::Left);
    assert!(
        !bridge.get_catalog_delete_dialog_open(),
        "blocked section must never open permanent deletion modal"
    );

    // 2. Garment in use in saved project (Camisa esportiva) -> blocked with project-usage reason!
    find_by_label(&h.window, "Abrir seção Esportiva").mock_single_click(PointerEventButton::Left);
    find_by_label(&h.window, "Abrir seção Parte Superior")
        .mock_single_click(PointerEventButton::Left);
    find_by_label(&h.window, "Editar vestimenta Camisa esportiva")
        .mock_single_click(PointerEventButton::Left);
    assert!(bridge.get_catalog_draft_delete_blocked());
    assert!(
        bridge
            .get_catalog_draft_delete_blocked_reason()
            .contains("em uso"),
        "garment in use must report project usage reason, got: {}",
        bridge.get_catalog_draft_delete_blocked_reason()
    );

    // 3. Unused garment (Top) -> allowed; confirmation shows scope & irreversibility; Cancel preserves it.
    find_by_label(&h.window, "Editar vestimenta Top").mock_single_click(PointerEventButton::Left);
    assert!(!bridge.get_catalog_draft_delete_blocked());
    find_by_label(&h.window, "Excluir definitivamente do catálogo")
        .mock_single_click(PointerEventButton::Left);
    assert!(bridge.get_catalog_delete_dialog_open());
    assert!(bridge.get_catalog_delete_scope_summary().contains("grupo"));

    // Immediate Enter lands on Cancel (safe default focus!) and preserves Top!
    send_key(&h.window, Key::Return);
    assert!(!bridge.get_catalog_delete_dialog_open());
    assert_eq!(
        bridge.get_catalog_editor_mode(),
        CatalogEditorMode::EditGarment
    );

    // Reopen confirmation and verify GHoldConfirmButton: short click does NOT confirm,
    // while holding for hold-duration (650ms) confirms permanent deletion!
    find_by_label(&h.window, "Excluir definitivamente do catálogo")
        .mock_single_click(PointerEventButton::Left);
    assert!(bridge.get_catalog_delete_dialog_open());

    let hold_btn = find_by_label(&h.window, "Sim, tenho certeza — excluir definitivamente");
    let center = element_center(&hold_btn);

    // Short press & release (100ms < 600ms) must NOT trigger deletion!
    h.window
        .window()
        .dispatch_event(WindowEvent::PointerPressed {
            position: center,
            button: PointerEventButton::Left,
        });
    mock_elapsed_time(Duration::from_millis(100));
    h.window
        .window()
        .dispatch_event(WindowEvent::PointerReleased {
            position: center,
            button: PointerEventButton::Left,
        });
    mock_elapsed_time(Duration::from_millis(32));
    assert!(
        bridge.get_catalog_delete_dialog_open(),
        "brief pointer click on GHoldConfirmButton must not fire impulsive deletion"
    );

    // Sustained hold (>= 650ms) completes progress bar and confirms deletion!
    h.window
        .window()
        .dispatch_event(WindowEvent::PointerPressed {
            position: center,
            button: PointerEventButton::Left,
        });
    for _ in 0..45 {
        mock_elapsed_time(Duration::from_millis(16));
    }
    h.window
        .window()
        .dispatch_event(WindowEvent::PointerReleased {
            position: center,
            button: PointerEventButton::Left,
        });
    h.wait_idle();
    assert!(!bridge.get_catalog_delete_dialog_open());
    assert_eq!(bridge.get_catalog_editor_mode(), CatalogEditorMode::None);

    // 4. Empty section ("Vazia") -> verify keyboard 2-step confirmation (1st Enter arms, 2nd Enter confirms)!
    find_by_label(&h.window, "Ir para ancestral Raiz").mock_single_click(PointerEventButton::Left);
    find_by_label(&h.window, "Editar seção Vazia").mock_single_click(PointerEventButton::Left);
    assert!(!bridge.get_catalog_draft_delete_blocked());
    find_by_label(&h.window, "Excluir definitivamente do catálogo")
        .mock_single_click(PointerEventButton::Left);
    assert!(bridge.get_catalog_delete_dialog_open());

    // Tab from Cancel -> GHoldConfirmButton ("Sim, tenho certeza").
    send_key(&h.window, Key::Tab);
    // 1st Enter arms without deleting yet.
    send_key(&h.window, Key::Return);
    assert!(
        bridge.get_catalog_delete_dialog_open(),
        "1st Enter on GHoldConfirmButton must arm, not immediately delete"
    );
    // 2nd Enter confirms deletion!
    send_key(&h.window, Key::Return);
    h.wait_idle();
    assert!(!bridge.get_catalog_delete_dialog_open());

    // Confirm both Top and Vazia were permanently removed from SQLite.
    let store = WorkspaceStore::open(dir.path()).unwrap();
    let catalog = store.global().load_catalog().unwrap();
    assert!(catalog.garment(&seeded.top).is_none());
    assert!(catalog.section(&seeded.vazia).is_none());
    assert!(catalog.garment(&seeded.camisa).is_some());
}

#[test]
fn ui_04_off_thread_io_modal_trap_dirty_esc_and_no_cat_08_invariant() {
    let ui_thread_id = thread::current().id();
    let dir = TempWorkspaceDir::new("off-thread-invariants");
    let seeded = seed_rich_catalog(dir.path());
    let png_path = dir.path().join("icon.png");
    fs::write(&png_path, valid_1x1_png()).unwrap();

    let worker_threads: Arc<Mutex<Vec<ThreadId>>> = Arc::new(Mutex::new(Vec::new()));

    struct TracingCatalogPort {
        inner: SqliteWorkspacePort,
        threads: Arc<Mutex<Vec<ThreadId>>>,
    }

    impl WorkspacePersistencePort for TracingCatalogPort {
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
        fn create_catalog_section_draft(
            &mut self,
            draft: &SectionCreationDraft,
            query: &str,
        ) -> Result<(SectionId, WorkspaceSnapshot), String> {
            self.threads.lock().unwrap().push(thread::current().id());
            self.inner.create_catalog_section_draft(draft, query)
        }
        fn create_catalog_garment_draft(
            &mut self,
            draft: &GarmentCreationDraft,
            query: &str,
        ) -> Result<(GarmentId, WorkspaceSnapshot), String> {
            self.threads.lock().unwrap().push(thread::current().id());
            self.inner.create_catalog_garment_draft(draft, query)
        }
        fn save_catalog_section_edit(
            &mut self,
            draft: &SectionEditDraft,
            query: &str,
        ) -> Result<WorkspaceSnapshot, String> {
            self.threads.lock().unwrap().push(thread::current().id());
            self.inner.save_catalog_section_edit(draft, query)
        }
        fn save_catalog_garment_edit(
            &mut self,
            draft: &GarmentEditDraft,
            query: &str,
        ) -> Result<WorkspaceSnapshot, String> {
            self.threads.lock().unwrap().push(thread::current().id());
            self.inner.save_catalog_garment_edit(draft, query)
        }
        fn delete_catalog_section(
            &mut self,
            section_id: &SectionId,
            query: &str,
        ) -> Result<WorkspaceSnapshot, String> {
            self.threads.lock().unwrap().push(thread::current().id());
            self.inner.delete_catalog_section(section_id, query)
        }
        fn delete_catalog_garment(
            &mut self,
            garment_id: &GarmentId,
            query: &str,
        ) -> Result<WorkspaceSnapshot, String> {
            self.threads.lock().unwrap().push(thread::current().id());
            self.inner.delete_catalog_garment(garment_id, query)
        }
        fn load_catalog_image_file(
            &mut self,
            path: &Path,
        ) -> Result<(CatalogImage, DecodedThumbnail), String> {
            self.threads.lock().unwrap().push(thread::current().id());
            self.inner.load_catalog_image_file(path)
        }
    }

    let inner = SqliteWorkspacePort::open_at(dir.path().to_path_buf()).unwrap();
    let h = WindowHarness::open_with_port(
        Box::new(TracingCatalogPort {
            inner,
            threads: Arc::clone(&worker_threads),
        }),
        true,
    );
    let bridge = h.window.global::<AppBridge>();

    find_by_label(&h.window, "Catálogo de Vestimentas").mock_single_click(PointerEventButton::Left);
    find_by_label(&h.window, "Editar seção Vazia").mock_single_click(PointerEventButton::Left);

    // Load image file off UI thread, verify Esc on dirty draft warns instead of silently discarding (§2.4).
    bridge.set_catalog_draft_image_path(png_path.to_string_lossy().to_string().into());
    bridge.invoke_request_catalog_draft_load_image();
    h.wait_idle();
    assert!(bridge.get_catalog_draft_dirty());

    send_key(&h.window, Key::Escape);
    assert_eq!(
        bridge.get_catalog_editor_mode(),
        CatalogEditorMode::EditSection,
        "Esc on dirty catalog draft must highlight Save vs Discard instead of silently losing edits"
    );
    assert!(bridge.get_catalog_draft_unsaved_warning());

    // Open delete modal and verify background shortcuts & Tab trap.
    find_by_label(&h.window, "Excluir definitivamente do catálogo")
        .mock_single_click(PointerEventButton::Left);
    assert!(bridge.get_catalog_delete_dialog_open());
    send_ctrl_key(&h.window, true, "P");
    assert!(!bridge.get_drawer_open());
    for _ in 0..3 {
        send_key(&h.window, Key::Tab);
    }
    send_shift_tab(&h.window);
    assert!(bridge.get_catalog_delete_dialog_open());
    send_key(&h.window, Key::Escape);
    assert!(!bridge.get_catalog_delete_dialog_open());

    // Verify all port calls ran strictly off UI thread.
    let ids = worker_threads.lock().unwrap().clone();
    assert!(!ids.is_empty());
    assert!(ids.iter().all(|id| *id != ui_thread_id));

    // Verify CAT-08 ("Sem vestimenta (revisar)") is NEVER implemented in ui/ or src/ (15/12/2026 decision).
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    for sub in ["ui", "src"] {
        check_no_cat08(&crate_dir.join(sub));
    }
    let _ = seeded;
}

fn check_no_cat08(dir: &Path) {
    for entry in fs::read_dir(dir).expect("read dir") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            check_no_cat08(&path);
        } else if matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("slint" | "rs")
        ) {
            let content = fs::read_to_string(&path).expect("read source");
            assert!(
                !content.contains("Sem vestimenta (revisar)"),
                "{} must not reintroduce dispensed CAT-08 legacy review group",
                path.display()
            );
        }
    }
}

fn valid_1x1_jpeg() -> Vec<u8> {
    let mut out = Vec::new();
    let img = image::RgbImage::from_pixel(2, 2, image::Rgb([30, 120, 220]));
    image::DynamicImage::ImageRgb8(img)
        .write_to(
            &mut std::io::Cursor::new(&mut out),
            image::ImageFormat::Jpeg,
        )
        .expect("encode test jpeg");
    out
}

fn valid_1x1_webp() -> Vec<u8> {
    let mut out = Vec::new();
    let img = image::RgbaImage::from_pixel(2, 2, image::Rgba([20, 180, 90, 255]));
    image::DynamicImage::ImageRgba8(img)
        .write_to(
            &mut std::io::Cursor::new(&mut out),
            image::ImageFormat::WebP,
        )
        .expect("encode test webp");
    out
}

#[test]
fn review_regressions_c1_h4_h5_h6_h7_m4_m5_and_cat_edge_cases() {
    let dir = TempWorkspaceDir::new("review-regressions");
    let seeded = seed_rich_catalog(dir.path());

    // Write valid JPEG, WebP, corrupted PNG header, and symlink fixtures.
    let jpeg_path = dir.path().join("sample.jpg");
    fs::write(&jpeg_path, valid_1x1_jpeg()).unwrap();
    let webp_path = dir.path().join("sample.webp");
    fs::write(&webp_path, valid_1x1_webp()).unwrap();
    let corrupt_png_path = dir.path().join("corrupt.png");
    fs::write(&corrupt_png_path, b"\x89PNG\r\n\x1a\nnot_a_real_png_body").unwrap();

    #[cfg(unix)]
    let symlink_path = {
        let link = dir.path().join("symlink.jpg");
        std::os::unix::fs::symlink(&jpeg_path, &link).unwrap();
        link
    };

    // Create a project referencing Camisa esportiva so we can verify active project name sync
    // when Camisa is renamed in CatalogView.
    {
        let mut store = WorkspaceStore::open(dir.path()).unwrap();
        let catalog = store.global().load_catalog().unwrap();
        let mut d = ProjectDraft::new("Projeto Sync");
        d.toggle_garment(&catalog, &seeded.camisa).unwrap();
        store.create_project(&d.confirm().unwrap()).unwrap();
    }

    let h = WindowHarness::open_sqlite(dir.path());
    let bridge = h.window.global::<AppBridge>();

    // Open project so active_project_garments_label contains "Camisa esportiva".
    find_by_label(&h.window, "Abrir projeto Projeto Sync")
        .mock_single_click(PointerEventButton::Left);
    h.wait_idle();
    assert!(
        bridge
            .get_active_project_garments_label()
            .contains("Camisa esportiva")
    );

    find_by_label(&h.window, "Catálogo de Vestimentas").mock_single_click(PointerEventButton::Left);

    // H5: GTreeSearchSelect clears query on Esc and on Enter selection, revealing restored label.
    find_by_label(&h.window, "Abrir busca hierárquica no catálogo")
        .mock_single_click(PointerEventButton::Left);
    bridge.invoke_request_catalog_tree_search_query("top".into());
    assert_eq!(bridge.get_catalog_tree_search_query(), "top");
    send_key(&h.window, Key::Return);
    assert!(!bridge.get_catalog_tree_search_open());
    assert!(
        bridge.get_catalog_tree_search_query().is_empty(),
        "selecting from GTreeSearchSelect must clear transient query (H5)"
    );
    assert!(
        bridge
            .get_catalog_tree_search_selected_label()
            .contains("Top")
    );

    // Reopen search, type query, press Esc -> query cleared and previous selection preserved!
    find_by_label(&h.window, "Abrir busca hierárquica no catálogo")
        .mock_single_click(PointerEventButton::Left);
    bridge.invoke_request_catalog_tree_search_query("calcao".into());
    send_key(&h.window, Key::Escape);
    assert!(!bridge.get_catalog_tree_search_open());
    assert!(bridge.get_catalog_tree_search_query().is_empty());
    assert_eq!(
        bridge.get_catalog_tree_search_selected_id(),
        seeded.top.as_str()
    );

    // Clean draft Esc closes immediately without unsaved warning.
    assert_eq!(
        bridge.get_catalog_editor_mode(),
        CatalogEditorMode::EditGarment
    );
    assert!(!bridge.get_catalog_draft_dirty());
    send_key(&h.window, Key::Escape);
    assert_eq!(bridge.get_catalog_editor_mode(), CatalogEditorMode::None);
    assert!(!bridge.get_catalog_draft_unsaved_warning());

    // C1: GHoldConfirmButton pointer-exit / pointer-cancel / drag-out MUST abort hold and NOT delete!
    find_by_label(&h.window, "Ir para ancestral Raiz").mock_single_click(PointerEventButton::Left);
    find_by_label(&h.window, "Editar seção Vazia").mock_single_click(PointerEventButton::Left);
    find_by_label(&h.window, "Excluir definitivamente do catálogo")
        .mock_single_click(PointerEventButton::Left);
    assert!(bridge.get_catalog_delete_dialog_open());

    let hold_btn = find_by_label(&h.window, "Sim, tenho certeza — excluir definitivamente");
    let center = element_center(&hold_btn);
    // Start holding, then cancel via PointerExited (emits PointerEventKind::Cancel with Button::Other!).
    h.window
        .window()
        .dispatch_event(WindowEvent::PointerPressed {
            position: center,
            button: PointerEventButton::Left,
        });
    mock_elapsed_time(Duration::from_millis(120));
    h.window.window().dispatch_event(WindowEvent::PointerExited);
    // Advance well past 600ms hold duration — must NOT have deleted Vazia!
    for _ in 0..50 {
        mock_elapsed_time(Duration::from_millis(16));
    }
    h.wait_idle();
    assert!(
        bridge.get_catalog_delete_dialog_open(),
        "PointerExited/Cancel must abort GHoldConfirmButton hold immediately (C1)"
    );

    // Start holding again, drag outside button bounds, advance past 600ms -> must NOT delete!
    h.window
        .window()
        .dispatch_event(WindowEvent::PointerPressed {
            position: center,
            button: PointerEventButton::Left,
        });
    mock_elapsed_time(Duration::from_millis(100));
    h.window.window().dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(center.x + 250.0, center.y + 250.0),
    });
    for _ in 0..50 {
        mock_elapsed_time(Duration::from_millis(16));
    }
    h.window
        .window()
        .dispatch_event(WindowEvent::PointerReleased {
            position: LogicalPosition::new(center.x + 250.0, center.y + 250.0),
            button: PointerEventButton::Left,
        });
    assert!(
        bridge.get_catalog_delete_dialog_open(),
        "dragging outside GHoldConfirmButton bounds must cancel hold (C1)"
    );

    // Keyboard arm (1st Enter) -> Esc disarms without deleting; 2nd Esc closes dialog cleanly!
    send_key(&h.window, Key::Return); // arms
    send_key(&h.window, Key::Escape); // disarms
    assert!(bridge.get_catalog_delete_dialog_open());
    // Pressing Return now only re-arms (proving Esc truly disarmed it), not deletes!
    send_key(&h.window, Key::Return);
    assert!(bridge.get_catalog_delete_dialog_open());
    // Tab trap: Tab from hold-confirm-btn wraps to header-close -> Return closes dialog cleanly!
    send_key(&h.window, Key::Tab);
    send_key(&h.window, Key::Return);
    assert!(
        !bridge.get_catalog_delete_dialog_open(),
        "Tab from hold-confirm-btn must wrap to header-close inside modal"
    );

    // H6 + CAT-05: JPEG, WebP, corrupted PNG, symlink rejection, and removing existing image in draft.
    find_by_label(&h.window, "Editar seção Vazia").mock_single_click(PointerEventButton::Left);

    // Corrupted PNG rejected.
    bridge.set_catalog_draft_image_path(corrupt_png_path.to_string_lossy().to_string().into());
    bridge.invoke_request_catalog_draft_load_image();
    h.wait_idle();
    assert!(!bridge.get_catalog_draft_error().is_empty());

    // Symlink rejected on Unix.
    #[cfg(unix)]
    {
        bridge.set_catalog_draft_image_path(symlink_path.to_string_lossy().to_string().into());
        bridge.invoke_request_catalog_draft_load_image();
        h.wait_idle();
        assert!(bridge.get_catalog_draft_error().contains("symlink"));
    }

    // Valid JPEG accepted & decoded off-thread.
    bridge.set_catalog_draft_image_path(jpeg_path.to_string_lossy().to_string().into());
    bridge.invoke_request_catalog_draft_load_image();
    h.wait_idle();
    assert!(bridge.get_catalog_draft_error().is_empty());
    assert_eq!(bridge.get_catalog_draft_rep_kind(), 2);

    // Valid WebP accepted & saved to SQLite.
    bridge.set_catalog_draft_image_path(webp_path.to_string_lossy().to_string().into());
    bridge.invoke_request_catalog_draft_load_image();
    h.wait_idle();
    assert!(bridge.get_catalog_draft_error().is_empty());
    find_by_label(&h.window, "Salvar alterações do catálogo")
        .mock_single_click(PointerEventButton::Left);
    h.wait_idle();

    // Remove existing image in draft -> Cancel preserves image!
    find_by_label(&h.window, "Editar seção Vazia").mock_single_click(PointerEventButton::Left);
    assert_eq!(bridge.get_catalog_draft_rep_kind(), 2);
    find_by_label(&h.window, "Remover representação visual do rascunho")
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(bridge.get_catalog_draft_rep_kind(), 0);
    find_by_label(&h.window, "Cancelar edição do catálogo")
        .mock_single_click(PointerEventButton::Left);

    // Reopen -> image still present; now remove and SAVE -> image permanently cleared.
    find_by_label(&h.window, "Editar seção Vazia").mock_single_click(PointerEventButton::Left);
    assert_eq!(bridge.get_catalog_draft_rep_kind(), 2);
    find_by_label(&h.window, "Remover representação visual do rascunho")
        .mock_single_click(PointerEventButton::Left);
    find_by_label(&h.window, "Salvar alterações do catálogo")
        .mock_single_click(PointerEventButton::Left);
    h.wait_idle();
    {
        let store = WorkspaceStore::open(dir.path()).unwrap();
        let cat = store.global().load_catalog().unwrap();
        assert_eq!(
            cat.section(&seeded.vazia).unwrap().representation,
            ItemRepresentation::None
        );
    }

    // CAT-06: Move name collision ("Esportiva / Parte Superior" -> "Casual" which already has "Parte Superior")
    // is rejected cleanly leaving catalog untouched; moving to Raiz succeeds!
    find_by_label(&h.window, "Abrir seção Esportiva").mock_single_click(PointerEventButton::Left);
    find_by_label(&h.window, "Editar seção Parte Superior")
        .mock_single_click(PointerEventButton::Left);
    bridge.invoke_request_catalog_draft_select_parent(seeded.casual.as_str().into());
    find_by_label(&h.window, "Salvar alterações do catálogo")
        .mock_single_click(PointerEventButton::Left);
    h.wait_idle();
    assert!(
        !bridge.get_catalog_draft_error().is_empty(),
        "moving section onto destination with homonymous sibling must fail cleanly (CAT-06)"
    );

    // Scroll draft form down so Seção pai (CAT-06), drag-handle, and Raiz row are comfortably
    // inside draft-scroll's visible viewport even while the inline error banner is displayed.
    h.window
        .window()
        .dispatch_event(WindowEvent::PointerScrolled {
            position: LogicalPosition::new(1060.0, 400.0),
            delta_x: 0.0,
            delta_y: -160.0,
        });
    mock_elapsed_time(Duration::from_millis(16));

    // H7: Pointer drag-and-drop move handle onto Root (index 0) proposes Raiz and saves!
    let handle = find_by_label(&h.window, "Arrastar item para mover de seção pai");
    let h_center = element_center(&handle);
    // Out-of-bounds horizontal drag must NOT change proposed parent.
    h.window
        .window()
        .dispatch_event(WindowEvent::PointerPressed {
            position: h_center,
            button: PointerEventButton::Left,
        });
    h.window.window().dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(h_center.x - 400.0, h_center.y + 40.0),
    });
    h.window
        .window()
        .dispatch_event(WindowEvent::PointerReleased {
            position: LogicalPosition::new(h_center.x - 400.0, h_center.y + 40.0),
            button: PointerEventButton::Left,
        });
    assert_eq!(bridge.get_catalog_draft_parent_label(), "Casual");

    // In-bounds vertical drag over destination 0 (Raiz) proposes Raiz!
    h.window
        .window()
        .dispatch_event(WindowEvent::PointerPressed {
            position: h_center,
            button: PointerEventButton::Left,
        });
    h.window.window().dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(h_center.x, h_center.y + 36.0),
    });
    h.window
        .window()
        .dispatch_event(WindowEvent::PointerReleased {
            position: LogicalPosition::new(h_center.x, h_center.y + 36.0),
            button: PointerEventButton::Left,
        });
    assert_eq!(bridge.get_catalog_draft_parent_label(), "Raiz");
    find_by_label(&h.window, "Salvar alterações do catálogo")
        .mock_single_click(PointerEventButton::Left);
    h.wait_idle();

    // CAT-05 active project sync: rename Camisa esportiva -> active project garment label updates!
    find_by_label(&h.window, "Ir para ancestral Raiz").mock_single_click(PointerEventButton::Left);
    find_by_label(&h.window, "Abrir seção Parte Superior")
        .mock_single_click(PointerEventButton::Left);
    find_by_label(&h.window, "Editar vestimenta Camisa esportiva")
        .mock_single_click(PointerEventButton::Left);
    bridge.set_catalog_draft_name("Camisa Oficial".into());
    find_by_label(&h.window, "Salvar alterações do catálogo")
        .mock_single_click(PointerEventButton::Left);
    h.wait_idle();
    assert!(
        bridge
            .get_active_project_garments_label()
            .contains("Camisa Oficial"),
        "renaming garment in CatalogView must propagate immediately to active project header (CAT-05)"
    );

    // M5: Deep 5-level section tree collapses breadcrumbs to 4 segments with ellipsis while keeping full path.
    {
        let mut store = WorkspaceStore::open(dir.path()).unwrap();
        let mut cat = store.global().load_catalog().unwrap();
        let n1 = cat.create_section(None, "N1").unwrap();
        let n2 = cat.create_section(Some(&n1), "N2").unwrap();
        let n3 = cat.create_section(Some(&n2), "N3").unwrap();
        let n4 = cat.create_section(Some(&n3), "N4").unwrap();
        let n5 = cat.create_section(Some(&n4), "N5").unwrap();
        store.global_mut().save_catalog(&cat).unwrap();
        bridge.invoke_request_retry_load_projects();
        h.wait_idle();
        bridge.invoke_request_catalog_enter_section(n5.as_str().into());
        assert_eq!(bridge.get_catalog_breadcrumbs().row_count(), 4);
        assert_eq!(
            bridge.get_catalog_breadcrumbs().row_data(1).unwrap().label,
            "…"
        );
        assert_eq!(
            bridge.get_catalog_full_path_label(),
            "Raiz / N1 / N2 / N3 / N4 / N5"
        );
    }
}

#[test]
fn cat_07_last_garment_and_corrupted_project_db_block_garment_deletion_fail_safe() {
    let dir = TempWorkspaceDir::new("cat07-last-and-corrupt");

    // Seed catalog with a SINGLE garment to verify CannotDeleteLastGarment.
    let single_garment_id = {
        let mut store = WorkspaceStore::open(dir.path()).unwrap();
        let mut cat = Catalog::empty();
        let s = cat.create_section(None, "Única").unwrap();
        let g = cat.create_garment(&s, "Última Vestimenta").unwrap();
        store.global_mut().save_catalog(&cat).unwrap();
        g
    };

    {
        let h = WindowHarness::open_sqlite(dir.path());
        let bridge = h.window.global::<AppBridge>();
        find_by_label(&h.window, "Catálogo de Vestimentas")
            .mock_single_click(PointerEventButton::Left);
        find_by_label(&h.window, "Abrir seção Única").mock_single_click(PointerEventButton::Left);
        find_by_label(&h.window, "Editar vestimenta Última Vestimenta")
            .mock_single_click(PointerEventButton::Left);
        assert!(bridge.get_catalog_draft_delete_blocked());
        assert!(
            bridge
                .get_catalog_draft_delete_blocked_reason()
                .contains("ao menos uma vestimenta")
        );
    }

    // Add a second garment AND create a saved project whose DB we corrupt on disk ->
    // fail-safe MUST block deleting EVEN the unused garment AND mark it "▲ Uso não verificado" (M4)!
    {
        let mut store = WorkspaceStore::open(dir.path()).unwrap();
        let mut cat = store.global().load_catalog().unwrap();
        let s = cat.sections()[0].id.clone();
        let _g2 = cat.create_garment(&s, "Segunda Vestimenta").unwrap();
        store.global_mut().save_catalog(&cat).unwrap();

        let d = ProjectDraft::new("Projeto Corrompido");
        let entry = store.create_project(&d.confirm().unwrap()).unwrap();
        let corrupt_db = store.projects_dir().join(&entry.db_filename);
        drop(store);
        fs::write(corrupt_db, b"NOT_A_VALID_SQLITE_DB").unwrap();
    }

    let h = WindowHarness::open_sqlite(dir.path());
    let bridge = h.window.global::<AppBridge>();
    find_by_label(&h.window, "Catálogo de Vestimentas").mock_single_click(PointerEventButton::Left);
    find_by_label(&h.window, "Abrir seção Única").mock_single_click(PointerEventButton::Left);
    let gar_row = bridge.get_catalog_level_garments().row_data(0).unwrap();
    assert!(
        gar_row.usage_badge.contains("não verificado"),
        "corrupted project DB must display unverified usage badge (M4), got: {}",
        gar_row.usage_badge
    );
    find_by_label(&h.window, "Editar vestimenta Segunda Vestimenta")
        .mock_single_click(PointerEventButton::Left);
    assert!(bridge.get_catalog_draft_delete_blocked());
    assert!(
        bridge
            .get_catalog_draft_delete_blocked_reason()
            .contains("indisponível")
    );
    let _ = single_garment_id;
}

#[test]
fn h3_stale_catalog_delete_and_worker_panic_never_corrupt_draft_or_wedge_ui() {
    use std::sync::Condvar;
    use std::sync::atomic::AtomicBool;

    let dir = TempWorkspaceDir::new("h3-stale-panic");
    let seeded = seed_rich_catalog(dir.path());

    struct StaleAndPanicPort {
        inner: SqliteWorkspacePort,
        hold_delete: Arc<AtomicBool>,
        entered_delete: Arc<(Mutex<bool>, Condvar)>,
        delete_gate: Arc<(Mutex<bool>, Condvar)>,
        panic_once_on_save: Arc<AtomicBool>,
    }

    impl WorkspacePersistencePort for StaleAndPanicPort {
        fn load_snapshot(&mut self, query: &str) -> Result<WorkspaceSnapshot, String> {
            self.inner.load_snapshot(query)
        }
        fn create_project(&mut self, draft: &ProjectDraft) -> Result<OpenedProjectBundle, String> {
            self.inner.create_project(draft)
        }
        fn open_project(&mut self, project_id: &ProjectId) -> Result<OpenedProjectBundle, String> {
            self.inner.open_project(project_id)
        }
        fn rename_project(
            &mut self,
            project_id: &ProjectId,
            new_name: &str,
        ) -> Result<String, String> {
            self.inner.rename_project(project_id, new_name)
        }
        fn delete_project(&mut self, project_id: &ProjectId) -> Result<(), String> {
            self.inner.delete_project(project_id)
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
        fn save_catalog_section_edit(
            &mut self,
            draft: &SectionEditDraft,
            query: &str,
        ) -> Result<WorkspaceSnapshot, String> {
            if self.panic_once_on_save.swap(false, Ordering::SeqCst) {
                panic!("simulated worker panic on catalog save");
            }
            self.inner.save_catalog_section_edit(draft, query)
        }
        fn delete_catalog_section(
            &mut self,
            section_id: &SectionId,
            query: &str,
        ) -> Result<WorkspaceSnapshot, String> {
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
            self.inner.delete_catalog_section(section_id, query)
        }
    }

    let hold_delete = Arc::new(AtomicBool::new(true));
    let entered_delete = Arc::new((Mutex::new(false), Condvar::new()));
    let delete_gate = Arc::new((Mutex::new(false), Condvar::new()));
    let panic_once_on_save = Arc::new(AtomicBool::new(true));

    let port = StaleAndPanicPort {
        inner: SqliteWorkspacePort::open_at(dir.path().to_path_buf()).unwrap(),
        hold_delete: Arc::clone(&hold_delete),
        entered_delete: Arc::clone(&entered_delete),
        delete_gate: Arc::clone(&delete_gate),
        panic_once_on_save: Arc::clone(&panic_once_on_save),
    };

    let h = WindowHarness::open_with_port(Box::new(port), true);
    let bridge = h.window.global::<AppBridge>();

    find_by_label(&h.window, "Catálogo de Vestimentas").mock_single_click(PointerEventButton::Left);

    // 1. Trigger panic on saving Esportiva -> error reported cleanly, worker NOT wedged, next save succeeds!
    find_by_label(&h.window, "Editar seção Esportiva").mock_single_click(PointerEventButton::Left);
    bridge.set_catalog_draft_name("Esportiva Pro".into());
    find_by_label(&h.window, "Salvar alterações do catálogo")
        .mock_single_click(PointerEventButton::Left);
    h.wait_idle();
    assert!(bridge.get_catalog_draft_error().contains("inesperado"));

    find_by_label(&h.window, "Salvar alterações do catálogo")
        .mock_single_click(PointerEventButton::Left);
    h.wait_idle();
    assert_eq!(bridge.get_catalog_editor_mode(), CatalogEditorMode::None);

    // 2. Start deleting Vazia, cancel modal mid-flight -> stale completion must NOT leave corrupt draft!
    find_by_label(&h.window, "Editar seção Vazia").mock_single_click(PointerEventButton::Left);
    find_by_label(&h.window, "Excluir definitivamente do catálogo")
        .mock_single_click(PointerEventButton::Left);
    bridge.invoke_request_catalog_confirm_delete();
    {
        let (lock, cvar) = &*entered_delete;
        let mut entered = lock.lock().unwrap();
        while !*entered {
            entered = cvar.wait(entered).unwrap();
        }
    }
    // Cancel modal while delete is in flight; search-select during in-flight is guarded cleanly.
    bridge.invoke_request_catalog_cancel_delete();
    bridge.invoke_request_catalog_tree_search_select(seeded.camisa.as_str().into());
    assert_eq!(
        bridge.get_catalog_editor_mode(),
        CatalogEditorMode::EditSection,
        "GTreeSearchSelect must respect in_flight_mutation guard (H3)"
    );
    {
        let (lock, cvar) = &*delete_gate;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
    }
    h.wait_idle();
    // Since Vazia was deleted on disk, reconcile_with_catalog cleanly closes the stale Vazia draft & clears bridge fields!
    assert_eq!(bridge.get_catalog_editor_mode(), CatalogEditorMode::None);
    assert!(bridge.get_catalog_draft_name().is_empty());
}
