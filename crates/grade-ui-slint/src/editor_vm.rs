#![forbid(unsafe_code)]
//! View-model and off-UI-thread coordinator for `UI-02` (Editor & Diagnostics, Simulation Mode,
//! and complete `StatusIsland` popovers).
//!
//! Hexagonal & concurrency guarantees (§7):
//! - Zero blocking IPC or process spawning on the Slint UI thread.
//! - Coalesced command mailbox + monotonic request generation ensure no `Connect`/`Disconnect`
//!   intent is ever silently dropped and no stale background reply can overwrite newer user state.
//! - Panic isolation around port invocations guarantees the worker cannot deadlock UI state.
//! - Real and simulated states remain strictly mutually exclusive, without cross-mode log leaks.

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use grade_connector_ipc::{CONTRACT_VERSION, CapabilityDescriptor, CapabilityStatus};
use slint::{ComponentHandle, ModelRc, VecModel, Weak};

use crate::editor_port::{
    EditorConnectFailure, EditorConnectSuccess, EditorDiagnosticPort, EditorKind,
    EditorPingSuccess, EditorSessionFailure, sanitize_diagnostic_text, sanitize_metadata_field,
};
use crate::{
    AppBridge, CapabilityRow, MainWindow, StatusPopoverKind, UiCapabilityStatus, UiEditorKind,
    UiSessionState,
};

const PLG_04_PRESERVATION_HINT: &str = "Documento mestre, projeto, fila e saídas já confirmadas foram preservados. Operações que exigem a sessão foram interrompidas; reconecte para reavaliar capacidades e reconciliar antes de retomar (PLG-04).";

const CONNECTING_BLOCKED_REASON: &str =
    "Aguarde a conclusão do handshake em andamento com o conector.";

enum EditorCommand {
    Connect {
        generation: u64,
        editor: EditorKind,
    },
    Ping {
        generation: u64,
    },
    Disconnect {
        generation: u64,
        preserve_stderr: bool,
    },
}

enum EditorEvent {
    Connected {
        generation: u64,
        editor: EditorKind,
        outcome: Result<EditorConnectSuccess, EditorConnectFailure>,
    },
    Pinged {
        generation: u64,
        outcome: Result<EditorPingSuccess, EditorSessionFailure>,
    },
    Disconnected {
        generation: u64,
        preserve_stderr: bool,
        outcome: Result<String, EditorSessionFailure>,
    },
}

struct SharedRuntime {
    active_generation: u64,
    pending_cmd: Option<EditorCommand>,
    running: bool,
    ping_in_flight: bool,
    shutdown: bool,
    inbox: VecDeque<EditorEvent>,
}

/// Handle to the background editor coordinator, providing clean shutdown with thread join
/// on application exit and deterministic synchronization in headless tests.
#[derive(Clone)]
pub struct EditorControllerHandle {
    shared: Arc<(Mutex<SharedRuntime>, Condvar)>,
    worker: Arc<Mutex<Option<JoinHandle<()>>>>,
}

impl EditorControllerHandle {
    /// Waits until all queued background editor commands finish and drains resulting events onto `window`.
    ///
    /// Intended for headless integration tests using `i_slint_backend_testing::init_no_event_loop`.
    ///
    /// # Panics
    ///
    /// Panics if the background worker does not settle within `timeout`.
    pub fn wait_until_idle(&self, window: &MainWindow, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        let (lock, cvar) = &*self.shared;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        while guard.running || guard.pending_cmd.is_some() {
            let now = Instant::now();
            assert!(
                now < deadline,
                "editor background worker did not become idle within {timeout:?}"
            );
            let remaining = deadline.saturating_duration_since(now);
            let (next_guard, wait_res) = cvar
                .wait_timeout(guard, remaining)
                .unwrap_or_else(|e| e.into_inner());
            guard = next_guard;
            if wait_res.timed_out() && (guard.running || guard.pending_cmd.is_some()) {
                panic!("editor background worker timed out waiting for idle");
            }
        }
        drop(guard);
        drain_events_onto_window(window, &self.shared);
    }

