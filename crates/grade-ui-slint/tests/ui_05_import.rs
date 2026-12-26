#![forbid(unsafe_code)]

use std::cell::Cell;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, ThreadId};
use std::time::Duration;

use grade_core::catalog::Catalog;
use grade_core::import::{ImportConflictPolicy, ImportOutcome, ImportSession};
use grade_core::project::{ProjectDraft, ProjectId};
use grade_core::sizing::SizeGroupPreset;
use grade_store::WorkspaceStore;
use grade_ui_slint::editor_port::IpcTraceDrawPort;
use grade_ui_slint::workspace_port::{
    ImportCommitFailure, OpenedProjectBundle, SqliteWorkspacePort, WorkspacePersistencePort,
    WorkspaceSnapshot,
};
use grade_ui_slint::{
    ActiveStage, AppBridge, AppControllerHandles, MainWindow, UtilityView,
    create_main_window_with_ports,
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

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "grade-ui05-test-{prefix}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create isolated test dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn file(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Ensures `MainWindow` and background SQLite handles drop strictly before `TempDir`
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
                "/nonexistent/grade-connector-tracedraw-ui05-test",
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

fn send_ctrl_key(window: &MainWindow, ch: &str) {
    let ctrl: SharedString = Key::Control.into();
    let text = SharedString::from(ch);
    window
        .window()
        .dispatch_event(WindowEvent::KeyPressed { text: ctrl.clone() });
    window
        .window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    window
        .window()
        .dispatch_event(WindowEvent::KeyReleased { text });
    window
        .window()
        .dispatch_event(WindowEvent::KeyReleased { text: ctrl });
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

fn crc32_ieee(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320u32 & mask);
        }
    }
    !crc
}

/// Minimal dependency-free STORED ZIP writer for synthetic `.xlsx` test fixtures.
fn write_stored_zip(path: &Path, entries: &[(&str, &[u8])]) {
    let mut file = File::create(path).expect("create synthetic xlsx");
    let mut central = Vec::<u8>::new();
    let mut offset = 0u32;

    for (name, data) in entries {
        let name_bytes = name.as_bytes();
        let crc = crc32_ieee(data);
        let len = u32::try_from(data.len()).expect("entry len fits u32");
        let name_len = u16::try_from(name_bytes.len()).expect("name len fits u16");

        let mut local = Vec::with_capacity(30 + name_bytes.len());
        local.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        local.extend_from_slice(&20u16.to_le_bytes()); // version needed
        local.extend_from_slice(&0u16.to_le_bytes()); // flags
        local.extend_from_slice(&0u16.to_le_bytes()); // method 0 = STORED
        local.extend_from_slice(&0u16.to_le_bytes()); // mod time
        local.extend_from_slice(&0u16.to_le_bytes()); // mod date
        local.extend_from_slice(&crc.to_le_bytes());
        local.extend_from_slice(&len.to_le_bytes());
        local.extend_from_slice(&len.to_le_bytes());
        local.extend_from_slice(&name_len.to_le_bytes());
        local.extend_from_slice(&0u16.to_le_bytes()); // extra len
        local.extend_from_slice(name_bytes);
        file.write_all(&local).expect("write local header");
        file.write_all(data).expect("write entry payload");

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central.extend_from_slice(&0u16.to_le_bytes()); // flags
        central.extend_from_slice(&0u16.to_le_bytes()); // method STORED
        central.extend_from_slice(&0u16.to_le_bytes()); // mod time
        central.extend_from_slice(&0u16.to_le_bytes()); // mod date
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&name_len.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra len
        central.extend_from_slice(&0u16.to_le_bytes()); // comment len
        central.extend_from_slice(&0u16.to_le_bytes()); // disk start
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        central.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_bytes);

        offset = offset
            .checked_add(u32::try_from(local.len()).expect("local len u32"))
            .and_then(|v| v.checked_add(len))
            .expect("zip offset overflow");
    }

    let cd_size = u32::try_from(central.len()).expect("cd size u32");
    let count = u16::try_from(entries.len()).expect("entry count u16");
    file.write_all(&central).expect("write central directory");

    let mut eocd = Vec::with_capacity(22);
    eocd.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    eocd.extend_from_slice(&0u16.to_le_bytes()); // disk num
    eocd.extend_from_slice(&0u16.to_le_bytes()); // cd start disk
    eocd.extend_from_slice(&count.to_le_bytes());
    eocd.extend_from_slice(&count.to_le_bytes());
    eocd.extend_from_slice(&cd_size.to_le_bytes());
    eocd.extend_from_slice(&offset.to_le_bytes());
    eocd.extend_from_slice(&0u16.to_le_bytes()); // comment len
    file.write_all(&eocd).expect("write eocd");
    file.flush().expect("flush zip");
}

fn write_u07_multisheet_xlsx(path: &Path) {
    let root_rels = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#;

    let workbook_xml = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>
    <sheet name="Capa" sheetId="1" r:id="rId1"/>
    <sheet name="Jogadores" sheetId="2" r:id="rId2"/>
    <sheet name="Reserva" sheetId="3" r:id="rId3"/>
  </sheets>
</workbook>"#;

    let workbook_rels = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet2.xml"/>
  <Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet3.xml"/>
  <Relationship Id="rId4" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#;

    let styles_xml = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <numFmts count="1">
    <numFmt numFmtId="164" formatCode="00"/>
  </numFmts>
  <cellStyleXfs count="1">
    <xf numFmtId="0" fontId="0" fillId="0" borderId="0"/>
  </cellStyleXfs>
  <cellXfs count="2">
    <xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/>
    <xf numFmtId="164" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/>
  </cellXfs>
</styleSheet>"#;

    // Sheet 1: empty cover sheet (not usable)
    let sheet1_xml = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData/>
</worksheet>"#;

    // Sheet 2: Jogadores — 2 rows with same size label "M" in different groups (Jogador qty 1, Goleiro qty 2)
    // and Excel zero-padded format "00" on numeric 7 -> "07".
    let sheet2_xml = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1" t="inlineStr"><is><t>Vestimenta</t></is></c>
      <c r="B1" t="inlineStr"><is><t>Grupo</t></is></c>
      <c r="C1" t="inlineStr"><is><t>Tamanho</t></is></c>
      <c r="D1" t="inlineStr"><is><t>Qtd.</t></is></c>
      <c r="E1" t="inlineStr"><is><t>N&#186;</t></is></c>
    </row>
    <row r="2">
      <c r="A2" t="inlineStr"><is><t>Camisa esportiva</t></is></c>
      <c r="B2" t="inlineStr"><is><t>Jogador</t></is></c>
      <c r="C2" t="inlineStr"><is><t>M</t></is></c>
      <c r="D2"><v>1</v></c>
      <c r="E2" s="1"><v>7</v></c>
    </row>
    <row r="3">
      <c r="A3" t="inlineStr"><is><t>Camisa esportiva</t></is></c>
      <c r="B3" t="inlineStr"><is><t>Goleiro</t></is></c>
      <c r="C3" t="inlineStr"><is><t>M</t></is></c>
      <c r="D3"><v>2</v></c>
      <c r="E3" s="0"><v>1</v></c>
    </row>
  </sheetData>
</worksheet>"#;

    // Sheet 3: Reserva — 1 row without Quantity column (must default to 1 on import)
    let sheet3_xml = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1" t="inlineStr"><is><t>Nome</t></is></c>
      <c r="B1" t="inlineStr"><is><t>Tam.</t></is></c>
    </row>
    <row r="2">
      <c r="A2" t="inlineStr"><is><t>Ana</t></is></c>
      <c r="B2" t="inlineStr"><is><t>P</t></is></c>
    </row>
  </sheetData>
</worksheet>"#;

    write_stored_zip(
        path,
        &[
            ("_rels/.rels", root_rels),
            ("xl/workbook.xml", workbook_xml),
            ("xl/_rels/workbook.xml.rels", workbook_rels),
            ("xl/styles.xml", styles_xml),
            ("xl/worksheets/sheet1.xml", sheet1_xml),
            ("xl/worksheets/sheet2.xml", sheet2_xml),
            ("xl/worksheets/sheet3.xml", sheet3_xml),
        ],
    );
}

