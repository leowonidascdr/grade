#![forbid(unsafe_code)]

use std::cell::Cell;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread::{self, ThreadId};
use std::time::Duration;

use grade_connector_ipc::{
    CONTRACT_VERSION, CapabilityDescriptor, CapabilityStatus, DiagnoseSessionResult, SessionState,
};
use grade_ui_slint::editor_port::{
    EditorConnectFailure, EditorConnectSuccess, EditorDiagnosticPort, EditorKind,
    EditorPingSuccess, EditorSessionFailure, IpcTraceDrawPort,
};
use grade_ui_slint::{
    ActiveStage, AppBridge, EditorControllerHandle, MainWindow, StatusPopoverKind,
    UiCapabilityStatus, UiEditorKind, UiSessionState, UtilityView,
    create_main_window_with_editor_port,
};
use i_slint_backend_testing::{ElementHandle, mock_elapsed_time};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalSize, Model, SharedString};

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

#[derive(Debug, Default)]
struct StubTrace {
    connect_calls: Vec<EditorKind>,
    ping_calls: usize,
    disconnect_calls: usize,
    worker_thread_ids: Vec<ThreadId>,
}

/// Deterministic in-process test stub for `EditorDiagnosticPort` (restricted to test targets).
struct StubEditorPort {
    connect_outcomes: VecDeque<Result<EditorConnectSuccess, EditorConnectFailure>>,
    ping_outcomes: VecDeque<Result<EditorPingSuccess, EditorSessionFailure>>,
    disconnect_stderr: String,
    connect_delay: Duration,
    connected: bool,
    trace: Arc<Mutex<StubTrace>>,
}

impl StubEditorPort {
    fn new(trace: Arc<Mutex<StubTrace>>) -> Self {
        Self {
            connect_outcomes: VecDeque::new(),
            ping_outcomes: VecDeque::new(),
            disconnect_stderr: String::new(),
            connect_delay: Duration::ZERO,
            connected: false,
            trace,
        }
    }

    fn push_connect(mut self, outcome: Result<EditorConnectSuccess, EditorConnectFailure>) -> Self {
        self.connect_outcomes.push_back(outcome);
        self
    }

    fn push_ping(mut self, outcome: Result<EditorPingSuccess, EditorSessionFailure>) -> Self {
        self.ping_outcomes.push_back(outcome);
        self
    }

    fn with_connect_delay(mut self, delay: Duration) -> Self {
        self.connect_delay = delay;
        self
    }

    fn with_disconnect_stderr(mut self, stderr: &str) -> Self {
        self.disconnect_stderr = stderr.to_string();
        self
    }
}

impl EditorDiagnosticPort for StubEditorPort {
    fn connect(
        &mut self,
        editor: EditorKind,
    ) -> Result<EditorConnectSuccess, EditorConnectFailure> {
        if !self.connect_delay.is_zero() {
            thread::sleep(self.connect_delay);
        }
        if let Ok(mut t) = self.trace.lock() {
            t.connect_calls.push(editor);
            t.worker_thread_ids.push(thread::current().id());
        }
        if editor != EditorKind::TraceDraw {
            return Err(EditorConnectFailure::Unavailable {
                message: format!(
                    "Conector real para {} ainda não integrado neste marco.",
                    editor.display_name()
                ),
                recovery_hint: "Use o TraceDraw (prioridade oficial) ou ative o Modo Simulação."
                    .to_string(),
                stderr_log: String::new(),
            });
        }
        let outcome = self.connect_outcomes.pop_front().unwrap_or_else(|| {
            Err(EditorConnectFailure::Unavailable {
                message: "Nenhuma resposta configurada no stub.".to_string(),
                recovery_hint: "Configure o stub de teste.".to_string(),
                stderr_log: String::new(),
            })
        });
        self.connected = outcome.is_ok();
        outcome
    }

    fn ping(&mut self) -> Result<EditorPingSuccess, EditorSessionFailure> {
        if let Ok(mut t) = self.trace.lock() {
            t.ping_calls += 1;
            t.worker_thread_ids.push(thread::current().id());
        }
        let outcome = self.ping_outcomes.pop_front().unwrap_or_else(|| {
            Ok(EditorPingSuccess {
                seq: 1,
                latency_ms: 0.42,
                response_frame_bytes: 95,
                stderr_log: String::new(),
            })
        });
        if outcome.is_err() {
            self.connected = false;
        }
        outcome
    }

    fn disconnect(&mut self) -> Result<String, EditorSessionFailure> {
        if let Ok(mut t) = self.trace.lock() {
            t.disconnect_calls += 1;
            t.worker_thread_ids.push(thread::current().id());
        }
        self.connected = false;
        Ok(self.disconnect_stderr.clone())
    }

    fn is_connected(&self) -> bool {
        self.connected
    }
}

fn sample_tracedraw_success(stderr_log: &str) -> EditorConnectSuccess {
    EditorConnectSuccess {
        diagnosis: DiagnoseSessionResult {
            session_id: "tracedraw-test-1001".to_string(),
            contract_version: CONTRACT_VERSION.to_string(),
            connector_name: "grade-connector-tracedraw".to_string(),
            connector_version: "0.1.0".to_string(),
            engine_name: "tracedraw".to_string(),
            engine_version: "0.60.0".to_string(),
            engine_revision: "03e60a940df1db0c940774d67c9dc8d1ef0cb3ef".to_string(),
            session_state: SessionState::Connected,
            capabilities: vec![
                CapabilityDescriptor {
                    name: "inspect_working_copy".to_string(),
                    status: CapabilityStatus::Verified,
                    note: Some("Read-only inspection for .tdraw, .svg, .cdr".to_string()),
                },
                CapabilityDescriptor {
                    name: "render_preview".to_string(),
                    status: CapabilityStatus::Verified,
                    note: Some("Calibrated CPU PNG preview rendering".to_string()),
                },
                CapabilityDescriptor {
                    name: "export_unit".to_string(),
                    status: CapabilityStatus::Unavailable,
                    note: Some("Commercial authorization required".to_string()),
                },
                CapabilityDescriptor {
                    name: "reconcile_artifacts".to_string(),
                    status: CapabilityStatus::Unverified,
                    note: Some("Planned for Phase 3–4 homologation".to_string()),
                },
            ],
        },
        stderr_log: stderr_log.to_string(),
        binary_display: "grade-connector-tracedraw".to_string(),
    }
}