    /// Signals the background IPC worker thread to exit, cooperatively closes any live connector
    /// session (cleaning up its isolated temp directory), and joins the worker thread.
    pub fn shutdown(&self) {
        let (lock, cvar) = &*self.shared;
        {
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            guard.shutdown = true;
            guard.pending_cmd = None;
            cvar.notify_all();
        }
        if let Ok(mut slot) = self.worker.lock()
            && let Some(handle) = slot.take()
        {
            let _ = handle.join();
        }
    }
}

/// Wires `UI-02` editor diagnostics, Simulation Mode, and `StatusIsland` callbacks to a dedicated
/// background worker thread owning `port`.
///
/// # Panics
///
/// Panics if the OS refuses to spawn the single background IPC thread.
pub fn bind_editor_callbacks(
    window: &MainWindow,
    mut port: Box<dyn EditorDiagnosticPort>,
) -> EditorControllerHandle {
    let shared = Arc::new((
        Mutex::new(SharedRuntime {
            active_generation: 0,
            pending_cmd: None,
            running: false,
            ping_in_flight: false,
            shutdown: false,
            inbox: VecDeque::new(),
        }),
        Condvar::new(),
    ));

    let worker_shared = Arc::clone(&shared);
    let worker_weak = window.as_weak();
    let join_handle = thread::Builder::new()
        .name("grade-editor-ipc".to_string())
        .spawn(move || {
            loop {
                let cmd = {
                    let (lock, cvar) = &*worker_shared;
                    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                    while guard.pending_cmd.is_none() && !guard.shutdown {
                        guard = cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
                    }
                    if guard.shutdown {
                        break;
                    }
                    let cmd = guard.pending_cmd.take().expect("pending_cmd checked above");
                    guard.running = true;
                    guard.ping_in_flight = matches!(cmd, EditorCommand::Ping { .. });
                    cmd
                };

                let event = execute_command_catching_panic(port.as_mut(), cmd);
                publish_event(event, &worker_shared, &worker_weak);
            }
            // Cooperative cleanup when UI window closes or shuts down cleanly.
            let _ = catch_unwind(AssertUnwindSafe(|| {
                let _ = port.disconnect();
            }));
        })
        .expect("spawn grade-editor-ipc worker thread");

    // Initialize clean default state on AppBridge (TraceDraw prioritized, Disconnected).
    {
        let bridge = window.global::<AppBridge>();
        apply_disconnected_state(&bridge, EditorKind::TraceDraw, "");
    }

    // Select editor (1. TraceDraw, 2. CorelDRAW, 3. Adobe Illustrator)
    {
        let weak = window.as_weak();
        let shared = Arc::clone(&shared);
        window
            .global::<AppBridge>()
            .on_request_select_editor(move |ui_editor| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let editor = from_ui_editor(ui_editor);
                let prev_editor = from_ui_editor(bridge.get_selected_editor());
                if editor == prev_editor {
                    return;
                }

                let prev_state = bridge.get_session_state();
                bridge.set_selected_editor(ui_editor);
                clear_notice(&bridge);

                if prev_state == UiSessionState::Simulated {
                    apply_simulated_state(&bridge, editor);
                    return;
                }

                // Switching away from an active or connecting real session must close it cleanly
                // without leaking the previous editor's stderr into the new editor view.
                if matches!(
                    prev_state,
                    UiSessionState::Connected | UiSessionState::Connecting
                ) {
                    let generation = bump_generation(&shared);
                    schedule_command(
                        &shared,
                        EditorCommand::Disconnect {
                            generation,
                            preserve_stderr: false,
                        },
                    );
                }

                if editor.has_integrated_connector() {
                    apply_disconnected_state(&bridge, editor, "");
                } else {
                    apply_unavailable_editor_state(&bridge, editor);
                }
            });
    }

    // Connect selected editor
    {
        let weak = window.as_weak();
        let shared = Arc::clone(&shared);
        window
            .global::<AppBridge>()
            .on_request_connect_editor(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let editor = from_ui_editor(bridge.get_selected_editor());
                if !editor.has_integrated_connector() {
                    apply_unavailable_editor_state(&bridge, editor);
                    bridge.set_stage_notice_title(
                        format!("Conector indisponível: {}", editor.display_name()).into(),
                    );
                    bridge.set_stage_notice_message(editor.unavailable_explanation().into());
                    return;
                }
                if bridge.get_session_state() == UiSessionState::Connecting {
                    return;
                }

                clear_notice(&bridge);
                let generation = bump_generation(&shared);
                apply_connecting_state(
                    &bridge,
                    editor,
                    "Iniciando handshake com o worker isolado…",
                );
                schedule_command(&shared, EditorCommand::Connect { generation, editor });
            });
    }

    // Reconnect and reconcile after session drop (PLG-04)
    {
        let weak = window.as_weak();
        let shared = Arc::clone(&shared);
        window
            .global::<AppBridge>()
            .on_request_reconnect_editor(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let editor = from_ui_editor(bridge.get_selected_editor());
                if !editor.has_integrated_connector() {
                    apply_unavailable_editor_state(&bridge, editor);
                    return;
                }

                clear_notice(&bridge);
                let generation = bump_generation(&shared);
                apply_connecting_state(
                    &bridge,
                    editor,
                    "Reconectando e reavaliando capacidades do editor (PLG-04)…",
                );
                schedule_command(&shared, EditorCommand::Connect { generation, editor });
                window.invoke_restore_window_focus();
            });
    }

    // Ping active session (coalesced so double-clicking Ping cannot overwrite a PLG-04 drop)
    {
        let weak = window.as_weak();
        let shared = Arc::clone(&shared);
        window
            .global::<AppBridge>()
            .on_request_ping_editor(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                if bridge.get_session_state() != UiSessionState::Connected {
                    return;
                }
                schedule_ping_if_idle(&shared);
            });
    }

    // Disconnect active session
    {
        let weak = window.as_weak();
        let shared = Arc::clone(&shared);
        window
            .global::<AppBridge>()
            .on_request_disconnect_editor(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let editor = from_ui_editor(bridge.get_selected_editor());
                let prev_stderr = bridge.get_editor_stderr_log().to_string();
                let generation = bump_generation(&shared);
                schedule_command(
                    &shared,
                    EditorCommand::Disconnect {
                        generation,
                        preserve_stderr: true,
                    },
                );
                if editor.has_integrated_connector() {
                    apply_disconnected_state(&bridge, editor, &prev_stderr);
                } else {
                    apply_unavailable_editor_state(&bridge, editor);
                }
                window.invoke_restore_window_focus();
            });
    }

    // Start Simulation Mode (PLG-01 / LOT-04) — mutually exclusive with real session
    {
        let weak = window.as_weak();
        let shared = Arc::clone(&shared);
        window
            .global::<AppBridge>()
            .on_request_start_simulation(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let editor = from_ui_editor(bridge.get_selected_editor());
                let prev_state = bridge.get_session_state();
                let generation = bump_generation(&shared);
                if matches!(
                    prev_state,
                    UiSessionState::Connected | UiSessionState::Connecting
                ) {
                    schedule_command(
                        &shared,
                        EditorCommand::Disconnect {
                            generation,
                            preserve_stderr: false,
                        },
                    );
                }
                clear_notice(&bridge);
                apply_simulated_state(&bridge, editor);
            });
    }

    // Stop Simulation Mode
    {
        let weak = window.as_weak();
        let shared = Arc::clone(&shared);
        window
            .global::<AppBridge>()
            .on_request_stop_simulation(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                let editor = from_ui_editor(bridge.get_selected_editor());
                let _ = bump_generation(&shared);
                clear_notice(&bridge);
                if editor.has_integrated_connector() {
                    apply_disconnected_state(&bridge, editor, "");
                } else {
                    apply_unavailable_editor_state(&bridge, editor);
                }
            });
    }

    // Toggle / close StatusIsland popovers
    {
        let weak = window.as_weak();
        window
            .global::<AppBridge>()
            .on_request_toggle_status_popover(move |kind| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                if bridge.get_status_popover() == kind {
                    bridge.set_status_popover(StatusPopoverKind::None);
                    window.invoke_restore_window_focus();
                } else {
                    bridge.set_status_popover(kind);
                }
            });
    }

    {
        let weak = window.as_weak();
        window
            .global::<AppBridge>()
            .on_request_close_status_popover(move || {
                if let Some(window) = weak.upgrade() {
                    window
                        .global::<AppBridge>()
                        .set_status_popover(StatusPopoverKind::None);
                    window.invoke_restore_window_focus();
                }
            });
    }

    // Contextual demonstration action on Conference / Production in Simulation Mode
    {
        let weak = window.as_weak();
        window
            .global::<AppBridge>()
            .on_request_trigger_simulated_action(move |stage_name| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let bridge = window.global::<AppBridge>();
                if bridge.get_session_state() != UiSessionState::Simulated {
                    return;
                }
                bridge.set_stage_notice_title(
                    format!("Simulação registrada em {stage_name}").into(),
                );
                bridge.set_stage_notice_message(
                    "Modo Demonstração (LOT-04): nenhuma alteração real foi enviada ao editor e nenhum arquivo foi gravado. O simulador completo de conferência e fila entra nos cartões UI-11 e UI-12.".into(),
                );
            });
    }

    EditorControllerHandle {
        shared,
        worker: Arc::new(Mutex::new(Some(join_handle))),
    }
}

