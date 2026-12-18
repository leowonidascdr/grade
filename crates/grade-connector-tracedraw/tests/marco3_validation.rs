use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use grade_connector_ipc::{ConnectorSession, SessionConfig, SessionWorkspace, sha256_hex};
use grade_connector_tracedraw::{
    Adaptation, PreviewError, PreviewOptions, editor_objects_from_document, measure_rgba_edges_px,
    render_piece, render_piece_with_options, verify_preview_raster_edges,
};
use grade_core::{
    approval::{
        AdaptationMode, ApprovalBook, ApprovalError, InvalidationReason, PieceApprovalStatus,
    },
    areas::{Anchor, ArrowDirection, FitMode, Placement as AreaPlacement, SmartArea, rect_in_unit},
    art::{ArtError, Layout, Operation, Origin, SizeKey},
    bindings::{
        BindingRole, BindingStatus, EditorSession, MasterSource, MasterStatus, SessionState,
        SourceObservation,
    },
    catalog::Catalog,
    elements::{ElementAlert, ElementRule, OverflowPolicy, VariableField, VariableRule},
    geometry::{Align, Insets, Point as PhysicalPoint, Rect as PhysicalRect, Size as PhysicalSize},
    import::SpreadsheetWorkbook,
    preflight::{Blocker, TextReviewState},
    project::{ProjectDraft, ProjectStage},
    sizing::MeasurementUnit,
};
use tracedraw_core::document::{ParagraphStyle, Shape, ShapeKind, TextAlign, TextSpan};
use tracedraw_core::{
    BezPath, Color, Command as TdCommand, Document, Engine, Fill, Point, Rect, Size,
};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

fn lab_worker() -> &'static Path {
    static BIN: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    BIN.get_or_init(|| {
        let profile = Path::new(env!("CARGO_BIN_EXE_grade-connector-tracedraw"))
            .parent()
            .unwrap();
        let path = profile.join("examples").join(format!(
            "tracedraw_lab_worker{}",
            std::env::consts::EXE_SUFFIX
        ));
        if !path.is_file() {
            let mut build = std::process::Command::new(env!("CARGO"));
            build.args([
                "build",
                "--locked",
                "--offline",
                "--example",
                "tracedraw_lab_worker",
            ]);
            if profile.ends_with("release") {
                build.arg("--release");
            }
            assert!(build.status().unwrap().success());
        }
        path
    })
}

struct TempTestDir {
    path: PathBuf,
}

impl TempTestDir {
    fn new(prefix: &str) -> Self {
        let seq = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("grade-m3-{prefix}-{}-{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp test dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempTestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn fixture_font() -> &'static str {
    ["DejaVu Sans", "Arial", "Liberation Sans"]
        .into_iter()
        .find(|f| tracedraw_text::fonts().has_family(f))
        .expect("installed fixture font")
}

fn connected_session() -> EditorSession {
    EditorSession {
        state: SessionState::Connected,
        inspect: true,
        select: true,
        bounds: true,
        clip_to_mold: true,
    }
}

fn pixel_rgb(image: &tiny_skia::Pixmap, x: u32, y: u32) -> [u8; 3] {
    let px = image.pixel(x, y).expect("pixel inside bounds");
    [px.red(), px.green(), px.blue()]
}

fn concave_jersey_path(origin_x: f64, origin_y: f64) -> BezPath {
    // 580 x 840 mm concave jersey contour starting at (origin_x, origin_y).
    let pts = [
        (90.0, 0.0),
        (490.0, 0.0),
        (490.0, 585.0),
        (580.0, 550.0),
        (580.0, 735.0),
        (395.0, 840.0),
        (350.0, 840.0),
        (290.0, 780.0),
        (230.0, 840.0),
        (185.0, 840.0),
        (0.0, 735.0),
        (0.0, 550.0),
        (90.0, 585.0),
    ];
    let mut path = BezPath::new();
    path.move_to((origin_x + pts[0].0, origin_y + pts[0].1));
    for &(dx, dy) in &pts[1..] {
        path.line_to((origin_x + dx, origin_y + dy));
    }
    path.close_path();
    path
}

fn save_front_template(
    path: &Path,
    include_crest: bool,
    uid_seed: u64,
) -> (String, Option<String>) {
    let mut engine = Engine::new(Document::new("FrontMaster", Size::new(760.0, 1020.0)));
    let layer = engine.document().pages[0].layers[0].id;

    let mut bg = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Rect {
            rect: Rect::new(20.0, 30.0, 520.0, 730.0),
            radius: 0.0,
            corners: None,
        },
    );
    bg.fill = Fill::Solid(Color::rgb8(16, 43, 76));
    bg.stroke = None;

    let mut commands = vec![TdCommand::AddShape { layer, shape: bg }];
    if include_crest {
        let mut crest = Shape::new(
            engine.new_shape_id(),
            ShapeKind::Rect {
                rect: Rect::new(100.0, 100.0, 140.0, 120.0),
                radius: 0.0,
                corners: None,
            },
        );
        crest.fill = Fill::Solid(Color::rgb8(255, 199, 62));
        crest.stroke = None;
        commands.push(TdCommand::AddShape {
            layer,
            shape: crest,
        });
    }
    engine.run_batch("build-front", &commands).unwrap();
    let mut doc = engine.document().clone();
    let mut seed = uid_seed;
    doc.assign_uids(&mut seed);
    tracedraw_io::save_native(&doc, path).unwrap();

    let shapes = &doc.pages[0].layers[0].shapes;
    let bg_uid = shapes[0].uid.unwrap().to_string();
    let crest_uid = include_crest.then(|| shapes[1].uid.unwrap().to_string());
    (bg_uid, crest_uid)
}

fn save_back_mold_template(path: &Path, font: &str) -> (String, String, String, String) {
    let mut engine = Engine::new(Document::new("BackMaster", Size::new(720.0, 960.0)));
    let layer = engine.document().pages[0].layers[0].id;

    let mut mold = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Path {
            path: concave_jersey_path(70.0, 60.0),
            closed: true,
        },
    );
    mold.stroke = None;

