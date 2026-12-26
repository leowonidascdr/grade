#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use grade_ui_slint::{
    ActiveStage, AppBridge, CatalogMoveDestination, DemandConfirmKind, DemandPendingIssueRow,
    DemandPickerOption, DemandSummaryRow, DemandUnresolvedBucketRow, DemandVariationChip,
    DemandVirtualRow, ImportColumnHeader, ImportSampleCell, ImportSampleRow, ImportSheetTab,
    ImportTargetOption, MotionProfile, OsColorScheme, StatusPopoverKind, ThemeMode, Tokens,
    TreeSearchRow, UiSessionState, UtilityView, create_main_window,
};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, PlatformError, WindowAdapter};
use slint::{ComponentHandle, ModelRc, PhysicalSize, Rgb8Pixel, VecModel};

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

fn maybe_save_snapshot(name: &str, width: u32, height: u32, buffer: &[Rgb8Pixel]) {
    let Ok(dir) = std::env::var("GRADE_UI_SNAPSHOT_DIR") else {
        return;
    };
    let out_dir = Path::new(&dir);
    std::fs::create_dir_all(out_dir).expect("create snapshot output dir");
    let mut raw = Vec::with_capacity(buffer.len() * 3);
    for px in buffer {
        raw.push(px.r);
        raw.push(px.g);
        raw.push(px.b);
    }
    let img = image::RgbImage::from_raw(width, height, raw).expect("valid RGB snapshot dimensions");
    img.save(out_dir.join(format!("{name}.png")))
        .expect("save software-rendered PNG snapshot");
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

    // 7. UI-05 ImportWizardDialog (Step 1 + Step 2 realistic live mapping sample, 5 sheet tabs,
    // column picker, exclusive-target conflict, error banner, Append/Replace disclosure) and
    // Stage 1 Demand virtualized TAM-04 list (12 rows + review badge) on CPU software renderer.
    bridge.set_has_active_project(true);
    bridge.set_active_project_name("Copa Sw 2026".into());
    bridge.set_active_project_client("Liga Huelva".into());
    bridge.set_active_project_editor_label("TraceDraw (pref.)".into());
    bridge.set_active_project_stats_label("12 registros · 24 unidades · 2 vestimentas".into());
    bridge.set_active_project_garments_label("Camisa esportiva · Calção".into());
    bridge.set_active_project_import_banner(
        "Importação aplicada: 12 registros importados (24 unidades no projeto). 1 registro aguarda revisão."
            .into(),
    );
    bridge.set_active_project_review_count(1);
    bridge.set_technical_stages_unlocked(true);
    let demand_rows: Vec<DemandSummaryRow> = (1..=12)
        .map(|i| DemandSummaryRow {
            garment_name: if i <= 6 {
                "Camisa esportiva".into()
            } else {
                "Calção".into()
            },
            group_label: if i % 2 == 0 {
                "Goleiro".into()
            } else {
                "Jogador".into()
            },
            size_label: format!("T{i}").into(),
            stats_label: {
                let qty = (i % 3) + 1;
                if qty == 1 {
                    "1 reg. · 1 unidade".into()
                } else {
                    format!("1 reg. · {qty} unidades").into()
                }
            },
            needs_review: i == 1,
        })
        .collect();
    bridge.set_active_project_demand_rows(ModelRc::from(Rc::new(VecModel::from(demand_rows))));
    bridge.invoke_request_navigate_stage(ActiveStage::Demand);

    tokens.set_theme_mode(ThemeMode::Light);
    let demand_light = render_frame(1280, 720);
    maybe_save_snapshot("ui05_demand_light", 1280, 720, &demand_light);
    // StatusIsland bottom bar must stay cleanly rendered (#f4f4f5 Light) with zero demand-list overflow (A5).
    assert_eq!(pixel_at(&demand_light, 1280, 2, 710), (0xf4, 0xf4, 0xf5));

    tokens.set_theme_mode(ThemeMode::Dark);
    let demand_dark = render_frame(1280, 720);
    maybe_save_snapshot("ui05_demand_dark", 1280, 720, &demand_dark);
    assert_eq!(pixel_at(&demand_dark, 1280, 2, 710), (0x09, 0x09, 0x0b));
    assert_ne!(demand_light, demand_dark);

    // Step 1 modal surface with loaded multi-sheet workbook (5 tabs) at 1280x720.
    let sheets = vec![
        ImportSheetTab {
            index: 0,
            name: "Capa".into(),
            usable: false,
            row_count: 0,
            selected: false,
            status_label: "Sem dados".into(),
        },
        ImportSheetTab {
            index: 1,
            name: "Titulares 2026".into(),
            usable: true,
            row_count: 3,
            selected: true,
            status_label: "3 linhas".into(),
        },
        ImportSheetTab {
            index: 2,
            name: "Reservas".into(),
            usable: true,
            row_count: 5,
            selected: false,
            status_label: "5 linhas".into(),
        },
        ImportSheetTab {
            index: 3,
            name: "Comissão Técnica".into(),
            usable: true,
            row_count: 4,
            selected: false,
            status_label: "4 linhas".into(),
        },
        ImportSheetTab {
            index: 4,
            name: "Juvenil Sub-17".into(),
            usable: true,
            row_count: 18,
            selected: false,
            status_label: "18 linhas".into(),
        },
    ];
    bridge.set_import_file_path("/tmp/pedido_copa_2026_oficial_completo.xlsx".into());
    bridge.set_import_has_session(true);
    bridge.set_import_source_name("pedido_copa_2026_oficial_completo.xlsx".into());
    bridge.set_import_source_format("XLSX".into());
    bridge.set_import_total_rows(3);
    bridge.set_import_sheets(ModelRc::from(Rc::new(VecModel::from(sheets))));
    bridge.set_import_step(1);
    bridge.set_import_dialog_open(true);

    let import_s1_dark = render_frame(1280, 720);
    maybe_save_snapshot("ui05_step1_dark", 1280, 720, &import_s1_dark);
    assert_ne!(demand_dark, import_s1_dark);
    assert_eq!(
        pixel_at(&import_s1_dark, 1280, 640, 30),
        (0x18, 0x18, 0x1b),
        "ImportWizardDialog Step 1 card must render Tokens.bg-elevated (#18181b) in Dark mode"
    );
    tokens.set_theme_mode(ThemeMode::Light);
    let import_s1_light = render_frame(1280, 720);
    maybe_save_snapshot("ui05_step1_light", 1280, 720, &import_s1_light);
    assert_eq!(
        pixel_at(&import_s1_light, 1280, 640, 30),
        (0xff, 0xff, 0xff),
        "ImportWizardDialog Step 1 card must render Tokens.bg-elevated (#ffffff) in Light mode"
    );

    // Step 2 realistic live mapping over sample (5 columns, 3 rows with "07" + invalid qty + picker +
    // full pre-check summary + Append/Replace disclosure) verifying zero vertical/horizontal overflow at 1280x720.
    let columns = vec![
        ImportColumnHeader {
            index: 0,
            header_label: "Jogador".into(),
            target_code: 1,
            target_label: "Nome".into(),
            is_required_target: false,
            is_ignored: false,
            is_editing: false,
        },
        ImportColumnHeader {
            index: 1,
            header_label: "Nº".into(),
            target_code: 2,
            target_label: "Número (texto)".into(),
            is_required_target: false,
            is_ignored: false,
            is_editing: false,
        },
        ImportColumnHeader {
            index: 2,
            header_label: "Tam.".into(),
            target_code: 5,
            target_label: "Tamanho *".into(),
            is_required_target: true,
            is_ignored: false,
            is_editing: false,
        },
        ImportColumnHeader {
            index: 3,
            header_label: "Qtd.".into(),
            target_code: 7,
            target_label: "Quantidade".into(),
            is_required_target: false,
            is_ignored: false,
            is_editing: false,
        },
        ImportColumnHeader {
            index: 4,
            header_label: "Obs.".into(),
            target_code: 0,
            target_label: "Ignorar".into(),
            is_required_target: false,
            is_ignored: true,
            is_editing: true,
        },
    ];
    let make_row = |num: i32, cells: [(&str, bool, bool, i32, &str); 5]| ImportSampleRow {
        row_number: num,
        cells: ModelRc::from(Rc::new(VecModel::from(
            cells
                .into_iter()
                .map(|(text, mono, ign, hk, badge)| ImportSampleCell {
                    text: text.into(),
                    is_monospace: mono,
                    is_ignored: ign,
                    highlight_kind: hk,
                    badge_text: badge.into(),
                })
                .collect::<Vec<_>>(),
        ))),
    };
    let sample_rows = vec![
        make_row(
            1,
            [
                ("Gabriel", false, false, 0, ""),
                ("10", true, false, 0, ""),
                ("M", false, false, 0, ""),
                ("2", true, false, 0, ""),
                ("Gola V", false, true, 0, ""),
            ],
        ),
        make_row(
            2,
            [
                ("Lucas", false, false, 0, ""),
                ("07", true, false, 1, "zero mantido"),
                ("G", false, false, 0, ""),
                ("(vazio)", true, false, 2, "Revisão"),
                ("—", false, true, 0, ""),
            ],
        ),
        make_row(
            3,
            [
                ("Rafael", false, false, 0, ""),
                ("9", true, false, 0, ""),
                ("GG", false, false, 0, ""),
                ("3", true, false, 0, ""),
                ("Capitão", false, true, 0, ""),
            ],
        ),
    ];
    let target_options = vec![
        ImportTargetOption {
            target_code: 0,
            label: "Ignorar".into(),
            selected: true,
            occupied_by_label: "".into(),
        },
        ImportTargetOption {
            target_code: 1,
            label: "Nome".into(),
            selected: false,
            occupied_by_label: "Jogador".into(),
        },
        ImportTargetOption {
            target_code: 2,
            label: "Número (texto)".into(),
            selected: false,
            occupied_by_label: "Nº".into(),
        },
        ImportTargetOption {
            target_code: 3,
            label: "Vestimenta".into(),
            selected: false,
            occupied_by_label: "".into(),
        },
        ImportTargetOption {
            target_code: 4,
            label: "Grupo".into(),
            selected: false,
            occupied_by_label: "".into(),
        },
        ImportTargetOption {
            target_code: 5,
            label: "Tamanho *".into(),
            selected: false,
            occupied_by_label: "Tam.".into(),
        },
        ImportTargetOption {
            target_code: 6,
            label: "Variação".into(),
            selected: false,
            occupied_by_label: "".into(),
        },
        ImportTargetOption {
            target_code: 7,
            label: "Quantidade".into(),
            selected: false,
            occupied_by_label: "Qtd.".into(),
        },
    ];
    bridge.set_import_columns(ModelRc::from(Rc::new(VecModel::from(columns))));
    bridge.set_import_sample_rows(ModelRc::from(Rc::new(VecModel::from(sample_rows))));
    bridge.set_import_sample_caption("Exibindo todas as 3 linhas detectadas na aba ativa.".into());
    bridge.set_import_editing_column(4);
    bridge.set_import_editing_column_label("Obs.".into());
    bridge.set_import_target_options(ModelRc::from(Rc::new(VecModel::from(target_options))));
    bridge.set_import_size_mapped(true);
    bridge.set_import_can_confirm(true);
    bridge.set_import_size_status_label(
        "Obrigatório atendido: coluna \"Tam.\" mapeada para Tamanho.".into(),
    );
    bridge.set_import_totals_summary(
        "Previsto: 3 registros · 5 unidades válidas (+ 1 linha em revisão de quantidade).".into(),
    );
    bridge.set_import_quantity_has_warning(true);
    bridge.set_import_quantity_notice(
        "1 célula de \"Quantidade\" vazia ou inválida entrará em revisão obrigatória (nunca recebe 1 silenciosamente · IMP-03).".into(),
    );
    bridge.set_import_leading_zero_notice(
        "1 número com zero à esquerda preservado como texto (ex.: \"07\" · IMP-02).".into(),
    );
    bridge.set_import_context_warning(
        "Sem coluna \"Vestimenta\" mapeada: as linhas importadas aguardarão associação de vestimenta (LIS-02).".into(),
    );
    bridge.set_import_has_existing_records(true);
    bridge.set_import_existing_record_count(2);
    bridge.set_import_step(2);

    let import_s2_light = render_frame(1280, 720);
    maybe_save_snapshot("ui05_step2_picker_light", 1280, 720, &import_s2_light);
    assert_ne!(import_s1_light, import_s2_light);
    // Verify Step 2 sheet tabs ScrollView stretches across the bar (selected 2nd tab "Titulares 2026"
    // renders Tokens.info-bg #eff6ff around x=260..420, y=130..170 — regression guard against collapse).
    let mut found_step2_selected_sheet = false;
    for y in 128..176 {
        for x in 250..440 {
            if pixel_at(&import_s2_light, 1280, x, y) == (0xef, 0xf6, 0xff) {
                found_step2_selected_sheet = true;
                break;
            }
        }
        if found_step2_selected_sheet {
            break;
        }
    }
    assert!(
        found_step2_selected_sheet,
        "Step 2 sheet tabs ScrollView must stretch cleanly so selected sheet tab is fully visible"
    );
    // Verify bottom footer inside modal (around y=664, x=1040) contains primary dark button pixels (#18181b in Light)
    // proving the footer was NOT pushed outside the 676px modal card in 1280x720 (A4).
    let mut found_primary_footer_light = false;
    for y in 640..692 {
        for x in 900..1160 {
            if pixel_at(&import_s2_light, 1280, x, y) == (0x18, 0x18, 0x1b) {
                found_primary_footer_light = true;
                break;
            }
        }
        if found_primary_footer_light {
            break;
        }
    }
    assert!(
        found_primary_footer_light,
        "Step 2 primary Confirm footer button must remain visible inside 1280x720 modal card even with picker + 5 sheets + conflict policy open (A4)"
    );

    tokens.set_theme_mode(ThemeMode::Dark);
    let import_s2_dark = render_frame(1280, 720);
    maybe_save_snapshot("ui05_step2_picker_dark", 1280, 720, &import_s2_dark);
    assert_ne!(import_s1_dark, import_s2_dark);
    assert_ne!(import_s2_light, import_s2_dark);

    // Also render conflict-move banner state (replaces picker cleanly) in Dark mode.
    bridge.set_import_target_conflict_open(true);
    bridge.set_import_target_conflict_message(
        "O destino \"Nome\" já está em \"Jogador\". Mover para \"Obs.\"?".into(),
    );
    let import_s2_conflict_dark = render_frame(1280, 720);
    maybe_save_snapshot(
        "ui05_step2_conflict_dark",
        1280,
        720,
        &import_s2_conflict_dark,
    );
    assert_ne!(import_s2_dark, import_s2_conflict_dark);
    bridge.invoke_request_close_import_dialog();

    // 8. UI-06 Stage 1 Demand (GVirtualTable + LIS-02 batch card + GDrawer TAM-04/PRJ-04 +
    // contextual cell picker + LIS-03 neutral removal + AddProjectGarmentDialog) at 1280x720.
    bridge.set_active_utility(UtilityView::None);
    bridge.set_active_stage(ActiveStage::Demand);
    bridge.set_has_active_project(true);
    bridge.set_active_project_name("Uniforme Copa 2026".into());
    bridge.set_active_project_client("Clube Aurora".into());
    bridge.set_active_project_editor_label("TraceDraw (pref.)".into());
    bridge.set_active_project_stats_label("3 registros · 6 unidades · 2 vestimentas".into());
    bridge.set_active_project_record_count(3);
    bridge.set_active_project_total_units(6);
    bridge.set_active_project_garment_count(2);
    bridge.set_active_project_review_count(1);
    bridge.set_technical_stages_unlocked(true);
    bridge.set_active_project_import_banner("".into());
    bridge.set_demand_error("".into());
    bridge.set_demand_buckets_expanded(true);

    let ui06_buckets = vec![
        DemandUnresolvedBucketRow {
            bucket_index: 0,
            source_label: "Camisa Masc.".into(),
            record_count: 3,
            total_units: 6,
            stats_label: "3 linhas · 6 un".into(),
            selected_garment_id: "g-camisa".into(),
            selected_garment_label: "Camisa esportiva".into(),
            can_apply: true,
            apply_blocked_reason: "".into(),
        },
        DemandUnresolvedBucketRow {
            bucket_index: 1,
            source_label: "Short Goleiro".into(),
            record_count: 2,
            total_units: 2,
            stats_label: "2 linhas · 2 un".into(),
            selected_garment_id: "".into(),
            selected_garment_label: "Escolher vestimenta…".into(),
            can_apply: false,
            apply_blocked_reason: "Escolha uma vestimenta destino.".into(),
        },
    ];
    bridge.set_demand_unresolved_buckets(ModelRc::from(Rc::new(VecModel::from(ui06_buckets))));

    let raglan_chip = vec![DemandVariationChip {
        id: "v-1".into(),
        name: "Raglan".into(),
        garment_id: "g-camisa".into(),
    }];
    let ui06_rows = vec![
        DemandVirtualRow {
            row_kind: 0,
            garment_id: "g-camisa".into(),
            garment_name: "Camisa esportiva".into(),
            record_id: "".into(),
            row_number: 0,
            collapsed: false,
            rep_kind: 1,
            icon_name: "shirt".into(),
            image: slint::Image::default(),
            stats_label: "3 registros · 6 unidades".into(),
            variations: ModelRc::default(),
            name_text: "".into(),
            number_text: "".into(),
            group_label: "".into(),
            group_pending: false,
            size_label: "".into(),
            size_pending: false,
            variation_label: "".into(),
            variation_pending: false,
            quantity_text: "".into(),
            quantity_invalid: false,
            status_badge: "".into(),
            is_ready: true,
            is_highlighted: false,
            is_last_in_block: false,
        },
        DemandVirtualRow {
            row_kind: 1,
            garment_id: "g-camisa".into(),
            garment_name: "Camisa esportiva".into(),
            record_id: "".into(),
            row_number: 0,
            collapsed: false,
            rep_kind: 0,
            icon_name: "".into(),
            image: slint::Image::default(),
            stats_label: "".into(),
            variations: ModelRc::from(Rc::new(VecModel::from(raglan_chip))),
            name_text: "".into(),
            number_text: "".into(),
            group_label: "".into(),
            group_pending: false,
            size_label: "".into(),
            size_pending: false,
            variation_label: "".into(),
            variation_pending: false,
            quantity_text: "".into(),
            quantity_invalid: false,
            status_badge: "".into(),
            is_ready: true,
            is_highlighted: false,
            is_last_in_block: false,
        },
        DemandVirtualRow {
            row_kind: 2,
            garment_id: "g-camisa".into(),
            garment_name: "Camisa esportiva".into(),
            record_id: "".into(),
            row_number: 0,
            collapsed: false,
            rep_kind: 0,
            icon_name: "".into(),
            image: slint::Image::default(),
            stats_label: "".into(),
            variations: ModelRc::default(),
            name_text: "".into(),
            number_text: "".into(),
            group_label: "".into(),
            group_pending: false,
            size_label: "".into(),
            size_pending: false,
            variation_label: "".into(),
            variation_pending: false,
            quantity_text: "".into(),
            quantity_invalid: false,
            status_badge: "".into(),
            is_ready: true,
            is_highlighted: false,
            is_last_in_block: false,
        },
        DemandVirtualRow {
            row_kind: 3,
            garment_id: "g-camisa".into(),
            garment_name: "Camisa esportiva".into(),
            record_id: "rec-1".into(),
            row_number: 1,
            collapsed: false,
            rep_kind: 0,
            icon_name: "".into(),
            image: slint::Image::default(),
            stats_label: "".into(),
            variations: ModelRc::default(),
            name_text: "Gabriel".into(),
            number_text: "10".into(),
            group_label: "Jogador".into(),
            group_pending: false,
            size_label: "M".into(),
            size_pending: false,
            variation_label: "—".into(),
            variation_pending: false,
            quantity_text: "2".into(),
            quantity_invalid: false,
            status_badge: "● [OK]".into(),
            is_ready: true,
            is_highlighted: false,
            is_last_in_block: false,
        },
        DemandVirtualRow {
            row_kind: 3,
            garment_id: "g-camisa".into(),
            garment_name: "Camisa esportiva".into(),
            record_id: "rec-2".into(),
            row_number: 2,
            collapsed: false,
            rep_kind: 0,
            icon_name: "".into(),
            image: slint::Image::default(),
            stats_label: "".into(),
            variations: ModelRc::default(),
            name_text: "Lucas".into(),
            number_text: "07".into(),
            group_label: "Jogador".into(),
            group_pending: false,
            size_label: "G".into(),
            size_pending: false,
            variation_label: "\"Dry\" !".into(),
            variation_pending: true,
            quantity_text: "1".into(),
            quantity_invalid: false,
            status_badge: "▲ [Rev]".into(),
            is_ready: false,
            is_highlighted: true,
            is_last_in_block: false,
        },
        DemandVirtualRow {
            row_kind: 3,
            garment_id: "g-camisa".into(),
            garment_name: "Camisa esportiva".into(),
            record_id: "rec-3".into(),
            row_number: 3,
            collapsed: false,
            rep_kind: 0,
            icon_name: "".into(),
            image: slint::Image::default(),
            stats_label: "".into(),
            variations: ModelRc::default(),
            name_text: "Rafael".into(),
            number_text: "9".into(),
            group_label: "Jogador".into(),
            group_pending: false,
            size_label: "GG".into(),
            size_pending: false,
            variation_label: "Raglan".into(),
            variation_pending: false,
            quantity_text: "3".into(),
            quantity_invalid: false,
            status_badge: "● [OK]".into(),
            is_ready: true,
            is_highlighted: false,
            is_last_in_block: true,
        },
        DemandVirtualRow {
            row_kind: 4,
            garment_id: "g-camisa".into(),
            garment_name: "Camisa esportiva".into(),
            record_id: "".into(),
            row_number: 0,
            collapsed: false,
            rep_kind: 0,
            icon_name: "".into(),
            image: slint::Image::default(),
            stats_label: "".into(),
            variations: ModelRc::default(),
            name_text: "".into(),
            number_text: "".into(),
            group_label: "".into(),
            group_pending: false,
            size_label: "".into(),
            size_pending: false,
            variation_label: "".into(),
            variation_pending: false,
            quantity_text: "".into(),
            quantity_invalid: false,
            status_badge: "".into(),
            is_ready: true,
            is_highlighted: false,
            is_last_in_block: false,
        },
        DemandVirtualRow {
            row_kind: 0,
            garment_id: "g-calcao".into(),
            garment_name: "Calção".into(),
            record_id: "".into(),
            row_number: 0,
            collapsed: true,
            rep_kind: 1,
            icon_name: "tag".into(),
            image: slint::Image::default(),
            stats_label: "0 registros · 0 unidades".into(),
            variations: ModelRc::default(),
            name_text: "".into(),
            number_text: "".into(),
            group_label: "".into(),
            group_pending: false,
            size_label: "".into(),
            size_pending: false,
            variation_label: "".into(),
            variation_pending: false,
            quantity_text: "".into(),
            quantity_invalid: false,
            status_badge: "".into(),
            is_ready: true,
            is_highlighted: false,
            is_last_in_block: false,
        },
    ];
    bridge.set_demand_virtual_rows(ModelRc::from(Rc::new(VecModel::from(ui06_rows))));

    let ui06_demand = vec![
        DemandSummaryRow {
            garment_name: "Camisa esportiva".into(),
            group_label: "Jogador".into(),
            size_label: "M".into(),
            stats_label: "1 reg · 2 un".into(),
            needs_review: false,
        },
        DemandSummaryRow {
            garment_name: "Camisa esportiva".into(),
            group_label: "Jogador".into(),
            size_label: "G".into(),
            stats_label: "1 reg · 1 un".into(),
            needs_review: false,
        },
        DemandSummaryRow {
            garment_name: "Camisa esportiva".into(),
            group_label: "Jogador".into(),
            size_label: "GG".into(),
            stats_label: "1 reg · 3 un".into(),
            needs_review: false,
        },
    ];
    bridge.set_active_project_demand_rows(ModelRc::from(Rc::new(VecModel::from(ui06_demand))));

    let ui06_pending = vec![DemandPendingIssueRow {
        record_id: "rec-2".into(),
        line_label: "Linha #2 (Lucas)".into(),
        issue_summary: "Variação \"Dry\" não cadastrada na vestimenta".into(),
        is_unresolved_bucket: false,
    }];
    bridge.set_demand_pending_issues(ModelRc::from(Rc::new(VecModel::from(ui06_pending))));
    bridge.set_drawer_title("Resumo · Uniforme Copa 2026".into());
    bridge.set_drawer_open(true);

    // Light + Dark with GDrawer OPEN (tightest 896px workspace width in 1280x720).
    tokens.set_theme_mode(ThemeMode::Light);
    let ui06_light = render_frame(1280, 720);
    maybe_save_snapshot("ui06_demand_drawer_light", 1280, 720, &ui06_light);
    assert_eq!(
        pixel_at(&ui06_light, 1280, 2, 710),
        (0xf4, 0xf4, 0xf5),
        "StatusIsland must stay intact under UI-06 DemandView + LIS-02 + GDrawer (Light)"
    );

    tokens.set_theme_mode(ThemeMode::Dark);
    let ui06_dark = render_frame(1280, 720);
    maybe_save_snapshot("ui06_demand_drawer_dark", 1280, 720, &ui06_dark);
    assert_ne!(ui06_light, ui06_dark);
    assert_eq!(
        pixel_at(&ui06_dark, 1280, 2, 710),
        (0x09, 0x09, 0x0b),
        "StatusIsland must stay intact under UI-06 DemandView + LIS-02 + GDrawer (Dark)"
    );

    // Contextual Size picker open WHILE LIS-02 buckets remain expanded + GDrawer open (worst-case 1280x720 height #11).
    bridge.set_demand_buckets_expanded(true);
    bridge.set_demand_cell_picker_kind(2);
    bridge.set_demand_cell_picker_title("Escolher tamanho (Grupo: Goleiro) · Lucas #07".into());
    bridge.set_demand_cell_picker_subtitle(
        "O tamanho anterior foi limpo ao trocar para o grupo Goleiro; escolha um tamanho válido abaixo (U05 / LIS-01).".into(),
    );
    bridge.set_demand_cell_picker_options(ModelRc::from(Rc::new(VecModel::from(vec![
        DemandPickerOption {
            id: "sz-g1".into(),
            label: "G1".into(),
            detail: "".into(),
            selected: true,
            action_kind: 0,
        },
        DemandPickerOption {
            id: "sz-g2".into(),
            label: "G2".into(),
            detail: "".into(),
            selected: false,
            action_kind: 0,
        },
    ]))));
    tokens.set_theme_mode(ThemeMode::Light);
    let ui06_picker_light = render_frame(1280, 720);
    maybe_save_snapshot("ui06_cell_picker_light", 1280, 720, &ui06_picker_light);
    assert_ne!(ui06_light, ui06_picker_light);
    assert_eq!(
        pixel_at(&ui06_picker_light, 1280, 2, 710),
        (0xf4, 0xf4, 0xf5),
        "StatusIsland must stay intact even when LIS-02 + cell-picker + GDrawer are all open simultaneously at 1280x720 (#11)"
    );
    bridge.set_demand_cell_picker_kind(0);

    // LIS-03 Neutral garment removal confirmation dialog with long text + error (must NOT clip footer or use red #11).
    bridge.set_drawer_open(false);
    bridge.set_demand_confirm_kind(DemandConfirmKind::RemoveGarment);
    bridge.set_demand_confirm_title(
        "Retirar \"Camisa esportiva profissional sublimada\" deste projeto?".into(),
    );
    bridge.set_demand_confirm_body(
        "Ação neutra e reversível (LIS-03): 3 registros existentes permanecem preservados para reorganização em lote (LIS-02) e a vestimenta continua intacta no catálogo global (sem exclusão definitiva CAT-07).".into(),
    );
    bridge.set_demand_confirm_detail(
        "As 2 variações cadastradas nesta vestimenta do projeto deixam de ficar ativas neste bloco e podem ser reassociadas depois.".into(),
    );
    bridge.set_demand_confirm_action_label("Retirar do projeto".into());
    bridge.set_demand_confirm_is_neutral(true);
    let ui06_remove_light = render_frame(1280, 720);
    maybe_save_snapshot("ui06_remove_neutral_light", 1280, 720, &ui06_remove_light);
    // Verify pinned neutral primary confirm button (#18181b) renders cleanly inside the 520x380 modal
    // and ZERO destructive red pixels appear inside the confirm button region (#11).
    let mut destructive_red_pixels = 0usize;
    let mut neutral_confirm_pixels = 0usize;
    for y in 470..540 {
        for x in 680..890 {
            let p = pixel_at(&ui06_remove_light, 1280, x, y);
            if p == (0xb9, 0x1c, 0x1c) || p == (0xdc, 0x26, 0x26) || p == (0xef, 0x44, 0x44) {
                destructive_red_pixels += 1;
            }
            if p == (0x18, 0x18, 0x1b) {
                neutral_confirm_pixels += 1;
            }
        }
    }
    assert_eq!(
        destructive_red_pixels, 0,
        "LIS-03 neutral Retirar do projeto confirmation must NEVER render destructive red"
    );
    assert!(
        neutral_confirm_pixels >= 200,
        "DemandConfirmDialog pinned neutral confirm button must remain visible without vertical clipping (#11)"
    );
    bridge.set_demand_confirm_kind(DemandConfirmKind::None);

    // AddVariationDialog parity in Dark mode (#12).
    tokens.set_theme_mode(ThemeMode::Dark);
    bridge.set_demand_add_variation_open(true);
    bridge.set_demand_add_variation_garment_name("Camisa esportiva".into());
    bridge.set_demand_add_variation_input("Raglan".into());
    let ui06_var_dark = render_frame(1280, 720);
    maybe_save_snapshot("ui06_add_variation_dark", 1280, 720, &ui06_var_dark);
    assert_ne!(ui06_dark, ui06_var_dark);
    bridge.set_demand_add_variation_open(false);

    // AddProjectGarmentDialog with GTreeSearchSelect + contextual CAT-04 creation AND populated create-sections + error (#1).
    bridge.set_demand_add_garment_open(true);
    bridge.set_demand_add_garment_title("Adicionar vestimenta ao projeto (LIS-03)".into());
    bridge.set_demand_add_garment_subtitle(
        "Percorra o catálogo compartilhado (CAT-01 / CAT-03). Vestimentas já incluídas aparecem marcadas.".into(),
    );
    bridge.set_demand_add_garment_tree_open(true);
    bridge.set_demand_add_garment_tree_rows(ModelRc::from(Rc::new(VecModel::from(vec![
        TreeSearchRow {
            id: "sec-1".into(),
            label: "Esportiva".into(),
            full_path: "Esportiva".into(),
            depth: 0,
            is_section: true,
            is_selected: false,
            is_highlighted: false,
            rep_kind: 0,
            icon_name: "".into(),
            image: slint::Image::default(),
            size_summary: "".into(),
        },
        TreeSearchRow {
            id: "g-regata".into(),
            label: "Regata".into(),
            full_path: "Esportiva / Regata".into(),
            depth: 1,
            is_section: false,
            is_selected: true,
            is_highlighted: true,
            rep_kind: 1,
            icon_name: "shirt".into(),
            image: slint::Image::default(),
            size_summary: "1 grupo".into(),
        },
    ]))));
    bridge.set_demand_add_garment_selected_label("Regata".into());
    bridge.set_demand_add_garment_highlighted_path("Esportiva / Regata".into());
    bridge.set_demand_add_garment_can_confirm(true);
    bridge.set_demand_add_garment_confirm_label("Adicionar ao projeto".into());
    bridge.set_demand_add_garment_create_open(true);
    bridge.set_demand_add_garment_create_parent_label("Esportiva / Parte Superior".into());
    bridge.set_demand_add_garment_create_error("Exemplo de erro de validação contextual.".into());
    bridge.set_demand_add_garment_create_sections(ModelRc::from(Rc::new(VecModel::from(vec![
        CatalogMoveDestination {
            id: "sec-1".into(),
            label: "Esportiva".into(),
            full_path: "Esportiva".into(),
            depth: 0,
            selected: false,
            is_current: false,
            blocked: false,
            blocked_reason: "".into(),
        },
        CatalogMoveDestination {
            id: "sec-2".into(),
            label: "Parte Superior".into(),
            full_path: "Esportiva / Parte Superior".into(),
            depth: 1,
            selected: true,
            is_current: false,
            blocked: false,
            blocked_reason: "".into(),
        },
        CatalogMoveDestination {
            id: "sec-3".into(),
            label: "Parte Inferior".into(),
            full_path: "Esportiva / Parte Inferior".into(),
            depth: 1,
            selected: false,
            is_current: false,
            blocked: false,
            blocked_reason: "".into(),
        },
    ]))));
    let ui06_add_garment_dark = render_frame(1280, 720);
    maybe_save_snapshot(
        "ui06_add_garment_modal_dark",
        1280,
        720,
        &ui06_add_garment_dark,
    );
    assert_ne!(ui06_dark, ui06_add_garment_dark);
    // Verify pinned Dark-mode primary footer button (#fafafa) remains visible at bottom of 676px modal (#1).
    let mut found_add_garment_footer = false;
    for y in 636..692 {
        for x in 780..970 {
            if pixel_at(&ui06_add_garment_dark, 1280, x, y) == (0xfa, 0xfa, 0xfa) {
                found_add_garment_footer = true;
                break;
            }
        }
        if found_add_garment_footer {
            break;
        }
    }
    assert!(
        found_add_garment_footer,
        "AddProjectGarmentDialog pinned footer button must stay visible with create-sections + error open (#1)"
    );
    bridge.set_demand_add_garment_open(false);
}
