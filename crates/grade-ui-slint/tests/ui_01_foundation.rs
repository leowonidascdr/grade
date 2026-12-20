#![forbid(unsafe_code)]

use std::cell::Cell;
use std::fs;
use std::path::Path;
use std::time::Duration;

use grade_ui_slint::{
    ActiveStage, AppBridge, MainWindow, MotionProfile, OsColorScheme, ThemeMode, Tokens,
    UtilityView, create_main_window,
};
use i_slint_backend_testing::{ElementHandle, ElementQuery, mock_elapsed_time};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{Color, ComponentHandle, LogicalSize, SharedString};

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

fn create_sized_window() -> MainWindow {
    ensure_testing_backend();
    let window = create_main_window().expect("MainWindow should instantiate on testing backend");
    window.window().dispatch_event(WindowEvent::Resized {
        size: LogicalSize::new(1280.0, 720.0),
    });
    window
        .window()
        .dispatch_event(WindowEvent::WindowActiveChanged(true));
    mock_elapsed_time(Duration::from_millis(16));
    window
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

fn drawer_width(window: &MainWindow) -> f32 {
    ElementQuery::from_root(window)
        .match_type_name("GDrawer")
        .find_first()
        .expect("GDrawer must exist in MainWindow")
        .size()
        .width
}

#[test]
fn theme_mode_system_tracks_palette_color_scheme_and_manual_overrides_update_surfaces() {
    let window = create_sized_window();
    let tokens = window.global::<Tokens>();

    assert_eq!(tokens.get_theme_mode(), ThemeMode::System);

    // Given ThemeMode::System, when Palette.color-scheme switches to Dark, Tokens.is-dark becomes true.
    tokens.invoke_apply_palette_scheme(OsColorScheme::Dark);
    assert!(tokens.get_is_dark());
    assert_eq!(tokens.get_bg_canvas(), Color::from_rgb_u8(0x09, 0x09, 0x0b));
    assert_eq!(
        tokens.get_bg_surface(),
        Color::from_rgb_u8(0x11, 0x11, 0x13)
    );
    assert_eq!(
        tokens.get_text_primary(),
        Color::from_rgb_u8(0xfa, 0xfa, 0xfa)
    );

    // When Palette.color-scheme switches to Light, Tokens.is-dark becomes false immediately.
    tokens.invoke_apply_palette_scheme(OsColorScheme::Light);
    assert!(!tokens.get_is_dark());
    assert_eq!(tokens.get_bg_canvas(), Color::from_rgb_u8(0xf4, 0xf4, 0xf5));
    assert_eq!(
        tokens.get_bg_surface(),
        Color::from_rgb_u8(0xff, 0xff, 0xff)
    );
    assert_eq!(
        tokens.get_text_primary(),
        Color::from_rgb_u8(0x09, 0x09, 0x0b)
    );

    // Open Preferências e Sobre where ThemeMode controls live (UI-03 replaced startup Projects screen).
    find_by_label(&window, "Preferências e Sobre").mock_single_click(PointerEventButton::Left);

    // Clicking Theme -> Dark overrides Light OS immediately without restarting.
    find_by_label(&window, "Tema: Escuro").mock_single_click(PointerEventButton::Left);
    assert_eq!(tokens.get_theme_mode(), ThemeMode::Dark);
    assert!(tokens.get_is_dark());
    assert_eq!(tokens.get_bg_canvas(), Color::from_rgb_u8(0x09, 0x09, 0x0b));

    // Switching OS to Dark while ThemeMode::Light is selected must keep Light surfaces.
    tokens.invoke_apply_palette_scheme(OsColorScheme::Dark);
    find_by_label(&window, "Tema: Claro").mock_single_click(PointerEventButton::Left);
    assert_eq!(tokens.get_theme_mode(), ThemeMode::Light);
    assert!(!tokens.get_is_dark());
    assert_eq!(tokens.get_bg_canvas(), Color::from_rgb_u8(0xf4, 0xf4, 0xf5));

    // Returning to ThemeMode::System resumes tracking the active OS Dark Palette.color-scheme.
    find_by_label(&window, "Tema: Sistema").mock_single_click(PointerEventButton::Left);
    assert_eq!(tokens.get_theme_mode(), ThemeMode::System);
    assert!(tokens.get_is_dark());
}

#[test]
fn motion_profile_updates_durations_and_drawer_width_progression() {
    let window = create_sized_window();
    let tokens = window.global::<Tokens>();
    let bridge = window.global::<AppBridge>();

    // Full profile: 120ms micro / 180ms panel; drawer animates smoothly over 180ms.
    assert_eq!(tokens.get_motion_profile(), MotionProfile::Full);
    assert_eq!(tokens.get_dur_micro(), 120);
    assert_eq!(tokens.get_dur_panel(), 180);
    assert_eq!(drawer_width(&window), 0.0);

    find_by_label(&window, "Abrir painel lateral").mock_single_click(PointerEventButton::Left);
    assert!(bridge.get_drawer_open());
    mock_elapsed_time(Duration::from_millis(60));
    let mid_width = drawer_width(&window);
    assert!(
        mid_width > 0.0 && mid_width < 320.0,
        "under MotionProfile::Full drawer width at 60ms should be mid-transition, got {mid_width}"
    );
    mock_elapsed_time(Duration::from_millis(140));
    assert!(
        (drawer_width(&window) - 320.0).abs() < 0.5,
        "drawer should reach 320px after 180ms"
    );

    send_key(&window, Key::Escape);
    mock_elapsed_time(Duration::from_millis(200));
    assert!(!bridge.get_drawer_open());
    assert_eq!(drawer_width(&window), 0.0);

    // Open Preferências e Sobre where MotionProfile controls live.
    find_by_label(&window, "Preferências e Sobre").mock_single_click(PointerEventButton::Left);

    // Reduced profile: 60ms micro / 80ms panel.
    find_by_label(&window, "Movimento: Reduzido").mock_single_click(PointerEventButton::Left);
    assert_eq!(tokens.get_motion_profile(), MotionProfile::Reduced);
    assert_eq!(tokens.get_dur_micro(), 60);
    assert_eq!(tokens.get_dur_panel(), 80);

    find_by_label(&window, "Abrir painel lateral").mock_single_click(PointerEventButton::Left);
    mock_elapsed_time(Duration::from_millis(90));
    assert!((drawer_width(&window) - 320.0).abs() < 0.5);

    send_key(&window, Key::Escape);
    mock_elapsed_time(Duration::from_millis(90));
    assert_eq!(drawer_width(&window), 0.0);

    // Off profile: 0ms micro / 0ms panel; opening GDrawer snaps to 320px at 0ms.
    find_by_label(&window, "Movimento: Desligado").mock_single_click(PointerEventButton::Left);
    assert_eq!(tokens.get_motion_profile(), MotionProfile::Off);
    assert_eq!(tokens.get_dur_micro(), 0);
    assert_eq!(tokens.get_dur_panel(), 0);

    find_by_label(&window, "Abrir painel lateral").mock_single_click(PointerEventButton::Left);
    assert!(bridge.get_drawer_open());
    assert_eq!(tokens.get_dur_panel(), 0);
    assert!(
        (drawer_width(&window) - 320.0).abs() < 0.5,
        "under MotionProfile::Off drawer must open immediately to 320px without animation delay"
    );

    send_key(&window, Key::Escape);
    assert!(!bridge.get_drawer_open());
    assert_eq!(drawer_width(&window), 0.0);
}

#[test]
fn about_dialog_displays_about_slint_traps_focus_and_blocks_background_shortcuts() {
    let window = create_sized_window();
    let bridge = window.global::<AppBridge>();

    assert!(!bridge.get_about_dialog_open());
    assert!(
        ElementHandle::find_by_accessible_label(&window, "#MadeWithSlint")
            .next()
            .is_none(),
        "AboutSlint should only appear once the About dialog is opened"
    );

    // Open About dialog from the bottom StatusIsland attribution button.
    find_by_label(&window, "Sobre o Grade e atribuição Slint")
        .mock_single_click(PointerEventButton::Left);
    mock_elapsed_time(Duration::from_millis(16));
    assert!(bridge.get_about_dialog_open());

    // Mandatory AboutSlint widget must be present with non-zero geometry.
    let slint_logo = find_by_label(&window, "#MadeWithSlint");
    let logo_size = slint_logo.size();
    assert!(
        logo_size.width > 0.0 && logo_size.height > 0.0,
        "AboutSlint logo must have non-zero visible bounds, got {logo_size:?}"
    );

    // Background shortcuts must be ignored while the modal is open.
    send_ctrl_key(&window, true, "P");
    assert!(
        !bridge.get_drawer_open(),
        "Ctrl+Shift+P must not open GDrawer behind open GAboutDialog"
    );
    send_ctrl_key(&window, false, "2");
    assert!(
        bridge.get_stage_notice_message().is_empty(),
        "Ctrl+2 must not fire behind open GAboutDialog"
    );

    // Tab and Shift+Tab must stay trapped inside GAboutDialog's close buttons
    // (pressing Return after several Tabs closes the dialog rather than activating background controls).
    for _ in 0..5 {
        send_key(&window, Key::Tab);
    }
    send_shift_tab(&window);
    assert!(
        bridge.get_about_dialog_open(),
        "Tab/Shift+Tab alone must not leak or close the modal"
    );
    send_key(&window, Key::Return);
    assert!(
        !bridge.get_about_dialog_open(),
        "Return after trapped Tab cycling inside GAboutDialog must activate its Close button"
    );
    assert_eq!(
        bridge.get_active_utility(),
        UtilityView::Projects,
        "modal Return must not have triggered any background navigation control"
    );

    // Reopen via header primary action on Preferências e Sobre, close via Escape, and verify Ctrl+Shift+P still works.
    find_by_label(&window, "Preferências e Sobre").mock_single_click(PointerEventButton::Left);
    find_by_label(&window, "Abrir diálogo Sobre o Grade")
        .mock_single_click(PointerEventButton::Left);
    mock_elapsed_time(Duration::from_millis(16));
    assert!(bridge.get_about_dialog_open());
    send_key(&window, Key::Escape);
    assert!(!bridge.get_about_dialog_open());

    // Reopen and close via clicking footer Close button, then verify window shortcuts remain active.
    find_by_label(&window, "Abrir diálogo Sobre o Grade")
        .mock_single_click(PointerEventButton::Left);
    mock_elapsed_time(Duration::from_millis(16));
    find_by_label(&window, "Confirmar fechamento do diálogo Sobre")
        .mock_single_click(PointerEventButton::Left);
    assert!(!bridge.get_about_dialog_open());

    send_ctrl_key(&window, true, "P");
    assert!(
        bridge.get_drawer_open(),
        "Ctrl+Shift+P must still work immediately after closing GAboutDialog by click"
    );
}

#[test]
fn window_shortcuts_work_at_startup_and_after_dismissing_overlays_via_click() {
    let window = create_sized_window();
    let bridge = window.global::<AppBridge>();

    // Ctrl+Shift+P must work immediately on startup without any prior click or Tab.
    assert!(!bridge.get_drawer_open());
    send_ctrl_key(&window, true, "P");
    assert!(
        bridge.get_drawer_open(),
        "Ctrl+Shift+P must open GDrawer immediately at startup"
    );

    // Closing GDrawer by clicking its mounted Close button (after 180ms open animation settles)
    // must restore focus so Ctrl+Shift+P still works.
    mock_elapsed_time(Duration::from_millis(200));
    find_by_label(&window, "Fechar painel lateral").mock_single_click(PointerEventButton::Left);
    assert!(!bridge.get_drawer_open());
    send_ctrl_key(&window, true, "P");
    assert!(
        bridge.get_drawer_open(),
        "Ctrl+Shift+P must continue working after closing GDrawer via click"
    );
    send_key(&window, Key::Escape);
    assert!(!bridge.get_drawer_open());

    // Ctrl+1..4 navigate Demanda or show PRJ-03 lock notice; dismissing notice via click keeps shortcuts alive.
    send_ctrl_key(&window, false, "1");
    assert_eq!(bridge.get_active_utility(), UtilityView::None);
    assert_eq!(bridge.get_active_stage(), ActiveStage::Demand);

    send_ctrl_key(&window, false, "3");
    assert!(bridge.get_stage_notice_title().contains("Conferência"));
    assert!(bridge.get_stage_notice_message().contains("PRJ-03"));

    find_by_label(&window, "Dispensar aviso de bloqueio")
        .mock_single_click(PointerEventButton::Left);
    assert!(bridge.get_stage_notice_message().is_empty());

    send_ctrl_key(&window, true, "P");
    assert!(
        bridge.get_drawer_open(),
        "Ctrl+Shift+P must keep working after dismissing the lock notice via click"
    );
}

#[test]
fn segmented_tabs_arrow_keys_move_both_selection_and_focus_across_all_three_options() {
    let window = create_sized_window();
    let tokens = window.global::<Tokens>();

    // Focus first Theme segment ("Tema: Sistema") in Preferências e Sobre and step through all 3 options with RightArrow.
    find_by_label(&window, "Preferências e Sobre").mock_single_click(PointerEventButton::Left);
    find_by_label(&window, "Tema: Sistema").mock_single_click(PointerEventButton::Left);
    assert_eq!(tokens.get_theme_mode(), ThemeMode::System);

    send_key(&window, Key::RightArrow);
    assert_eq!(
        tokens.get_theme_mode(),
        ThemeMode::Light,
        "first RightArrow must move from Sistema to Claro"
    );

    send_key(&window, Key::RightArrow);
    assert_eq!(
        tokens.get_theme_mode(),
        ThemeMode::Dark,
        "second RightArrow must move from Claro to Escuro (focus must advance, not stay stuck)"
    );

    send_key(&window, Key::RightArrow);
    assert_eq!(
        tokens.get_theme_mode(),
        ThemeMode::System,
        "third RightArrow must wrap from Escuro back to Sistema"
    );

    // Step in reverse with LeftArrow across all 3 options.
    send_key(&window, Key::LeftArrow);
    assert_eq!(tokens.get_theme_mode(), ThemeMode::Dark);
    send_key(&window, Key::LeftArrow);
    assert_eq!(tokens.get_theme_mode(), ThemeMode::Light);
    send_key(&window, Key::LeftArrow);
    assert_eq!(tokens.get_theme_mode(), ThemeMode::System);
}

#[test]
fn locked_stages_and_blocked_button_always_explain_cause_never_silent() {
    let window = create_sized_window();
    let bridge = window.global::<AppBridge>();

    assert!(!bridge.get_technical_stages_unlocked());
    assert_eq!(bridge.get_active_utility(), UtilityView::Projects);

    for (label, expected_name) in [
        ("Etapa 2: Peças e Regras (bloqueada)", "Peças e Regras"),
        ("Etapa 3: Conferência (bloqueada)", "Conferência"),
        ("Etapa 4: Produção (bloqueada)", "Produção"),
    ] {
        find_by_label(&window, label).mock_single_click(PointerEventButton::Left);
        assert_eq!(
            bridge.get_active_utility(),
            UtilityView::Projects,
            "clicking locked stage must not enter that stage"
        );
        assert!(
            bridge.get_stage_notice_title().contains(expected_name),
            "notice title should name blocked stage {expected_name}, got {:?}",
            bridge.get_stage_notice_title()
        );
        assert!(
            bridge.get_stage_notice_message().contains("PRJ-03"),
            "notice message should cite PRJ-03 guidance, got {:?}",
            bridge.get_stage_notice_message()
        );
    }

    // Dismissing the notice clears it cleanly.
    find_by_label(&window, "Dispensar aviso de bloqueio")
        .mock_single_click(PointerEventButton::Left);
    assert!(bridge.get_stage_notice_message().is_empty());

    // Blocked GButton on Preferências e Sobre explains why it is unavailable instead of staying silent.
    find_by_label(&window, "Preferências e Sobre").mock_single_click(PointerEventButton::Left);
    find_by_label(&window, "Ação bloqueada de demonstração de PRJ-03")
        .mock_single_click(PointerEventButton::Left);
    assert!(bridge.get_stage_notice_message().contains("PRJ-03"));

    // Unlocked stage 1 (Demanda) and global SideRail utilities navigate freely.
    find_by_label(&window, "Etapa 1: Demanda").mock_single_click(PointerEventButton::Left);
    assert_eq!(bridge.get_active_utility(), UtilityView::None);
    assert_eq!(bridge.get_active_stage(), ActiveStage::Demand);
    assert!(bridge.get_stage_notice_message().is_empty());

    find_by_label(&window, "Editor e Diagnóstico").mock_single_click(PointerEventButton::Left);
    assert_eq!(bridge.get_active_utility(), UtilityView::Editor);
    assert!(bridge.get_view_subtitle().contains("TraceDraw"));
}

#[test]
fn keyboard_tab_traversal_moves_focus_across_shell_controls_and_activates_on_enter_and_space() {
    let window = create_sized_window();
    let bridge = window.global::<AppBridge>();
    let tokens = window.global::<Tokens>();

    // Walk TopBar strictly via Tab + Return / Space:
    // 1: Projetos, 2: Etapa 1 (Demanda), 3: Etapa 2 (bloqueada), 4: Etapa 3, 5: Etapa 4, 6: Painel lateral
    send_key(&window, Key::Tab); // TopBar: Projetos
    send_key(&window, Key::Tab); // TopBar: Etapa 1 Demanda
    send_key(&window, Key::Return);
    assert_eq!(bridge.get_active_utility(), UtilityView::None);
    assert_eq!(bridge.get_active_stage(), ActiveStage::Demand);

    send_key(&window, Key::Tab); // TopBar: Etapa 2 Peças e Regras (bloqueada)
    send_text_key(&window, " "); // Space must also activate focused control
    assert!(
        bridge.get_stage_notice_message().contains("PRJ-03"),
        "activating locked stage via Space must explain PRJ-03"
    );
    send_key(&window, Key::Escape);
    assert!(
        bridge.get_stage_notice_message().is_empty(),
        "Escape must bubble up and dismiss the lock notice"
    );

    // Shift+Tab walks backward to Demanda, then forward to Painel lateral
    send_shift_tab(&window); // Back to Etapa 1 Demanda
    send_key(&window, Key::Tab); // Etapa 2
    send_key(&window, Key::Tab); // Etapa 3
    send_key(&window, Key::Tab); // Etapa 4
    send_key(&window, Key::Tab); // Painel lateral (GButton)
    send_key(&window, Key::Return);
    assert!(
        bridge.get_drawer_open(),
        "pressing Return on focused TopBar GButton must open GDrawer"
    );
    send_key(&window, Key::Escape);
    assert!(!bridge.get_drawer_open(), "Escape must close GDrawer");

    // Re-walk from window-keys into SideRail: 1..6 TopBar, 7: Projetos, 8: Catálogo
    for _ in 0..8 {
        send_key(&window, Key::Tab);
    }
    send_key(&window, Key::Return);
    assert_eq!(
        bridge.get_active_utility(),
        UtilityView::Catalog,
        "Tab + Return must navigate SideRail utilities"
    );

    // Continue Tab through remaining SideRail (Tamanhos, Modelos, Editor, Preferências)
    // and open Preferências via Return to reach Theme/Motion/About controls.
    for _ in 0..4 {
        send_key(&window, Key::Tab);
    }
    send_key(&window, Key::Return);
    assert_eq!(
        bridge.get_active_utility(),
        UtilityView::Preferences,
        "Tab + Return on SideRail Preferências must open Preferences view"
    );
    send_key(&window, Key::Tab); // Header primary GButton: Sobre e licença
    send_key(&window, Key::Tab); // Tema: Sistema
    send_key(&window, Key::Tab); // Tema: Claro
    send_key(&window, Key::Tab); // Tema: Escuro
    send_key(&window, Key::Return);
    assert_eq!(
        tokens.get_theme_mode(),
        ThemeMode::Dark,
        "Tab + Return on Theme segmented tab must switch to Dark mode"
    );

    // Continue Tab through Motion tabs (3), workspace buttons (2), StatusIsland pills
    // (editor, resources, license = 3) and About (1).
    for _ in 0..9 {
        send_key(&window, Key::Tab);
    }
    send_key(&window, Key::Return);
    assert!(
        bridge.get_about_dialog_open(),
        "Tab + Return on StatusIsland About button must open GAboutDialog"
    );
    send_key(&window, Key::Escape);
    assert!(
        !bridge.get_about_dialog_open(),
        "Escape must close GAboutDialog"
    );
}

#[test]
fn ui_slint_files_forbid_drop_shadow_backdrop_blur_and_misused_simulation_violet() {
    let ui_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui");
    let mut slint_files = Vec::new();
    collect_slint_files(&ui_dir, &mut slint_files);
    assert!(
        slint_files.len() >= 8,
        "expected modular .slint files under ui/, found {}",
        slint_files.len()
    );

    let mut found_about_slint = false;
    for path in slint_files {
        let content = fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("failed reading {}: {err}", path.display()));
        let code_only: String = content
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");

        assert!(
            !code_only.contains("drop-shadow"),
            "{} must not use drop-shadow (incompatible with software renderer parity)",
            path.display()
        );
        assert!(
            !code_only.contains("backdrop-blur"),
            "{} must not use backdrop-blur",
            path.display()
        );

        let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let simulation_violet_allowed = matches!(
            file_name,
            "tokens.slint"
                | "simulation_banner.slint"
                | "editor_view.slint"
                | "status_island.slint"
        );
        if !simulation_violet_allowed {
            assert!(
                !code_only.contains("Tokens.sim-"),
                "{} must not use simulation violet tokens outside authorized Simulation Mode components",
                path.display()
            );
        }
        if code_only.contains("AboutSlint") {
            found_about_slint = true;
        }
    }

    assert!(
        found_about_slint,
        "AboutSlint widget must be present in ui/"
    );
}

fn collect_slint_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for entry in fs::read_dir(dir).expect("read ui directory") {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            collect_slint_files(&path, out);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("slint") {
            out.push(path);
        }
    }
}