fn seed_sports_workspace(dir: &Path, project_name: &str) -> ProjectId {
    let mut store = WorkspaceStore::open(dir).expect("open workspace store");
    let mut catalog = Catalog::empty();
    let sports = catalog.create_section(None, "Esportiva").unwrap();
    let shirt = catalog.create_garment(&sports, "Camisa esportiva").unwrap();
    let _player = catalog
        .create_size_group(&shirt, "Jogador", SizeGroupPreset::Standard)
        .unwrap();
    let _goalie = catalog
        .create_size_group(&shirt, "Goleiro", SizeGroupPreset::Standard)
        .unwrap();
    store.global_mut().save_catalog(&catalog).unwrap();

    let mut draft = ProjectDraft::new(project_name);
    draft.toggle_garment(&catalog, &shirt).unwrap();
    let project = draft.confirm().unwrap();
    let project_id = project.id().clone();
    store.create_project(&project).unwrap();
    project_id
}

#[test]
fn acceptance_g_csv_import_preserves_leading_zero_persists_sqlite_and_unlocks_prj03() {
    let temp = TempDir::new("acceptance-g");
    let project_id = seed_sports_workspace(temp.path(), "Copa Série G");
    let csv_path = temp.file("elenco.csv");
    fs::write(
        &csv_path,
        "\u{feff}Jogador;Nº;Tam.;Qtd.;Obs.\n\"Gabriel\";10;M;2;Gola V\nLucas;07;G;1;\nRafael;9;GG;3;Capitão\n",
    )
    .expect("write csv fixture");

    let harness = WindowHarness::open_sqlite(temp.path());
    let bridge = harness.window.global::<AppBridge>();

    // Open project -> starts on Stage 1 Demand with stages 2–4 locked (PRJ-03).
    bridge.invoke_request_open_project(project_id.as_str().into());
    harness.wait_idle();
    assert_eq!(bridge.get_active_utility(), UtilityView::None);
    assert_eq!(bridge.get_active_stage(), ActiveStage::Demand);
    assert!(!bridge.get_technical_stages_unlocked());

    // Open Import Wizard from Demand primary action.
    find_by_label(&harness.window, "Importar planilha CSV ou XLSX")
        .mock_single_click(PointerEventButton::Left);
    mock_elapsed_time(Duration::from_millis(16));
    assert!(bridge.get_import_dialog_open());
    assert_eq!(bridge.get_import_step(), 1);
    assert!(!bridge.get_import_has_existing_records());

    // Step 1 -> load CSV file off-UI-thread.
    bridge.invoke_request_import_file_path_edited(csv_path.to_string_lossy().to_string().into());
    bridge.invoke_request_import_load_file();
    harness.wait_idle();

    assert!(bridge.get_import_has_session());
    assert_eq!(bridge.get_import_source_name(), "elenco.csv");
    assert_eq!(bridge.get_import_total_rows(), 3);
    assert_eq!(bridge.get_import_sample_row_count(), 3);
    // Single-sheet CSV advances directly into Step 2 live mapping over sample.
    assert_eq!(bridge.get_import_step(), 2);

    // Suggested mappings: Jogador->Name(1), Nº->Number(2), Tam.->Size(5), Qtd.->Quantity(7), Obs.->Ignore(0).
    let cols = bridge.get_import_columns();
    assert_eq!(cols.row_count(), 5);
    assert_eq!(cols.row_data(0).unwrap().target_code, 1);
    assert_eq!(cols.row_data(1).unwrap().target_code, 2);
    assert_eq!(cols.row_data(2).unwrap().target_code, 5);
    assert_eq!(cols.row_data(3).unwrap().target_code, 7);
    assert_eq!(cols.row_data(4).unwrap().target_code, 0);

    // Live sample highlights Lucas's "07" in monospace with leading-zero preservation badge.
    let sample = bridge.get_import_sample_rows();
    assert_eq!(sample.row_count(), 3);
    let lucas_row = sample.row_data(1).unwrap();
    let lucas_number = lucas_row.cells.row_data(1).unwrap();
    assert_eq!(lucas_number.text, "07");
    assert!(lucas_number.is_monospace);
    assert_eq!(lucas_number.highlight_kind, 1);
    assert!(lucas_number.badge_text.contains("zero"));

    // Pre-confirmation summary confirms Size mapped, 3 records / 6 units, and leading-zero notice.
    assert!(bridge.get_import_can_confirm());
    assert!(bridge.get_import_size_mapped());
    assert!(bridge.get_import_totals_summary().contains("3 registros"));
    assert!(bridge.get_import_totals_summary().contains("6 unidades"));
    assert!(bridge.get_import_leading_zero_notice().contains("07"));

    // Confirm import -> closes modal, updates stats, unlocks PRJ-03 stages 2–4, persists in SQLite.
    bridge.invoke_request_import_confirm();
    harness.wait_idle();

    assert!(!bridge.get_import_dialog_open());
    assert!(bridge.get_technical_stages_unlocked());
    assert!(
        bridge
            .get_active_project_stats_label()
            .contains("3 registros")
    );
    assert!(
        bridge
            .get_active_project_stats_label()
            .contains("6 unidades")
    );
    assert!(
        bridge
            .get_active_project_import_banner()
            .contains("3 registros")
    );

    // Verify real SQLite persistence across reopen (preserving "07" verbatim).
    drop(harness);
    let store = WorkspaceStore::open(temp.path()).expect("reopen workspace store");
    let (reloaded, _) = store.open_project(&project_id).expect("reopen project");
    assert_eq!(reloaded.record_count(), 3);
    assert_eq!(reloaded.total_units(), 6);
    assert_eq!(reloaded.records()[1].name.as_deref(), Some("Lucas"));
    assert_eq!(reloaded.records()[1].number.as_deref(), Some("07"));
}

