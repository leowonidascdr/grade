#![forbid(unsafe_code)]

use std::cell::Cell;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

use grade_core::catalog::Catalog;
use grade_core::import::{ColumnTarget, SpreadsheetWorkbook};
use grade_core::project::{ProjectDraft, ProjectId};
use grade_core::sizing::SizeGroupPreset;
use grade_store::WorkspaceStore;
use grade_ui_slint::editor_port::IpcTraceDrawPort;
use grade_ui_slint::workspace_port::{
    OpenedProjectBundle, SqliteWorkspacePort, WorkspacePersistencePort, WorkspaceSnapshot,
};
use grade_ui_slint::{
    ActiveStage, AppBridge, AppControllerHandles, DemandConfirmKind, MainWindow, UtilityView,
    create_main_window_with_ports,
};
use i_slint_backend_testing::{ElementHandle, mock_elapsed_time};
use slint::platform::{Key, WindowEvent};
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

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "grade-ui06-test-{prefix}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create isolated test dir");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn create_window_with_port(
    port: Box<dyn WorkspacePersistencePort>,
) -> (MainWindow, AppControllerHandles) {
    ensure_testing_backend();
    let (window, handles) =
        create_main_window_with_ports(Box::new(IpcTraceDrawPort::auto_discover()), port)
            .expect("MainWindow should instantiate with workspace port");
    window.window().dispatch_event(WindowEvent::Resized {
        size: LogicalSize::new(1280.0, 720.0),
    });
    window
        .window()
        .dispatch_event(WindowEvent::WindowActiveChanged(true));
    mock_elapsed_time(Duration::from_millis(16));
    handles
        .workspace
        .wait_until_idle(&window, Duration::from_secs(15));
    (window, handles)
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

struct SeededSports {
    project_id: ProjectId,
    catalog: Catalog,
    camisa_id: grade_core::catalog::GarmentId,
    calcao_id: grade_core::catalog::GarmentId,
    regata_id: grade_core::catalog::GarmentId,
}

fn seed_sports_workspace(dir: &TempDir) -> SeededSports {
    let mut store = WorkspaceStore::open(&dir.path).expect("open store");
    let mut catalog = Catalog::empty();
    let esportiva = catalog.create_section(None, "Esportiva").expect("sec");
    let superior = catalog
        .create_section(Some(&esportiva), "Parte Superior")
        .expect("subsec");
    let inferior = catalog
        .create_section(Some(&esportiva), "Parte Inferior")
        .expect("subsec2");

    let camisa = catalog
        .create_garment(&superior, "Camisa esportiva")
        .expect("camisa");
    let _jogador = catalog
        .create_size_group(&camisa, "Jogador", SizeGroupPreset::Standard)
        .expect("jogador group");
    let goleiro = catalog
        .create_size_group(&camisa, "Goleiro", SizeGroupPreset::Empty)
        .expect("goleiro group");
    {
        let g = catalog
            .size_group_mut(&camisa, &goleiro)
            .expect("goleiro mut");
        g.add_size("G1").expect("add G1 to goleiro");
        g.add_size("G2").expect("add G2 to goleiro");
    }

    let calcao = catalog.create_garment(&inferior, "Calção").expect("calcao");
    let regata = catalog.create_garment(&superior, "Regata").expect("regata");
    let _top = catalog.create_garment(&superior, "Top").expect("top");

    store.global_mut().save_catalog(&catalog).expect("save cat");

    let mut draft = ProjectDraft::new("Uniforme Copa 2026");
    draft.set_client_reference(Some("Clube Aurora"));
    draft
        .toggle_garment(&catalog, &camisa)
        .expect("select camisa");
    draft
        .toggle_garment(&catalog, &calcao)
        .expect("select calcao");
    let project = draft.confirm().expect("confirm draft");
    let project_id = project.id().clone();
    store.create_project(&project).expect("persist project");
    SeededSports {
        project_id,
        catalog,
        camisa_id: camisa,
        calcao_id: calcao,
        regata_id: regata,
    }
}

fn wait_idle(handles: &AppControllerHandles, window: &MainWindow) {
    handles
        .workspace
        .wait_until_idle(window, Duration::from_secs(15));
}

#[test]
fn u05_lis01_lis04_inline_editing_group_change_variations_and_prj03_unlock() {
    let dir = TempDir::new("u05-inline");
    let seeded = seed_sports_workspace(&dir);
    let project_id = seeded.project_id;
    let camisa_id = seeded.camisa_id;
    let calcao_id = seeded.calcao_id;

    let port = SqliteWorkspacePort::open_at(dir.path.clone()).expect("open sqlite port");
    let (window, handles) = create_window_with_port(Box::new(port));
    let bridge = window.global::<AppBridge>();

    // Open project -> Stage 1 Demand, technical stages still locked (PRJ-03).
    bridge.invoke_request_open_project(project_id.as_str().into());
    wait_idle(&handles, &window);
    assert_eq!(bridge.get_active_utility(), UtilityView::None);
    assert_eq!(bridge.get_active_stage(), ActiveStage::Demand);
    assert!(!bridge.get_technical_stages_unlocked());
    assert_eq!(bridge.get_active_project_record_count(), 0);
    assert_eq!(bridge.get_active_project_total_units(), 0);

    // Add first line in Camisa esportiva via manual start (LIS-01).
    bridge.invoke_request_demand_add_record(camisa_id.as_str().into());
    wait_idle(&handles, &window);
    assert_eq!(bridge.get_active_project_record_count(), 1);
    assert_eq!(bridge.get_active_project_total_units(), 1);

    let first_record_id = {
        let rows = bridge.get_demand_virtual_rows();
        (0..rows.row_count())
            .filter_map(|i| rows.row_data(i))
            .find(|r| r.row_kind == 3)
            .expect("first record row must appear")
            .record_id
            .to_string()
    };

    // Edit Name and Number preserving leading zero "07" verbatim (LIS-01).
    bridge.invoke_request_demand_record_name_edited(first_record_id.clone().into(), "Lucas".into());
    bridge.invoke_request_demand_record_number_edited(first_record_id.clone().into(), "07".into());
    wait_idle(&handles, &window);

    // Invalid quantities (0, negative, non-integer) are blocked inline without mutating saved value.
    bridge.invoke_request_demand_record_quantity_edited(first_record_id.clone().into(), "0".into());
    assert!(
        !bridge.get_demand_error().is_empty(),
        "quantity 0 must show explicit inline error"
    );
    bridge
        .invoke_request_demand_record_quantity_edited(first_record_id.clone().into(), "-3".into());
    assert!(!bridge.get_demand_error().is_empty());
    bridge
        .invoke_request_demand_record_quantity_edited(first_record_id.clone().into(), "abc".into());
    assert!(!bridge.get_demand_error().is_empty());

    // Valid quantity "2" clears error and updates total units separately from record count.
    bridge.invoke_request_demand_record_quantity_edited(first_record_id.clone().into(), "2".into());
    wait_idle(&handles, &window);
    assert!(bridge.get_demand_error().is_empty());
    assert_eq!(bridge.get_active_project_record_count(), 1);
    assert_eq!(bridge.get_active_project_total_units(), 2);

    // Choose Group "Jogador" and Size "M" -> unlocks technical stages 2-4 (PRJ-03).
    bridge.invoke_request_demand_open_group_picker(first_record_id.clone().into());
    assert_eq!(bridge.get_demand_cell_picker_kind(), 1);
    let jogador_opt = {
        let opts = bridge.get_demand_cell_picker_options();
        (0..opts.row_count())
            .filter_map(|i| opts.row_data(i))
            .find(|o| o.label.as_str() == "Jogador")
            .expect("Jogador group must be offered for Camisa")
    };
    bridge.invoke_request_demand_choose_cell_picker_option(jogador_opt.id, jogador_opt.action_kind);
    wait_idle(&handles, &window);

    bridge.invoke_request_demand_open_size_picker(first_record_id.clone().into());
    assert_eq!(bridge.get_demand_cell_picker_kind(), 2);
    let size_m_opt = {
        let opts = bridge.get_demand_cell_picker_options();
        (0..opts.row_count())
            .filter_map(|i| opts.row_data(i))
            .find(|o| o.label.as_str() == "M")
            .expect("Size M must be available in Jogador")
    };
    bridge.invoke_request_demand_choose_cell_picker_option(size_m_opt.id, size_m_opt.action_kind);
    wait_idle(&handles, &window);
    assert!(
        bridge.get_technical_stages_unlocked(),
        "selecting size M must unlock technical stages (PRJ-03)"
    );

    // Change Group from Jogador to Goleiro -> clears size, highlights Size pending, and immediately opens valid Goleiro sizes (U05 / LIS-01).
    bridge.invoke_request_demand_open_group_picker(first_record_id.clone().into());
    let goleiro_opt = {
        let opts = bridge.get_demand_cell_picker_options();
        (0..opts.row_count())
            .filter_map(|i| opts.row_data(i))
            .find(|o| o.label.as_str() == "Goleiro")
            .expect("Goleiro group must be offered for Camisa")
    };
    bridge.invoke_request_demand_choose_cell_picker_option(goleiro_opt.id, goleiro_opt.action_kind);
    wait_idle(&handles, &window);

    assert_eq!(
        bridge.get_demand_cell_picker_kind(),
        2,
        "changing group on a sized row must immediately open the Size picker for the new group"
    );
    let new_size_labels: Vec<String> = {
        let opts = bridge.get_demand_cell_picker_options();
        (0..opts.row_count())
            .filter_map(|i| opts.row_data(i))
            .map(|o| o.label.to_string())
            .collect()
    };
    assert_eq!(new_size_labels, vec!["G1", "G2"]);

    let row_after_group_change = {
        let rows = bridge.get_demand_virtual_rows();
        (0..rows.row_count())
            .filter_map(|i| rows.row_data(i))
            .find(|r| r.record_id.as_str() == first_record_id)
            .expect("record must exist")
    };
    assert!(
        row_after_group_change.size_pending,
        "size must be highlighted amber after changing group"
    );

    // Select G1 to resolve size in Goleiro.
    let size_g1_opt = {
        let opts = bridge.get_demand_cell_picker_options();
        (0..opts.row_count())
            .filter_map(|i| opts.row_data(i))
            .find(|o| o.label.as_str() == "G1")
            .expect("G1 option")
    };
    bridge.invoke_request_demand_choose_cell_picker_option(size_g1_opt.id, size_g1_opt.action_kind);
    wait_idle(&handles, &window);

    // Variations scoped per garment in project (LIS-04, U05):
    // Before creating "Raglan" on Camisa, variation picker only shows "Sem variação".
    bridge.invoke_request_demand_open_variation_picker(first_record_id.clone().into());
    assert_eq!(bridge.get_demand_cell_picker_kind(), 3);
    assert_eq!(bridge.get_demand_cell_picker_options().row_count(), 1);
    bridge.invoke_request_demand_close_cell_picker();

    // Register "Raglan" on Camisa esportiva.
    bridge.invoke_request_demand_open_add_variation(camisa_id.as_str().into());
    assert!(bridge.get_demand_add_variation_open());
    bridge.set_demand_add_variation_input("Raglan".into());
    bridge.invoke_request_demand_confirm_add_variation();
    wait_idle(&handles, &window);
    assert!(!bridge.get_demand_add_variation_open());

    // Duplicate variation name on same garment must be rejected cleanly.
    bridge.invoke_request_demand_open_add_variation(camisa_id.as_str().into());
    bridge.set_demand_add_variation_input("raglan".into());
    bridge.invoke_request_demand_confirm_add_variation();
    wait_idle(&handles, &window);
    assert!(bridge.get_demand_add_variation_open());
    assert!(!bridge.get_demand_add_variation_error().is_empty());
    bridge.invoke_request_demand_close_add_variation();

    // Assign "Raglan" to Camisa record.
    bridge.invoke_request_demand_open_variation_picker(first_record_id.clone().into());
    let raglan_opt = {
        let opts = bridge.get_demand_cell_picker_options();
        (0..opts.row_count())
            .filter_map(|i| opts.row_data(i))
            .find(|o| o.label.as_str() == "Raglan")
            .expect("Raglan must be offered on Camisa")
    };
    bridge.invoke_request_demand_choose_cell_picker_option(
        raglan_opt.id.clone(),
        raglan_opt.action_kind,
    );
    wait_idle(&handles, &window);

    // Add a record in Calção -> "Raglan" (from Camisa) must NEVER be suggested for Calção (LIS-04).
    bridge.invoke_request_demand_add_record(calcao_id.as_str().into());
    wait_idle(&handles, &window);
    let calcao_record_id = {
        let rows = bridge.get_demand_virtual_rows();
        (0..rows.row_count())
            .filter_map(|i| rows.row_data(i))
            .find(|r| r.row_kind == 3 && r.garment_id.as_str() == calcao_id.as_str())
            .expect("calcao record")
            .record_id
            .to_string()
    };
    bridge.invoke_request_demand_open_variation_picker(calcao_record_id.into());
    let calcao_var_labels: Vec<String> = {
        let opts = bridge.get_demand_cell_picker_options();
        (0..opts.row_count())
            .filter_map(|i| opts.row_data(i))
            .map(|o| o.label.to_string())
            .collect()
    };
    assert!(
        !calcao_var_labels.iter().any(|l| l.contains("Raglan")),
        "variation from Camisa must never leak into Calção: {calcao_var_labels:?}"
    );
    bridge.invoke_request_demand_close_cell_picker();

    // Pressing Enter on last cell (Quantity) of last row in Camisa inserts a new row inheriting Camisa (LIS-01).
    bridge.invoke_request_demand_record_quantity_enter(
        first_record_id.clone().into(),
        camisa_id.as_str().into(),
        true,
    );
    wait_idle(&handles, &window);
    assert_eq!(bridge.get_active_project_record_count(), 3);

    // Deleting a variation requires confirmation and marks affected Camisa row for review preserving "Raglan" text (LIS-04).
    bridge.invoke_request_demand_request_delete_variation(camisa_id.as_str().into(), raglan_opt.id);
    assert_eq!(
        bridge.get_demand_confirm_kind(),
        DemandConfirmKind::DeleteVariation
    );
    bridge.invoke_request_demand_accept_confirm();
    wait_idle(&handles, &window);
    let affected_row = {
        let rows = bridge.get_demand_virtual_rows();
        (0..rows.row_count())
            .filter_map(|i| rows.row_data(i))
            .find(|r| r.record_id.as_str() == first_record_id)
            .expect("first row still present")
    };
    assert!(affected_row.variation_pending);
    assert!(
        affected_row.variation_label.as_str().contains("Raglan"),
        "deleted variation text must stay preserved for review: {}",
        affected_row.variation_label
    );

    // Verify SQLite persistence roundtrip (number "07" and quantity 2 preserved on disk).
    let reopened = WorkspaceStore::open(&dir.path)
        .expect("reopen store")
        .open_project(&project_id)
        .expect("reopen project")
        .0;
    let persisted = reopened
        .records()
        .iter()
        .find(|r| r.id.as_str() == first_record_id)
        .expect("persisted first record");
    assert_eq!(persisted.name.as_deref(), Some("Lucas"));
    assert_eq!(persisted.number.as_deref(), Some("07"));
    assert_eq!(persisted.quantity.map(|q| q.get()), Some(2));
    assert_eq!(persisted.source_variation.as_deref(), Some("Raglan"));

    handles.shutdown();
}

#[test]
fn u04_lis02_lis03_neutral_remove_garment_keeps_records_and_batch_reassociates() {
    let dir = TempDir::new("u04-lis02-lis03");
    let seeded = seed_sports_workspace(&dir);
    let project_id = seeded.project_id;
    let camisa_id = seeded.camisa_id;
    let regata_id = seeded.regata_id;

    let port = SqliteWorkspacePort::open_at(dir.path.clone()).expect("open sqlite port");
    let (window, handles) = create_window_with_port(Box::new(port));
    let bridge = window.global::<AppBridge>();

    bridge.invoke_request_open_project(project_id.as_str().into());
    wait_idle(&handles, &window);

    // Add 2 records under Camisa esportiva.
    bridge.invoke_request_demand_add_record(camisa_id.as_str().into());
    bridge.invoke_request_demand_add_record(camisa_id.as_str().into());
    wait_idle(&handles, &window);
    assert_eq!(bridge.get_active_project_record_count(), 2);

    // Request removing Camisa esportiva from project -> MUST be neutral (never destructive) and explain preservation (LIS-03 / U04).
    bridge.invoke_request_demand_request_remove_garment(camisa_id.as_str().into());
    assert_eq!(
        bridge.get_demand_confirm_kind(),
        DemandConfirmKind::RemoveGarment
    );
    assert!(
        bridge.get_demand_confirm_is_neutral(),
        "Retirar do projeto (LIS-03) must be neutral, never destructive"
    );
    assert!(
        bridge
            .get_demand_confirm_body()
            .to_lowercase()
            .contains("catálogo"),
        "confirmation must explain that global catalog remains intact"
    );

    // Confirm neutral removal -> 2 records stay as an unresolved bucket for batch association (LIS-02).
    bridge.invoke_request_demand_accept_confirm();
    wait_idle(&handles, &window);
    assert_eq!(bridge.get_active_project_record_count(), 2);
    assert_eq!(bridge.get_active_project_unresolved_buckets_count(), 1);
    let buckets = bridge.get_demand_unresolved_buckets();
    assert_eq!(buckets.row_count(), 1);
    let bucket = buckets.row_data(0).expect("bucket 0");
    assert_eq!(bucket.record_count, 2);
    assert_eq!(bucket.source_label.as_str(), "Camisa esportiva");

    // Global catalog must still have Camisa esportiva intact (not CAT-07 deleted).
    let reloaded_catalog = WorkspaceStore::open(&dir.path)
        .expect("reopen")
        .global()
        .load_catalog()
        .expect("load catalog");
    assert!(reloaded_catalog.garment(&camisa_id).is_some());

    // Open AddProjectGarmentDialog via LIS-02 bucket to associate with Regata (not yet in project) -> adds Regata + associates both records in one flow.
    bridge.invoke_request_demand_open_bucket_add_garment(0);
    assert!(bridge.get_demand_add_garment_open());
    bridge.invoke_request_demand_add_garment_tree_query("regata".into());
    bridge.invoke_request_demand_add_garment_tree_select(regata_id.as_str().into());
    assert!(bridge.get_demand_add_garment_can_confirm());
    bridge.invoke_request_demand_confirm_add_garment();
    wait_idle(&handles, &window);

    assert!(!bridge.get_demand_add_garment_open());
    assert_eq!(bridge.get_active_project_unresolved_buckets_count(), 0);
    assert_eq!(bridge.get_active_project_record_count(), 2);

    // Duplicate addition of Regata via "+ Adicionar vestimenta" must be blocked with clear explanation (LIS-03 / CAT-01).
    bridge.invoke_request_demand_open_add_garment();
    bridge.invoke_request_demand_add_garment_tree_select(regata_id.as_str().into());
    assert!(bridge.get_demand_add_garment_selected_already_in_project());
    assert!(!bridge.get_demand_add_garment_can_confirm());
    assert!(!bridge.get_demand_add_garment_blocked_reason().is_empty());
    bridge.invoke_request_demand_close_add_garment();

    handles.shutdown();
}

#[test]
fn u07_g_drawer_tam04_pending_jump_and_unmatched_imported_variation_dry() {
    let dir = TempDir::new("u07-g-drawer");
    let seeded = seed_sports_workspace(&dir);
    let project_id = seeded.project_id;
    let catalog = seeded.catalog;
    let camisa_id = seeded.camisa_id;

    // Seed imported rows directly via grade-core ImportSession (Acceptance G + unmatched "Dry" variation).
    {
        let mut store = WorkspaceStore::open(&dir.path).expect("store");
        let (mut project, approvals) = store.open_project(&project_id).expect("open proj");
        let csv = "Jogador,Numero,Vestimenta,Grupo,Tamanho,Variacao,Qtd\n\
                   Gabriel,10,Camisa esportiva,Jogador,M,,2\n\
                   Lucas,07,Camisa esportiva,Jogador,G,Dry,1\n\
                   Rafael,9,Camisa esportiva,Jogador,GG,,3\n";
        let mut session = SpreadsheetWorkbook::from_csv("pedido.csv", csv).expect("csv");
        session.set_column_target(0, ColumnTarget::Name).unwrap();
        session.set_column_target(1, ColumnTarget::Number).unwrap();
        session.set_column_target(2, ColumnTarget::Garment).unwrap();
        session.set_column_target(3, ColumnTarget::Group).unwrap();
        session.set_column_target(4, ColumnTarget::Size).unwrap();
        session
            .set_column_target(5, ColumnTarget::Variation)
            .unwrap();
        session
            .set_column_target(6, ColumnTarget::Quantity)
            .unwrap();
        project.apply_import(&catalog, &session, None).unwrap();
        store.save_project(&project, &approvals).unwrap();
    }

    let port = SqliteWorkspacePort::open_at(dir.path.clone()).expect("port");
    let (window, handles) = create_window_with_port(Box::new(port));
    let bridge = window.global::<AppBridge>();

    bridge.invoke_request_open_project(project_id.as_str().into());
    wait_idle(&handles, &window);

    // Acceptance G totals: 3 records, 6 units, 1 pending issue ("Dry" variation on Lucas).
    assert_eq!(bridge.get_active_project_record_count(), 3);
    assert_eq!(bridge.get_active_project_total_units(), 6);
    assert!(bridge.get_technical_stages_unlocked());
    assert_eq!(bridge.get_active_project_demand_rows().row_count(), 3);
    assert_eq!(bridge.get_demand_pending_issues().row_count(), 1);

    let pending = bridge
        .get_demand_pending_issues()
        .row_data(0)
        .expect("pending issue");
    assert!(pending.line_label.as_str().contains("Lucas"));
    assert!(pending.issue_summary.as_str().contains("Dry"));
    let lucas_record_id = pending.record_id.to_string();

    // Navigate away to Preferences, then click [Ir para linha] from GDrawer -> returns to Stage 1 Demand and highlights Lucas without auto-resolving (PRJ-04).
    bridge.invoke_request_open_utility(UtilityView::Preferences);
    bridge.invoke_request_toggle_drawer();
    assert!(bridge.get_drawer_open());
    bridge.invoke_request_demand_jump_to_record(lucas_record_id.clone().into());
    assert_eq!(bridge.get_active_utility(), UtilityView::None);
    assert_eq!(bridge.get_active_stage(), ActiveStage::Demand);
    assert_eq!(
        bridge.get_demand_pending_issues().row_count(),
        1,
        "jumping to a pending record must not resolve it automatically (PRJ-04)"
    );

    // Unmatched variation "Dry" shows in quotes with amber pending flag and offers "Cadastrar \"Dry\" e associar" (LIS-04).
    let lucas_row = {
        let rows = bridge.get_demand_virtual_rows();
        (0..rows.row_count())
            .filter_map(|i| rows.row_data(i))
            .find(|r| r.record_id.as_str() == lucas_record_id)
            .expect("Lucas row")
    };
    assert_eq!(lucas_row.number_text.as_str(), "07");
    assert!(lucas_row.variation_pending);
    assert!(lucas_row.variation_label.as_str().contains("\"Dry\""));

    bridge.invoke_request_demand_open_variation_picker(lucas_record_id.clone().into());
    let create_dry_opt = {
        let opts = bridge.get_demand_cell_picker_options();
        (0..opts.row_count())
            .filter_map(|i| opts.row_data(i))
            .find(|o| o.action_kind == 2 && o.label.as_str().contains("Dry"))
            .expect("must offer creating and assigning unmatched variation Dry")
    };
    bridge.invoke_request_demand_choose_cell_picker_option(
        create_dry_opt.id,
        create_dry_opt.action_kind,
    );
    wait_idle(&handles, &window);

    // Issue is now resolved and GDrawer pending list becomes empty (PRJ-04).
    assert_eq!(bridge.get_demand_pending_issues().row_count(), 0);
    assert_eq!(bridge.get_active_project_review_count(), 0);
    let _ = camisa_id;

    handles.shutdown();
}

#[test]
fn virtualized_500_rows_project_and_scroll_within_budget_and_off_ui_thread() {
    let dir = TempDir::new("virtual-500");
    let seeded = seed_sports_workspace(&dir);
    let project_id = seeded.project_id;
    let catalog = seeded.catalog;
    let camisa_id = seeded.camisa_id;

    // Seed 500 records into SQLite directly.
    {
        let mut store = WorkspaceStore::open(&dir.path).expect("store");
        let (mut project, approvals) = store.open_project(&project_id).expect("open proj");
        let mut csv = String::from("Nome,Numero,Vestimenta,Grupo,Tamanho,Qtd\n");
        let sizes = ["PP", "P", "M", "G", "GG"];
        for i in 1..=500 {
            let size = sizes[i % sizes.len()];
            let qty = (i % 3) + 1;
            csv.push_str(&format!(
                "Atleta {i:03},{i:03},Camisa esportiva,Jogador,{size},{qty}\n"
            ));
        }
        let mut session = SpreadsheetWorkbook::from_csv("lote500.csv", &csv).expect("csv 500");
        session.set_column_target(0, ColumnTarget::Name).unwrap();
        session.set_column_target(1, ColumnTarget::Number).unwrap();
        session.set_column_target(2, ColumnTarget::Garment).unwrap();
        session.set_column_target(3, ColumnTarget::Group).unwrap();
        session.set_column_target(4, ColumnTarget::Size).unwrap();
        session
            .set_column_target(5, ColumnTarget::Quantity)
            .unwrap();
        project.apply_import(&catalog, &session, None).unwrap();
        store.save_project(&project, &approvals).unwrap();
    }

    // Wrap SqliteWorkspacePort to assert every I/O method runs off the UI thread (§7.3).
    struct ThreadSpyPort {
        inner: SqliteWorkspacePort,
        ui_thread: ThreadId,
        io_threads: Arc<Mutex<Vec<ThreadId>>>,
    }
    impl WorkspacePersistencePort for ThreadSpyPort {
        fn load_snapshot(&mut self, query: &str) -> Result<WorkspaceSnapshot, String> {
            self.io_threads.lock().unwrap().push(thread::current().id());
            assert_ne!(thread::current().id(), self.ui_thread);
            self.inner.load_snapshot(query)
        }
        fn create_project(&mut self, draft: &ProjectDraft) -> Result<OpenedProjectBundle, String> {
            assert_ne!(thread::current().id(), self.ui_thread);
            self.inner.create_project(draft)
        }
        fn open_project(&mut self, project_id: &ProjectId) -> Result<OpenedProjectBundle, String> {
            self.io_threads.lock().unwrap().push(thread::current().id());
            assert_ne!(thread::current().id(), self.ui_thread);
            self.inner.open_project(project_id)
        }
        fn rename_project(
            &mut self,
            project_id: &ProjectId,
            new_name: &str,
        ) -> Result<String, String> {
            assert_ne!(thread::current().id(), self.ui_thread);
            self.inner.rename_project(project_id, new_name)
        }
        fn delete_project(&mut self, project_id: &ProjectId) -> Result<(), String> {
            assert_ne!(thread::current().id(), self.ui_thread);
            self.inner.delete_project(project_id)
        }
        fn create_catalog_section(
            &mut self,
            parent: Option<&grade_core::catalog::SectionId>,
            name: &str,
            query: &str,
        ) -> Result<(grade_core::catalog::SectionId, WorkspaceSnapshot), String> {
            assert_ne!(thread::current().id(), self.ui_thread);
            self.inner.create_catalog_section(parent, name, query)
        }
        fn create_catalog_garment(
            &mut self,
            parent: &grade_core::catalog::SectionId,
            name: &str,
            query: &str,
        ) -> Result<(grade_core::catalog::GarmentId, WorkspaceSnapshot), String> {
            assert_ne!(thread::current().id(), self.ui_thread);
            self.inner.create_catalog_garment(parent, name, query)
        }
        fn add_project_record(
            &mut self,
            project_id: &ProjectId,
            garment_id: &grade_core::catalog::GarmentId,
        ) -> Result<(grade_core::records::RecordId, OpenedProjectBundle), String> {
            self.io_threads.lock().unwrap().push(thread::current().id());
            assert_ne!(thread::current().id(), self.ui_thread);
            self.inner.add_project_record(project_id, garment_id)
        }
    }

    let io_threads = Arc::new(Mutex::new(Vec::new()));
    let spy = ThreadSpyPort {
        inner: SqliteWorkspacePort::open_at(dir.path.clone()).expect("sqlite"),
        ui_thread: thread::current().id(),
        io_threads: Arc::clone(&io_threads),
    };
    let (window, handles) = create_window_with_port(Box::new(spy));
    let bridge = window.global::<AppBridge>();

    let started = Instant::now();
    bridge.invoke_request_open_project(project_id.as_str().into());
    wait_idle(&handles, &window);
    let elapsed = started.elapsed();

    assert_eq!(bridge.get_active_project_record_count(), 500);
    assert!(
        bridge.get_demand_virtual_rows().row_count() >= 504,
        "virtualized model must expose all 500 records plus block chrome"
    );
    assert!(
        elapsed < Duration::from_secs(3),
        "opening and projecting 500 virtualized rows took too long: {elapsed:?}"
    );

    // Jump to record #500 computes a positive deterministic scroll offset in O(1)/O(N) without hitching.
    let last_record_id = {
        let rows = bridge.get_demand_virtual_rows();
        (0..rows.row_count())
            .rev()
            .filter_map(|i| rows.row_data(i))
            .find(|r| r.row_kind == 3)
            .expect("last record")
            .record_id
            .to_string()
    };
    let prev_tick = bridge.get_demand_scroll_tick();
    bridge.invoke_request_demand_jump_to_record(last_record_id.into());
    assert!(bridge.get_demand_scroll_tick() > prev_tick);
    assert!(bridge.get_demand_scroll_target_y_px() > 15_000);

    // Add 501st record off-UI-thread.
    bridge.invoke_request_demand_add_record(camisa_id.as_str().into());
    wait_idle(&handles, &window);
    assert_eq!(bridge.get_active_project_record_count(), 501);
    assert!(!io_threads.lock().unwrap().is_empty());

    // Ensure CAT-08 ("Sem vestimenta (revisar)") never appears anywhere in Demand UI strings.
    let rows = bridge.get_demand_virtual_rows();
    for i in 0..rows.row_count() {
        let r = rows.row_data(i).unwrap();
        assert!(!r.garment_name.contains("Sem vestimenta (revisar)"));
    }

    // Escape closes dialogs cleanly without breaking shell keyboard focus.
    bridge.invoke_request_demand_open_add_garment();
    assert!(bridge.get_demand_add_garment_open());
    send_key(&window, Key::Escape);
    assert!(!bridge.get_demand_add_garment_open());

    // Keep accessible button helper exercised.
    let _ = find_by_label(&window, "Abrir painel lateral");

    handles.shutdown();
}

#[test]
fn cat_04_contextual_garment_creation_inside_add_garment_dialog_preserves_demand_list() {
    let dir = TempDir::new("cat04-demand");
    let seeded = seed_sports_workspace(&dir);
    let project_id = seeded.project_id;
    let camisa_id = seeded.camisa_id;

    let port = SqliteWorkspacePort::open_at(dir.path.clone()).expect("sqlite");
    let (window, handles) = create_window_with_port(Box::new(port));
    let bridge = window.global::<AppBridge>();

    bridge.invoke_request_open_project(project_id.as_str().into());
    wait_idle(&handles, &window);

    // Add 1 record before opening AddProjectGarmentDialog to prove list is preserved.
    bridge.invoke_request_demand_add_record(camisa_id.as_str().into());
    wait_idle(&handles, &window);
    assert_eq!(bridge.get_active_project_record_count(), 1);

    // Open AddProjectGarmentDialog and toggle contextual creation (CAT-04).
    bridge.invoke_request_demand_open_add_garment();
    assert!(bridge.get_demand_add_garment_open());
    bridge.invoke_request_demand_add_garment_toggle_create();
    assert!(bridge.get_demand_add_garment_create_open());

    // Blank name and control chars are rejected cleanly.
    bridge.set_demand_add_garment_create_name("   ".into());
    bridge.invoke_request_demand_add_garment_confirm_create();
    assert!(!bridge.get_demand_add_garment_create_error().is_empty());

    bridge.set_demand_add_garment_create_name("Agasalho\u{202E}X".into());
    bridge.invoke_request_demand_add_garment_confirm_create();
    assert!(!bridge.get_demand_add_garment_create_error().is_empty());

    // Valid name creates garment in shared catalog and returns it selected without closing dialog.
    bridge.set_demand_add_garment_create_name("Agasalho".into());
    bridge.invoke_request_demand_add_garment_confirm_create();
    wait_idle(&handles, &window);

    assert!(bridge.get_demand_add_garment_open());
    assert!(!bridge.get_demand_add_garment_create_open());
    assert_eq!(
        bridge.get_demand_add_garment_selected_label().as_str(),
        "Agasalho"
    );
    assert!(bridge.get_demand_add_garment_can_confirm());

    // Confirm adding "Agasalho" to project -> demand record preserved and garment count increases to 3.
    bridge.invoke_request_demand_confirm_add_garment();
    wait_idle(&handles, &window);
    assert!(!bridge.get_demand_add_garment_open());
    assert_eq!(bridge.get_active_project_garment_count(), 3);
    assert_eq!(bridge.get_active_project_record_count(), 1);

    // Verify "Agasalho" persisted in shared global SQLite catalog.
    let catalog = WorkspaceStore::open(&dir.path)
        .expect("reopen")
        .global()
        .load_catalog()
        .expect("catalog");
    assert!(
        !catalog.search_garments("agasalho").is_empty(),
        "new garment must persist in shared global catalog"
    );

    handles.shutdown();
}

#[test]
fn lis_01_record_deletion_confirmation_recalculates_counts_and_relocks_prj_03() {
    let dir = TempDir::new("lis01-delete");
    let seeded = seed_sports_workspace(&dir);
    let project_id = seeded.project_id;
    let camisa_id = seeded.camisa_id;

    let port = SqliteWorkspacePort::open_at(dir.path.clone()).expect("sqlite");
    let (window, handles) = create_window_with_port(Box::new(port));
    let bridge = window.global::<AppBridge>();

    bridge.invoke_request_open_project(project_id.as_str().into());
    wait_idle(&handles, &window);

    // Add 1 record with group + size so technical stages unlock.
    bridge.invoke_request_demand_add_record(camisa_id.as_str().into());
    wait_idle(&handles, &window);
    let rid = {
        let rows = bridge.get_demand_virtual_rows();
        (0..rows.row_count())
            .filter_map(|i| rows.row_data(i))
            .find(|r| r.row_kind == 3)
            .expect("record")
            .record_id
            .to_string()
    };
    bridge.invoke_request_demand_open_group_picker(rid.clone().into());
    let gopt = bridge
        .get_demand_cell_picker_options()
        .row_data(0)
        .expect("group opt");
    bridge.invoke_request_demand_choose_cell_picker_option(gopt.id, gopt.action_kind);
    wait_idle(&handles, &window);
    bridge.invoke_request_demand_open_size_picker(rid.clone().into());
    let sopt = bridge
        .get_demand_cell_picker_options()
        .row_data(0)
        .expect("size opt");
    bridge.invoke_request_demand_choose_cell_picker_option(sopt.id, sopt.action_kind);
    wait_idle(&handles, &window);
    assert!(bridge.get_technical_stages_unlocked());
    assert_eq!(bridge.get_active_project_demand_rows().row_count(), 1);

    // Request deletion -> cancel preserves record and unlock.
    bridge.invoke_request_demand_request_delete_record(rid.clone().into());
    assert_eq!(
        bridge.get_demand_confirm_kind(),
        DemandConfirmKind::DeleteRecord
    );
    assert!(!bridge.get_demand_confirm_is_neutral());
    bridge.invoke_request_demand_cancel_confirm();
    assert_eq!(bridge.get_demand_confirm_kind(), DemandConfirmKind::None);
    assert_eq!(bridge.get_active_project_record_count(), 1);

    // Request deletion -> confirm removes record, recalculates counts, clears demand, and re-locks PRJ-03.
    bridge.invoke_request_demand_request_delete_record(rid.into());
    bridge.invoke_request_demand_accept_confirm();
    wait_idle(&handles, &window);
    assert_eq!(bridge.get_demand_confirm_kind(), DemandConfirmKind::None);
    assert_eq!(bridge.get_active_project_record_count(), 0);
    assert_eq!(bridge.get_active_project_total_units(), 0);
    assert_eq!(bridge.get_active_project_demand_rows().row_count(), 0);
    assert!(
        !bridge.get_technical_stages_unlocked(),
        "removing last sized record must re-lock technical stages (PRJ-03)"
    );

    handles.shutdown();
}

#[test]
fn empty_project_manual_start_alt_n_shortcut_collapse_and_modal_shortcuts_blocked() {
    let dir = TempDir::new("empty-shortcuts");
    let mut store = WorkspaceStore::open(&dir.path).expect("store");
    let mut catalog = Catalog::empty();
    let sec = catalog.create_section(None, "Esportiva").expect("sec");
    let camisa = catalog.create_garment(&sec, "Camisa").expect("camisa");
    store.global_mut().save_catalog(&catalog).expect("save");
    let project = ProjectDraft::new("Projeto Sem Vestimenta")
        .confirm()
        .expect("confirm");
    let project_id = project.id().clone();
    store.create_project(&project).expect("create");
    drop(store);

    let port = SqliteWorkspacePort::open_at(dir.path.clone()).expect("sqlite");
    let (window, handles) = create_window_with_port(Box::new(port));
    let bridge = window.global::<AppBridge>();

    bridge.invoke_request_open_project(project_id.as_str().into());
    wait_idle(&handles, &window);
    assert_eq!(bridge.get_active_project_garment_count(), 0);

    // Empty project without garments: "Preencher manualmente" opens AddProjectGarmentDialog first (LIS-01).
    bridge.invoke_request_demand_start_manual();
    assert!(bridge.get_demand_add_garment_open());

    // Select Camisa via tree search and add to project.
    bridge.invoke_request_demand_add_garment_tree_select(camisa.as_str().into());
    bridge.invoke_request_demand_confirm_add_garment();
    wait_idle(&handles, &window);
    assert!(!bridge.get_demand_add_garment_open());
    assert_eq!(bridge.get_active_project_garment_count(), 1);

    // Now "Preencher manualmente" creates first line directly.
    bridge.invoke_request_demand_start_manual();
    wait_idle(&handles, &window);
    assert_eq!(bridge.get_active_project_record_count(), 1);

    // Alt+N shortcut inserts a second line in the active garment.
    bridge.invoke_request_demand_add_record_shortcut();
    wait_idle(&handles, &window);
    assert_eq!(bridge.get_active_project_record_count(), 2);

    // Collapse garment block hides record rows (leaving only header), expand restores them.
    let expanded_rows = bridge.get_demand_virtual_rows().row_count();
    assert!(expanded_rows >= 5);
    bridge.invoke_request_demand_toggle_garment_block(camisa.as_str().into());
    assert_eq!(bridge.get_demand_virtual_rows().row_count(), 1);
    bridge.invoke_request_demand_toggle_garment_block(camisa.as_str().into());
    assert_eq!(bridge.get_demand_virtual_rows().row_count(), expanded_rows);

    // Modal Escape closes AddVariationDialog and DemandConfirmDialog cleanly without leaking background shortcuts.
    bridge.invoke_request_demand_open_add_variation(camisa.as_str().into());
    assert!(bridge.get_demand_add_variation_open());
    let ctrl: SharedString = Key::Control.into();
    let shift: SharedString = Key::Shift.into();
    let p_key = SharedString::from("P");
    window
        .window()
        .dispatch_event(WindowEvent::KeyPressed { text: ctrl.clone() });
    window.window().dispatch_event(WindowEvent::KeyPressed {
        text: shift.clone(),
    });
    window.window().dispatch_event(WindowEvent::KeyPressed {
        text: p_key.clone(),
    });
    window
        .window()
        .dispatch_event(WindowEvent::KeyReleased { text: p_key });
    window
        .window()
        .dispatch_event(WindowEvent::KeyReleased { text: shift });
    window
        .window()
        .dispatch_event(WindowEvent::KeyReleased { text: ctrl });
    assert!(
        !bridge.get_drawer_open(),
        "Ctrl+Shift+P must remain blocked behind AddVariationDialog"
    );
    send_key(&window, Key::Escape);
    assert!(!bridge.get_demand_add_variation_open());

    handles.shutdown();
}

#[test]
fn lis_02_inline_bucket_picker_and_batch_apply_never_auto_guesses_d06() {
    let dir = TempDir::new("lis02-picker");
    let seeded = seed_sports_workspace(&dir);
    let project_id = seeded.project_id;
    let catalog = seeded.catalog;
    let camisa_id = seeded.camisa_id;

    // Import 2 unrecognized garment labels: "Camisa Masc." (3 rows) and "Short Goleiro" (2 rows).
    {
        let mut store = WorkspaceStore::open(&dir.path).expect("store");
        let (mut project, approvals) = store.open_project(&project_id).expect("open");
        let csv = "Nome,Vestimenta,Tamanho,Qtd\n\
                   A,Camisa Masc.,M,2\n\
                   B,Camisa Masc.,G,1\n\
                   C,Camisa Masc.,GG,3\n\
                   D,Short Goleiro,M,1\n\
                   E,Short Goleiro,G,1\n";
        let mut session = SpreadsheetWorkbook::from_csv("misto.csv", csv).expect("csv");
        session.set_column_target(0, ColumnTarget::Name).unwrap();
        session.set_column_target(1, ColumnTarget::Garment).unwrap();
        session.set_column_target(2, ColumnTarget::Size).unwrap();
        session
            .set_column_target(3, ColumnTarget::Quantity)
            .unwrap();
        project.apply_import(&catalog, &session, None).unwrap();
        store.save_project(&project, &approvals).unwrap();
    }

    let port = SqliteWorkspacePort::open_at(dir.path.clone()).expect("sqlite");
    let (window, handles) = create_window_with_port(Box::new(port));
    let bridge = window.global::<AppBridge>();

    bridge.invoke_request_open_project(project_id.as_str().into());
    wait_idle(&handles, &window);

    // Never auto-guesses target garment (D06 / LIS-02): both buckets stay unresolved with can_apply == false.
    let buckets = bridge.get_demand_unresolved_buckets();
    assert_eq!(buckets.row_count(), 2);
    let b0 = buckets.row_data(0).expect("bucket 0");
    assert!(!b0.can_apply);
    assert!(!b0.apply_blocked_reason.is_empty());

    // Pick Camisa esportiva via inline bucket picker for bucket 0 and apply batch.
    bridge.invoke_request_demand_open_bucket_picker(0);
    assert_eq!(bridge.get_demand_cell_picker_kind(), 4);
    bridge.invoke_request_demand_choose_cell_picker_option(camisa_id.as_str().into(), 0);
    let b0_ready = bridge
        .get_demand_unresolved_buckets()
        .row_data(0)
        .expect("bucket 0 ready");
    assert!(b0_ready.can_apply);

    bridge.invoke_request_demand_apply_bucket(0);
    wait_idle(&handles, &window);

    // Only the second bucket remains unresolved; total 5 records stay intact.
    assert_eq!(bridge.get_active_project_unresolved_buckets_count(), 1);
    assert_eq!(bridge.get_demand_unresolved_buckets().row_count(), 1);
    assert_eq!(bridge.get_active_project_record_count(), 5);

    handles.shutdown();
}

fn send_shift_tab_with_tab_modifier(window: &MainWindow) {
    let shift: SharedString = Key::Shift.into();
    let tab: SharedString = Key::Tab.into();
    window.window().dispatch_event(WindowEvent::KeyPressed {
        text: shift.clone(),
    });
    window
        .window()
        .dispatch_event(WindowEvent::KeyPressed { text: tab.clone() });
    window
        .window()
        .dispatch_event(WindowEvent::KeyReleased { text: tab });
    window
        .window()
        .dispatch_event(WindowEvent::KeyReleased { text: shift });
    mock_elapsed_time(Duration::from_millis(16));
}

fn send_alt_n(window: &MainWindow) {
    let alt: SharedString = Key::Alt.into();
    let n = SharedString::from("n");
    window
        .window()
        .dispatch_event(WindowEvent::KeyPressed { text: alt.clone() });
    window
        .window()
        .dispatch_event(WindowEvent::KeyPressed { text: n.clone() });
    window
        .window()
        .dispatch_event(WindowEvent::KeyReleased { text: n });
    window
        .window()
        .dispatch_event(WindowEvent::KeyReleased { text: alt });
    mock_elapsed_time(Duration::from_millis(16));
}

#[test]
fn review_regressions_keyboard_alt_n_shift_tab_traps_layered_esc_and_in_modal_blocked_feedback() {
    let dir = TempDir::new("reg-kbd-modals");
    let seeded = seed_sports_workspace(&dir);
    let project_id = seeded.project_id;
    let catalog = seeded.catalog;
    let camisa_id = seeded.camisa_id;

    // Seed 1 imported record with blank quantity so Enter-on-blank-quantity is exercised (#13).
    {
        let mut store = WorkspaceStore::open(&dir.path).expect("store");
        let (mut project, approvals) = store.open_project(&project_id).expect("open");
        let csv = "Nome,Vestimenta,Grupo,Tamanho,Qtd\nLucas,Camisa esportiva,Jogador,M,\n";
        let mut session = SpreadsheetWorkbook::from_csv("blank_qty.csv", csv).expect("csv");
        session.set_column_target(0, ColumnTarget::Name).unwrap();
        session.set_column_target(1, ColumnTarget::Garment).unwrap();
        session.set_column_target(2, ColumnTarget::Group).unwrap();
        session.set_column_target(3, ColumnTarget::Size).unwrap();
        session
            .set_column_target(4, ColumnTarget::Quantity)
            .unwrap();
        project.apply_import(&catalog, &session, None).unwrap();
        store.save_project(&project, &approvals).unwrap();
    }

    let port = SqliteWorkspacePort::open_at(dir.path.clone()).expect("sqlite");
    let (window, handles) = create_window_with_port(Box::new(port));
    let bridge = window.global::<AppBridge>();

    bridge.invoke_request_open_project(project_id.as_str().into());
    wait_idle(&handles, &window);
    assert_eq!(bridge.get_active_project_record_count(), 1);

    let blank_qty_rid = {
        let rows = bridge.get_demand_virtual_rows();
        (0..rows.row_count())
            .filter_map(|i| rows.row_data(i))
            .find(|r| r.row_kind == 3)
            .expect("imported row")
            .record_id
            .to_string()
    };

    // #13: Enter on last row whose imported quantity is None MUST be blocked with clear error.
    bridge.invoke_request_demand_record_quantity_enter(
        blank_qty_rid.clone().into(),
        camisa_id.as_str().into(),
        true,
    );
    assert!(
        !bridge.get_demand_error().is_empty(),
        "Enter on imported blank quantity must block inserting new line (#13)"
    );
    assert_eq!(bridge.get_active_project_record_count(), 1);

    // Fix quantity -> Enter now adds line cleanly; real Alt+N key event adds a 3rd line (#13).
    bridge.invoke_request_demand_record_quantity_edited(blank_qty_rid.into(), "2".into());
    wait_idle(&handles, &window);
    assert!(bridge.get_demand_error().is_empty());

    send_alt_n(&window);
    wait_idle(&handles, &window);
    assert_eq!(
        bridge.get_active_project_record_count(),
        2,
        "real Alt+N WindowEvent must add a new record in active garment (#13)"
    );

    // #3, #8, #9: AddProjectGarmentDialog layered Esc, Shift+Tab trap, and in-modal blocked explanation.
    bridge.invoke_request_demand_open_add_garment();
    assert!(bridge.get_demand_add_garment_open());
    bridge.invoke_request_demand_add_garment_explain_blocked("Selecione uma vestimenta.".into());
    assert_eq!(
        bridge.get_demand_add_garment_error().as_str(),
        "Selecione uma vestimenta."
    );
    assert!(
        bridge.get_stage_notice_message().is_empty(),
        "modal blocked explanation must stay inside modal, never behind backdrop (#8)"
    );

    // Shift+Tab (Key.Tab + Shift modifier) on initial close-btn wraps to confirm-btn without escaping (#3).
    send_shift_tab_with_tab_modifier(&window);
    send_key(&window, Key::Tab);
    assert!(bridge.get_demand_add_garment_open());

    // Open contextual CAT-04 creation -> first Esc collapses create-open (keeping modal open), second Esc closes modal (#9).
    bridge.invoke_request_demand_add_garment_toggle_create();
    assert!(bridge.get_demand_add_garment_create_open());
    send_key(&window, Key::Escape);
    assert!(!bridge.get_demand_add_garment_create_open());
    assert!(
        bridge.get_demand_add_garment_open(),
        "first Esc with create-open must collapse contextual creation without closing modal (#9)"
    );
    send_key(&window, Key::Escape);
    assert!(!bridge.get_demand_add_garment_open());

    // #3 & #14: AddVariationDialog Shift+Tab trap (including while busy) & in-modal blocked explanation.
    bridge.invoke_request_demand_open_add_variation(camisa_id.as_str().into());
    assert!(bridge.get_demand_add_variation_open());
    bridge.set_demand_busy(true);
    send_shift_tab_with_tab_modifier(&window);
    send_key(&window, Key::Tab);
    bridge.invoke_request_demand_add_variation_explain_blocked("Salvando variação…".into());
    assert!(!bridge.get_demand_add_variation_error().is_empty());
    bridge.set_demand_busy(false);
    send_key(&window, Key::Escape);
    assert!(!bridge.get_demand_add_variation_open());

    // #3 & #14: DemandConfirmDialog Shift+Tab trap & in-modal blocked explanation.
    bridge.invoke_request_demand_request_remove_garment(camisa_id.as_str().into());
    assert_eq!(
        bridge.get_demand_confirm_kind(),
        DemandConfirmKind::RemoveGarment
    );
    send_shift_tab_with_tab_modifier(&window);
    send_key(&window, Key::Tab);
    bridge.invoke_request_demand_confirm_explain_blocked("Aplicando…".into());
    assert!(!bridge.get_demand_confirm_error().is_empty());
    send_key(&window, Key::Escape);
    assert_eq!(bridge.get_demand_confirm_kind(), DemandConfirmKind::None);

    // #10: Focus recovers after toggle-garment-block and cell-picker option selection so Esc/Ctrl+Shift+P still work.
    bridge.invoke_request_demand_toggle_garment_block(camisa_id.as_str().into());
    bridge.invoke_request_demand_toggle_garment_block(camisa_id.as_str().into());
    let ctrl: SharedString = Key::Control.into();
    let shift: SharedString = Key::Shift.into();
    let p_key = SharedString::from("P");
    window
        .window()
        .dispatch_event(WindowEvent::KeyPressed { text: ctrl.clone() });
    window.window().dispatch_event(WindowEvent::KeyPressed {
        text: shift.clone(),
    });
    window.window().dispatch_event(WindowEvent::KeyPressed {
        text: p_key.clone(),
    });
    window
        .window()
        .dispatch_event(WindowEvent::KeyReleased { text: p_key });
    window
        .window()
        .dispatch_event(WindowEvent::KeyReleased { text: shift });
    window
        .window()
        .dispatch_event(WindowEvent::KeyReleased { text: ctrl });
    assert!(
        bridge.get_drawer_open(),
        "Ctrl+Shift+P must keep working after toggling garment block (#10)"
    );

    handles.shutdown();
}

#[test]
fn review_regressions_projects_card_sync_catalog_usage_multi_issue_and_bidi_qty_guard() {
    let dir = TempDir::new("reg-sync-usage");
    let seeded = seed_sports_workspace(&dir);
    let project_id = seeded.project_id;
    let catalog = seeded.catalog;
    let camisa_id = seeded.camisa_id;

    // Seed 1 imported record with 2 real issues (UnresolvedGroup + InvalidOrMissingQuantity) to test multi-issue drawer (#18).
    {
        let mut store = WorkspaceStore::open(&dir.path).expect("store");
        let (mut project, approvals) = store.open_project(&project_id).expect("open");
        let csv = "Nome,Vestimenta,Tamanho,Qtd\nAna,Camisa esportiva,M,\n";
        let mut session = SpreadsheetWorkbook::from_csv("multi_issue.csv", csv).expect("csv");
        session.set_column_target(0, ColumnTarget::Name).unwrap();
        session.set_column_target(1, ColumnTarget::Garment).unwrap();
        session.set_column_target(2, ColumnTarget::Size).unwrap();
        session
            .set_column_target(3, ColumnTarget::Quantity)
            .unwrap();
        project.apply_import(&catalog, &session, None).unwrap();
        store.save_project(&project, &approvals).unwrap();
    }

    let port = SqliteWorkspacePort::open_at(dir.path.clone()).expect("sqlite");
    let (window, handles) = create_window_with_port(Box::new(port));
    let bridge = window.global::<AppBridge>();

    bridge.invoke_request_open_project(project_id.as_str().into());
    wait_idle(&handles, &window);

    // Imported record has 2+ issues (UnresolvedGroup + UnresolvedSize/InvalidOrMissingQuantity) -> GDrawer reports extra count (#18).
    let pending = bridge
        .get_demand_pending_issues()
        .row_data(0)
        .expect("pending issue");
    assert!(
        pending.issue_summary.as_str().contains("(+"),
        "multi-issue record must report extra pending count (#18): {}",
        pending.issue_summary
    );

    // Add a 2nd record -> ProjectsView active card updates in-place to "2 registros" (#16).
    bridge.invoke_request_demand_add_record(camisa_id.as_str().into());
    wait_idle(&handles, &window);
    let updated_card = {
        let list = bridge.get_projects_list();
        (0..list.row_count())
            .filter_map(|i| list.row_data(i))
            .find(|c| c.id.as_str() == project_id.as_str())
            .expect("active project card")
    };
    assert!(
        updated_card.stats_label.as_str().contains("2 registros"),
        "ProjectsView card must reflect live Demand edit in-place (#16): {}",
        updated_card.stats_label
    );

    // #15: Bidi/control chars in Quantity are rejected and demand-error survives an unrelated Name edit.
    let rid = pending.record_id.to_string();
    bridge.invoke_request_demand_record_quantity_edited(rid.clone().into(), "0\u{202E}".into());
    assert!(!bridge.get_demand_error().is_empty());
    bridge.invoke_request_demand_record_name_edited(rid.clone().into(), "Ana".into());
    wait_idle(&handles, &window);
    assert!(
        !bridge.get_demand_error().is_empty(),
        "demand-error must stay visible while invalid_qty_drafts is non-empty (#15)"
    );
    // Fixing quantity clears demand-error cleanly.
    bridge.invoke_request_demand_record_quantity_edited(rid.into(), "3".into());
    wait_idle(&handles, &window);
    assert!(bridge.get_demand_error().is_empty());

    // #12: Neutral removal of Camisa updates catalog usage count on disk so CAT-07 sees Camisa as unused.
    bridge.invoke_request_demand_request_remove_garment(camisa_id.as_str().into());
    bridge.invoke_request_demand_accept_confirm();
    wait_idle(&handles, &window);
    bridge.invoke_request_open_utility(UtilityView::Catalog);
    bridge.invoke_request_catalog_start_edit_garment(camisa_id.as_str().into());
    assert!(
        !bridge.get_catalog_draft_delete_blocked(),
        "after neutral LIS-03 removal from the only project, Catalog CAT-07 must immediately see garment as unused"
    );

    handles.shutdown();
}

#[test]
fn review_regressions_stale_project_gen_never_corrupts_new_project_busy_counter() {
    use std::sync::Condvar;

    let dir = TempDir::new("reg-gen-race");
    let seeded = seed_sports_workspace(&dir);
    let project_a = seeded.project_id;
    let camisa_id = seeded.camisa_id;

    // Create a second project B in the same workspace.
    let project_b = {
        let mut store = WorkspaceStore::open(&dir.path).expect("store");
        let mut draft = ProjectDraft::new("Projeto B");
        draft
            .toggle_garment(&seeded.catalog, &camisa_id)
            .expect("toggle");
        let p = draft.confirm().expect("confirm");
        let id = p.id().clone();
        store.create_project(&p).expect("create B");
        id
    };

    // Delayed port that pauses ONLY on the first `add_project_record` call for Project A (#4).
    struct GatedPort {
        inner: SqliteWorkspacePort,
        project_a: ProjectId,
        gate: Arc<(Mutex<(bool, bool)>, Condvar)>, // (entered, released)
    }

    impl WorkspacePersistencePort for GatedPort {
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
            parent: Option<&grade_core::catalog::SectionId>,
            name: &str,
            query: &str,
        ) -> Result<(grade_core::catalog::SectionId, WorkspaceSnapshot), String> {
            self.inner.create_catalog_section(parent, name, query)
        }
        fn create_catalog_garment(
            &mut self,
            parent: &grade_core::catalog::SectionId,
            name: &str,
            query: &str,
        ) -> Result<(grade_core::catalog::GarmentId, WorkspaceSnapshot), String> {
            self.inner.create_catalog_garment(parent, name, query)
        }
        fn add_project_record(
            &mut self,
            project_id: &ProjectId,
            garment_id: &grade_core::catalog::GarmentId,
        ) -> Result<(grade_core::records::RecordId, OpenedProjectBundle), String> {
            if project_id == &self.project_a {
                let (lock, cvar) = &*self.gate;
                let mut g = lock.lock().unwrap();
                g.0 = true;
                cvar.notify_all();
                while !g.1 {
                    g = cvar.wait(g).unwrap();
                }
            }
            self.inner.add_project_record(project_id, garment_id)
        }
    }

    let gate = Arc::new((Mutex::new((false, false)), Condvar::new()));
    let port = GatedPort {
        inner: SqliteWorkspacePort::open_at(dir.path.clone()).expect("sqlite"),
        project_a: project_a.clone(),
        gate: Arc::clone(&gate),
    };
    let (window, handles) = create_window_with_port(Box::new(port));
    let bridge = window.global::<AppBridge>();

    // Open Project A, start adding a record (blocks inside worker on gate).
    bridge.invoke_request_open_project(project_a.as_str().into());
    wait_idle(&handles, &window);
    bridge.invoke_request_demand_add_record(camisa_id.as_str().into());

    // Wait until worker is inside Project A's add_project_record.
    {
        let (lock, cvar) = &*gate;
        let mut g = lock.lock().unwrap();
        while !g.0 {
            g = cvar.wait(g).unwrap();
        }
    }

    // Switch to Projects and open Project B while Project A's mutation is still in flight.
    bridge.invoke_request_open_utility(UtilityView::Projects);
    bridge.invoke_request_open_project(project_b.as_str().into());

    // Release Project A's delayed mutation and let everything settle.
    {
        let (lock, cvar) = &*gate;
        let mut g = lock.lock().unwrap();
        g.1 = true;
        cvar.notify_all();
    }
    wait_idle(&handles, &window);

    // Active project must cleanly be Project B with 0 records (stale Project A event ignored, demand_busy false).
    assert_eq!(bridge.get_active_project_name().as_str(), "Projeto B");
    assert_eq!(bridge.get_active_project_record_count(), 0);
    assert!(!bridge.get_demand_busy());

    handles.shutdown();
}
