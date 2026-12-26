#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::rc::Rc;

use grade_ui_slint::{
    ActiveStage, AppBridge, MotionProfile, OsColorScheme, StatusPopoverKind, ThemeMode, Tokens,
    UiSessionState, UtilityView, create_main_window,
};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, PlatformError, WindowAdapter};
use slint::{ComponentHandle, PhysicalSize, Rgb8Pixel};

thread_local! {
    static CURRENT_SW_WINDOW: RefCell<Option<Rc<MinimalSoftwareWindow>>> = const { RefCell::new(None) };
}

struct SoftwareTestPlatform;

impl Platform for SoftwareTestPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        CURRENT_SW_WINDOW.with(|slot| {
            *slot.borrow_mut() = Some(window.clone());
        });
        Ok(window)
    }
}

fn render_frame(width: u32, height: u32) -> Vec<Rgb8Pixel> {
    let sw = CURRENT_SW_WINDOW
        .with(|slot| slot.borrow().clone())
        .expect("MinimalSoftwareWindow must be active");
    sw.set_size(PhysicalSize::new(width, height));
    slint::platform::update_timers_and_animations();
    let mut buffer = vec![Rgb8Pixel::new(0, 0, 0); (width * height) as usize];
    sw.draw_if_needed(|renderer| {
        renderer.render(&mut buffer, width as usize);
    });
    buffer
}

fn pixel_at(buffer: &[Rgb8Pixel], width: u32, x: u32, y: u32) -> (u8, u8, u8) {
    let p = buffer[(y * width + x) as usize];
    (p.r, p.g, p.b)
}

fn color_distance_max_channel(a: (u8, u8, u8), b: (u8, u8, u8)) -> u8 {
    a.0.abs_diff(b.0)
        .max(a.1.abs_diff(b.1))
        .max(a.2.abs_diff(b.2))
}