#[test]
fn u07_multisheet_xlsx_sheet_switching_contextual_demand_and_conflict_policies() {
    let temp = TempDir::new("u07-xlsx");
    let project_id = seed_sports_workspace(temp.path(), "Lote U07");
    let xlsx_path = temp.file("pedido_u07.xlsx");
    write_u07_multisheet_xlsx(&xlsx_path);

    let harness = WindowHarness::open_sqlite(temp.path());
    let bridge = harness.window.global::<AppBridge>();

    bridge.invoke_request_open_project(project_id.as_str().into());
    harness.wait_idle();
    bridge.invoke_request_open_import_dialog();
    bridge.invoke_request_import_file_path_edited(xlsx_path.to_string_lossy().to_string().into());
    bridge.invoke_request_import_load_file();
    harness.wait_idle();

    // Multi-sheet XLSX auto-selects first usable sheet ("Jogadores", index 1), keeping "Capa" blocked.
    let sheets = bridge.get_import_sheets();
    assert_eq!(sheets.row_count(), 3);
    assert!(!sheets.row_data(0).unwrap().usable);
    assert!(sheets.row_data(1).unwrap().usable);
    assert!(sheets.row_data(1).unwrap().selected);
    assert!(sheets.row_data(2).unwrap().usable);

    // Clicking unusable empty sheet "Capa" must explain the block without discarding the active sheet.
    bridge.invoke_request_import_select_sheet(0);
    harness.wait_idle();
    assert!(!bridge.get_import_error().is_empty());
    assert!(bridge.get_import_sheets().row_data(1).unwrap().selected);

    // Switching to "Reserva" updates live sample and warns default quantity = 1 when no Qtd column exists.
    bridge.invoke_request_import_select_sheet(2);
    harness.wait_idle();
    assert_eq!(bridge.get_import_total_rows(), 1);
    assert_eq!(
        bridge
            .get_import_sample_rows()
            .row_data(0)
            .unwrap()
            .cells
            .row_data(0)
            .unwrap()
            .text,
        "Ana"
    );
    assert!(bridge.get_import_quantity_notice().contains("padrão 1"));

    // Switch back to "Jogadores" and confirm first import (empty project -> no conflict prompt).
    bridge.invoke_request_import_select_sheet(1);
    harness.wait_idle();
    assert!(!bridge.get_import_has_existing_records());
    assert_eq!(bridge.get_import_total_rows(), 2);
    // Excel format "00" preserves "07" on row 0 col 4.
    assert_eq!(
        bridge
            .get_import_sample_rows()
            .row_data(0)
            .unwrap()
            .cells
            .row_data(4)
            .unwrap()
            .text,
        "07"
    );

    bridge.invoke_request_import_confirm();
    harness.wait_idle();

    // U07: 2 contextualized demands for "M" (Jogador qty 1 + Goleiro qty 2) = 3 total units.
    assert!(
        bridge
            .get_active_project_stats_label()
            .contains("2 registros")
    );
    assert!(
        bridge
            .get_active_project_stats_label()
            .contains("3 unidades")
    );
    let demand = bridge.get_active_project_demand_rows();
    assert_eq!(demand.row_count(), 2);
    assert_eq!(demand.row_data(0).unwrap().group_label, "Jogador");
    assert_eq!(demand.row_data(0).unwrap().size_label, "M");
    assert!(
        demand
            .row_data(0)
            .unwrap()
            .stats_label
            .contains("1 unidade")
    );
    assert_eq!(demand.row_data(1).unwrap().group_label, "Goleiro");
    assert_eq!(demand.row_data(1).unwrap().size_label, "M");
    assert!(
        demand
            .row_data(1)
            .unwrap()
            .stats_label
            .contains("2 unidades")
    );

    // Reopen Import Wizard on project with existing records -> progressive disclosure shows Append/Replace.
    bridge.invoke_request_open_import_dialog();
    assert!(bridge.get_import_has_existing_records());
    assert_eq!(bridge.get_import_existing_record_count(), 2);
    assert_eq!(bridge.get_import_conflict_policy(), 0); // Append default

    bridge.invoke_request_import_file_path_edited(xlsx_path.to_string_lossy().to_string().into());
    bridge.invoke_request_import_load_file();
    harness.wait_idle();
    bridge.invoke_request_import_select_sheet(2); // Reserva (1 row: Ana / P)
    harness.wait_idle();

    // Cancel keeps existing 2 records / 3 units intact with zero side effects.
    bridge.invoke_request_close_import_dialog();
    harness.wait_idle();
    assert!(!bridge.get_import_dialog_open());
    assert!(
        bridge
            .get_active_project_stats_label()
            .contains("2 registros")
    );
    assert!(
        bridge
            .get_active_project_stats_label()
            .contains("3 unidades")
    );

    // Reopen, load Reserva, confirm Append (default 0) -> 3 records / 4 units.
    bridge.invoke_request_open_import_dialog();
    bridge.invoke_request_import_file_path_edited(xlsx_path.to_string_lossy().to_string().into());
    bridge.invoke_request_import_load_file();
    harness.wait_idle();
    bridge.invoke_request_import_select_sheet(2);
    harness.wait_idle();
    bridge.invoke_request_import_confirm();
    harness.wait_idle();
    assert!(
        bridge
            .get_active_project_stats_label()
            .contains("3 registros")
    );
    assert!(
        bridge
            .get_active_project_stats_label()
            .contains("4 unidades")
    );

    // Reopen, load Reserva, explicitly choose Replace (1) -> swaps list to 1 record / 1 unit.
    bridge.invoke_request_open_import_dialog();
    assert_eq!(bridge.get_import_existing_record_count(), 3);
    bridge.invoke_request_import_file_path_edited(xlsx_path.to_string_lossy().to_string().into());
    bridge.invoke_request_import_load_file();
    harness.wait_idle();
    bridge.invoke_request_import_select_sheet(2);
    harness.wait_idle();
    bridge.invoke_request_import_set_conflict_policy(1);
    assert_eq!(bridge.get_import_conflict_policy(), 1);
    bridge.invoke_request_import_confirm();
    harness.wait_idle();
    assert!(
        bridge
            .get_active_project_stats_label()
            .contains("1 registro")
    );
    assert!(
        bridge
            .get_active_project_stats_label()
            .contains("1 unidade")
    );
}