fn execute_command_catching_panic(
    port: &mut dyn EditorDiagnosticPort,
    cmd: EditorCommand,
) -> EditorEvent {
    match cmd {
        EditorCommand::Connect { generation, editor } => {
            let outcome = match catch_unwind(AssertUnwindSafe(|| port.connect(editor))) {
                Ok(res) => res,
                Err(_) => Err(EditorConnectFailure::TransportFailed {
                    step: "Handshake inicial (diagnose_session)".to_string(),
                    message: "Erro interno inesperado no adaptador de conexão do editor."
                        .to_string(),
                    stderr_log: String::new(),
                }),
            };
            EditorEvent::Connected {
                generation,
                editor,
                outcome,
            }
        }
        EditorCommand::Ping { generation } => {
            let outcome = match catch_unwind(AssertUnwindSafe(|| port.ping())) {
                Ok(res) => res,
                Err(_) => Err(EditorSessionFailure {
                    step: "Verificação de vivacidade (ping)".to_string(),
                    message: "Erro interno inesperado ao verificar vivacidade do conector."
                        .to_string(),
                    stderr_log: String::new(),
                }),
            };
            EditorEvent::Pinged {
                generation,
                outcome,
            }
        }
        EditorCommand::Disconnect {
            generation,
            preserve_stderr,
        } => {
            let outcome = match catch_unwind(AssertUnwindSafe(|| port.disconnect())) {
                Ok(res) => res,
                Err(_) => Err(EditorSessionFailure {
                    step: "Encerramento cooperativo (close_session)".to_string(),
                    message: "Erro interno inesperado ao encerrar o conector.".to_string(),
                    stderr_log: String::new(),
                }),
            };
            EditorEvent::Disconnected {
                generation,
                preserve_stderr,
                outcome,
            }
        }
    }
}