    let mut bg = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Rect {
            rect: Rect::new(20.0, 30.0, 520.0, 730.0),
            radius: 0.0,
            corners: None,
        },
    );
    bg.fill = Fill::Solid(Color::rgb8(16, 43, 76));
    bg.stroke = None;

    let mut name_text = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Text {
            spans: vec![TextSpan::new("NOME", font, 72.0)],
            origin: Point::new(180.0, 560.0),
            frame: None,
            align: TextAlign::Left,
            para: ParagraphStyle::default(),
            on_path: None,
        },
    );
    name_text.fill = Fill::Solid(Color::WHITE);
    name_text.stroke = None;

    let mut num_text = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Text {
            spans: vec![TextSpan::new("00", font, 160.0)],
            origin: Point::new(210.0, 330.0),
            frame: None,
            align: TextAlign::Left,
            para: ParagraphStyle::default(),
            on_path: None,
        },
    );
    num_text.fill = Fill::Solid(Color::rgb8(255, 199, 62));
    num_text.stroke = None;

    engine
        .run_batch(
            "build-back",
            &[mold, bg, name_text, num_text]
                .into_iter()
                .map(|shape| TdCommand::AddShape { layer, shape })
                .collect::<Vec<_>>(),
        )
        .unwrap();
    let mut doc = engine.document().clone();
    doc.assign_uids(&mut 200);
    tracedraw_io::save_native(&doc, path).unwrap();

    let shapes = &doc.pages[0].layers[0].shapes;
    (
        shapes[0].uid.unwrap().to_string(),
        shapes[1].uid.unwrap().to_string(),
        shapes[2].uid.unwrap().to_string(),
        shapes[3].uid.unwrap().to_string(),
    )
}