#[test]
fn imp02_exclusive_target_move_confirmation_and_missing_size_blocks_confirm_with_reason() {
    let temp = TempDir::new("imp02-mapping");
    let project_id = seed_sports_workspace(temp.path(), "Mapeamento IMP-02");
    let csv_path = temp.file("custom_headers.csv");
    fs::write(
        &csv_path,
        "Atleta,Apelido,Medida,Extra\nJoao,Jao,M,foo\nMaria,Mari,G,bar\n",
    )
    .expect("write csv");

    let harness = WindowHarness::open_sqlite(temp.path());
    let bridge = harness.window.global::<AppBridge>();
    bridge.invoke_request_open_project(project_id.as_str().into());
    harness.wait_idle();

    bridge.invoke_request_open_import_dialog();
    bridge.invoke_request_import_file_path_edited(csv_path.to_string_lossy().to_string().into());
    bridge.invoke_request_import_load_file();
    harness.wait_idle();

    // Column 0 ("Atleta") auto-mapped to Name (1), Column 2 ("Medida") auto-mapped to Size (5).
    assert_eq!(
        bridge.get_import_columns().row_data(0).unwrap().target_code,
        1
    );
    assert_eq!(
        bridge.get_import_columns().row_data(2).unwrap().target_code,
        5
    );
    assert!(bridge.get_import_can_confirm());

    // Open picker for Column 1 ("Apelido") and try to assign occupied target Name (1).
    bridge.invoke_request_import_open_column_picker(1);
    assert_eq!(bridge.get_import_editing_column(), 1);
    let opts = bridge.get_import_target_options();
    assert!(
        opts.row_data(1)
            .unwrap()
            .occupied_by_label
            .contains("Atleta")
    );

    bridge.invoke_request_import_choose_target(1);
    // Must prompt explicit move confirmation instead of silently reassigning.
    assert!(bridge.get_import_target_conflict_open());
    assert!(
        bridge
            .get_import_target_conflict_message()
            .contains("Atleta")
    );
    assert!(
        bridge
            .get_import_target_conflict_message()
            .contains("Apelido")
    );

    // Canceling move preserves original mapping.
    bridge.invoke_request_import_cancel_move_target();
    assert!(!bridge.get_import_target_conflict_open());
    assert_eq!(
        bridge.get_import_columns().row_data(0).unwrap().target_code,
        1
    );
    assert_eq!(
        bridge.get_import_columns().row_data(1).unwrap().target_code,
        0
    );

    // Repeating and confirming move transfers Name atomically from Col 0 -> Col 1 (Col 0 becomes Ignore).
    bridge.invoke_request_import_choose_target(1);
    assert!(bridge.get_import_target_conflict_open());
    bridge.invoke_request_import_confirm_move_target();
    harness.wait_idle();
    assert!(!bridge.get_import_target_conflict_open());
    assert_eq!(
        bridge.get_import_columns().row_data(0).unwrap().target_code,
        0
    );
    assert_eq!(
        bridge.get_import_columns().row_data(1).unwrap().target_code,
        1
    );

    // Setting Size column (2) to Ignore (0) blocks confirmation with an explicit IMP-02 explanation.
    bridge.invoke_request_import_open_column_picker(2);
    bridge.invoke_request_import_choose_target(0);
    harness.wait_idle();
    assert!(!bridge.get_import_size_mapped());
    assert!(!bridge.get_import_can_confirm());
    assert!(
        bridge
            .get_import_confirm_blocked_reason()
            .contains("Tamanho")
    );

    // Attempting to confirm while blocked must not close dialog nor mutate project, and surfaces error.
    bridge.invoke_request_import_confirm();
    harness.wait_idle();
    assert!(bridge.get_import_dialog_open());
    assert!(!bridge.get_import_error().is_empty());
    assert!(
        bridge
            .get_active_project_stats_label()
            .contains("0 registros")
    );
}

#[test]
fn imp03_mapped_quantity_blank_or_invalid_highlights_review_never_silent_one_and_d06_containment() {
    let temp = TempDir::new("imp03-qty-d06");
    let mut store = WorkspaceStore::open(temp.path()).unwrap();
    let mut catalog = Catalog::empty();
    let sports = catalog.create_section(None, "Esportiva").unwrap();
    let casual = catalog.create_section(None, "Casual").unwrap();
    // Homonymous garments "Camisa" in two branches (must NOT be guessed under D06).
    let _g1 = catalog.create_garment(&sports, "Camisa").unwrap();
    let _g2 = catalog.create_garment(&casual, "Camisa").unwrap();
    store.global_mut().save_catalog(&catalog).unwrap();
    let project = ProjectDraft::new("Teste Qtd e D06").confirm().unwrap();
    let project_id = project.id().clone();
    store.create_project(&project).unwrap();
    drop(store);

    let csv_path = temp.file("revisao.csv");
    fs::write(
        &csv_path,
        "Vestimenta,Tamanho,Quantidade\nCamisa,M,\nCamisa,G,0\nCamisa,GG,abc\nCamisa,P,2\n",
    )
    .expect("write csv");

    let harness = WindowHarness::open_sqlite(temp.path());
    let bridge = harness.window.global::<AppBridge>();
    bridge.invoke_request_open_project(project_id.as_str().into());
    harness.wait_idle();

    bridge.invoke_request_open_import_dialog();
    bridge.invoke_request_import_file_path_edited(csv_path.to_string_lossy().to_string().into());
    bridge.invoke_request_import_load_file();
    harness.wait_idle();

    // Mapped Quantity column with blank, 0, and "abc" MUST be flagged for review and NEVER display "1".
    assert!(bridge.get_import_quantity_has_warning());
    assert!(bridge.get_import_quantity_notice().contains("3"));
    assert!(bridge.get_import_quantity_notice().contains("revisão"));
    // Valid units sum is 2 (from row 4), NOT 5!
    assert!(bridge.get_import_totals_summary().contains("4 registros"));
    assert!(bridge.get_import_totals_summary().contains("2 unidades"));

    let sample = bridge.get_import_sample_rows();
    for bad_row_idx in 0..3 {
        let cell = sample
            .row_data(bad_row_idx)
            .unwrap()
            .cells
            .row_data(2)
            .unwrap();
        assert_eq!(
            cell.highlight_kind, 2,
            "invalid/blank quantity row {bad_row_idx} must highlight as warning"
        );
        assert!(cell.badge_text.contains("Revisão"));
        assert_ne!(cell.text, "1", "must never substitute silent 1");
    }
    let good_cell = sample.row_data(3).unwrap().cells.row_data(2).unwrap();
    assert_eq!(good_cell.text, "2");
    assert_eq!(good_cell.highlight_kind, 0);

    // Homonymous garment "Camisa" triggers explicit LIS-02 / D06 warning without guessing.
    assert!(bridge.get_import_context_warning().contains("associação"));

    // Confirm import -> persisted records have None quantity on the 3 invalid rows and unresolved garment.
    bridge.invoke_request_import_confirm();
    harness.wait_idle();
    assert_eq!(bridge.get_active_project_review_count(), 4);
    assert_eq!(bridge.get_active_project_unresolved_buckets_count(), 1);
    assert!(
        bridge
            .get_active_project_stats_label()
            .contains("4 registros")
    );
    assert!(
        bridge
            .get_active_project_stats_label()
            .contains("2 unidades")
    );

    // Verify D06 containment: no IMP-04 UI controls exist in import_wizard_dialog.slint.
    let slint_source = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/views/import_wizard_dialog.slint"),
    )
    .expect("read import_wizard_dialog.slint");
    let lower = slint_source.to_lowercase();
    assert!(!lower.contains("duplicados suspeitos"));
    assert!(!lower.contains("reutilizar mapeamento"));
    assert!(!lower.contains("mapeamento do cliente"));
}