fn publish_event(
    event: EditorEvent,
    shared: &Arc<(Mutex<SharedRuntime>, Condvar)>,
    weak: &Weak<MainWindow>,
) {
    let (lock, cvar) = &**shared;
    {
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.inbox.push_back(event);
        guard.running = false;
        guard.ping_in_flight = false;
        cvar.notify_all();
    }

    let weak_clone = weak.clone();
    let shared_clone = Arc::clone(shared);
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(window) = weak_clone.upgrade() {
            drain_events_onto_window(&window, &shared_clone);
        }
    });
}

fn drain_events_onto_window(window: &MainWindow, shared: &Arc<(Mutex<SharedRuntime>, Condvar)>) {
    let (lock, _) = &**shared;
    let (events, active_generation) = {
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let drained: Vec<_> = guard.inbox.drain(..).collect();
        (drained, guard.active_generation)
    };

    let bridge = window.global::<AppBridge>();
    let mut state_changed = false;
    for event in events {
        if apply_editor_event(&bridge, event, active_generation) {
            state_changed = true;
        }
    }
    if state_changed && bridge.get_status_popover() == StatusPopoverKind::None {
        // Restore focus to window-keys when an async state change unmounts a focused button.
        window.invoke_restore_window_focus();
    }
}

/// Applies one background event to `AppBridge`. Returns `true` when `session_state` changed.
fn apply_editor_event(bridge: &AppBridge<'_>, event: EditorEvent, active_generation: u64) -> bool {
    let prev_state = bridge.get_session_state();
    match event {
        EditorEvent::Connected {
            generation,
            editor,
            outcome,
        } => {
            if generation != active_generation {
                return false;
            }
            match outcome {
                Ok(success) => apply_connected_state(bridge, editor, success),
                Err(EditorConnectFailure::Unavailable {
                    message,
                    recovery_hint,
                    stderr_log,
                }) => {
                    bridge.set_session_state(UiSessionState::Unavailable);
                    bridge.set_editor_state_badge("[INDISPONÍVEL]".into());
                    bridge.set_editor_status_label(
                        format!("{}: Indisponível", editor.display_name()).into(),
                    );
                    bridge.set_editor_status_detail(sanitize_metadata_field(&message).into());
                    bridge.set_editor_recovery_hint(sanitize_metadata_field(&recovery_hint).into());
                    bridge.set_editor_last_known_step("".into());
                    clear_session_metadata(bridge);
                    bridge.set_editor_stderr_log(sanitize_diagnostic_text(&stderr_log).into());
                    set_capabilities(bridge, Vec::new());
                    sync_connectability(bridge, editor, UiSessionState::Unavailable);
                }
                Err(EditorConnectFailure::Incompatible {
                    expected_contract,
                    actual_contract,
                    message,
                    stderr_log,
                }) => {
                    let expected_clean = sanitize_metadata_field(&expected_contract);
                    let actual_clean = sanitize_metadata_field(&actual_contract);
                    bridge.set_session_state(UiSessionState::Incompatible);
                    bridge.set_editor_state_badge("[INCOMPATÍVEL]".into());
                    bridge.set_editor_status_label(
                        format!("{}: Incompatível", editor.display_name()).into(),
                    );
                    bridge.set_editor_status_detail(sanitize_metadata_field(&message).into());
                    bridge.set_editor_recovery_hint(
                        "Atualize ou alinhe a versão do conector ao contrato vigente antes de reconectar (PLG-01 / D07)."
                            .into(),
                    );
                    bridge
                        .set_editor_last_known_step("Handshake inicial (diagnose_session)".into());
                    clear_session_metadata(bridge);
                    bridge.set_editor_contract_label(
                        format!("Recebido {actual_clean} · Esperado {expected_clean}").into(),
                    );
                    bridge.set_editor_stderr_log(sanitize_diagnostic_text(&stderr_log).into());
                    set_capabilities(bridge, Vec::new());
                    sync_connectability(bridge, editor, UiSessionState::Incompatible);
                }
                Err(EditorConnectFailure::TransportFailed {
                    step,
                    message,
                    stderr_log,
                }) => {
                    apply_session_dropped_state(bridge, editor, &step, &message, &stderr_log);
                }
            }
        }
        EditorEvent::Pinged {
            generation,
            outcome,
        } => {
            if generation != active_generation
                || bridge.get_session_state() != UiSessionState::Connected
            {
                return false;
            }
            let editor = from_ui_editor(bridge.get_selected_editor());
            match outcome {
                Ok(ping) => {
                    let latency = format!("{:.2}", ping.latency_ms).replace('.', ",");
                    bridge.set_editor_last_ping_label(
                        format!(
                            "Ping #{} · {} ms · {} B",
                            ping.seq, latency, ping.response_frame_bytes
                        )
                        .into(),
                    );
                    bridge.set_editor_stderr_log(sanitize_diagnostic_text(&ping.stderr_log).into());
                }
                Err(failure) => {
                    apply_session_dropped_state(
                        bridge,
                        editor,
                        &failure.step,
                        &failure.message,
                        &failure.stderr_log,
                    );
                }
            }
        }
        EditorEvent::Disconnected {
            generation,
            preserve_stderr,
            outcome,
        } => {
            if generation != active_generation
                || !preserve_stderr
                || bridge.get_session_state() != UiSessionState::Disconnected
            {
                return false;
            }
            match outcome {
                Ok(stderr_log) => {
                    let sanitized = sanitize_diagnostic_text(&stderr_log);
                    if !sanitized.is_empty() {
                        bridge.set_editor_stderr_log(sanitized.into());
                    }
                }
                Err(failure) => {
                    let sanitized = sanitize_diagnostic_text(&failure.stderr_log);
                    if !sanitized.is_empty() {
                        bridge.set_editor_stderr_log(sanitized.into());
                    }
                }
            }
        }
    }
    bridge.get_session_state() != prev_state
}