#[test]
fn acceptance_f_calibrated_smart_area_inserts_vector_across_two_sizes_and_blocks_exact_overflow() {
    let dir = TempTestDir::new("acc-f");
    let master_path = dir.path().join("front.tdraw");
    let (bg_uid, crest_uid) = save_front_template(&master_path, true, 100);
    let crest_uid = crest_uid.unwrap();

    let ws = SessionWorkspace::prepare(&master_path).unwrap();
    let mut session =
        ConnectorSession::connect(lab_worker(), SessionConfig::new(ws.session_dir().into()))
            .unwrap();
    let doc = session.inspect_working_copy(&ws).unwrap().result.document;
    let inspected_objs = editor_objects_from_document(&doc);
    let bg_obj = inspected_objs
        .iter()
        .find(|o| o.object_id == bg_uid)
        .unwrap()
        .clone();
    let crest_obj = inspected_objs
        .iter()
        .find(|o| o.object_id == crest_uid)
        .unwrap()
        .clone();

    let mut catalog = Catalog::empty();
    let sec = catalog.create_section(None, "Clube").unwrap();
    let shirt = catalog.create_garment(&sec, "Camisa").unwrap();
    let mut project = ProjectDraft::new("Aceite F").confirm().unwrap();
    let csv = SpreadsheetWorkbook::from_csv(
        "lista.csv",
        "Peça;Grupo;Tam;Qtd\nCamisa;Padrão;M;1\nCamisa;Padrão;G;1",
    )
    .unwrap();
    let rows = project
        .apply_import(&catalog, &csv, None)
        .unwrap()
        .imported_records;
    let keys: Vec<SizeKey> = project
        .records()
        .iter()
        .map(|r| SizeKey {
            group: r.group_id.clone().unwrap(),
            size: r.size_id.clone().unwrap(),
        })
        .collect();

    let connected = connected_session();
    let art = project.artwork_mut(&shirt).unwrap();
    let front = art
        .add_piece("Frente", Origin::Rectangle, Operation::Adapt)
        .unwrap();
    let piece = art.piece_mut(front).unwrap();
    piece
        .bindings
        .set_master(
            &connected,
            MasterSource {
                reference: master_path.to_string_lossy().into_owned(),
                fingerprint: ws.master_revision_sha256().into(),
            },
        )
        .unwrap();
    for (key, target) in [
        (&keys[0], PhysicalSize::new(580.0, 840.0)),
        (&keys[1], PhysicalSize::new(620.0, 900.0)),
    ] {
        piece.set_rectangle(key.clone(), target).unwrap();
        piece.layouts.insert(
            key.clone(),
            Layout {
                bleed: Insets::default(),
                horizontal: Align::Center,
                vertical: Align::Start,
                offset: PhysicalPoint::default(),
            },
        );
        piece
            .bindings
            .bind(
                &connected,
                key.clone(),
                BindingRole::Background,
                bg_obj.clone(),
            )
            .unwrap();
        piece
            .bindings
            .bind(
                &connected,
                key.clone(),
                BindingRole::Element,
                crest_obj.clone(),
            )
            .unwrap();
    }

    let origin = PhysicalPoint { x: 60.0, y: 50.0 };
    // 1. Render baseline calibrated preview of M and define SmartArea "Brasão" using pointer + arrows + cm/mm.
    let base_preview = render_piece_with_options(
        &mut session,
        &ws,
        &project,
        &catalog,
        &rows[0],
        front,
        PreviewOptions {
            dpi: 25.4,
            adaptation: Some(Adaptation::Full { origin }),
        },
    )
    .unwrap();
    let grid = base_preview.calibration_grid().unwrap();
    let picked_phys = PhysicalPoint { x: 379.0, y: 570.0 };
    let picked_px = grid.piece_mm_to_screen_px(picked_phys).unwrap();
    let zoomed = grid.zoom_at(2.5, picked_px).unwrap();
    let roundtrip = zoomed.screen_px_to_piece_mm(picked_px).unwrap();
    assert!((roundtrip.x - picked_phys.x).abs() < 1e-6);
    assert!((roundtrip.y - picked_phys.y).abs() < 1e-6);

    let piece = project
        .artwork_mut(&shirt)
        .unwrap()
        .piece_mut(front)
        .unwrap();
    let mut area = SmartArea::new(
        "Brasão",
        PhysicalRect::new(roundtrip.x, roundtrip.y, 80.0, 80.0),
    );
    area.margin = Insets {
        left: 5.0,
        right: 5.0,
        top: 5.0,
        bottom: 5.0,
    };
    piece.areas.add_area(area).unwrap();
    // Fine right (+1 mm = 0.1 cm) + coarse up (+10 mm = 1 cm) -> (380, 580).
    let nudged = piece
        .areas
        .nudge_area("Brasão", ArrowDirection::Right, false)
        .unwrap();
    assert!((nudged.origin.x - 380.0).abs() < 1e-6);
    let nudged = piece
        .areas
        .nudge_area("Brasão", ArrowDirection::Up, true)
        .unwrap();
    assert!((nudged.origin.y - 580.0).abs() < 1e-6);
    // Unit conversion cm <-> mm preserves physical size.
    assert_eq!(
        rect_in_unit(nudged, MeasurementUnit::Centimeters),
        (38.0, 58.0, 8.0, 8.0)
    );
    assert_eq!(
        rect_in_unit(nudged, MeasurementUnit::Millimeters),
        (380.0, 580.0, 80.0, 80.0)
    );

    // Anchor "Brasão" relative to upper-right chest so it inherits across sizes M and G.
    piece
        .areas
        .set_anchor(
            "peito",
            Anchor::Relative(
                Align::End,
                Align::End,
                PhysicalPoint {
                    x: -160.0,
                    y: -220.0,
                },
            ),
        )
        .unwrap();
    let mut anchored = piece.areas.area("Brasão").unwrap().clone();
    anchored.placement = AreaPlacement::Anchored {
        anchor_id: "peito".into(),
        offset: PhysicalPoint::default(),
        align_x: Align::Center,
        align_y: Align::Center,
    };
    piece.areas.update_area(anchored).unwrap();
    piece.areas.attach_object("Brasão", &crest_uid).unwrap();

    // 2. Render BOTH Size M (580x840) and Size G (620x900) in real TraceDraw at fractional DPI (37.0 DPI)
    // so px_per_mm_x != 1.0 and per-axis calibration is genuinely exercised!
    let preview_m = render_piece_with_options(
        &mut session,
        &ws,
        &project,
        &catalog,
        &rows[0],
        front,
        PreviewOptions {
            dpi: 37.0,
            adaptation: Some(Adaptation::Full { origin }),
        },
    )
    .unwrap();
    let preview_g = render_piece_with_options(
        &mut session,
        &ws,
        &project,
        &catalog,
        &rows[1],
        front,
        PreviewOptions {
            dpi: 37.0,
            adaptation: Some(Adaptation::Full { origin }),
        },
    )
    .unwrap();

    let gold = [255, 199, 62];
    let navy = [16, 43, 76];
    // On M: usable (385, 585, 70, 70); crest 40x20 Inside -> 70x35 at piece-local (385, 602.5).
    let img_m = tiny_skia::Pixmap::decode_png(&preview_m.png).unwrap();
    let grid_m = preview_m.calibration_grid().unwrap();
    let center_m = grid_m
        .piece_mm_to_screen_px(PhysicalPoint { x: 420.0, y: 620.0 })
        .unwrap();
    let above_m = grid_m
        .piece_mm_to_screen_px(PhysicalPoint { x: 420.0, y: 650.0 })
        .unwrap();
    assert_eq!(
        pixel_rgb(&img_m, center_m.x as u32, center_m.y as u32),
        gold
    );
    assert_eq!(pixel_rgb(&img_m, above_m.x as u32, above_m.y as u32), navy);
    // Measure exact gold crest pixel bounding box against D03 <= 1 px raster edge tolerance!
    let gold_only = |img: &tiny_skia::Pixmap| -> Vec<u8> {
        img.data()
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|px| {
                if px[0] > 200 && px[1] > 150 && px[2] < 120 {
                    *px
                } else {
                    [255, 255, 255, 255]
                }
            })
            .collect()
    };
    let crest_edges_m = measure_rgba_edges_px(
        img_m.width(),
        img_m.height(),
        &gold_only(&img_m),
        [255, 255, 255],
    )
    .unwrap()
    .unwrap();
    verify_preview_raster_edges(
        &preview_m,
        PhysicalRect::new(origin.x + 385.0, origin.y + 602.5, 70.0, 35.0),
        crest_edges_m,
    )
    .unwrap();

    // On G: usable (425, 645, 70, 70); crest 40x20 Inside -> 70x35 at piece-local (425, 662.5).
    let img_g = tiny_skia::Pixmap::decode_png(&preview_g.png).unwrap();
    let grid_g = preview_g.calibration_grid().unwrap();
    let center_g = grid_g
        .piece_mm_to_screen_px(PhysicalPoint { x: 460.0, y: 680.0 })
        .unwrap();
    let old_m_spot_on_g = grid_g
        .piece_mm_to_screen_px(PhysicalPoint { x: 420.0, y: 620.0 })
        .unwrap();
    assert_eq!(
        pixel_rgb(&img_g, center_g.x as u32, center_g.y as u32),
        gold
    );
    assert_eq!(
        pixel_rgb(&img_g, old_m_spot_on_g.x as u32, old_m_spot_on_g.y as u32),
        navy
    );
    let crest_edges_g = measure_rgba_edges_px(
        img_g.width(),
        img_g.height(),
        &gold_only(&img_g),
        [255, 255, 255],
    )
    .unwrap()
    .unwrap();
    verify_preview_raster_edges(
        &preview_g,
        PhysicalRect::new(origin.x + 425.0, origin.y + 662.5, 70.0, 35.0),
        crest_edges_g,
    )
    .unwrap();

    // 3. FitMode::Fill requiring rectangular clipping is refused explicitly (no silent unclipped fill).
    let piece = project
        .artwork_mut(&shirt)
        .unwrap()
        .piece_mut(front)
        .unwrap();
    let mut fill_area = piece.areas.area("Brasão").unwrap().clone();
    fill_area.fit = FitMode::Fill;
    piece.areas.update_area(fill_area.clone()).unwrap();
    assert!(matches!(
        render_piece_with_options(
            &mut session,
            &ws,
            &project,
            &catalog,
            &rows[0],
            front,
            PreviewOptions {
                dpi: 25.4,
                adaptation: Some(Adaptation::Full { origin }),
            },
        ),
        Err(PreviewError::AreaClipUnsupported { ref area_id, ref object_id })
            if area_id == "Brasão" && object_id == &crest_uid
    ));

    // 4. FitMode::Exact exceeding usable area (area 30x30 with 5 mm margin -> usable 20x20 < crest 40x20) is blocked!
    let piece = project
        .artwork_mut(&shirt)
        .unwrap()
        .piece_mut(front)
        .unwrap();
    fill_area.fit = FitMode::Exact;
    fill_area.rect.size = PhysicalSize::new(30.0, 30.0);
    piece.areas.update_area(fill_area).unwrap();
    assert!(matches!(
        render_piece_with_options(
            &mut session,
            &ws,
            &project,
            &catalog,
            &rows[0],
            front,
            PreviewOptions {
                dpi: 25.4,
                adaptation: Some(Adaptation::Full { origin }),
            },
        ),
        Err(PreviewError::ElementAlerts(ref alerts))
            if alerts.contains(&ElementAlert::UsableAreaConflict {
                object_id: crest_uid.clone(),
                anchor_id: "Brasão".into(),
            })
    ));

    assert_eq!(
        sha256_hex(&fs::read(&master_path).unwrap()),
        ws.master_revision_sha256()
    );
    session.close().unwrap();
}