#[test]
fn imp01_unreadable_unsupported_malformed_and_symlink_files_fail_cleanly_preserving_project() {
    let temp = TempDir::new("imp01-errors");
    let project_id = seed_sports_workspace(temp.path(), "Erros IMP-01");

    let unsupported = temp.file("nota.txt");
    fs::write(&unsupported, "Nome;Tamanho\nAna;M\n").unwrap();

    let malformed_csv = temp.file("quebrado.csv");
    fs::write(&malformed_csv, "Nome;Tamanho\n\"Ana;M\n").unwrap();

    let header_only_csv = temp.file("vazio.csv");
    fs::write(&header_only_csv, "Nome;Tamanho\n").unwrap();

    let bad_xlsx = temp.file("corrompido.xlsx");
    fs::write(&bad_xlsx, b"not-a-zip-archive").unwrap();

    let harness = WindowHarness::open_sqlite(temp.path());
    let bridge = harness.window.global::<AppBridge>();
    bridge.invoke_request_open_project(project_id.as_str().into());
    harness.wait_idle();
    bridge.invoke_request_open_import_dialog();

    for (label, path, expected_hint) in [
        ("missing", temp.file("inexistente.csv"), "encontrado"),
        ("unsupported", unsupported, "CSV"),
        ("malformed", malformed_csv, "aspas"),
        ("header-only", header_only_csv, "linha"),
        ("bad-xlsx", bad_xlsx, "XLSX"),
    ] {
        bridge.invoke_request_import_file_path_edited(path.to_string_lossy().to_string().into());
        bridge.invoke_request_import_load_file();
        harness.wait_idle();
        assert!(
            !bridge.get_import_has_session(),
            "{label}: must not establish import session"
        );
        let err = bridge.get_import_error().to_lowercase();
        assert!(
            !err.is_empty() && err.contains(&expected_hint.to_lowercase()),
            "{label}: expected error containing {expected_hint:?}, got {err:?}"
        );
    }

    #[cfg(unix)]
    {
        let real_csv = temp.file("real.csv");
        fs::write(&real_csv, "Nome;Tamanho\nAna;M\n").unwrap();
        let link_csv = temp.file("atalho.csv");
        std::os::unix::fs::symlink(&real_csv, &link_csv).expect("create symlink");
        bridge
            .invoke_request_import_file_path_edited(link_csv.to_string_lossy().to_string().into());
        bridge.invoke_request_import_load_file();
        harness.wait_idle();
        assert!(!bridge.get_import_has_session());
        assert!(bridge.get_import_error().to_lowercase().contains("atalho"));
    }

    // After failures, user can immediately pick a valid CSV and load cleanly.
    let valid_csv = temp.file("ok.csv");
    fs::write(&valid_csv, "Nome;Tamanho\nAna;M\n").unwrap();
    bridge.invoke_request_import_file_path_edited(valid_csv.to_string_lossy().to_string().into());
    bridge.invoke_request_import_load_file();
    harness.wait_idle();
    assert!(bridge.get_import_has_session());
    assert!(bridge.get_import_error().is_empty());
    assert_eq!(bridge.get_import_total_rows(), 1);
}

#[test]
fn large_spreadsheet_caps_ui_sample_at_50_rows_while_computing_full_totals_and_keyboard_modal_trap()
{
    let temp = TempDir::new("large-sample-kbd");
    let project_id = seed_sports_workspace(temp.path(), "Planilha Grande");
    let csv_path = temp.file("lote_150.csv");
    let mut csv = String::from("Jogador;Nº;Tam.;Qtd.\n");
    for idx in 1..=150u64 {
        csv.push_str(&format!("Atleta {idx};{:02};M;2\n", idx % 100));
    }
    fs::write(&csv_path, &csv).unwrap();

    let harness = WindowHarness::open_sqlite(temp.path());
    let bridge = harness.window.global::<AppBridge>();
    bridge.invoke_request_open_project(project_id.as_str().into());
    harness.wait_idle();

    bridge.invoke_request_open_import_dialog();
    bridge.invoke_request_import_file_path_edited(csv_path.to_string_lossy().to_string().into());
    bridge.invoke_request_import_load_file();
    harness.wait_idle();

    // Sample rendered in UI is capped at 50 rows, while pre-check computes exact 150 rows / 300 units.
    assert_eq!(bridge.get_import_total_rows(), 150);
    assert_eq!(bridge.get_import_sample_row_count(), 50);
    assert_eq!(bridge.get_import_sample_rows().row_count(), 50);
    assert!(bridge.get_import_sample_caption().contains("50"));
    assert!(bridge.get_import_sample_caption().contains("150"));
    assert!(bridge.get_import_totals_summary().contains("150 registros"));
    assert!(bridge.get_import_totals_summary().contains("300 unidades"));

    // Keyboard safety: global Ctrl+1..4 must be blocked while ImportWizardDialog is open.
    send_ctrl_key(&harness.window, "2");
    assert!(bridge.get_stage_notice_message().is_empty());
    assert!(bridge.get_import_dialog_open());

    // Opening column picker then pressing Esc closes picker first without closing the wizard.
    bridge.invoke_request_import_open_column_picker(0);
    assert_eq!(bridge.get_import_editing_column(), 0);
    send_key(&harness.window, Key::Escape);
    assert_eq!(bridge.get_import_editing_column(), -1);
    assert!(bridge.get_import_dialog_open());

    // Tab / Shift+Tab stay trapped inside the modal without leaking to background controls.
    for _ in 0..8 {
        send_key(&harness.window, Key::Tab);
    }
    send_shift_tab(&harness.window);
    assert!(bridge.get_import_dialog_open());

    // Second Esc closes the wizard cleanly without mutating the project.
    send_key(&harness.window, Key::Escape);
    harness.wait_idle();
    assert!(!bridge.get_import_dialog_open());
    assert!(
        bridge
            .get_active_project_stats_label()
            .contains("0 registros")
    );
}