fn create_window_with_stub(port: StubEditorPort) -> (MainWindow, EditorControllerHandle) {
    ensure_testing_backend();
    let (window, handle) = create_main_window_with_editor_port(Box::new(port))
        .expect("MainWindow should instantiate with injected EditorDiagnosticPort");
    window.window().dispatch_event(WindowEvent::Resized {
        size: LogicalSize::new(1280.0, 720.0),
    });
    window
        .window()
        .dispatch_event(WindowEvent::WindowActiveChanged(true));
    mock_elapsed_time(Duration::from_millis(16));
    (window, handle)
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

#[test]
fn plg_01_editor_view_defaults_to_tracedraw_priority_and_explains_unavailable_editors() {
    let trace = Arc::new(Mutex::new(StubTrace::default()));
    let (window, handle) = create_window_with_stub(StubEditorPort::new(Arc::clone(&trace)));
    let bridge = window.global::<AppBridge>();

    // Official priority (Emenda 1.1): TraceDraw starts selected and disconnected.
    assert_eq!(bridge.get_selected_editor(), UiEditorKind::Tracedraw);
    assert_eq!(bridge.get_session_state(), UiSessionState::Disconnected);
    assert!(bridge.get_editor_status_label().contains("TraceDraw"));
    assert!(bridge.get_editor_status_label().contains("Desconectado"));

    // Navigate to Editor & Diagnostics view from SideRail.
    find_by_label(&window, "Editor e Diagnóstico").mock_single_click(PointerEventButton::Left);
    assert_eq!(bridge.get_active_utility(), UtilityView::Editor);

    // Selecting CorelDRAW (2nd) or Illustrator (3rd) never fakes connectivity and explains why Connect is blocked.
    find_by_label(&window, "Editor: CorelDRAW (2.º)").mock_single_click(PointerEventButton::Left);
    handle.wait_until_idle(&window, Duration::from_secs(2));
    assert_eq!(bridge.get_selected_editor(), UiEditorKind::Coreldraw);
    assert_eq!(bridge.get_session_state(), UiSessionState::Unavailable);

    find_by_label(&window, "Conectar editor selecionado")
        .mock_single_click(PointerEventButton::Left);
    assert!(
        bridge.get_stage_notice_message().contains("CorelDRAW"),
        "blocked Connect button must explain why CorelDRAW is unavailable, got {:?}",
        bridge.get_stage_notice_message()
    );

    find_by_label(&window, "Editor: Illustrator (3.º)").mock_single_click(PointerEventButton::Left);
    handle.wait_until_idle(&window, Duration::from_secs(2));
    assert_eq!(bridge.get_selected_editor(), UiEditorKind::Illustrator);
    assert_eq!(bridge.get_session_state(), UiSessionState::Unavailable);

    // Returning to TraceDraw restores clean disconnected state ready to connect.
    find_by_label(&window, "Editor: TraceDraw (1.º)").mock_single_click(PointerEventButton::Left);
    handle.wait_until_idle(&window, Duration::from_secs(2));
    assert_eq!(bridge.get_selected_editor(), UiEditorKind::Tracedraw);
    assert_eq!(bridge.get_session_state(), UiSessionState::Disconnected);
    assert!(trace.lock().unwrap().connect_calls.is_empty());
}

#[test]
fn plg_01_connect_runs_off_ui_thread_populates_versions_capabilities_and_sanitized_stderr() {
    let ui_thread_id = thread::current().id();
    let trace = Arc::new(Mutex::new(StubTrace::default()));
    let port = StubEditorPort::new(Arc::clone(&trace)).push_connect(Ok(sample_tracedraw_success(
        "boot ok\x1b[31m\x07\nlinha 2\tlimpa",
    )));
    let (window, handle) = create_window_with_stub(port);
    let bridge = window.global::<AppBridge>();

    find_by_label(&window, "Editor e Diagnóstico").mock_single_click(PointerEventButton::Left);
    find_by_label(&window, "Conectar editor selecionado")
        .mock_single_click(PointerEventButton::Left);
    handle.wait_until_idle(&window, Duration::from_secs(2));

    // Must execute IPC off the UI thread (§7.3).
    let worker_ids = trace.lock().unwrap().worker_thread_ids.clone();
    assert!(!worker_ids.is_empty());
    assert!(
        worker_ids.iter().all(|id| *id != ui_thread_id),
        "IPC calls must run on a dedicated background worker thread, never on UI thread"
    );

    assert_eq!(bridge.get_session_state(), UiSessionState::Connected);
    assert_eq!(bridge.get_editor_state_badge(), "[CONECTADO]");
    assert!(bridge.get_editor_status_label().contains("Conectado"));
    assert!(bridge.get_editor_engine_label().contains("0.60.0"));
    assert!(bridge.get_editor_engine_label().contains("03e60a94"));
    assert!(
        bridge
            .get_editor_connector_label()
            .contains("grade-connector-tracedraw")
    );
    assert!(
        bridge
            .get_editor_contract_label()
            .contains(CONTRACT_VERSION)
    );
    assert_eq!(bridge.get_editor_session_id(), "tracedraw-test-1001");

    // Capabilities must accurately separate Verified, Unverified, and Unavailable (PLG-01 / D07).
    let caps = bridge.get_editor_capabilities();
    assert_eq!(caps.row_count(), 4);
    assert_eq!(bridge.get_editor_verified_count(), 2);
    assert_eq!(bridge.get_editor_unverified_count(), 1);
    assert_eq!(bridge.get_editor_unavailable_count(), 1);

    let export_cap = caps.row_data(2).expect("export_unit row");
    assert_eq!(export_cap.status, UiCapabilityStatus::Unavailable);
    assert_eq!(export_cap.status_badge, "[INDISPONÍVEL]");

    let reconcile_cap = caps.row_data(3).expect("reconcile_artifacts row");
    assert_eq!(reconcile_cap.status, UiCapabilityStatus::Unverified);
    assert_eq!(reconcile_cap.status_badge, "[NÃO VERIFICADA]");

    // Sanitized stderr must strip control characters (\x1b, \x07) while preserving newlines/tabs.
    let stderr = bridge.get_editor_stderr_log();
    assert!(stderr.contains("boot ok"));
    assert!(stderr.contains("linha 2\tlimpa"));
    assert!(!stderr.contains('\x1b'));
    assert!(!stderr.contains('\x07'));

    // Disconnect closes cooperatively and clears active capabilities.
    find_by_label(&window, "Desconectar editor").mock_single_click(PointerEventButton::Left);
    handle.wait_until_idle(&window, Duration::from_secs(2));
    assert_eq!(bridge.get_session_state(), UiSessionState::Disconnected);
    assert_eq!(bridge.get_editor_capabilities().row_count(), 0);
    assert_eq!(trace.lock().unwrap().disconnect_calls, 1);
}

#[test]
fn plg_01_incompatible_contract_and_missing_binary_report_explicit_states_without_verified_caps() {
    let trace = Arc::new(Mutex::new(StubTrace::default()));
    let port = StubEditorPort::new(Arc::clone(&trace))
        .push_connect(Err(EditorConnectFailure::Incompatible {
            expected_contract: CONTRACT_VERSION.to_string(),
            actual_contract: "99.0.0".to_string(),
            message: "Versão de contrato incompatível com o Grade.".to_string(),
            stderr_log: "contract mismatch".to_string(),
        }))
        .push_connect(Err(EditorConnectFailure::Unavailable {
            message: "Executável grade-connector-tracedraw não encontrado.".to_string(),
            recovery_hint: "Compile ou configure GRADE_TRACEDRAW_CONNECTOR_BIN.".to_string(),
            stderr_log: String::new(),
        }));
    let (window, handle) = create_window_with_stub(port);
    let bridge = window.global::<AppBridge>();

    find_by_label(&window, "Editor e Diagnóstico").mock_single_click(PointerEventButton::Left);

    // 1. Incompatible contract
    find_by_label(&window, "Conectar editor selecionado")
        .mock_single_click(PointerEventButton::Left);
    handle.wait_until_idle(&window, Duration::from_secs(2));
    assert_eq!(bridge.get_session_state(), UiSessionState::Incompatible);
    assert_eq!(bridge.get_editor_state_badge(), "[INCOMPATÍVEL]");
    assert!(bridge.get_editor_contract_label().contains("99.0.0"));
    assert_eq!(bridge.get_editor_verified_count(), 0);

    // 2. Missing binary -> Unavailable with explicit recovery hint
    find_by_label(&window, "Conectar editor selecionado")
        .mock_single_click(PointerEventButton::Left);
    handle.wait_until_idle(&window, Duration::from_secs(2));
    assert_eq!(bridge.get_session_state(), UiSessionState::Unavailable);
    assert_eq!(bridge.get_editor_state_badge(), "[INDISPONÍVEL]");
    assert!(
        bridge
            .get_editor_recovery_hint()
            .contains("GRADE_TRACEDRAW_CONNECTOR_BIN")
    );
    assert_eq!(bridge.get_editor_verified_count(), 0);
}

#[test]
fn plg_04_session_drop_records_last_step_preserves_context_and_re_evaluates_on_reconnect() {
    let trace = Arc::new(Mutex::new(StubTrace::default()));
    let port = StubEditorPort::new(Arc::clone(&trace))
        .push_connect(Ok(sample_tracedraw_success("initial boot")))
        .push_ping(Err(EditorSessionFailure {
            step: "Verificação de vivacidade (ping)".to_string(),
            message: "Worker encerrou stdout inesperadamente (EOF).".to_string(),
            stderr_log: "fatal: worker crashed".to_string(),
        }))
        .push_connect(Ok(sample_tracedraw_success("clean reconnect")));
    let (window, handle) = create_window_with_stub(port);
    let bridge = window.global::<AppBridge>();

    find_by_label(&window, "Editor e Diagnóstico").mock_single_click(PointerEventButton::Left);
    find_by_label(&window, "Conectar editor selecionado")
        .mock_single_click(PointerEventButton::Left);
    handle.wait_until_idle(&window, Duration::from_secs(2));
    assert_eq!(bridge.get_session_state(), UiSessionState::Connected);

    // Ping fails mid-session -> PLG-04 session drop state
    find_by_label(&window, "Verificar sessão (Ping)").mock_single_click(PointerEventButton::Left);
    handle.wait_until_idle(&window, Duration::from_secs(2));

    assert_eq!(bridge.get_session_state(), UiSessionState::SessionDropped);
    assert_eq!(bridge.get_editor_state_badge(), "[QUEDA DE SESSÃO]");
    assert!(bridge.get_editor_last_known_step().contains("ping"));
    assert!(
        bridge.get_editor_recovery_hint().contains("preservados"),
        "PLG-04 drop must reassure that master/project/queue/confirmed outputs are preserved"
    );
    assert!(bridge.get_editor_stderr_log().contains("worker crashed"));
    assert_eq!(
        bridge.get_editor_verified_count(),
        0,
        "dropped session must not keep stale verified capability counts"
    );

    // Reconnect and reconcile re-runs diagnose_session and restores Verified capabilities.
    find_by_label(&window, "Reconectar e reconciliar").mock_single_click(PointerEventButton::Left);
    handle.wait_until_idle(&window, Duration::from_secs(2));

    assert_eq!(bridge.get_session_state(), UiSessionState::Connected);
    assert!(bridge.get_editor_last_known_step().is_empty());
    assert_eq!(bridge.get_editor_verified_count(), 2);
    assert!(bridge.get_editor_stderr_log().contains("clean reconnect"));
}

#[test]
fn plg_01_lot_04_simulation_mode_isolates_violet_banner_to_conference_and_production_and_never_confirms_caps()
 {
    let trace = Arc::new(Mutex::new(StubTrace::default()));
    let port = StubEditorPort::new(Arc::clone(&trace))
        .with_disconnect_stderr("real tracedraw shutdown stderr")
        .push_connect(Ok(sample_tracedraw_success("real session")));
    let (window, handle) = create_window_with_stub(port);
    let bridge = window.global::<AppBridge>();

    // Unlock technical stages so we can inspect Demand, Pieces, Conference, and Production.
    bridge.set_technical_stages_unlocked(true);

    // Connect real session first, then enter Simulation Mode -> real session must disconnect cleanly
    // without leaking TraceDraw stderr into Simulation Mode (H7).
    find_by_label(&window, "Editor e Diagnóstico").mock_single_click(PointerEventButton::Left);
    find_by_label(&window, "Conectar editor selecionado")
        .mock_single_click(PointerEventButton::Left);
    handle.wait_until_idle(&window, Duration::from_secs(2));
    assert_eq!(bridge.get_session_state(), UiSessionState::Connected);

    find_by_label(&window, "Iniciar modo simulação").mock_single_click(PointerEventButton::Left);
    handle.wait_until_idle(&window, Duration::from_secs(2));

    assert_eq!(bridge.get_session_state(), UiSessionState::Simulated);
    assert_eq!(bridge.get_editor_state_badge(), "[SIMULAÇÃO]");
    assert!(
        bridge.get_editor_stderr_log().is_empty(),
        "entering Simulation Mode must never leak real connector stderr, got {:?}",
        bridge.get_editor_stderr_log()
    );
    assert_eq!(
        trace.lock().unwrap().disconnect_calls,
        1,
        "starting Simulation Mode must cooperatively close any active real session"
    );
    assert_eq!(
        bridge.get_editor_verified_count(),
        0,
        "Simulation Mode must NEVER report verified capabilities"
    );
    assert!(
        bridge.get_editor_unverified_count() > 0,
        "Simulation Mode should list demonstration capabilities explicitly as unverified"
    );

    // Banner must NOT appear on Demand or Pieces, and MUST appear on Conference and Production.
    find_by_label(&window, "Etapa 1: Demanda").mock_single_click(PointerEventButton::Left);
    assert!(
        ElementHandle::find_by_accessible_label(
            &window,
            "Faixa de Modo Demonstração: nenhuma alteração real no editor ou em arquivos"
        )
        .next()
        .is_none(),
        "Simulation banner must not appear on Demanda"
    );

    find_by_label(&window, "Etapa 2: Peças e Regras").mock_single_click(PointerEventButton::Left);
    assert_eq!(bridge.get_active_stage(), ActiveStage::Pieces);
    assert!(
        ElementHandle::find_by_accessible_label(
            &window,
            "Faixa de Modo Demonstração: nenhuma alteração real no editor ou em arquivos"
        )
        .next()
        .is_none(),
        "Simulation banner must not appear on Peças e Regras"
    );

    find_by_label(&window, "Etapa 3: Conferência").mock_single_click(PointerEventButton::Left);
    assert_eq!(bridge.get_active_stage(), ActiveStage::Conference);
    assert!(
        ElementHandle::find_by_accessible_label(
            &window,
            "Faixa de Modo Demonstração: nenhuma alteração real no editor ou em arquivos"
        )
        .next()
        .is_some(),
        "Simulation banner must be pinned at top of Conferência in Simulation Mode"
    );
    assert!(
        ElementHandle::find_by_accessible_label(&window, "Iniciar simulação")
            .next()
            .is_some(),
        "Stage action must switch to 'Iniciar simulação' in Simulation Mode"
    );

    // Triggering 'Iniciar simulação' on Conferência emits honest LOT-04 demonstration notice.
    find_by_label(&window, "Iniciar simulação").mock_single_click(PointerEventButton::Left);
    assert!(
        bridge.get_stage_notice_message().contains("LOT-04"),
        "simulated stage action must clearly identify LOT-04 demo behavior, got {:?}",
        bridge.get_stage_notice_message()
    );

    find_by_label(&window, "Etapa 4: Produção").mock_single_click(PointerEventButton::Left);
    assert_eq!(bridge.get_active_stage(), ActiveStage::Production);
    assert!(
        ElementHandle::find_by_accessible_label(
            &window,
            "Faixa de Modo Demonstração: nenhuma alteração real no editor ou em arquivos"
        )
        .next()
        .is_some(),
        "Simulation banner must be pinned at top of Produção in Simulation Mode"
    );

    // Ending simulation directly from the banner removes it immediately and returns to Disconnected.
    find_by_label(&window, "Encerrar modo simulação").mock_single_click(PointerEventButton::Left);
    handle.wait_until_idle(&window, Duration::from_secs(2));
    assert_eq!(bridge.get_session_state(), UiSessionState::Disconnected);
    assert!(
        ElementHandle::find_by_accessible_label(
            &window,
            "Faixa de Modo Demonstração: nenhuma alteração real no editor ou em arquivos"
        )
        .next()
        .is_none(),
        "Simulation banner must disappear as soon as Simulation Mode is ended"
    );
}

#[test]
fn stale_async_connect_result_is_discarded_if_user_switches_to_simulation_mid_handshake() {
    let trace = Arc::new(Mutex::new(StubTrace::default()));
    let port = StubEditorPort::new(Arc::clone(&trace))
        .with_connect_delay(Duration::from_millis(80))
        .push_connect(Ok(sample_tracedraw_success("late handshake")));
    let (window, handle) = create_window_with_stub(port);
    let bridge = window.global::<AppBridge>();

    find_by_label(&window, "Editor e Diagnóstico").mock_single_click(PointerEventButton::Left);
    find_by_label(&window, "Conectar editor selecionado")
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(bridge.get_session_state(), UiSessionState::Connecting);

    // Before the slow handshake finishes, user explicitly chooses Simulation Mode.
    find_by_label(&window, "Iniciar modo simulação").mock_single_click(PointerEventButton::Left);
    handle.wait_until_idle(&window, Duration::from_secs(2));

    assert_eq!(
        bridge.get_session_state(),
        UiSessionState::Simulated,
        "late handshake reply from an obsolete generation must never overwrite Simulation Mode"
    );
    assert_eq!(bridge.get_editor_verified_count(), 0);
    assert_eq!(
        trace.lock().unwrap().disconnect_calls,
        1,
        "abandoned late handshake must be followed by cooperative disconnect"
    );
    drop(window);
    handle.shutdown();
}

#[test]
fn status_island_popovers_expand_switch_close_on_escape_and_run_quick_actions() {
    let trace = Arc::new(Mutex::new(StubTrace::default()));
    let (window, handle) = create_window_with_stub(StubEditorPort::new(Arc::clone(&trace)));
    let bridge = window.global::<AppBridge>();

    assert_eq!(bridge.get_status_popover(), StatusPopoverKind::None);

    // Open Editor popover from bottom StatusIsland
    find_by_label(&window, "Status do editor: TraceDraw: Desconectado")
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(bridge.get_status_popover(), StatusPopoverKind::Editor);

    // Quick action inside popover starts Simulation Mode without leaving current view
    find_by_label(&window, "Ativar simulação pelo resumo de status")
        .mock_single_click(PointerEventButton::Left);
    handle.wait_until_idle(&window, Duration::from_secs(2));
    assert_eq!(bridge.get_session_state(), UiSessionState::Simulated);

    // Clicking Resources indicator switches cleanly to Resources popover
    find_by_label(&window, "Status de recursos: Recursos: Normal")
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(bridge.get_status_popover(), StatusPopoverKind::Resources);

    // Clicking License indicator switches cleanly to License popover
    find_by_label(&window, "Status de licença: Licença: Fundação local")
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(bridge.get_status_popover(), StatusPopoverKind::License);

    // Escape closes popover and keeps global shortcuts functional
    send_key(&window, Key::Escape);
    assert_eq!(bridge.get_status_popover(), StatusPopoverKind::None);

    // Reopen Editor popover, then open About dialog -> popover closes cleanly
    find_by_label(&window, "Status do editor: Simulação (TraceDraw)")
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(bridge.get_status_popover(), StatusPopoverKind::Editor);
    find_by_label(&window, "Sobre o Grade e atribuição Slint")
        .mock_single_click(PointerEventButton::Left);
    assert!(bridge.get_about_dialog_open());
    assert_eq!(bridge.get_status_popover(), StatusPopoverKind::None);
}

#[test]
fn ipc_tracedraw_port_reports_missing_binary_and_unavailable_other_editors_explicitly() {
    let mut port = IpcTraceDrawPort::with_binary_path(PathBuf::from(
        "/nonexistent/grade-connector-tracedraw-missing",
    ));

    let td_err = port
        .connect(EditorKind::TraceDraw)
        .expect_err("missing binary must fail explicitly");
    assert!(matches!(td_err, EditorConnectFailure::Unavailable { .. }));

    let cdr_err = port
        .connect(EditorKind::CorelDraw)
        .expect_err("CorelDRAW is not yet implemented");
    assert!(matches!(cdr_err, EditorConnectFailure::Unavailable { .. }));

    let ai_err = port
        .connect(EditorKind::AdobeIllustrator)
        .expect_err("Illustrator is planned expansion");
    assert!(matches!(ai_err, EditorConnectFailure::Unavailable { .. }));
}

#[cfg(unix)]
#[test]
fn ipc_tracedraw_port_handles_real_subprocess_handshake_ping_drop_and_incompatible_contract() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    struct TempGuard(PathBuf);
    impl Drop for TempGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    let tmp_guard =
        TempGuard(std::env::temp_dir().join(format!("grade-ui02-ipc-test-{}", std::process::id())));
    let _ = fs::remove_dir_all(&tmp_guard.0);
    fs::create_dir_all(&tmp_guard.0).expect("create test dir");

    // 1. Valid worker that emits stderr, answers diagnose + 1 ping, then crashes on 2nd ping (PLG-04)
    let ok_script = tmp_guard.0.join("worker_ok_then_drop.sh");
    let ok_body = format!(
        r#"#!/bin/sh
printf 'worker ready\033[32m\n' >&2
read req1
printf '{{"jsonrpc":"2.0","id":1,"result":{{"session_id":"ipc-sess-1","contract_version":"{CONTRACT_VERSION}","connector_name":"grade-connector-tracedraw","connector_version":"0.1.0","engine_name":"tracedraw","engine_version":"0.60.0","engine_revision":"03e60a94","session_state":"connected","capabilities":[{{"name":"inspect_working_copy","status":"verified","note":"stub"}}]}}}}
'
read req2
printf '{{"jsonrpc":"2.0","id":2,"result":{{"session_id":"ipc-sess-1","seq":1}}}}
'
read req3
printf 'fatal crash before ping 2\n' >&2
exit 1
"#
    );
    fs::write(&ok_script, ok_body).expect("write ok worker");
    fs::set_permissions(&ok_script, fs::Permissions::from_mode(0o755)).expect("chmod");

    let mut port = IpcTraceDrawPort::with_binary_path(ok_script);
    let connected = port
        .connect(EditorKind::TraceDraw)
        .expect("valid worker handshake must succeed");
    assert_eq!(connected.diagnosis.session_id, "ipc-sess-1");
    assert_eq!(connected.diagnosis.contract_version, CONTRACT_VERSION);
    assert!(port.is_connected());

    // Wait briefly if the async OS stderr pipe thread has not been scheduled yet under parallel load.
    let mut ping1 = port.ping().expect("first ping must succeed");
    assert_eq!(ping1.seq, 1);
    assert!(ping1.response_frame_bytes > 0);
    let stderr_deadline = std::time::Instant::now() + Duration::from_millis(500);
    while !ping1.stderr_log.contains("worker ready") && std::time::Instant::now() < stderr_deadline
    {
        thread::sleep(Duration::from_millis(5));
        ping1.stderr_log = port.current_stderr_diagnostics();
    }
    assert!(
        ping1.stderr_log.contains("worker ready"),
        "expected stderr_log to contain 'worker ready', got {:?}",
        ping1.stderr_log
    );
    assert!(!ping1.stderr_log.contains('\x1b'));
    assert!(
        !ping1.stderr_log.contains("[32m"),
        "ANSI CSI escape sequence must be stripped cleanly, got {:?}",
        ping1.stderr_log
    );

    let drop_err = port
        .ping()
        .expect_err("worker crash on second ping must produce PLG-04 session drop");
    assert!(!port.is_connected());
    assert!(drop_err.step.contains("ping"));
    assert!(
        drop_err.stderr_log.contains("fatal crash before ping 2"),
        "crash stderr must be flushed and captured on session drop, got {:?}",
        drop_err.stderr_log
    );

    // 2. Incompatible contract worker
    let bad_script = tmp_guard.0.join("worker_incompat.sh");
    let bad_body = r#"#!/bin/sh
read req1
printf '{"jsonrpc":"2.0","id":1,"result":{"session_id":"bad-1","contract_version":"99.0.0","connector_name":"old","connector_version":"0.0.1","engine_name":"tracedraw","engine_version":"0.1.0","engine_revision":"deadbeef","session_state":"incompatible","capabilities":[]}}
'
"#;
    fs::write(&bad_script, bad_body).expect("write bad worker");
    fs::set_permissions(&bad_script, fs::Permissions::from_mode(0o755)).expect("chmod");

    let mut bad_port = IpcTraceDrawPort::with_binary_path(bad_script);
    let incompat = bad_port
        .connect(EditorKind::TraceDraw)
        .expect_err("incompatible contract must be rejected");
    assert!(matches!(
        incompat,
        EditorConnectFailure::Incompatible {
            actual_contract, ..
        } if actual_contract == "99.0.0"
    ));

    // 3. Matching contract but session_state = unavailable must NOT report Connected (H6)
    let unavail_script = tmp_guard.0.join("worker_unavailable.sh");
    let unavail_body = format!(
        r#"#!/bin/sh
read req1
printf '{{"jsonrpc":"2.0","id":1,"result":{{"session_id":"unav-1","contract_version":"{CONTRACT_VERSION}","connector_name":"stub","connector_version":"0.1.0","engine_name":"tracedraw","engine_version":"0.60.0","engine_revision":"03e60a94","session_state":"unavailable","capabilities":[]}}}}
'
read req2
printf '{{"jsonrpc":"2.0","id":2,"result":{{"session_id":"unav-1","closed":true}}}}
'
"#
    );
    fs::write(&unavail_script, unavail_body).expect("write unavailable worker");
    fs::set_permissions(&unavail_script, fs::Permissions::from_mode(0o755)).expect("chmod");

    let mut unavail_port = IpcTraceDrawPort::with_binary_path(unavail_script);
    let unavail = unavail_port
        .connect(EditorKind::TraceDraw)
        .expect_err("SessionState::Unavailable must not succeed as Connected");
    assert!(matches!(unavail, EditorConnectFailure::Unavailable { .. }));
    assert!(!unavail_port.is_connected());
}