fn sync_connectability(bridge: &AppBridge<'_>, editor: EditorKind, state: UiSessionState) {
    if state == UiSessionState::Connecting {
        bridge.set_editor_can_connect(false);
        bridge.set_editor_connect_blocked_reason(CONNECTING_BLOCKED_REASON.into());
    } else if !editor.has_integrated_connector() {
        bridge.set_editor_can_connect(false);
        bridge.set_editor_connect_blocked_reason(editor.unavailable_explanation().into());
    } else {
        bridge.set_editor_can_connect(true);
        bridge.set_editor_connect_blocked_reason("".into());
    }
}

fn apply_disconnected_state(bridge: &AppBridge<'_>, editor: EditorKind, preserved_stderr: &str) {
    bridge.set_session_state(UiSessionState::Disconnected);
    bridge.set_editor_state_badge("[DESCONECTADO]".into());
    bridge.set_editor_status_label(format!("{}: Desconectado", editor.display_name()).into());
    bridge.set_editor_status_detail(
        "Nenhuma sessão ativa. Conecte o worker isolado do TraceDraw para inspecionar capacidades reais ou ative o Modo Simulação sem documentos."
            .into(),
    );
    bridge.set_editor_recovery_hint("".into());
    bridge.set_editor_last_known_step("".into());
    clear_session_metadata(bridge);
    bridge.set_editor_stderr_log(sanitize_diagnostic_text(preserved_stderr).into());
    set_capabilities(bridge, Vec::new());
    sync_connectability(bridge, editor, UiSessionState::Disconnected);
}