#[test]
fn spreadsheet_parsing_and_commit_run_strictly_off_ui_thread_with_stale_response_and_panic_guards()
{
    struct SpyPort {
        inner: SqliteWorkspacePort,
        ui_thread: ThreadId,
        saw_off_thread_load: Arc<AtomicBool>,
        saw_off_thread_commit: Arc<AtomicBool>,
        gate: Arc<(Mutex<bool>, Condvar)>,
        block_next_load: Arc<AtomicBool>,
        panic_next_load: Arc<AtomicBool>,
    }

    impl WorkspacePersistencePort for SpyPort {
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
        fn load_catalog(&mut self) -> Result<Catalog, String> {
            assert_ne!(
                thread::current().id(),
                self.ui_thread,
                "catalog loading for import must never execute on the UI thread (§7.3)"
            );
            self.inner.load_catalog()
        }
        fn load_spreadsheet_file(&mut self, path: &Path) -> Result<ImportSession, String> {
            assert_ne!(
                thread::current().id(),
                self.ui_thread,
                "spreadsheet file loading must never execute on the UI thread (§7.3)"
            );
            self.saw_off_thread_load.store(true, Ordering::SeqCst);
            if self.panic_next_load.swap(false, Ordering::SeqCst) {
                panic!("simulated worker panic during spreadsheet parse");
            }
            if self.block_next_load.swap(false, Ordering::SeqCst) {
                let (lock, cvar) = &*self.gate;
                let mut open = lock.lock().unwrap();
                while !*open {
                    open = cvar.wait(open).unwrap();
                }
            }
            self.inner.load_spreadsheet_file(path)
        }
        fn commit_project_import(
            &mut self,
            project_id: &ProjectId,
            session: &ImportSession,
            policy: Option<ImportConflictPolicy>,
            query: &str,
        ) -> Result<(OpenedProjectBundle, ImportOutcome, WorkspaceSnapshot), ImportCommitFailure>
        {
            assert_ne!(
                thread::current().id(),
                self.ui_thread,
                "import commit must never execute on the UI thread (§7.3)"
            );
            self.saw_off_thread_commit.store(true, Ordering::SeqCst);
            self.inner
                .commit_project_import(project_id, session, policy, query)
        }
    }

    let temp = TempDir::new("off-thread");
    let project_id = seed_sports_workspace(temp.path(), "Off-Thread UI-05");
    let csv_path = temp.file("ok.csv");
    fs::write(&csv_path, "Nome;Tamanho\nAna;M\n").unwrap();

    let saw_load = Arc::new(AtomicBool::new(false));
    let saw_commit = Arc::new(AtomicBool::new(false));
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let block_next_load = Arc::new(AtomicBool::new(true));
    let panic_next_load = Arc::new(AtomicBool::new(false));

    let spy = SpyPort {
        inner: SqliteWorkspacePort::open_at(temp.path().to_path_buf()).unwrap(),
        ui_thread: thread::current().id(),
        saw_off_thread_load: Arc::clone(&saw_load),
        saw_off_thread_commit: Arc::clone(&saw_commit),
        gate: Arc::clone(&gate),
        block_next_load: Arc::clone(&block_next_load),
        panic_next_load: Arc::clone(&panic_next_load),
    };

    let harness = WindowHarness::open_with_port(Box::new(spy), true);
    let bridge = harness.window.global::<AppBridge>();
    bridge.invoke_request_open_project(project_id.as_str().into());
    harness.wait_idle();

    // Start slow load, then cancel modal before it finishes -> late response must be discarded!
    bridge.invoke_request_open_import_dialog();
    bridge.invoke_request_import_file_path_edited(csv_path.to_string_lossy().to_string().into());
    bridge.invoke_request_import_load_file();
    assert!(bridge.get_import_busy());
    bridge.invoke_request_close_import_dialog();
    assert!(!bridge.get_import_dialog_open());
    {
        let (lock, cvar) = &*gate;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
    }
    harness.wait_idle();
    assert!(!bridge.get_import_dialog_open());
    assert!(!bridge.get_import_has_session());
    assert!(saw_load.load(Ordering::SeqCst));

    // Worker panic isolation: catch_unwind must recover cleanly and clear import_busy.
    panic_next_load.store(true, Ordering::SeqCst);
    bridge.invoke_request_open_import_dialog();
    bridge.invoke_request_import_file_path_edited(csv_path.to_string_lossy().to_string().into());
    bridge.invoke_request_import_load_file();
    harness.wait_idle();
    assert!(!bridge.get_import_busy());
    assert!(!bridge.get_import_error().is_empty());

    // Subsequent normal load + commit succeeds off-UI-thread.
    bridge.invoke_request_import_load_file();
    harness.wait_idle();
    assert!(bridge.get_import_has_session());
    bridge.invoke_request_import_confirm();
    harness.wait_idle();
    assert!(saw_commit.load(Ordering::SeqCst));
    assert!(bridge.get_technical_stages_unlocked());
}