#[test]
fn acceptance_m_missing_or_replaced_object_invalidates_approval_until_rebind_and_fresh_preview() {
    let dir = TempTestDir::new("acc-m");
    let master_path = dir.path().join("front_master.tdraw");
    let (bg_uid, crest_v1_uid) = save_front_template(&master_path, true, 300);
    let crest_v1_uid = crest_v1_uid.unwrap();

    let ws1 = SessionWorkspace::prepare(&master_path).unwrap();
    let mut session1 =
        ConnectorSession::connect(lab_worker(), SessionConfig::new(ws1.session_dir().into()))
            .unwrap();
    let doc1 = session1.inspect_working_copy(&ws1).unwrap().result.document;
    let objs1 = editor_objects_from_document(&doc1);
    let bg_obj1 = objs1
        .iter()
        .find(|o| o.object_id == bg_uid)
        .unwrap()
        .clone();
    let crest_obj1 = objs1
        .iter()
        .find(|o| o.object_id == crest_v1_uid)
        .unwrap()
        .clone();

    let mut catalog = Catalog::empty();
    let sec = catalog.create_section(None, "Clube").unwrap();
    let shirt = catalog.create_garment(&sec, "Camisa").unwrap();
    let mut project = ProjectDraft::new("Aceite M").confirm().unwrap();
    let csv = SpreadsheetWorkbook::from_csv("lista.csv", "Peça;Grupo;Tam;Qtd\nCamisa;Padrão;M;1")
        .unwrap();
    let row = project
        .apply_import(&catalog, &csv, None)
        .unwrap()
        .imported_records
        .remove(0);
    let key = SizeKey {
        group: project.record(&row).unwrap().group_id.clone().unwrap(),
        size: project.record(&row).unwrap().size_id.clone().unwrap(),
    };

    let connected = connected_session();
    let art = project.artwork_mut(&shirt).unwrap();
    let front = art
        .add_piece("Frente", Origin::Rectangle, Operation::Adapt)
        .unwrap();
    let piece = art.piece_mut(front).unwrap();
    piece
        .bindings
        .set_master(
            &connected,
            MasterSource {
                reference: master_path.to_string_lossy().into_owned(),
                fingerprint: ws1.master_revision_sha256().into(),
            },
        )
        .unwrap();
    piece
        .set_rectangle(key.clone(), PhysicalSize::new(580.0, 840.0))
        .unwrap();
    piece.layouts.insert(
        key.clone(),
        Layout {
            bleed: Insets::default(),
            horizontal: Align::Center,
            vertical: Align::Start,
            offset: PhysicalPoint::default(),
        },
    );
    piece
        .bindings
        .bind(&connected, key.clone(), BindingRole::Background, bg_obj1)
        .unwrap();
    let crest_binding_id = piece
        .bindings
        .bind(&connected, key.clone(), BindingRole::Element, crest_obj1)
        .unwrap();
    piece
        .areas
        .add_area(SmartArea::new(
            "Brasão",
            PhysicalRect::new(380.0, 580.0, 80.0, 80.0),
        ))
        .unwrap();
    piece.areas.attach_object("Brasão", &crest_v1_uid).unwrap();

    // 1. Render initial preview and approve in ApprovalBook.
    let origin = PhysicalPoint { x: 60.0, y: 50.0 };
    let preview1 = render_piece_with_options(
        &mut session1,
        &ws1,
        &project,
        &catalog,
        &row,
        front,
        PreviewOptions {
            dpi: 25.4,
            adaptation: Some(Adaptation::Full { origin }),
        },
    )
    .unwrap();
    let mut book = ApprovalBook::new();
    book.approve_piece(
        &project,
        &catalog,
        preview1.to_approval_evidence(&[]).unwrap(),
    )
    .unwrap();
    assert!(matches!(
        book.piece_status(&project, &catalog, &row, front),
        PieceApprovalStatus::Approved { .. }
    ));
    session1.close().unwrap();

    // 2. Remove the crest from the master file on disk and refresh/reconcile!
    let (_bg_after_remove, none_crest) = save_front_template(&master_path, false, 300);
    assert!(none_crest.is_none());
    let ws2 = SessionWorkspace::prepare(&master_path).unwrap();
    let mut session2 =
        ConnectorSession::connect(lab_worker(), SessionConfig::new(ws2.session_dir().into()))
            .unwrap();
    let doc2 = session2.inspect_working_copy(&ws2).unwrap().result.document;
    let objs2 = editor_objects_from_document(&doc2);
    project
        .artwork_mut(&shirt)
        .unwrap()
        .piece_mut(front)
        .unwrap()
        .bindings
        .reconcile(
            &connected,
            SourceObservation::Present(
                MasterSource {
                    reference: master_path.to_string_lossy().into_owned(),
                    fingerprint: ws2.master_revision_sha256().into(),
                },
                objs2,
            ),
        )
        .unwrap();

    let bindings_view = &project
        .artwork(&shirt)
        .unwrap()
        .piece(front)
        .unwrap()
        .bindings;
    assert!(matches!(
        bindings_view.master_status(),
        MasterStatus::Changed(_)
    ));
    assert!(
        bindings_view
            .all()
            .iter()
            .any(|b| b.id == crest_binding_id && b.status == BindingStatus::Missing)
    );

    let preflight = project.local_preflight(&catalog);
    assert!(preflight.blockers.iter().any(|b| {
        matches!(b, Blocker::Piece(_, id, ArtError::UnresolvedSource) if *id == front)
            && b.destination() == ProjectStage::ModelsAndBindings
    }));
    assert!(matches!(
        book.piece_status(&project, &catalog, &row, front),
        PieceApprovalStatus::Invalidated { ref reasons }
            if reasons.contains(&InvalidationReason::MasterSourceChanged)
                && reasons.contains(&InvalidationReason::BindingChanged)
                && reasons.contains(&InvalidationReason::PreflightBlocked(ArtError::UnresolvedSource))
    ));
    assert!(matches!(
        render_piece_with_options(
            &mut session2,
            &ws2,
            &project,
            &catalog,
            &row,
            front,
            PreviewOptions {
                dpi: 25.4,
                adaptation: Some(Adaptation::Full { origin }),
            },
        ),
        Err(PreviewError::Preparation(ArtError::UnresolvedSource))
    ));
    session2.close().unwrap();

    // 3. Replace the crest with a brand-new UID in the master, reconcile, confirm master, rebind, and re-preview!
    let (_bg_v3, crest_v2_uid) = save_front_template(&master_path, true, 900);
    let crest_v2_uid = crest_v2_uid.unwrap();
    assert_ne!(crest_v2_uid, crest_v1_uid);

    let ws3 = SessionWorkspace::prepare(&master_path).unwrap();
    let mut session3 =
        ConnectorSession::connect(lab_worker(), SessionConfig::new(ws3.session_dir().into()))
            .unwrap();
    let doc3 = session3.inspect_working_copy(&ws3).unwrap().result.document;
    let objs3 = editor_objects_from_document(&doc3);
    let bg_v3_obj = objs3[0].clone();
    let crest_v2_obj = objs3
        .iter()
        .find(|o| o.object_id == crest_v2_uid)
        .unwrap()
        .clone();

    let piece = project
        .artwork_mut(&shirt)
        .unwrap()
        .piece_mut(front)
        .unwrap();
    piece
        .bindings
        .reconcile(
            &connected,
            SourceObservation::Present(
                MasterSource {
                    reference: master_path.to_string_lossy().into_owned(),
                    fingerprint: ws3.master_revision_sha256().into(),
                },
                objs3,
            ),
        )
        .unwrap();
    piece.bindings.confirm_master_update(&connected).unwrap();
    let bg_binding_id = piece
        .bindings
        .all()
        .iter()
        .find(|b| b.role == BindingRole::Background)
        .unwrap()
        .id;
    piece
        .bindings
        .rebind(&connected, bg_binding_id, Some(bg_v3_obj))
        .unwrap();
    piece
        .bindings
        .rebind(&connected, crest_binding_id, Some(crest_v2_obj))
        .unwrap();
    piece.areas.detach_object("Brasão", &crest_v1_uid).unwrap();
    piece.areas.attach_object("Brasão", &crest_v2_uid).unwrap();

    // Local preflight is now clear, yet the old approval MUST stay Invalidated until a fresh preview is approved!
    assert!(project.local_preflight(&catalog).blockers.is_empty());
    assert!(matches!(
        book.piece_status(&project, &catalog, &row, front),
        PieceApprovalStatus::Invalidated { .. }
    ));

    let preview3 = render_piece_with_options(
        &mut session3,
        &ws3,
        &project,
        &catalog,
        &row,
        front,
        PreviewOptions {
            dpi: 25.4,
            adaptation: Some(Adaptation::Full { origin }),
        },
    )
    .unwrap();
    assert_ne!(preview3.master_sha256, preview1.master_sha256);
    book.approve_piece(
        &project,
        &catalog,
        preview3.to_approval_evidence(&[]).unwrap(),
    )
    .unwrap();
    assert!(matches!(
        book.piece_status(&project, &catalog, &row, front),
        PieceApprovalStatus::Approved { ref master_sha256, .. }
            if master_sha256 == ws3.master_revision_sha256()
    ));
    session3.close().unwrap();
}