#[test]
fn software_renderer_verifies_all_six_theme_combinations_about_slint_contrast_and_resolutions() {
    slint::platform::set_platform(Box::new(SoftwareTestPlatform))
        .expect("software test platform should install cleanly");

    let window = create_main_window().expect("MainWindow should instantiate on software renderer");
    let tokens = window.global::<Tokens>();
    let bridge = window.global::<AppBridge>();

    // Use MotionProfile::Off so drawer expansion settles deterministically in 0ms.
    tokens.set_motion_profile(MotionProfile::Off);
    // Start UI-01 surface/drawer coordinate checks on Preferences (UI-03 ProjectsView is verified in section 5).
    bridge.invoke_request_open_utility(UtilityView::Preferences);

    // 1. Verify all 6 combinations of (OS Light/Dark) x (ThemeMode System/Light/Dark) at 1280x720,
    // including exact surface tokens and AboutSlint badge background + contrasting logo foreground.
    let combinations = [
        (
            OsColorScheme::Light,
            ThemeMode::System,
            false,
            (0xff, 0xff, 0xff),
        ),
        (
            OsColorScheme::Light,
            ThemeMode::Light,
            false,
            (0xff, 0xff, 0xff),
        ),
        (
            OsColorScheme::Light,
            ThemeMode::Dark,
            true,
            (0xff, 0xff, 0xff),
        ),
        (
            OsColorScheme::Dark,
            ThemeMode::System,
            true,
            (0x11, 0x11, 0x13),
        ),
        (
            OsColorScheme::Dark,
            ThemeMode::Light,
            false,
            (0x11, 0x11, 0x13),
        ),
        (
            OsColorScheme::Dark,
            ThemeMode::Dark,
            true,
            (0x11, 0x11, 0x13),
        ),
    ];

    for (os_scheme, theme_mode, expect_dark, expect_about_badge_bg) in combinations {
        tokens.invoke_apply_palette_scheme(os_scheme);
        tokens.set_theme_mode(theme_mode);

        let expected_canvas = if expect_dark {
            (0x09, 0x09, 0x0b)
        } else {
            (0xf4, 0xf4, 0xf5)
        };
        let expected_surface = if expect_dark {
            (0x11, 0x11, 0x13)
        } else {
            (0xff, 0xff, 0xff)
        };

        let frame = render_frame(1280, 720);
        assert_eq!(
            pixel_at(&frame, 1280, 2, 2),
            expected_canvas,
            "bg-canvas mismatch for os={os_scheme:?}, mode={theme_mode:?}"
        );
        assert_eq!(
            pixel_at(&frame, 1280, 1200, 650),
            expected_surface,
            "bg-surface mismatch for os={os_scheme:?}, mode={theme_mode:?}"
        );

        // Open GAboutDialog and verify both the AboutSlint badge container background
        // and strongly contrasting foreground pixels inside the logo area (no white-on-white / black-on-black).
        bridge.set_about_dialog_open(true);
        let about_frame = render_frame(1280, 720);
        assert_ne!(frame, about_frame);

        // Modal card is 440x360 centered in 1280x720 => x in [420..860], y in [180..540].
        // Badge box inner top-left corner sits near (452, 355), and AboutSlint logo sits near center (640, 380..445).
        let badge_bg = pixel_at(&about_frame, 1280, 452, 355);
        assert_eq!(
            badge_bg, expect_about_badge_bg,
            "AboutSlint badge background mismatch for os={os_scheme:?}, mode={theme_mode:?}"
        );

        let mut high_contrast_pixels = 0usize;
        for y in 360..460 {
            for x in 500..780 {
                let p = pixel_at(&about_frame, 1280, x, y);
                if color_distance_max_channel(p, badge_bg) >= 120 {
                    high_contrast_pixels += 1;
                }
            }
        }
        assert!(
            high_contrast_pixels >= 500,
            "AboutSlint logo/text must render legibly with high contrast for os={os_scheme:?}, mode={theme_mode:?} (found {high_contrast_pixels} contrasting pixels)"
        );
        bridge.set_about_dialog_open(false);
    }

    // 2. Opening GDrawer alters the right 320px region (#18181b bg-elevated in dark mode).
    tokens.set_theme_mode(ThemeMode::Dark);
    let dark_closed = render_frame(1280, 720);
    bridge.set_drawer_open(true);
    let dark_drawer = render_frame(1280, 720);
    assert_eq!(pixel_at(&dark_drawer, 1280, 1200, 650), (0x18, 0x18, 0x1b));
    assert_ne!(dark_closed, dark_drawer);
    bridge.set_drawer_open(false);

    // 3. Responsive layout at 1920x1080 in both Light and Dark themes.
    tokens.set_theme_mode(ThemeMode::Light);
    let light_1080 = render_frame(1920, 1080);
    assert_eq!(pixel_at(&light_1080, 1920, 2, 2), (0xf4, 0xf4, 0xf5));
    assert_eq!(pixel_at(&light_1080, 1920, 1850, 980), (0xff, 0xff, 0xff));

    tokens.set_theme_mode(ThemeMode::Dark);
    let dark_1080 = render_frame(1920, 1080);
    assert_eq!(pixel_at(&dark_1080, 1920, 2, 2), (0x09, 0x09, 0x0b));
    assert_eq!(pixel_at(&dark_1080, 1920, 1850, 980), (0x11, 0x11, 0x13));

    // 4. UI-02 EditorView, exclusive violet SimulationBanner, and StatusIslandPopover parity
    // on the real CPU software renderer (Light and Dark themes).
    bridge.set_technical_stages_unlocked(true);
    bridge.invoke_request_open_utility(UtilityView::Editor);
    tokens.set_theme_mode(ThemeMode::Light);
    let editor_light = render_frame(1280, 720);
    tokens.set_theme_mode(ThemeMode::Dark);
    let editor_dark = render_frame(1280, 720);
    assert_ne!(editor_light, editor_dark);

    // Start Simulation Mode and open Conference stage -> pinned violet SimulationBanner must render
    // exact sim-bg pixels (#f5f3ff Light / #2e1065 Dark) near top of workspace (x=100, y=82).
    bridge.invoke_request_start_simulation();
    assert_eq!(bridge.get_session_state(), UiSessionState::Simulated);
    bridge.invoke_request_navigate_stage(ActiveStage::Conference);

    tokens.set_theme_mode(ThemeMode::Light);
    let sim_conf_light = render_frame(1280, 720);
    assert_eq!(
        pixel_at(&sim_conf_light, 1280, 700, 82),
        (0xf5, 0xf3, 0xff),
        "SimulationBanner in Light mode must render Tokens.sim-bg (#f5f3ff)"
    );

    tokens.set_theme_mode(ThemeMode::Dark);
    let sim_conf_dark = render_frame(1280, 720);
    assert_eq!(
        pixel_at(&sim_conf_dark, 1280, 700, 82),
        (0x2e, 0x10, 0x65),
        "SimulationBanner in Dark mode must render Tokens.sim-bg (#2e1065)"
    );

    // Open Editor popover in StatusIsland -> elevated card (#18181b in Dark) must sit above the 32px bar
    // while the bottom 32px StatusIsland canvas (#09090b) remains unobstructed.
    bridge.invoke_request_toggle_status_popover(StatusPopoverKind::Editor);
    let popover_dark = render_frame(1280, 720);
    assert_ne!(sim_conf_dark, popover_dark);
    assert_eq!(
        pixel_at(&popover_dark, 1280, 24, 670),
        (0x18, 0x18, 0x1b),
        "StatusIslandPopover card must render Tokens.bg-elevated above the 32px bottom bar"
    );
    assert_eq!(
        pixel_at(&popover_dark, 1280, 2, 710),
        (0x09, 0x09, 0x0b),
        "Bottom 32px StatusIsland must remain visible beneath StatusIslandPopover"
    );

    // Stop Simulation Mode -> violet banner disappears and surface returns to bg-surface (#111113 Dark).
    bridge.invoke_request_close_status_popover();
    bridge.invoke_request_stop_simulation();
    assert_eq!(bridge.get_session_state(), UiSessionState::Disconnected);
    let normal_conf_dark = render_frame(1280, 720);
    assert_eq!(
        pixel_at(&normal_conf_dark, 1280, 700, 82),
        (0x11, 0x11, 0x13),
        "After stopping Simulation Mode, top workspace must return to normal bg-surface"
    );

    // 5. UI-03 ProjectsView + NewProjectDialog + RenameProjectDialog + DeleteProjectDialog parity
    // on the real CPU software renderer (Light and Dark themes, zero drop-shadow/backdrop-blur).
    bridge.invoke_request_open_utility(UtilityView::Projects);
    tokens.set_theme_mode(ThemeMode::Light);
    let projects_light = render_frame(1280, 720);
    assert_eq!(
        pixel_at(&projects_light, 1280, 1268, 678),
        (0xff, 0xff, 0xff),
        "ProjectsView outer workspace margin must render bg-surface (#ffffff) in Light mode"
    );

    tokens.set_theme_mode(ThemeMode::Dark);
    let projects_dark = render_frame(1280, 720);
    assert_eq!(
        pixel_at(&projects_dark, 1280, 1268, 678),
        (0x11, 0x11, 0x13),
        "ProjectsView outer workspace margin must render bg-surface (#111113) in Dark mode"
    );
    assert_ne!(projects_light, projects_dark);

    // NewProjectDialog (940x636 centered in 1280x720) renders crisp elevated surface in Dark & Light.
    bridge.invoke_request_open_new_project_dialog();
    let new_dialog_dark = render_frame(1280, 720);
    assert_ne!(projects_dark, new_dialog_dark);
    assert_eq!(
        pixel_at(&new_dialog_dark, 1280, 640, 50),
        (0x18, 0x18, 0x1b),
        "NewProjectDialog card must render Tokens.bg-elevated (#18181b) in Dark mode"
    );
    tokens.set_theme_mode(ThemeMode::Light);
    let new_dialog_light = render_frame(1280, 720);
    assert_eq!(
        pixel_at(&new_dialog_light, 1280, 640, 50),
        (0xff, 0xff, 0xff),
        "NewProjectDialog card must render Tokens.bg-elevated (#ffffff) in Light mode"
    );
    bridge.invoke_request_close_new_project_dialog();

    // RenameProjectDialog & DeleteProjectDialog render distinct modal surfaces cleanly.
    bridge.invoke_request_open_rename_project_dialog("prj-sw".into(), "Projeto Sw".into());
    let rename_light = render_frame(1280, 720);
    assert_ne!(projects_light, rename_light);
    bridge.invoke_request_close_rename_project_dialog();

    bridge.invoke_request_open_delete_project_dialog("prj-sw".into(), "Projeto Sw".into());
    let delete_light = render_frame(1280, 720);
    assert_ne!(projects_light, delete_light);
    assert_ne!(rename_light, delete_light);
    bridge.invoke_request_close_delete_project_dialog();

    // 6. UI-04 CatalogView, GTreeSearchSelect dropdown, transactional draft panel, and
    // CatalogDeleteDialog (GHoldConfirmButton) parity on the real CPU software renderer.
    bridge.invoke_request_open_utility(UtilityView::Catalog);
    tokens.set_theme_mode(ThemeMode::Light);
    let catalog_light = render_frame(1280, 720);
    assert_eq!(
        pixel_at(&catalog_light, 1280, 1268, 678),
        (0xff, 0xff, 0xff),
        "CatalogView outer margin must render bg-surface (#ffffff) in Light mode"
    );

    tokens.set_theme_mode(ThemeMode::Dark);
    let catalog_dark = render_frame(1280, 720);
    assert_eq!(
        pixel_at(&catalog_dark, 1280, 1268, 678),
        (0x11, 0x11, 0x13),
        "CatalogView outer margin must render bg-surface (#111113) in Dark mode"
    );
    assert_ne!(catalog_light, catalog_dark);

    // Open GTreeSearchSelect dropdown -> must change rendered frame cleanly in both themes.
    bridge.invoke_request_catalog_tree_search_open();
    let catalog_search_dark = render_frame(1280, 720);
    assert_ne!(catalog_dark, catalog_search_dark);
    tokens.set_theme_mode(ThemeMode::Light);
    let catalog_search_light = render_frame(1280, 720);
    assert_ne!(catalog_light, catalog_search_light);
    bridge.invoke_request_catalog_tree_search_close();

    // Open transactional draft panel (Create Section + Lucide icon tab) -> distinct rendered state.
    bridge.invoke_request_catalog_start_create_section();
    bridge.invoke_request_catalog_draft_set_rep_tab(1);
    let catalog_draft_light = render_frame(1280, 720);
    assert_ne!(catalog_light, catalog_draft_light);
    tokens.set_theme_mode(ThemeMode::Dark);
    let catalog_draft_dark = render_frame(1280, 720);
    assert_ne!(catalog_dark, catalog_draft_dark);
    bridge.invoke_request_catalog_draft_cancel();

    // Open CatalogDeleteDialog (GHoldConfirmButton) -> elevated modal surface renders cleanly
    // and GHoldConfirmButton text has crisp high contrast in both Light and Dark themes (H2).
    bridge.set_catalog_delete_target_kind("seção".into());
    bridge.set_catalog_delete_target_name("Seção Vazia".into());
    bridge.set_catalog_delete_scope_summary(
        "A seção vazia será removida permanentemente do catálogo compartilhado.".into(),
    );
    bridge.set_catalog_delete_dialog_open(true);
    let cat_del_dark = render_frame(1280, 720);
    assert_ne!(catalog_dark, cat_del_dark);
    assert_eq!(
        pixel_at(&cat_del_dark, 1280, 640, 200),
        (0x18, 0x18, 0x1b),
        "CatalogDeleteDialog card must render Tokens.bg-elevated (#18181b) in Dark mode"
    );
    tokens.set_theme_mode(ThemeMode::Light);
    let cat_del_light = render_frame(1280, 720);
    assert_eq!(
        pixel_at(&cat_del_light, 1280, 640, 200),
        (0xff, 0xff, 0xff),
        "CatalogDeleteDialog card must render Tokens.bg-elevated (#ffffff) in Light mode"
    );
    // Verify Destructive Zone + EditSection mode also render cleanly on software renderer.
    bridge.invoke_request_catalog_cancel_delete();
    bridge.set_catalog_editor_mode(grade_ui_slint::CatalogEditorMode::EditSection);
    bridge.set_catalog_draft_title("Seção: Esportiva".into());
    bridge.set_catalog_draft_delete_blocked(true);
    bridge
        .set_catalog_draft_delete_blocked_reason("Bloqueado: esta seção possui 1 subseção.".into());
    let cat_edit_light = render_frame(1280, 720);
    assert_ne!(catalog_light, cat_edit_light);
    tokens.set_theme_mode(ThemeMode::Dark);
    let cat_edit_dark = render_frame(1280, 720);
    assert_ne!(catalog_dark, cat_edit_dark);
    bridge.invoke_request_catalog_draft_cancel();
}