#[test]
fn review_regressions_c1_commit_guard_existing_records_recovery_and_active_project_delete() {
    struct CommitBlockingPort {
        inner: SqliteWorkspacePort,
        commit_gate: Arc<(Mutex<bool>, Condvar)>,
        block_next_commit: Arc<AtomicBool>,
        inject_existing_conflict_once: Arc<AtomicBool>,
    }

    impl WorkspacePersistencePort for CommitBlockingPort {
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
        fn load_catalog(&mut self) -> Result<Catalog, String> {
            self.inner.load_catalog()
        }
        fn load_spreadsheet_file(&mut self, path: &Path) -> Result<ImportSession, String> {
            self.inner.load_spreadsheet_file(path)
        }
        fn commit_project_import(
            &mut self,
            project_id: &ProjectId,
            session: &ImportSession,
            policy: Option<ImportConflictPolicy>,
            query: &str,
        ) -> Result<(OpenedProjectBundle, ImportOutcome, WorkspaceSnapshot), ImportCommitFailure>
        {
            if self
                .inject_existing_conflict_once
                .swap(false, Ordering::SeqCst)
            {
                // Simulate SQLite reporting existing records while UI cache still showed 0 (C1.3).
                return Err(ImportCommitFailure {
                    message: "O projeto já possui registros. Escolha explicitamente entre Acrescentar ou Substituir antes de confirmar (IMP-03)."
                        .to_string(),
                    refreshed_record_count: Some(4),
                });
            }
            if self.block_next_commit.swap(false, Ordering::SeqCst) {
                let (lock, cvar) = &*self.commit_gate;
                let mut open = lock.lock().unwrap();
                while !*open {
                    open = cvar.wait(open).unwrap();
                }
            }
            self.inner
                .commit_project_import(project_id, session, policy, query)
        }
    }

    let temp = TempDir::new("c1-commit-guard");
    let project_id = seed_sports_workspace(temp.path(), "Projeto C1");
    let csv_path = temp.file("elenco.csv");
    fs::write(&csv_path, "Jogador;Tamanho\nAna;M\n").unwrap();

    let commit_gate = Arc::new((Mutex::new(false), Condvar::new()));
    let block_next_commit = Arc::new(AtomicBool::new(false));
    let inject_conflict = Arc::new(AtomicBool::new(true));

    let port = CommitBlockingPort {
        inner: SqliteWorkspacePort::open_at(temp.path().to_path_buf()).unwrap(),
        commit_gate: Arc::clone(&commit_gate),
        block_next_commit: Arc::clone(&block_next_commit),
        inject_existing_conflict_once: Arc::clone(&inject_conflict),
    };

    let harness = WindowHarness::open_with_port(Box::new(port), true);
    let bridge = harness.window.global::<AppBridge>();
    bridge.invoke_request_open_project(project_id.as_str().into());
    harness.wait_idle();

    bridge.invoke_request_open_import_dialog();
    bridge.set_import_file_path(csv_path.to_string_lossy().to_string().into());
    bridge.invoke_request_import_load_file();
    harness.wait_idle();
    assert!(!bridge.get_import_has_existing_records());

    // C1.3: ExistingRecordsRequireDecision refreshes count and reveals Append/Replace immediately.
    bridge.invoke_request_import_confirm();
    harness.wait_idle();
    assert!(bridge.get_import_dialog_open());
    assert!(!bridge.get_import_committing());
    assert!(bridge.get_import_has_existing_records());
    assert_eq!(bridge.get_import_existing_record_count(), 4);
    assert!(bridge.get_import_error().contains("Acrescentar"));

    // C1.1: While a SQLite commit is in flight, Cancel / Close / Escape MUST NOT close the modal
    // silently while persistence runs — they must keep the modal open with clear explanation.
    block_next_commit.store(true, Ordering::SeqCst);
    bridge.invoke_request_import_confirm();
    assert!(bridge.get_import_committing());

    bridge.invoke_request_close_import_dialog();
    assert!(
        bridge.get_import_dialog_open(),
        "cancel/close during active SQLite commit must not silently close the modal (C1)"
    );
    assert!(bridge.get_import_error().contains("Salvando importação"));

    send_key(&harness.window, Key::Escape);
    assert!(
        bridge.get_import_dialog_open(),
        "Escape during active SQLite commit must keep modal open until commit finishes (C1)"
    );

    {
        let (lock, cvar) = &*commit_gate;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
    }
    harness.wait_idle();
    assert!(!bridge.get_import_dialog_open());
    assert!(!bridge.get_import_committing());
    assert!(
        bridge
            .get_active_project_stats_label()
            .contains("1 registro")
    );

    // M3: Deleting the active project while ImportWizardDialog is open closes the wizard cleanly
    // and discards the session.
    bridge.invoke_request_open_import_dialog();
    bridge.set_import_file_path(csv_path.to_string_lossy().to_string().into());
    bridge.invoke_request_import_load_file();
    harness.wait_idle();
    assert!(bridge.get_import_dialog_open());
    bridge
        .invoke_request_open_delete_project_dialog(project_id.as_str().into(), "Projeto C1".into());
    // Notice any_modal_open blocks stacking another modal over open ImportWizardDialog.
    assert!(!bridge.get_delete_project_dialog_open());
    bridge.invoke_request_close_import_dialog();
    harness.wait_idle();
    assert!(!bridge.get_import_dialog_open());
}

#[test]
fn review_regressions_a1_a2_m2_focus_recovery_airtight_tab_trap_and_zero_silent_buttons() {
    let temp = TempDir::new("a1-a2-m2-focus");
    let project_id = seed_sports_workspace(temp.path(), "Foco A1 A2");
    let csv_path = temp.file("foco.csv");
    fs::write(&csv_path, "Jogador;Apelido;Tamanho\nGabriel;Gabi;M\n").unwrap();

    let harness = WindowHarness::open_sqlite(temp.path());
    let bridge = harness.window.global::<AppBridge>();
    bridge.invoke_request_open_project(project_id.as_str().into());
    harness.wait_idle();

    bridge.invoke_request_open_import_dialog();
    mock_elapsed_time(Duration::from_millis(16));
    assert!(bridge.get_import_dialog_open());

    // M2: Clicking blocked "Avançar para mapeamento ›" before loading a file must explain the block.
    find_by_label(
        &harness.window,
        "Avançar para o passo 2 de mapeamento de colunas",
    )
    .mock_single_click(PointerEventButton::Left);
    assert!(
        bridge.get_import_error().contains("Carregue uma planilha"),
        "blocked Step 1 advance button must never be silent (M2), got {:?}",
        bridge.get_import_error()
    );

    // A2: Clicking primary-footer-btn above left focus on `primary-footer-btn`.
    // Tab wraps straight to `header-close`, Shift+Tab wraps straight back to `primary-footer-btn`
    // (never escaping into TopBar/SideRail behind the modal), and Tab returns to `header-close`.
    send_key(&harness.window, Key::Tab); // wraps primary-footer-btn -> header-close
    send_shift_tab(&harness.window); // wraps header-close -> primary-footer-btn
    send_key(&harness.window, Key::Tab); // wraps primary-footer-btn -> header-close
    assert!(bridge.get_import_dialog_open());
    // Pressing Return on trapped header-close closes the dialog without triggering background controls.
    send_key(&harness.window, Key::Return);
    harness.wait_idle();
    assert!(!bridge.get_import_dialog_open());
    assert_eq!(bridge.get_active_utility(), UtilityView::None);

    // A1: Reopen, click Carregar arquivo (unmounts Step 1 -> mounts Step 2), open column picker,
    // trigger occupied target conflict (unmounts picker -> mounts conflict banner), cancel conflict
    // (unmounts conflict -> restores modal focus), then test Trocar arquivo -> Esc MUST work after every step!
    bridge.invoke_request_open_import_dialog();
    bridge.set_import_file_path(csv_path.to_string_lossy().to_string().into());
    find_by_label(&harness.window, "Carregar planilha informada")
        .mock_single_click(PointerEventButton::Left);
    harness.wait_idle();
    assert_eq!(bridge.get_import_step(), 2);

    // Click column header button for "Apelido" (col 1) -> picker opens -> click occupied target "Nome"
    // -> conflict banner replaces picker -> click "Cancelar" on conflict -> Esc must still close picker!
    find_by_label(&harness.window, "Mapear coluna Apelido: atual Ignorar")
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(bridge.get_import_editing_column(), 1);
    find_by_label(&harness.window, "Destino Nome (já em Jogador)")
        .mock_single_click(PointerEventButton::Left);
    assert!(bridge.get_import_target_conflict_open());
    find_by_label(&harness.window, "Cancelar movimentação de destino")
        .mock_single_click(PointerEventButton::Left);
    assert!(!bridge.get_import_target_conflict_open());
    assert_eq!(bridge.get_import_editing_column(), 1);

    // Escape MUST still be delivered (focus was never lost to None when conflict unmounted!).
    send_key(&harness.window, Key::Escape);
    assert_eq!(
        bridge.get_import_editing_column(),
        -1,
        "Esc must close picker immediately after conflict banner unmounts (A1)"
    );
    assert!(bridge.get_import_dialog_open());

    // Click "Trocar arquivo" (Step 2 -> Step 1, unmounts Step 2 button) -> Esc MUST still close wizard!
    find_by_label(
        &harness.window,
        "Voltar ao passo 1 para escolher outro arquivo",
    )
    .mock_single_click(PointerEventButton::Left);
    assert_eq!(bridge.get_import_step(), 1);
    send_key(&harness.window, Key::Escape);
    harness.wait_idle();
    assert!(
        !bridge.get_import_dialog_open(),
        "Esc must close wizard immediately after Step 2 -> Step 1 transition unmounts focused button (A1)"
    );
}