#[test]
fn editor_view_supports_keyboard_arrow_navigation_and_simulation_toggle_via_enter() {
    let trace = Arc::new(Mutex::new(StubTrace::default()));
    let (window, handle) = create_window_with_stub(StubEditorPort::new(Arc::clone(&trace)));
    let bridge = window.global::<AppBridge>();

    find_by_label(&window, "Editor e Diagnóstico").mock_single_click(PointerEventButton::Left);
    assert_eq!(bridge.get_selected_editor(), UiEditorKind::Tracedraw);

    // Focus TraceDraw segment and step across CorelDRAW -> Illustrator -> TraceDraw via RightArrow.
    find_by_label(&window, "Editor: TraceDraw (1.º)").mock_single_click(PointerEventButton::Left);
    send_key(&window, Key::RightArrow);
    handle.wait_until_idle(&window, Duration::from_secs(2));
    assert_eq!(bridge.get_selected_editor(), UiEditorKind::Coreldraw);

    send_key(&window, Key::RightArrow);
    handle.wait_until_idle(&window, Duration::from_secs(2));
    assert_eq!(bridge.get_selected_editor(), UiEditorKind::Illustrator);

    send_key(&window, Key::RightArrow);
    handle.wait_until_idle(&window, Duration::from_secs(2));
    assert_eq!(bridge.get_selected_editor(), UiEditorKind::Tracedraw);

    // Reverse with LeftArrow back to Illustrator, then RightArrow back to TraceDraw.
    send_key(&window, Key::LeftArrow);
    handle.wait_until_idle(&window, Duration::from_secs(2));
    assert_eq!(bridge.get_selected_editor(), UiEditorKind::Illustrator);

    send_key(&window, Key::RightArrow);
    handle.wait_until_idle(&window, Duration::from_secs(2));
    assert_eq!(bridge.get_selected_editor(), UiEditorKind::Tracedraw);

    // Tab from TraceDraw selector -> CorelDRAW -> Illustrator -> Connect -> Simulation toggle, then Enter.
    for _ in 0..4 {
        send_key(&window, Key::Tab);
    }
    send_key(&window, Key::Return);
    handle.wait_until_idle(&window, Duration::from_secs(2));
    assert_eq!(
        bridge.get_session_state(),
        UiSessionState::Simulated,
        "pressing Return on focused Simulation toggle button must activate Simulation Mode"
    );

    // Pressing Space on the same focused button must exit Simulation Mode cleanly.
    let space = SharedString::from(" ");
    window.window().dispatch_event(WindowEvent::KeyPressed {
        text: space.clone(),
    });
    window
        .window()
        .dispatch_event(WindowEvent::KeyReleased { text: space });
    mock_elapsed_time(Duration::from_millis(16));
    handle.wait_until_idle(&window, Duration::from_secs(2));
    assert_eq!(
        bridge.get_session_state(),
        UiSessionState::Disconnected,
        "pressing Space on focused Simulation toggle button must exit Simulation Mode"
    );
}