fn apply_unavailable_editor_state(bridge: &AppBridge<'_>, editor: EditorKind) {
    bridge.set_session_state(UiSessionState::Unavailable);
    bridge.set_editor_state_badge("[INDISPONÍVEL]".into());
    bridge.set_editor_status_label(format!("{}: Indisponível", editor.display_name()).into());
    bridge.set_editor_status_detail(editor.unavailable_explanation().into());
    bridge.set_editor_recovery_hint(
        "Selecione TraceDraw (1.º na prioridade oficial) para conexão real ou use o Modo Simulação para demonstração."
            .into(),
    );
    bridge.set_editor_last_known_step("".into());
    clear_session_metadata(bridge);
    bridge.set_editor_stderr_log("".into());
    set_capabilities(bridge, Vec::new());
    sync_connectability(bridge, editor, UiSessionState::Unavailable);
}

fn apply_connecting_state(bridge: &AppBridge<'_>, editor: EditorKind, detail: &str) {
    bridge.set_session_state(UiSessionState::Connecting);
    bridge.set_editor_state_badge("[CONECTANDO]".into());
    bridge.set_editor_status_label(format!("{}: Conectando…", editor.display_name()).into());
    bridge.set_editor_status_detail(detail.into());
    bridge.set_editor_recovery_hint("".into());
    bridge.set_editor_last_known_step("".into());
    clear_session_metadata(bridge);
    set_capabilities(bridge, Vec::new());
    sync_connectability(bridge, editor, UiSessionState::Connecting);
}

fn apply_connected_state(
    bridge: &AppBridge<'_>,
    editor: EditorKind,
    success: EditorConnectSuccess,
) {
    let diag = success.diagnosis;
    let engine_name = sanitize_metadata_field(&diag.engine_name);
    let engine_version = sanitize_metadata_field(&diag.engine_version);
    let short_rev: String = sanitize_metadata_field(&diag.engine_revision)
        .chars()
        .take(8)
        .collect();
    let engine_label = if short_rev.is_empty() {
        format!("{engine_name} {engine_version}")
    } else {
        format!("{engine_name} {engine_version} ({short_rev})")
    };

    let connector_name = sanitize_metadata_field(&diag.connector_name);
    let connector_version = sanitize_metadata_field(&diag.connector_version);
    let binary_display = sanitize_metadata_field(&success.binary_display);
    let connector_label = format!("{connector_name} {connector_version} · {binary_display}");

    bridge.set_session_state(UiSessionState::Connected);
    bridge.set_editor_state_badge("[CONECTADO]".into());
    bridge.set_editor_status_label(format!("{}: Conectado", editor.display_name()).into());
    bridge.set_editor_status_detail(
        "Sessão isolada ativa sobre JSON-RPC local (stdin/stdout). Capacidades abaixo refletem exatamente o manifesto negociado."
            .into(),
    );
    bridge.set_editor_recovery_hint("".into());
    bridge.set_editor_last_known_step("".into());
    bridge.set_editor_engine_label(engine_label.into());
    bridge.set_editor_connector_label(connector_label.into());
    bridge.set_editor_contract_label(sanitize_metadata_field(&diag.contract_version).into());
    bridge.set_editor_session_id(sanitize_metadata_field(&diag.session_id).into());
    bridge.set_editor_last_ping_label("Handshake concluído · pronto para ping".into());
    bridge.set_editor_stderr_log(sanitize_diagnostic_text(&success.stderr_log).into());

    let rows: Vec<CapabilityRow> = diag
        .capabilities
        .into_iter()
        .map(map_capability_row)
        .collect();
    set_capabilities(bridge, rows);
    sync_connectability(bridge, editor, UiSessionState::Connected);
}