#[test]
fn review_regressions_a3_m1_m4_b3_security_bidi_cells_demand_review_and_prj03_shortcut() {
    let temp = TempDir::new("a3-m1-m4-b3");
    let project_id = seed_sports_workspace(temp.path(), "Regressões M1 M4");

    // A3: directory path, 0-byte CSV, invalid UTF-8 CSV, and Unix .xlsx symlink all rejected cleanly.
    let empty_csv = temp.file("zero.csv");
    fs::write(&empty_csv, b"").unwrap();
    let bad_utf8_csv = temp.file("latin1.csv");
    fs::write(&bad_utf8_csv, b"Nome;Tamanho\nJo\xe3o;M\n").unwrap();
    let real_xlsx = temp.file("real.xlsx");
    write_u07_multisheet_xlsx(&real_xlsx);

    let harness = WindowHarness::open_sqlite(temp.path());
    let bridge = harness.window.global::<AppBridge>();
    bridge.invoke_request_open_project(project_id.as_str().into());
    harness.wait_idle();
    bridge.invoke_request_open_import_dialog();

    for (label, path, hint) in [
        ("directory", temp.path().to_path_buf(), "regular"),
        ("empty-csv", empty_csv, "vazio"),
        ("invalid-utf8", bad_utf8_csv, "utf-8"),
    ] {
        bridge.set_import_file_path(path.to_string_lossy().to_string().into());
        bridge.invoke_request_import_load_file();
        harness.wait_idle();
        assert!(!bridge.get_import_has_session(), "{label}");
        assert!(
            bridge.get_import_error().to_lowercase().contains(hint),
            "{label}: expected hint {hint:?}, got {:?}",
            bridge.get_import_error()
        );
    }

    #[cfg(unix)]
    {
        let link_xlsx = temp.file("atalho.xlsx");
        std::os::unix::fs::symlink(&real_xlsx, &link_xlsx).expect("create xlsx symlink");
        bridge.set_import_file_path(link_xlsx.to_string_lossy().to_string().into());
        bridge.invoke_request_import_load_file();
        harness.wait_idle();
        assert!(!bridge.get_import_has_session());
        assert!(bridge.get_import_error().to_lowercase().contains("atalho"));
    }

    // M1: hidden Bidi char in Quantity ("2\u{200e}") must highlight [Revisão] in sample table
    // matching grade-core, and "07\u{200e}" must NOT show false [zero mantido].
    let bidi_csv = temp.file("bidi.csv");
    fs::write(
        &bidi_csv,
        "Vestimenta;Grupo;Tamanho;Qtd.;Nº\nCamisa esportiva;Jogador;XXG;2\u{200e};07\u{200e}\n",
    )
    .unwrap();
    bridge.set_import_file_path(bidi_csv.to_string_lossy().to_string().into());
    bridge.invoke_request_import_load_file();
    harness.wait_idle();
    assert!(bridge.get_import_quantity_has_warning());
    assert!(bridge.get_import_leading_zero_notice().is_empty());
    let sample_row = bridge.get_import_sample_rows().row_data(0).unwrap();
    assert_eq!(sample_row.cells.row_data(3).unwrap().highlight_kind, 2);
    assert_eq!(sample_row.cells.row_data(3).unwrap().badge_text, "Revisão");
    assert_eq!(sample_row.cells.row_data(4).unwrap().highlight_kind, 0);

    // PRJ-03 invariant: Size column mapped with ALL rows blank keeps stages 2-4 locked!
    let blank_size_csv = temp.file("sem_tamanho.csv");
    fs::write(&blank_size_csv, "Nome;Tamanho\nAna;\n").unwrap();
    bridge.invoke_request_import_set_step(1);
    bridge.set_import_file_path(blank_size_csv.to_string_lossy().to_string().into());
    bridge.invoke_request_import_load_file();
    harness.wait_idle();
    bridge.invoke_request_import_confirm();
    harness.wait_idle();
    assert!(
        !bridge.get_technical_stages_unlocked(),
        "mapped Size column with all blank size values must keep PRJ-03 locked"
    );

    // M4 + B3 + M1 demand review: switch to Catalog utility, trigger PRJ-03 lock banner,
    // click its "Importar planilha" shortcut, import 1 row with unknown size "XXG" (needs_review),
    // and verify automatic navigation back to Stage 1 Demand + singular PT-BR banner + review flag.
    bridge.invoke_request_open_utility(UtilityView::Catalog);
    assert_eq!(bridge.get_active_utility(), UtilityView::Catalog);
    bridge.invoke_request_navigate_stage(ActiveStage::Pieces);
    assert!(!bridge.get_stage_notice_message().is_empty());

    find_by_label(
        &harness.window,
        "Atalho para importar planilha e desbloquear etapas",
    )
    .mock_single_click(PointerEventButton::Left);
    assert!(bridge.get_import_dialog_open());

    let review_demand_csv = temp.file("xxg.csv");
    fs::write(
        &review_demand_csv,
        "Vestimenta;Grupo;Tamanho;Qtd.\nCamisa esportiva;Jogador;XXG;2\n",
    )
    .unwrap();
    bridge.set_import_file_path(review_demand_csv.to_string_lossy().to_string().into());
    bridge.invoke_request_import_load_file();
    harness.wait_idle();
    // Existing blank-size row triggers Replace option -> replace with 1 row ("XXG").
    bridge.invoke_request_import_set_conflict_policy(1);
    bridge.invoke_request_import_confirm();
    harness.wait_idle();

    // M4: automatically navigated to Stage 1 Demand!
    assert_eq!(bridge.get_active_utility(), UtilityView::None);
    assert_eq!(bridge.get_active_stage(), ActiveStage::Demand);
    assert!(bridge.get_technical_stages_unlocked());

    // B3: proper Portuguese singular agreement ("1 registro aguarda revisão.").
    let banner = bridge.get_active_project_import_banner();
    assert!(
        banner.contains("1 registro aguarda revisão."),
        "expected singular PT-BR agreement in banner, got {banner:?}"
    );
    assert!(!banner.contains("1 registro aguardam"));

    // M1: TAM-04 demand row for unrecognized size "XXG" flags `needs_review = true`.
    let demand = bridge.get_active_project_demand_rows();
    assert_eq!(demand.row_count(), 1);
    assert_eq!(demand.row_data(0).unwrap().size_label, "XXG");
    assert!(demand.row_data(0).unwrap().needs_review);
}