#[test]
fn popover_blocked_button_dead_focus_recovery_and_shortcut_cleanup_regressions() {
    let trace = Arc::new(Mutex::new(StubTrace::default()));
    let port = StubEditorPort::new(Arc::clone(&trace))
        .with_connect_delay(Duration::from_millis(40))
        .push_connect(Ok(sample_tracedraw_success("session 1")))
        .push_ping(Err(EditorSessionFailure {
            step: "Verificação de vivacidade (ping)".to_string(),
            message: "EOF inesperado".to_string(),
            stderr_log: "drop stderr".to_string(),
        }))
        .push_connect(Ok(sample_tracedraw_success("session 2")));
    let (window, handle) = create_window_with_stub(port);
    let bridge = window.global::<AppBridge>();

    // H1: Clicking blocked 'Conectar' inside StatusIslandPopover while Connecting explains why.
    find_by_label(&window, "Editor e Diagnóstico").mock_single_click(PointerEventButton::Left);
    find_by_label(&window, "Conectar editor selecionado")
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(bridge.get_session_state(), UiSessionState::Connecting);

    find_by_label(&window, "Status do editor: TraceDraw: Conectando…")
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(bridge.get_status_popover(), StatusPopoverKind::Editor);
    find_by_label(&window, "Conectar pelo resumo de status")
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(bridge.get_status_popover(), StatusPopoverKind::None);
    assert!(
        bridge.get_stage_notice_message().contains("handshake"),
        "blocked Connect in popover must surface explanation instead of staying silent"
    );

    handle.wait_until_idle(&window, Duration::from_secs(2));
    assert_eq!(bridge.get_session_state(), UiSessionState::Connected);

    // H2 + M2 + M3: Double-ping on drop preserves real crash details; clicking already-selected
    // TraceDraw tab must NOT wipe SessionDropped; Reconnect & Disconnect keep Ctrl+Shift+P alive.
    find_by_label(&window, "Verificar sessão (Ping)").mock_single_click(PointerEventButton::Left);
    find_by_label(&window, "Verificar sessão (Ping)").mock_single_click(PointerEventButton::Left);
    handle.wait_until_idle(&window, Duration::from_secs(2));
    assert_eq!(bridge.get_session_state(), UiSessionState::SessionDropped);
    assert!(bridge.get_editor_status_detail().contains("EOF"));
    assert!(bridge.get_editor_stderr_log().contains("drop stderr"));

    find_by_label(&window, "Editor: TraceDraw (1.º)").mock_single_click(PointerEventButton::Left);
    assert_eq!(
        bridge.get_session_state(),
        UiSessionState::SessionDropped,
        "clicking already-selected editor tab must not wipe PLG-04 drop diagnostics"
    );
    assert!(bridge.get_editor_stderr_log().contains("drop stderr"));

    find_by_label(&window, "Reconectar e reconciliar").mock_single_click(PointerEventButton::Left);
    handle.wait_until_idle(&window, Duration::from_secs(2));
    assert_eq!(bridge.get_session_state(), UiSessionState::Connected);
    send_ctrl_key(&window, true, "P");
    assert!(
        bridge.get_drawer_open(),
        "Ctrl+Shift+P must keep working after clicking Reconectar e reconciliar (unmounted button)"
    );
    send_key(&window, Key::Escape);
    assert!(!bridge.get_drawer_open());

    find_by_label(&window, "Desconectar editor").mock_single_click(PointerEventButton::Left);
    handle.wait_until_idle(&window, Duration::from_secs(2));
    send_ctrl_key(&window, true, "P");
    assert!(
        bridge.get_drawer_open(),
        "Ctrl+Shift+P must keep working immediately after clicking Desconectar"
    );
    send_key(&window, Key::Escape);

    // H2: Ctrl+1 leaving EditorView keeps global shortcuts alive.
    send_ctrl_key(&window, false, "1");
    assert_eq!(bridge.get_active_utility(), UtilityView::None);
    send_ctrl_key(&window, true, "P");
    assert!(
        bridge.get_drawer_open(),
        "Ctrl+Shift+P must keep working after leaving EditorView via Ctrl+1"
    );
    send_key(&window, Key::Escape);

    // L3: Ctrl+2 (locked stage) and Ctrl+Shift+P close open StatusIslandPopover.
    find_by_label(&window, "Status do editor: TraceDraw: Desconectado")
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(bridge.get_status_popover(), StatusPopoverKind::Editor);
    send_ctrl_key(&window, false, "2");
    assert_eq!(
        bridge.get_status_popover(),
        StatusPopoverKind::None,
        "Ctrl+2 to locked stage must close StatusIslandPopover"
    );

    find_by_label(&window, "Status de recursos: Recursos: Normal")
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(bridge.get_status_popover(), StatusPopoverKind::Resources);
    send_ctrl_key(&window, true, "P");
    assert_eq!(
        bridge.get_status_popover(),
        StatusPopoverKind::None,
        "Ctrl+Shift+P opening GDrawer must close StatusIslandPopover"
    );
    assert!(bridge.get_drawer_open());
    send_key(&window, Key::Escape);
    assert!(
        !bridge.get_drawer_open(),
        "Escape must close GDrawer after StatusIslandPopover was dismissed by Ctrl+Shift+P"
    );

    // H2: SimulationBanner 'Diagnóstico' button keeps shortcuts alive after banner unmounts.
    bridge.set_technical_stages_unlocked(true);
    bridge.invoke_request_start_simulation();
    bridge.invoke_request_navigate_stage(ActiveStage::Conference);
    find_by_label(&window, "Abrir diagnóstico da simulação")
        .mock_single_click(PointerEventButton::Left);
    assert_eq!(bridge.get_active_utility(), UtilityView::Editor);
    send_ctrl_key(&window, true, "P");
    assert!(
        bridge.get_drawer_open(),
        "Ctrl+Shift+P must keep working after clicking Diagnóstico on SimulationBanner"
    );

    drop(window);
    handle.shutdown();
}