#[test]
fn acceptance_o_mixed_front_rectangle_and_back_clipped_mold_with_text_warning_approval() {
    let dir = TempTestDir::new("acc-o");
    let font = fixture_font();
    let front_master = dir.path().join("frente.tdraw");
    let back_master = dir.path().join("costas.tdraw");

    let (front_bg_uid, front_crest_uid) = save_front_template(&front_master, true, 500);
    let front_crest_uid = front_crest_uid.unwrap();
    let (back_mold_uid, back_bg_uid, back_name_uid, back_num_uid) =
        save_back_mold_template(&back_master, font);

    let ws_front = SessionWorkspace::prepare(&front_master).unwrap();
    let mut sess_front = ConnectorSession::connect(
        lab_worker(),
        SessionConfig::new(ws_front.session_dir().into()),
    )
    .unwrap();
    let front_doc = sess_front
        .inspect_working_copy(&ws_front)
        .unwrap()
        .result
        .document;
    let front_objs = editor_objects_from_document(&front_doc);

    let ws_back = SessionWorkspace::prepare(&back_master).unwrap();
    let mut sess_back = ConnectorSession::connect(
        lab_worker(),
        SessionConfig::new(ws_back.session_dir().into()),
    )
    .unwrap();
    let back_doc = sess_back
        .inspect_working_copy(&ws_back)
        .unwrap()
        .result
        .document;
    let back_objs = editor_objects_from_document(&back_doc);

    let mut catalog = Catalog::empty();
    let sec = catalog.create_section(None, "Clube").unwrap();
    let shirt = catalog.create_garment(&sec, "Camisa").unwrap();
    let mut project = ProjectDraft::new("Aceite O").confirm().unwrap();
    let csv = SpreadsheetWorkbook::from_csv(
        "lista.csv",
        concat!(
            "Peça;Grupo;Tam;Qtd;Nome;Nº\n",
            "Camisa;Padrão;M;2;João Constantinopla;07\n",
            "Camisa;Padrão;M;1;Ana;19"
        ),
    )
    .unwrap();
    let rows = project
        .apply_import(&catalog, &csv, None)
        .unwrap()
        .imported_records;
    let key = SizeKey {
        group: project.record(&rows[0]).unwrap().group_id.clone().unwrap(),
        size: project.record(&rows[0]).unwrap().size_id.clone().unwrap(),
    };

    let connected = connected_session();
    let art = project.artwork_mut(&shirt).unwrap();
    let front = art
        .add_piece("Frente", Origin::Rectangle, Operation::Adapt)
        .unwrap();
    let back = art
        .add_piece("Costas", Origin::ReadyMold, Operation::Both)
        .unwrap();

    // Configure Frente: Rectangle + Adapt + Asymmetric Bleed + SmartArea "Brasão".
    {
        let p = art.piece_mut(front).unwrap();
        p.bindings
            .set_master(
                &connected,
                MasterSource {
                    reference: front_master.to_string_lossy().into_owned(),
                    fingerprint: ws_front.master_revision_sha256().into(),
                },
            )
            .unwrap();
        p.set_rectangle(key.clone(), PhysicalSize::new(580.0, 840.0))
            .unwrap();
        p.layouts.insert(
            key.clone(),
            Layout {
                bleed: Insets {
                    left: 6.0,
                    right: 14.0,
                    top: 18.0,
                    bottom: 10.0,
                },
                horizontal: Align::Center,
                vertical: Align::Start,
                offset: PhysicalPoint::default(),
            },
        );
        p.bindings
            .bind(
                &connected,
                key.clone(),
                BindingRole::Background,
                front_objs
                    .iter()
                    .find(|o| o.object_id == front_bg_uid)
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        p.bindings
            .bind(
                &connected,
                key.clone(),
                BindingRole::Element,
                front_objs
                    .iter()
                    .find(|o| o.object_id == front_crest_uid)
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        p.areas
            .add_area(SmartArea::new(
                "Brasão",
                PhysicalRect::new(380.0, 580.0, 80.0, 80.0),
            ))
            .unwrap();
        p.areas.attach_object("Brasão", &front_crest_uid).unwrap();
    }

    // Configure Costas: ReadyMold + Both (ClipToMold + NOME WarnAndReview + NÚMERO Block).
    {
        let p = art.piece_mut(back).unwrap();
        p.bindings
            .set_master(
                &connected,
                MasterSource {
                    reference: back_master.to_string_lossy().into_owned(),
                    fingerprint: ws_back.master_revision_sha256().into(),
                },
            )
            .unwrap();
        p.layouts.insert(
            key.clone(),
            Layout {
                bleed: Insets::default(),
                horizontal: Align::Center,
                vertical: Align::Start,
                offset: PhysicalPoint::default(),
            },
        );
        for (role, uid) in [
            (BindingRole::Mold, &back_mold_uid),
            (BindingRole::Background, &back_bg_uid),
            (BindingRole::Element, &back_name_uid),
            (BindingRole::Element, &back_num_uid),
        ] {
            p.bindings
                .bind(
                    &connected,
                    key.clone(),
                    role,
                    back_objs
                        .iter()
                        .find(|o| &o.object_id == uid)
                        .unwrap()
                        .clone(),
                )
                .unwrap();
        }
        p.elements
            .set_rule(
                back_name_uid.clone(),
                ElementRule::Variable(VariableRule {
                    field: VariableField::Name,
                    font_family: font.into(),
                    height_mm: 72.0 * 25.4 / 72.0,
                    min_height_mm: 12.0,
                    tracking_mm: 0.0,
                    min_tracking_mm: None,
                    max_width_mm: 110.0,
                    align: Align::Start,
                    uppercase: true,
                    overflow_policy: OverflowPolicy::WarnAndReview,
                    placement: None,
                }),
            )
            .unwrap();
        p.elements
            .set_rule(
                back_num_uid.clone(),
                ElementRule::Variable(VariableRule {
                    field: VariableField::Number,
                    font_family: font.into(),
                    height_mm: 160.0 * 25.4 / 72.0,
                    min_height_mm: 20.0,
                    tracking_mm: 0.0,
                    min_tracking_mm: None,
                    max_width_mm: 250.0,
                    align: Align::Start,
                    uppercase: true,
                    overflow_policy: OverflowPolicy::Block,
                    placement: None,
                }),
            )
            .unwrap();
    }

    let front_origin = PhysicalPoint { x: 60.0, y: 50.0 };
    let mut book = ApprovalBook::new();

    // Render and approve Record 0 (João Constantinopla / 07): Front Full + Back ClipToMold with warning!
    let front_r0 = render_piece_with_options(
        &mut sess_front,
        &ws_front,
        &project,
        &catalog,
        &rows[0],
        front,
        PreviewOptions {
            dpi: 25.4,
            adaptation: Some(Adaptation::Full {
                origin: front_origin,
            }),
        },
    )
    .unwrap();
    let back_r0 = render_piece_with_options(
        &mut sess_back,
        &ws_back,
        &project,
        &catalog,
        &rows[0],
        back,
        PreviewOptions {
            dpi: 25.4,
            adaptation: Some(Adaptation::ClipToMold),
        },
    )
    .unwrap();

    // Check pixels: Front is integral (navy bleed outside nominal box); Back is clipped (neck cutout white).
    let front_img = tiny_skia::Pixmap::decode_png(&front_r0.png).unwrap();
    let front_grid = front_r0.calibration_grid().unwrap();
    let bleed_pt = front_grid
        .piece_mm_to_screen_px(PhysicalPoint { x: -4.0, y: -5.0 })
        .unwrap();
    assert_eq!(
        pixel_rgb(&front_img, bleed_pt.x as u32, bleed_pt.y as u32),
        [16, 43, 76]
    );
    let back_img = tiny_skia::Pixmap::decode_png(&back_r0.png).unwrap();
    let back_grid = back_r0.calibration_grid().unwrap();
    let neck_cutout = back_grid
        .piece_mm_to_screen_px(PhysicalPoint { x: 290.0, y: 825.0 })
        .unwrap();
    assert_eq!(
        pixel_rgb(&back_img, neck_cutout.x as u32, neck_cutout.y as u32),
        [255, 255, 255]
    );

    // Real TraceDraw measurement for "JOÃO CONSTANTINOPLA" triggers Warning in review_texts!
    let mut reviews_r0 = back_r0.review_texts(&project, &catalog).unwrap().unwrap();
    let name_rev = reviews_r0
        .iter()
        .find(|r| r.text().object_id == back_name_uid)
        .unwrap();
    assert_eq!(name_rev.state(), TextReviewState::Warning);
    assert_eq!(name_rev.text().text.as_deref(), Some("JOÃO CONSTANTINOPLA"));
    let num_rev = reviews_r0
        .iter()
        .find(|r| r.text().object_id == back_num_uid)
        .unwrap();
    assert_eq!(num_rev.state(), TextReviewState::NoReviewNeeded);
    assert_eq!(num_rev.text().text.as_deref(), Some("07"));

    // Approval must fail BEFORE accepting the warning.
    assert!(matches!(
        back_r0.to_approval_evidence(&reviews_r0),
        Err(ApprovalError::UnresolvedTextReview {
            state: TextReviewState::Warning,
            ..
        })
    ));
    // User inspects preview and explicitly accepts the long-name warning.
    reviews_r0
        .iter_mut()
        .find(|r| r.text().object_id == back_name_uid)
        .unwrap()
        .accept_preview()
        .unwrap();
    book.approve_piece(
        &project,
        &catalog,
        front_r0.to_approval_evidence(&[]).unwrap(),
    )
    .unwrap();
    book.approve_piece(
        &project,
        &catalog,
        back_r0.to_approval_evidence(&reviews_r0).unwrap(),
    )
    .unwrap();

    let u0 = book.unit_status(&project, &catalog, &rows[0]).unwrap();
    assert!(u0.all_pieces_approved);
    assert_eq!(u0.quantity, Some(2));
    assert!(matches!(
        u0.pieces[0].status,
        PieceApprovalStatus::Approved {
            adaptation: Some(AdaptationMode::Full { .. }),
            ..
        }
    ));
    assert!(matches!(
        u0.pieces[1].status,
        PieceApprovalStatus::Approved {
            adaptation: Some(AdaptationMode::ClipToMold),
            ..
        }
    ));

    // Render and approve Record 1 (Ana / 19): no text warnings needed.
    let front_r1 = render_piece_with_options(
        &mut sess_front,
        &ws_front,
        &project,
        &catalog,
        &rows[1],
        front,
        PreviewOptions {
            dpi: 25.4,
            adaptation: Some(Adaptation::Full {
                origin: front_origin,
            }),
        },
    )
    .unwrap();
    let back_r1 = render_piece_with_options(
        &mut sess_back,
        &ws_back,
        &project,
        &catalog,
        &rows[1],
        back,
        PreviewOptions {
            dpi: 25.4,
            adaptation: Some(Adaptation::ClipToMold),
        },
    )
    .unwrap();
    let reviews_r1 = back_r1.review_texts(&project, &catalog).unwrap().unwrap();
    assert!(
        reviews_r1
            .iter()
            .all(|r| r.state() == TextReviewState::NoReviewNeeded)
    );
    book.approve_piece(
        &project,
        &catalog,
        front_r1.to_approval_evidence(&[]).unwrap(),
    )
    .unwrap();
    book.approve_piece(
        &project,
        &catalog,
        back_r1.to_approval_evidence(&reviews_r1).unwrap(),
    )
    .unwrap();

    let report = book.evaluate(&project, &catalog);
    assert!(report.editor_previews_complete);
    assert_eq!(report.preflight.units, Ok(3));
    assert_eq!(report.preflight.physical_pieces, Ok(6));
    assert!(!report.output_profile_verified);
    assert!(!report.commercial_authorization_verified);

    // Editing Record 0's number invalidates ONLY Record 0; Record 1 remains Approved!
    project
        .set_record_number(&rows[0], Some("10".into()))
        .unwrap();
    assert!(
        book.unit_status(&project, &catalog, &rows[0])
            .unwrap()
            .has_invalidated_pieces
    );
    assert!(
        book.unit_status(&project, &catalog, &rows[1])
            .unwrap()
            .all_pieces_approved
    );
    // Stale preview review_texts must reject once the record mutated!
    assert!(matches!(
        back_r0.review_texts(&project, &catalog),
        Err(PreviewError::InvalidArtifact)
    ));

    assert_eq!(
        sha256_hex(&fs::read(&front_master).unwrap()),
        ws_front.master_revision_sha256()
    );
    assert_eq!(
        sha256_hex(&fs::read(&back_master).unwrap()),
        ws_back.master_revision_sha256()
    );
    sess_front.close().unwrap();
    sess_back.close().unwrap();
}

#[test]
fn personalize_only_piece_rejects_unapplied_smart_area_objects() {
    let dir = TempTestDir::new("pers-area");
    let master_path = dir.path().join("simple.tdraw");
    let (_bg_uid, crest_uid) = save_front_template(&master_path, true, 700);
    let crest_uid = crest_uid.unwrap();

    let ws = SessionWorkspace::prepare(&master_path).unwrap();
    let mut session =
        ConnectorSession::connect(lab_worker(), SessionConfig::new(ws.session_dir().into()))
            .unwrap();

    let mut catalog = Catalog::empty();
    let sec = catalog.create_section(None, "Clube").unwrap();
    let shirt = catalog.create_garment(&sec, "Camisa").unwrap();
    let mut project = ProjectDraft::new("Negativo").confirm().unwrap();
    let csv = SpreadsheetWorkbook::from_csv("lista.csv", "Peça;Grupo;Tam;Qtd\nCamisa;Padrão;M;1")
        .unwrap();
    let row = project
        .apply_import(&catalog, &csv, None)
        .unwrap()
        .imported_records
        .remove(0);
    let key = SizeKey {
        group: project.record(&row).unwrap().group_id.clone().unwrap(),
        size: project.record(&row).unwrap().size_id.clone().unwrap(),
    };
    let connected = connected_session();
    let art = project.artwork_mut(&shirt).unwrap();
    let piece_id = art
        .add_piece("Frente", Origin::Rectangle, Operation::Personalize)
        .unwrap();
    let piece = art.piece_mut(piece_id).unwrap();
    piece
        .bindings
        .set_master(
            &connected,
            MasterSource {
                reference: master_path.to_string_lossy().into_owned(),
                fingerprint: ws.master_revision_sha256().into(),
            },
        )
        .unwrap();
    piece
        .set_rectangle(key, PhysicalSize::new(760.0, 1020.0))
        .unwrap();
    piece
        .areas
        .add_area(SmartArea::new(
            "Brasão",
            PhysicalRect::new(100.0, 100.0, 80.0, 80.0),
        ))
        .unwrap();
    piece.areas.attach_object("Brasão", &crest_uid).unwrap();

    assert!(matches!(
        render_piece(&mut session, &ws, &project, &catalog, &row, piece_id, 25.4),
        Err(PreviewError::UnsupportedTemplate)
    ));
    session.close().unwrap();
}

#[test]
fn stale_preview_after_rule_or_layout_mutation_and_locked_objects_and_background_area_guards() {
    let dir = TempTestDir::new("guards");
    let font = fixture_font();
    let back_master = dir.path().join("back_guard.tdraw");
    let (mold_uid, bg_uid, name_uid, num_uid) = save_back_mold_template(&back_master, font);

    let ws = SessionWorkspace::prepare(&back_master).unwrap();
    let mut session =
        ConnectorSession::connect(lab_worker(), SessionConfig::new(ws.session_dir().into()))
            .unwrap();
    let doc = session.inspect_working_copy(&ws).unwrap().result.document;

    // 1. editor_objects_from_document skips locked layers, locked objects, and blank/whitespace UIDs!
    let baseline_objs = editor_objects_from_document(&doc);
    assert_eq!(baseline_objs.len(), 4);
    let mut filtered_doc = doc.clone();
    filtered_doc.pages[0].layers[0].objects[0].locked = true;
    filtered_doc.pages[0].layers[0].objects[1].persistent_uid = Some("   ".into());
    let mut locked_layer = filtered_doc.pages[0].layers[0].clone();
    locked_layer.local_id = 99;
    locked_layer.locked = true;
    locked_layer.objects.truncate(1);
    locked_layer.objects[0].locked = false;
    filtered_doc.pages[0].layers.push(locked_layer);
    let filtered_objs = editor_objects_from_document(&filtered_doc);
    assert_eq!(filtered_objs.len(), 2);
    assert!(
        filtered_objs
            .iter()
            .all(|o| o.object_id == name_uid || o.object_id == num_uid)
    );

    let mut catalog = Catalog::empty();
    let sec = catalog.create_section(None, "Clube").unwrap();
    let shirt = catalog.create_garment(&sec, "Camisa").unwrap();
    let mut project = ProjectDraft::new("Guards").confirm().unwrap();
    let csv = SpreadsheetWorkbook::from_csv(
        "lista.csv",
        "Peça;Grupo;Tam;Qtd;Nome;Nº\nCamisa;Padrão;M;1;Ana;19",
    )
    .unwrap();
    let row = project
        .apply_import(&catalog, &csv, None)
        .unwrap()
        .imported_records
        .remove(0);
    let key = SizeKey {
        group: project.record(&row).unwrap().group_id.clone().unwrap(),
        size: project.record(&row).unwrap().size_id.clone().unwrap(),
    };
    let connected = connected_session();
    let art = project.artwork_mut(&shirt).unwrap();
    let back = art
        .add_piece("Costas", Origin::ReadyMold, Operation::Both)
        .unwrap();
    let piece = art.piece_mut(back).unwrap();
    piece
        .bindings
        .set_master(
            &connected,
            MasterSource {
                reference: back_master.to_string_lossy().into_owned(),
                fingerprint: ws.master_revision_sha256().into(),
            },
        )
        .unwrap();
    piece.layouts.insert(
        key.clone(),
        Layout {
            bleed: Insets::default(),
            horizontal: Align::Center,
            vertical: Align::Start,
            offset: PhysicalPoint::default(),
        },
    );
    for (role, uid) in [
        (BindingRole::Mold, &mold_uid),
        (BindingRole::Background, &bg_uid),
        (BindingRole::Element, &name_uid),
        (BindingRole::Element, &num_uid),
    ] {
        piece
            .bindings
            .bind(
                &connected,
                key.clone(),
                role,
                baseline_objs
                    .iter()
                    .find(|o| &o.object_id == uid)
                    .unwrap()
                    .clone(),
            )
            .unwrap();
    }
    let name_rule = VariableRule {
        field: VariableField::Name,
        font_family: font.into(),
        height_mm: 72.0 * 25.4 / 72.0,
        min_height_mm: 12.0,
        tracking_mm: 0.0,
        min_tracking_mm: None,
        max_width_mm: 200.0,
        align: Align::Start,
        uppercase: true,
        overflow_policy: OverflowPolicy::Block,
        placement: None,
    };
    piece
        .elements
        .set_rule(name_uid.clone(), ElementRule::Variable(name_rule.clone()))
        .unwrap();
    piece
        .elements
        .set_rule(
            num_uid.clone(),
            ElementRule::Variable(VariableRule {
                field: VariableField::Number,
                font_family: font.into(),
                height_mm: 160.0 * 25.4 / 72.0,
                min_height_mm: 20.0,
                tracking_mm: 0.0,
                min_tracking_mm: None,
                max_width_mm: 250.0,
                align: Align::Start,
                uppercase: true,
                overflow_policy: OverflowPolicy::Block,
                placement: None,
            }),
        )
        .unwrap();

    // 2. Render valid preview, capture its review evidence, then mutate font_family before review/approve!
    let preview = render_piece_with_options(
        &mut session,
        &ws,
        &project,
        &catalog,
        &row,
        back,
        PreviewOptions {
            dpi: 25.4,
            adaptation: Some(Adaptation::ClipToMold),
        },
    )
    .unwrap();
    let reviews_before = preview.review_texts(&project, &catalog).unwrap().unwrap();
    let evidence_before = preview.to_approval_evidence(&reviews_before).unwrap();

    let mut mutated_rule = name_rule;
    mutated_rule.font_family = "MissingFontXYZ".into();
    project
        .artwork_mut(&shirt)
        .unwrap()
        .piece_mut(back)
        .unwrap()
        .elements
        .set_rule(name_uid, ElementRule::Variable(mutated_rule))
        .unwrap();

    // Stale preview review_texts MUST return InvalidArtifact (never misclassify or pass old font!),
    // and approve_piece MUST return StalePreview!
    assert!(matches!(
        preview.review_texts(&project, &catalog),
        Err(PreviewError::InvalidArtifact)
    ));
    let mut book = ApprovalBook::new();
    assert!(matches!(
        book.approve_piece(&project, &catalog, evidence_before),
        Err(ApprovalError::StalePreview { ref reasons })
            if reasons.contains(&InvalidationReason::ElementRulesChanged)
    ));

    // 3. Attaching Background to a SmartArea must be rejected upfront with UnsupportedTemplate!
    let piece = project
        .artwork_mut(&shirt)
        .unwrap()
        .piece_mut(back)
        .unwrap();
    piece
        .areas
        .add_area(SmartArea::new(
            "FundoErrado",
            PhysicalRect::new(10.0, 10.0, 100.0, 100.0),
        ))
        .unwrap();
    piece.areas.attach_object("FundoErrado", &bg_uid).unwrap();
    assert!(matches!(
        render_piece_with_options(
            &mut session,
            &ws,
            &project,
            &catalog,
            &row,
            back,
            PreviewOptions {
                dpi: 25.4,
                adaptation: Some(Adaptation::ClipToMold),
            },
        ),
        Err(PreviewError::UnsupportedTemplate)
    ));

    session.close().unwrap();
}