fn apply_session_dropped_state(
    bridge: &AppBridge<'_>,
    editor: EditorKind,
    last_step: &str,
    message: &str,
    stderr_log: &str,
) {
    bridge.set_session_state(UiSessionState::SessionDropped);
    bridge.set_editor_state_badge("[QUEDA DE SESSÃO]".into());
    bridge
        .set_editor_status_label(format!("{}: Sessão interrompida", editor.display_name()).into());
    bridge.set_editor_status_detail(sanitize_metadata_field(message).into());
    bridge.set_editor_recovery_hint(PLG_04_PRESERVATION_HINT.into());
    bridge.set_editor_last_known_step(sanitize_metadata_field(last_step).into());
    bridge.set_editor_session_id("Sessão suspensa (PLG-04)".into());
    bridge.set_editor_last_ping_label("Sem resposta conclusiva".into());
    bridge.set_editor_stderr_log(sanitize_diagnostic_text(stderr_log).into());
    // Never keep stale verified capabilities after session drop; reconnect must re-evaluate.
    set_capabilities(bridge, Vec::new());
    sync_connectability(bridge, editor, UiSessionState::SessionDropped);
}

fn apply_simulated_state(bridge: &AppBridge<'_>, editor: EditorKind) {
    bridge.set_session_state(UiSessionState::Simulated);
    bridge.set_editor_state_badge("[SIMULAÇÃO]".into());
    bridge.set_editor_status_label(format!("Simulação ({})", editor.display_name()).into());
    bridge.set_editor_status_detail(
        "MODO DEMONSTRAÇÃO ativo (PLG-01 / LOT-04): nenhuma conexão real, alteração em documentos ou gravação de arquivos ocorre nesta sessão."
            .into(),
    );
    bridge.set_editor_recovery_hint(
        "Encerre a simulação ou conecte o TraceDraw quando quiser operar com o motor real.".into(),
    );
    bridge.set_editor_last_known_step("".into());
    bridge.set_editor_engine_label(
        format!("{} (simulado — sem motor real)", editor.display_name()).into(),
    );
    bridge.set_editor_connector_label("Sessão demonstrativa local".into());
    bridge.set_editor_contract_label(format!("{CONTRACT_VERSION} (não negociado)").into());
    bridge.set_editor_session_id("simulada-local".into());
    bridge.set_editor_last_ping_label("Sem IPC real em modo simulação".into());
    bridge.set_editor_stderr_log("".into());

    // Never report verified capabilities in Simulation Mode.
    let simulated_rows = [
        ("inspect_working_copy", "Leitura de cópia isolada"),
        ("apply_plan", "Edição transacional em cópia"),
        ("render_preview", "Prévia calibrada"),
        ("clip_to_mold", "Recorte no molde (PowerClip)"),
        ("export_unit", "Exportação em staging"),
    ]
    .into_iter()
    .map(|(id, label)| CapabilityRow {
        id: id.into(),
        label: label.into(),
        status: UiCapabilityStatus::Unverified,
        status_badge: "[NÃO VERIFICADA]".into(),
        note: "Modo simulação — nenhuma capacidade real foi verificada no editor.".into(),
    })
    .collect();
    set_capabilities(bridge, simulated_rows);
    sync_connectability(bridge, editor, UiSessionState::Simulated);
}