#[test]
fn switching_from_connected_tracedraw_to_coreldraw_never_leaks_stderr_and_worker_panics_do_not_wedge_ui()
 {
    // Part 1 (H7): Switching connected TraceDraw -> CorelDRAW must not leak disconnect stderr.
    let trace = Arc::new(Mutex::new(StubTrace::default()));
    let port = StubEditorPort::new(Arc::clone(&trace))
        .with_disconnect_stderr("tracedraw closing log")
        .push_connect(Ok(sample_tracedraw_success("tracedraw boot log")));
    let (window, handle) = create_window_with_stub(port);
    let bridge = window.global::<AppBridge>();

    find_by_label(&window, "Editor e Diagnóstico").mock_single_click(PointerEventButton::Left);
    find_by_label(&window, "Conectar editor selecionado")
        .mock_single_click(PointerEventButton::Left);
    handle.wait_until_idle(&window, Duration::from_secs(2));
    assert!(
        bridge
            .get_editor_stderr_log()
            .contains("tracedraw boot log")
    );

    find_by_label(&window, "Editor: CorelDRAW (2.º)").mock_single_click(PointerEventButton::Left);
    handle.wait_until_idle(&window, Duration::from_secs(2));
    assert_eq!(bridge.get_session_state(), UiSessionState::Unavailable);
    assert!(
        bridge.get_editor_stderr_log().is_empty(),
        "switching to CorelDRAW must never inherit TraceDraw disconnect stderr, got {:?}",
        bridge.get_editor_stderr_log()
    );
    drop(window);
    handle.shutdown();

    // Part 2 (H3): A panic inside EditorDiagnosticPort must never deadlock wait_until_idle or wedge Connecting.
    struct PanickingPort;
    impl EditorDiagnosticPort for PanickingPort {
        fn connect(
            &mut self,
            _editor: EditorKind,
        ) -> Result<EditorConnectSuccess, EditorConnectFailure> {
            panic!("simulated adapter panic");
        }
        fn ping(&mut self) -> Result<EditorPingSuccess, EditorSessionFailure> {
            panic!("simulated ping panic");
        }
        fn disconnect(&mut self) -> Result<String, EditorSessionFailure> {
            Ok(String::new())
        }
        fn is_connected(&self) -> bool {
            false
        }
    }

    ensure_testing_backend();
    let (win2, handle2) = create_main_window_with_editor_port(Box::new(PanickingPort))
        .expect("window should instantiate");
    win2.window().dispatch_event(WindowEvent::Resized {
        size: LogicalSize::new(1280.0, 720.0),
    });
    let bridge2 = win2.global::<AppBridge>();
    bridge2.invoke_request_open_utility(UtilityView::Editor);
    bridge2.invoke_request_connect_editor();
    handle2.wait_until_idle(&win2, Duration::from_secs(2));
    assert_eq!(
        bridge2.get_session_state(),
        UiSessionState::SessionDropped,
        "adapter panic must resolve into an explicit error state instead of wedging in Connecting"
    );
    drop(win2);
    handle2.shutdown();
}