fn clear_session_metadata(bridge: &AppBridge<'_>) {
    bridge.set_editor_engine_label("—".into());
    bridge.set_editor_connector_label("—".into());
    bridge.set_editor_contract_label(format!("Esperado {CONTRACT_VERSION}").into());
    bridge.set_editor_session_id("—".into());
    bridge.set_editor_last_ping_label("—".into());
}

fn set_capabilities(bridge: &AppBridge<'_>, rows: Vec<CapabilityRow>) {
    let mut verified = 0i32;
    let mut unverified = 0i32;
    let mut unavailable = 0i32;
    for row in &rows {
        match row.status {
            UiCapabilityStatus::Verified => verified += 1,
            UiCapabilityStatus::Unverified => unverified += 1,
            UiCapabilityStatus::Unavailable => unavailable += 1,
        }
    }
    bridge.set_editor_verified_count(verified);
    bridge.set_editor_unverified_count(unverified);
    bridge.set_editor_unavailable_count(unavailable);
    let model = Rc::new(VecModel::from(rows));
    bridge.set_editor_capabilities(ModelRc::from(model));
}

fn map_capability_row(cap: CapabilityDescriptor) -> CapabilityRow {
    let clean_id = sanitize_metadata_field(&cap.name);
    let label = match clean_id.as_str() {
        "diagnose_session" => "Diagnóstico e handshake",
        "inspect_working_copy" => "Leitura de cópia isolada",
        "close_session" => "Encerramento cooperativo",
        "apply_plan" => "Edição transacional em cópia",
        "clip_to_mold" => "Recorte no molde (PowerClip)",
        "render_preview" => "Prévia calibrada (PNG)",
        "export_unit" => "Exportação em staging",
        "reconcile_artifacts" => "Reconciliação de artefatos",
        other => other,
    }
    .to_string();

    let (status, status_badge) = match cap.status {
        CapabilityStatus::Verified => (UiCapabilityStatus::Verified, "[CONFIRMADA]"),
        CapabilityStatus::Unverified => (UiCapabilityStatus::Unverified, "[NÃO VERIFICADA]"),
        CapabilityStatus::Unavailable => (UiCapabilityStatus::Unavailable, "[INDISPONÍVEL]"),
    };

    let note = cap
        .note
        .as_deref()
        .map(translate_known_note)
        .unwrap_or_else(|| "Sem observações adicionais do conector.".to_string());

    CapabilityRow {
        id: clean_id.into(),
        label: label.into(),
        status,
        status_badge: status_badge.into(),
        note: note.into(),
    }
}

fn translate_known_note(raw: &str) -> String {
    if raw.eq_ignore_ascii_case("Commercial authorization required") {
        "Autorização comercial obrigatória para operação real (VAL-04).".to_string()
    } else {
        sanitize_diagnostic_text(raw)
    }
}

fn from_ui_editor(ui_editor: UiEditorKind) -> EditorKind {
    match ui_editor {
        UiEditorKind::Tracedraw => EditorKind::TraceDraw,
        UiEditorKind::Coreldraw => EditorKind::CorelDraw,
        UiEditorKind::Illustrator => EditorKind::AdobeIllustrator,
    }
}

fn clear_notice(bridge: &AppBridge<'_>) {
    bridge.set_stage_notice_title("".into());
    bridge.set_stage_notice_message("".into());
}

fn bump_generation(shared: &Arc<(Mutex<SharedRuntime>, Condvar)>) -> u64 {
    let (lock, _) = &**shared;
    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    guard.active_generation = guard.active_generation.saturating_add(1);
    guard.active_generation
}

fn schedule_command(shared: &Arc<(Mutex<SharedRuntime>, Condvar)>, cmd: EditorCommand) {
    let (lock, cvar) = &**shared;
    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    if guard.shutdown {
        return;
    }
    guard.pending_cmd = Some(cmd);
    cvar.notify_all();
}

fn schedule_ping_if_idle(shared: &Arc<(Mutex<SharedRuntime>, Condvar)>) {
    let (lock, cvar) = &**shared;
    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    if guard.shutdown || guard.running || guard.ping_in_flight || guard.pending_cmd.is_some() {
        return;
    }
    let generation = guard.active_generation;
    guard.pending_cmd = Some(EditorCommand::Ping { generation });
    cvar.notify_all();
}
