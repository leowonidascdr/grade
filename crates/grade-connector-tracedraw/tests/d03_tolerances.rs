use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use grade_connector_ipc::{ConnectorSession, SessionConfig, SessionWorkspace, sha256_hex};
use grade_connector_tracedraw::{
    Adaptation, PreviewError, PreviewOptions, measure_rgba_alpha_edges_px, measure_rgba_edges_px,
    project_rect_to_preview_px, render_piece_with_options, verify_adaptation_bounds,
    verify_preview_raster_containment, verify_preview_raster_edges,
};
use grade_core::{
    art::{Layout, Operation, Origin, SizeKey},
    bindings::{BindingRole, EditorObject, EditorSession, MasterSource, SessionState},
    catalog::Catalog,
    elements::{ElementRule, FixedSize, OverflowPolicy, VariableField, VariableRule},
    geometry::{
        Align, CoordAxis, Edge, ExpectedComposition, ExpectedElement, Insets, Point as Offset,
        PreviewEdgeViolation, PreviewEdgesPx, Rect as PhysicalRect, Size as PhysicalSize,
        VectorTarget, VectorViolation,
    },
    import::SpreadsheetWorkbook,
    project::ProjectDraft,
};
use tracedraw_core::document::{ParagraphStyle, Shape, ShapeKind, TextAlign, TextSpan};
use tracedraw_core::{Color, Command as TdCommand, Document, Engine, Fill, Point, Rect, Size};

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
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("grade-td-d03-{prefix}-{}-{id}", std::process::id()));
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

fn build_cover_fixture(
    master: &Path,
    mold_rect: Rect,
    badge_rect: Rect,
    include_text: Option<&str>,
) -> (Document, tracedraw_core::id::LayerId) {
    let mut engine = Engine::new(Document::new("D03 Fixture", Size::new(800.0, 960.0)));
    let layer = engine.document().pages[0].layers[0].id;

    let mut mold = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Rect {
            rect: mold_rect,
            radius: 0.0,
            corners: None,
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

    let mut badge = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Rect {
            rect: badge_rect,
            radius: 0.0,
            corners: None,
        },
    );
    badge.fill = Fill::Solid(Color::rgb8(255, 199, 62));
    badge.stroke = None;

    let mut shapes = vec![mold, bg, badge];
    if let Some(font) = include_text {
        let mut name = Shape::new(
            engine.new_shape_id(),
            ShapeKind::Text {
                spans: vec![TextSpan::new("NOME", font, 48.0)],
                origin: Point::new(120.0, 500.0),
                frame: None,
                align: TextAlign::Left,
                para: ParagraphStyle::default(),
                on_path: None,
            },
        );
        name.fill = Fill::Solid(Color::WHITE);
        name.stroke = None;
        shapes.push(name);
    }

    engine
        .run_batch(
            "build_d03",
            &shapes
                .into_iter()
                .map(|shape| TdCommand::AddShape { layer, shape })
                .collect::<Vec<_>>(),
        )
        .unwrap();
    let mut doc = engine.document().clone();
    doc.assign_uids(&mut 91);
    tracedraw_io::save_native(&doc, master).unwrap();
    (doc, layer)
}

#[test]
fn d03_real_tracedraw_passes_vector_and_raster_tolerances_for_clip_bleed_and_outside_badge() {
    let dir = TempTestDir::new("real");
    let master = dir.path().join("cover.tdraw");
    let (doc, layer) = build_cover_fixture(
        &master,
        Rect::new(100.0, 50.0, 680.0, 890.0),
        Rect::new(230.0, 340.0, 310.0, 420.0),
        None,
    );
    let ws = SessionWorkspace::prepare(&master).unwrap();
    let mut session =
        ConnectorSession::connect(lab_worker(), SessionConfig::new(ws.session_dir().into()))
            .unwrap();

    let mut catalog = Catalog::empty();
    let section = catalog.create_section(None, "Clube").unwrap();
    let shirt = catalog.create_garment(&section, "Camisa").unwrap();
    let mut project = ProjectDraft::new("Equipe").confirm().unwrap();
    let csv =
        SpreadsheetWorkbook::from_csv("p.csv", "Peça;Grupo;Tam;Qtd\nCamisa;Padrão;M;1").unwrap();
    let rows = project
        .apply_import(&catalog, &csv, None)
        .unwrap()
        .imported_records;
    let key = SizeKey::from_demand(&project.piece_demand(&catalog, &shirt).unwrap()[0]).unwrap();
    let art = project.artwork_mut(&shirt).unwrap();
    let id = art
        .add_piece("Frente", Origin::Rectangle, Operation::Adapt)
        .unwrap();
    let piece = art.piece_mut(id).unwrap();
    let connected = EditorSession {
        state: SessionState::Connected,
        inspect: true,
        select: true,
        bounds: true,
        clip_to_mold: true,
    };
    piece
        .bindings
        .set_master(
            &connected,
            MasterSource {
                reference: "cover.tdraw".into(),
                fingerprint: ws.master_revision_sha256().into(),
            },
        )
        .unwrap();
    piece
        .set_rectangle(key.clone(), PhysicalSize::new(580.0, 840.0))
        .unwrap();
    let obj = |idx: usize, w, h| EditorObject {
        page_id: doc.pages[0].id.raw().to_string(),
        layer_id: layer.raw().to_string(),
        object_id: doc.pages[0].layers[0].shapes[idx].uid.unwrap().to_string(),
        dimensions: PhysicalSize::new(w, h),
    };
    let badge = obj(2, 80.0, 80.0);
    for (role, object) in [
        (BindingRole::Mold, obj(0, 580.0, 840.0)),
        (BindingRole::Background, obj(1, 500.0, 700.0)),
        (BindingRole::Element, badge.clone()),
    ] {
        piece
            .bindings
            .bind(&connected, key.clone(), role, object)
            .unwrap();
    }
    piece
        .elements
        .set_rule(
            badge.object_id,
            ElementRule::Protected {
                size: FixedSize::Original,
                placement: None,
            },
        )
        .unwrap();
    piece.layouts.insert(
        key.clone(),
        Layout {
            bleed: Insets::default(),
            horizontal: Align::Center,
            vertical: Align::Start,
            offset: Offset::default(),
        },
    );

    // 1. Clipped preview at 25.4 and 50.8 DPI passes vector & <= 1 px raster edges.
    for dpi in [25.4, 50.8] {
        let preview = render_piece_with_options(
            &mut session,
            &ws,
            &project,
            &catalog,
            &rows[0],
            id,
            PreviewOptions {
                dpi,
                adaptation: Some(Adaptation::ClipToMold),
            },
        )
        .unwrap();
        let expected_mm = preview.expected_visible_mm.unwrap();
        assert_eq!(expected_mm, PhysicalRect::new(100.0, 50.0, 580.0, 840.0));
        let pm = tiny_skia::Pixmap::decode_png(&preview.png).unwrap();
        let observed_px =
            measure_rgba_edges_px(pm.width(), pm.height(), pm.data(), [255, 255, 255])
                .unwrap()
                .unwrap();
        verify_preview_raster_edges(&preview, expected_mm, observed_px).unwrap();

        // Negative raster control: shifting one edge by +1.2 px MUST fail.
        let displaced = PreviewEdgesPx {
            right: observed_px.right + 1.2,
            ..observed_px
        };
        let err = verify_preview_raster_edges(&preview, expected_mm, displaced).unwrap_err();
        assert!(
            matches!(err, PreviewError::PreviewEdgeTolerance(v) if v.iter().any(|x| matches!(
                x,
                PreviewEdgeViolation::EdgeExceeded { edge: Edge::Right, .. }
            )))
        );
    }

    // 2. Integral with asymmetric bleed passes both vector and raster edge checks.
    project
        .artwork_mut(&shirt)
        .unwrap()
        .piece_mut(id)
        .unwrap()
        .layouts
        .get_mut(&key)
        .unwrap()
        .bleed = Insets {
        left: 6.0,
        right: 14.0,
        top: 18.0,
        bottom: 10.0,
    };
    let bleed_preview = render_piece_with_options(
        &mut session,
        &ws,
        &project,
        &catalog,
        &rows[0],
        id,
        PreviewOptions {
            dpi: 25.4,
            adaptation: Some(Adaptation::Full {
                origin: Offset { x: 100.0, y: 50.0 },
            }),
        },
    )
    .unwrap();
    let expected_bleed_mm = bleed_preview.expected_visible_mm.unwrap();
    let pm = tiny_skia::Pixmap::decode_png(&bleed_preview.png).unwrap();
    let observed_px = measure_rgba_edges_px(pm.width(), pm.height(), pm.data(), [255, 255, 255])
        .unwrap()
        .unwrap();
    verify_preview_raster_edges(&bleed_preview, expected_bleed_mm, observed_px).unwrap();

    // 3. Narrow sleeve mold where protected crest sits outside the contour still passes.
    let sleeve_master = dir.path().join("sleeve.tdraw");
    let (sdoc, slayer) = build_cover_fixture(
        &sleeve_master,
        Rect::new(300.0, 50.0, 500.0, 330.0),
        Rect::new(30.0, 40.0, 110.0, 120.0),
        None,
    );
    let sws = SessionWorkspace::prepare(&sleeve_master).unwrap();
    let mut ssession =
        ConnectorSession::connect(lab_worker(), SessionConfig::new(sws.session_dir().into()))
            .unwrap();
    let piece = project.artwork_mut(&shirt).unwrap().piece_mut(id).unwrap();
    piece
        .bindings
        .set_master(
            &connected,
            MasterSource {
                reference: "sleeve.tdraw".into(),
                fingerprint: sws.master_revision_sha256().into(),
            },
        )
        .unwrap();
    piece
        .set_rectangle(key.clone(), PhysicalSize::new(200.0, 280.0))
        .unwrap();
    piece.layouts.get_mut(&key).unwrap().bleed = Insets::default();
    let sobj = |idx: usize, w, h| EditorObject {
        page_id: sdoc.pages[0].id.raw().to_string(),
        layer_id: slayer.raw().to_string(),
        object_id: sdoc.pages[0].layers[0].shapes[idx].uid.unwrap().to_string(),
        dimensions: PhysicalSize::new(w, h),
    };
    let sbadge = sobj(2, 80.0, 80.0);
    let ids: Vec<_> = piece
        .bindings
        .all()
        .iter()
        .map(|b| (b.id, b.role))
        .collect();
    for (bid, role) in ids {
        let rep = match role {
            BindingRole::Mold => sobj(0, 200.0, 280.0),
            BindingRole::Background => sobj(1, 500.0, 700.0),
            BindingRole::Element => sbadge.clone(),
        };
        piece.bindings.rebind(&connected, bid, Some(rep)).unwrap();
    }
    let old_uid: String = piece
        .elements
        .rules()
        .map(|(u, _)| u.to_owned())
        .next()
        .unwrap();
    piece.elements.remove_rule(&old_uid);
    piece
        .elements
        .set_rule(
            sbadge.object_id,
            ElementRule::Protected {
                size: FixedSize::Original,
                placement: None,
            },
        )
        .unwrap();
    let sleeve_out = render_piece_with_options(
        &mut ssession,
        &sws,
        &project,
        &catalog,
        &rows[0],
        id,
        PreviewOptions {
            dpi: 25.4,
            adaptation: Some(Adaptation::ClipToMold),
        },
    )
    .unwrap();
    assert_eq!(
        sleeve_out.expected_visible_mm,
        Some(PhysicalRect::new(300.0, 50.0, 200.0, 280.0))
    );
    assert_eq!(
        sha256_hex(&fs::read(&master).unwrap()),
        ws.master_revision_sha256()
    );
    session.close().unwrap();
    ssession.close().unwrap();
}

#[test]
fn d03_white_piece_over_white_background_uses_alpha_and_containment_without_false_positives() {
    // 100x100 RGBA buffer with a pure white garment [255,255,255,255] inside [20..80, 10..90]
    // over a transparent white background [255,255,255,0].
    let (w, h) = (100u32, 100u32);
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let idx = ((y * w + x) * 4) as usize;
            let inside = (20..80).contains(&x) && (10..90).contains(&y);
            rgba[idx..idx + 4].copy_from_slice(&[255, 255, 255, if inside { 255 } else { 0 }]);
        }
    }
    let alpha_edges = measure_rgba_alpha_edges_px(w, h, &rgba, 128)
        .unwrap()
        .unwrap();
    assert_eq!(
        alpha_edges,
        PreviewEdgesPx {
            left: 20.0,
            top: 10.0,
            right: 80.0,
            bottom: 90.0,
        }
    );

    let cal = grade_connector_ipc::PreviewCalibration::from_page_render(100.0, 100.0, w, h, 25.4)
        .unwrap();
    let expected_px =
        project_rect_to_preview_px(&cal, PhysicalRect::new(20.0, 10.0, 60.0, 80.0)).unwrap();
    assert_eq!(expected_px, alpha_edges);

    // Opaque white preview with only an inner blue crest [40..60, 40..60]: containment passes.
    let mut opaque = vec![255u8; (w * h * 4) as usize];
    for y in 40..60 {
        for x in 40..60 {
            let idx = ((y * w + x) * 4) as usize;
            opaque[idx..idx + 4].copy_from_slice(&[16, 43, 76, 255]);
        }
    }
    let non_white = measure_rgba_edges_px(w, h, &opaque, [255, 255, 255])
        .unwrap()
        .unwrap();
    let dummy_preview = grade_connector_tracedraw::PiecePreview {
        project_id: ProjectDraft::new("P").confirm().unwrap().id().clone(),
        record: grade_core::records::ProductionRecord {
            id: grade_core::records::RecordId::new("r1"),
            garment_id: None,
            source_garment: None,
            group_id: None,
            source_group: None,
            size_id: None,
            source_size: None,
            variation_id: None,
            source_variation: None,
            name: None,
            number: None,
            quantity: std::num::NonZeroU64::new(1),
            source_quantity: None,
        },
        piece_id: {
            let mut c = Catalog::empty();
            let s = c.create_section(None, "S").unwrap();
            let g = c.create_garment(&s, "G").unwrap();
            let mut p = ProjectDraft::new("P").confirm().unwrap();
            p.add_garment(&c, &g).unwrap();
            p.artwork_mut(&g)
                .unwrap()
                .add_piece("F", Origin::Rectangle, Operation::Adapt)
                .unwrap()
        },
        size: SizeKey {
            group: grade_core::sizing::SizeGroupId::new("g"),
            size: grade_core::sizing::SizeId::new("m"),
        },
        coverage: None,
        adaptation: None,
        expected_visible_mm: None,
        master_sha256: String::new(),
        composition_sha256: String::new(),
        png_sha256: String::new(),
        calibration: cal,
        measurements: Vec::new(),
        text_object_uids: Vec::new(),
        rendered_state: None,
        fidelity: grade_core::fidelity::evaluate_preview_fidelity(&Default::default()),
        warnings: Vec::new(),
        png: Vec::new(),
    };
    verify_preview_raster_containment(
        &dummy_preview,
        PhysicalRect::new(20.0, 10.0, 60.0, 80.0),
        non_white,
    )
    .unwrap();

    // Leaking 1.2 px outside expected right edge fails containment.
    let leak = PreviewEdgesPx {
        right: 81.2,
        ..non_white
    };
    let err = verify_preview_raster_containment(
        &dummy_preview,
        PhysicalRect::new(20.0, 10.0, 60.0, 80.0),
        leak,
    )
    .unwrap_err();
    assert!(matches!(err, PreviewError::PreviewEdgeTolerance(_)));
}

#[test]
fn d03_adaptation_bounds_rejects_drifted_mold_badge_coverage_and_bleed() {
    let dir = TempTestDir::new("drift");
    let master = dir.path().join("cover.tdraw");
    let (doc, layer) = build_cover_fixture(
        &master,
        Rect::new(100.0, 50.0, 680.0, 890.0),
        Rect::new(230.0, 340.0, 310.0, 420.0),
        None,
    );
    let ws = SessionWorkspace::prepare(&master).unwrap();
    let mut session =
        ConnectorSession::connect(lab_worker(), SessionConfig::new(ws.session_dir().into()))
            .unwrap();
    let mut catalog = Catalog::empty();
    let section = catalog.create_section(None, "Clube").unwrap();
    let shirt = catalog.create_garment(&section, "Camisa").unwrap();
    let mut project = ProjectDraft::new("Equipe").confirm().unwrap();
    let csv =
        SpreadsheetWorkbook::from_csv("p.csv", "Peça;Grupo;Tam;Qtd\nCamisa;Padrão;M;1").unwrap();
    let rows = project
        .apply_import(&catalog, &csv, None)
        .unwrap()
        .imported_records;
    let key = SizeKey::from_demand(&project.piece_demand(&catalog, &shirt).unwrap()[0]).unwrap();
    let art = project.artwork_mut(&shirt).unwrap();
    let id = art
        .add_piece("Frente", Origin::Rectangle, Operation::Adapt)
        .unwrap();
    let piece = art.piece_mut(id).unwrap();
    let connected = EditorSession {
        state: SessionState::Connected,
        inspect: true,
        select: true,
        bounds: true,
        clip_to_mold: true,
    };
    piece
        .bindings
        .set_master(
            &connected,
            MasterSource {
                reference: "cover.tdraw".into(),
                fingerprint: ws.master_revision_sha256().into(),
            },
        )
        .unwrap();
    piece
        .set_rectangle(key.clone(), PhysicalSize::new(580.0, 840.0))
        .unwrap();
    let mold_uid = doc.pages[0].layers[0].shapes[0].uid.unwrap().to_string();
    let bg_uid = doc.pages[0].layers[0].shapes[1].uid.unwrap().to_string();
    let badge_uid = doc.pages[0].layers[0].shapes[2].uid.unwrap().to_string();
    for (role, uid, w, h) in [
        (BindingRole::Mold, &mold_uid, 580.0, 840.0),
        (BindingRole::Background, &bg_uid, 500.0, 700.0),
        (BindingRole::Element, &badge_uid, 80.0, 80.0),
    ] {
        piece
            .bindings
            .bind(
                &connected,
                key.clone(),
                role,
                EditorObject {
                    page_id: doc.pages[0].id.raw().to_string(),
                    layer_id: layer.raw().to_string(),
                    object_id: uid.clone(),
                    dimensions: PhysicalSize::new(w, h),
                },
            )
            .unwrap();
    }
    piece
        .elements
        .set_rule(
            badge_uid.clone(),
            ElementRule::Protected {
                size: FixedSize::Original,
                placement: None,
            },
        )
        .unwrap();
    let bleed = Insets {
        left: 6.0,
        right: 14.0,
        top: 18.0,
        bottom: 10.0,
    };
    piece.layouts.insert(
        key.clone(),
        Layout {
            bleed,
            horizontal: Align::Center,
            vertical: Align::Start,
            offset: Offset::default(),
        },
    );

    // Produce a valid clipped document first via TraceDraw, then inspect its staged native copy.
    let preview = render_piece_with_options(
        &mut session,
        &ws,
        &project,
        &catalog,
        &rows[0],
        id,
        PreviewOptions {
            dpi: 25.4,
            adaptation: Some(Adaptation::ClipToMold),
        },
    )
    .unwrap();
    let staged = ws.staging_path("piece-preview.tdraw").unwrap();
    let staged_ws = SessionWorkspace::prepare(&staged).unwrap();
    let mut inspect_session = ConnectorSession::connect(
        lab_worker(),
        SessionConfig::new(staged_ws.session_dir().into()),
    )
    .unwrap();
    let clean_doc = inspect_session
        .inspect_working_copy(&staged_ws)
        .unwrap()
        .result
        .document;
    inspect_session.close().unwrap();
    session.close().unwrap();

    let cov = preview.coverage.unwrap();
    let origin = Offset { x: 100.0, y: 50.0 };
    let expected = ExpectedComposition {
        target_origin: origin,
        coverage: cov,
        horizontal: Align::Center,
        vertical: Align::Start,
        mold: Some(PhysicalRect::new(100.0, 50.0, 580.0, 840.0)),
    };
    let expected_elements = vec![ExpectedElement {
        id: badge_uid.clone(),
        expected_bounds: {
            let clip_children = &clean_doc.pages[0].layers[0].objects[0].children;
            let b = clip_children
                .iter()
                .find(|o| o.persistent_uid.as_deref() == Some(badge_uid.as_str()))
                .unwrap()
                .raw_engine_bounds_mm;
            PhysicalRect::new(b.x0_mm, b.y0_mm, b.x1_mm - b.x0_mm, b.y1_mm - b.y0_mm)
        },
    }];

    // Clean document passes.
    verify_adaptation_bounds(
        &clean_doc,
        &expected,
        &expected_elements,
        &bg_uid,
        Some(&mold_uid),
        true,
    )
    .unwrap();

    // 1. Drifted mold width (+0.02 mm) -> DimensionExceeded { Mold, X }.
    let mut bad_mold = clean_doc.clone();
    bad_mold.pages[0].layers[0].objects[0]
        .raw_engine_bounds_mm
        .x1_mm += 0.02;
    let err = verify_adaptation_bounds(
        &bad_mold,
        &expected,
        &expected_elements,
        &bg_uid,
        Some(&mold_uid),
        true,
    )
    .unwrap_err();
    assert!(
        matches!(err, PreviewError::GeometricTolerance(v) if v.iter().any(|x| matches!(
            x,
            VectorViolation::DimensionExceeded { target: VectorTarget::Mold, axis: CoordAxis::X, .. }
        )))
    );

    // 2. Drifted protected badge size (+0.02 mm) -> DimensionExceeded { Element }.
    let mut bad_badge = clean_doc.clone();
    let badge_obj = bad_badge.pages[0].layers[0].objects[0]
        .children
        .iter_mut()
        .find(|o| o.persistent_uid.as_deref() == Some(badge_uid.as_str()))
        .unwrap();
    badge_obj.raw_engine_bounds_mm.x1_mm += 0.02;
    let err = verify_adaptation_bounds(
        &bad_badge,
        &expected,
        &expected_elements,
        &bg_uid,
        Some(&mold_uid),
        true,
    )
    .unwrap_err();
    assert!(
        matches!(err, PreviewError::GeometricTolerance(v) if v.iter().any(|x| matches!(
            x,
            VectorViolation::DimensionExceeded { target: VectorTarget::Element(id), axis: CoordAxis::X, .. } if *id == badge_uid
        )))
    );

    // 3. Tiny +0.002 mm upward shift on base art (within 0.05 mm position!) -> CoverageDeficit { Bottom }.
    let mut bad_cov = clean_doc.clone();
    let bg_obj = bad_cov.pages[0].layers[0].objects[0]
        .children
        .iter_mut()
        .find(|o| o.persistent_uid.as_deref() == Some(bg_uid.as_str()))
        .unwrap();
    bg_obj.raw_engine_bounds_mm.y0_mm += 0.002;
    bg_obj.raw_engine_bounds_mm.y1_mm += 0.002;
    let err = verify_adaptation_bounds(
        &bad_cov,
        &expected,
        &expected_elements,
        &bg_uid,
        Some(&mold_uid),
        true,
    )
    .unwrap_err();
    assert!(
        matches!(err, PreviewError::GeometricTolerance(v) if v.iter().any(|x| matches!(
            x,
            VectorViolation::CoverageDeficit { edge: Edge::Bottom, .. }
        )))
    );

    // 4. Horizontal bleed reference drift (+0.06 mm X, still covered by excess) -> BleedReferenceExceeded { X }.
    let mut bad_bleed = clean_doc.clone();
    let bg_obj = bad_bleed.pages[0].layers[0].objects[0]
        .children
        .iter_mut()
        .find(|o| o.persistent_uid.as_deref() == Some(bg_uid.as_str()))
        .unwrap();
    bg_obj.raw_engine_bounds_mm.x0_mm += 0.06;
    bg_obj.raw_engine_bounds_mm.x1_mm += 0.06;
    let err = verify_adaptation_bounds(
        &bad_bleed,
        &expected,
        &expected_elements,
        &bg_uid,
        Some(&mold_uid),
        true,
    )
    .unwrap_err();
    assert!(
        matches!(err, PreviewError::GeometricTolerance(v) if v.iter().any(|x| matches!(
            x,
            VectorViolation::BleedReferenceExceeded { axis: CoordAxis::X, .. }
        )))
    );
}

#[test]
fn d03_operation_both_validates_protected_element_without_blocking_personalized_text() {
    let dir = TempTestDir::new("both");
    let master = dir.path().join("both.tdraw");
    let font = ["DejaVu Sans", "Arial", "Liberation Sans"]
        .into_iter()
        .find(|f| tracedraw_text::fonts().has_family(f))
        .expect("fixture font");
    let (doc, layer) = build_cover_fixture(
        &master,
        Rect::new(100.0, 50.0, 680.0, 890.0),
        Rect::new(230.0, 340.0, 310.0, 420.0),
        Some(font),
    );
    let ws = SessionWorkspace::prepare(&master).unwrap();
    let mut session =
        ConnectorSession::connect(lab_worker(), SessionConfig::new(ws.session_dir().into()))
            .unwrap();

    let mut catalog = Catalog::empty();
    let section = catalog.create_section(None, "Clube").unwrap();
    let shirt = catalog.create_garment(&section, "Camisa").unwrap();
    let mut project = ProjectDraft::new("Equipe").confirm().unwrap();
    let csv = SpreadsheetWorkbook::from_csv(
        "p.csv",
        "Peça;Grupo;Tam;Qtd;Nome\nCamisa;Padrão;M;1;JOÃO GABRIEL",
    )
    .unwrap();
    let rows = project
        .apply_import(&catalog, &csv, None)
        .unwrap()
        .imported_records;
    let key = SizeKey::from_demand(&project.piece_demand(&catalog, &shirt).unwrap()[0]).unwrap();
    let art = project.artwork_mut(&shirt).unwrap();
    let id = art
        .add_piece("Costas", Origin::Rectangle, Operation::Both)
        .unwrap();
    let piece = art.piece_mut(id).unwrap();
    let connected = EditorSession {
        state: SessionState::Connected,
        inspect: true,
        select: true,
        bounds: true,
        clip_to_mold: true,
    };
    piece
        .bindings
        .set_master(
            &connected,
            MasterSource {
                reference: "both.tdraw".into(),
                fingerprint: ws.master_revision_sha256().into(),
            },
        )
        .unwrap();
    piece
        .set_rectangle(key.clone(), PhysicalSize::new(580.0, 840.0))
        .unwrap();

    let inspected = session.inspect_working_copy(&ws).unwrap().result.document;
    let inspected_objs = &inspected.pages[0].layers[0].objects;
    let obj = |idx: usize| {
        let o = &inspected_objs[idx];
        let b = o.raw_engine_bounds_mm;
        EditorObject {
            page_id: doc.pages[0].id.raw().to_string(),
            layer_id: layer.raw().to_string(),
            object_id: o.persistent_uid.clone().unwrap(),
            dimensions: PhysicalSize::new(b.x1_mm - b.x0_mm, b.y1_mm - b.y0_mm),
        }
    };
    let badge = obj(2);
    let text_obj = obj(3);
    for (role, object) in [
        (BindingRole::Mold, obj(0)),
        (BindingRole::Background, obj(1)),
        (BindingRole::Element, badge.clone()),
        (BindingRole::Element, text_obj.clone()),
    ] {
        piece
            .bindings
            .bind(&connected, key.clone(), role, object)
            .unwrap();
    }
    piece
        .elements
        .set_rule(
            badge.object_id,
            ElementRule::Protected {
                size: FixedSize::Original,
                placement: None,
            },
        )
        .unwrap();
    piece
        .elements
        .set_rule(
            text_obj.object_id,
            ElementRule::Variable(VariableRule {
                field: VariableField::Name,
                font_family: font.into(),
                height_mm: 48.0 * 25.4 / 72.0,
                min_height_mm: 10.0,
                tracking_mm: 0.0,
                min_tracking_mm: None,
                max_width_mm: 450.0,
                align: Align::Start,
                uppercase: true,
                overflow_policy: OverflowPolicy::Block,
                placement: None,
            }),
        )
        .unwrap();
    piece.layouts.insert(
        key,
        Layout {
            bleed: Insets::default(),
            horizontal: Align::Center,
            vertical: Align::Start,
            offset: Offset::default(),
        },
    );

    let preview = render_piece_with_options(
        &mut session,
        &ws,
        &project,
        &catalog,
        &rows[0],
        id,
        PreviewOptions {
            dpi: 25.4,
            adaptation: Some(Adaptation::ClipToMold),
        },
    )
    .unwrap();
    assert!(
        preview
            .measurements
            .iter()
            .any(|m| m.content == "JOÃO GABRIEL")
    );
    session.close().unwrap();
}

#[cfg(unix)]
#[test]
fn d03_render_piece_blocks_drifted_worker_before_rendering_preview() {
    use grade_connector_ipc::{
        ApplyPlanResult, CONTRACT_VERSION, CapabilityDescriptor, CapabilityStatus,
        CloseSessionResult, DiagnoseSessionResult, InspectWorkingCopyResult, JsonRpcResponse,
        SessionState as IpcSessionState,
    };
    use std::os::unix::fs::PermissionsExt;

    let dir = TempTestDir::new("e2e-block");
    let master = dir.path().join("cover.tdraw");
    let (doc, layer) = build_cover_fixture(
        &master,
        Rect::new(100.0, 50.0, 680.0, 890.0),
        Rect::new(230.0, 340.0, 310.0, 420.0),
        None,
    );
    let ws = SessionWorkspace::prepare(&master).unwrap();
    let mut real =
        ConnectorSession::connect(lab_worker(), SessionConfig::new(ws.session_dir().into()))
            .unwrap();
    let initial_doc = real.inspect_working_copy(&ws).unwrap().result.document;

    let mut catalog = Catalog::empty();
    let section = catalog.create_section(None, "Clube").unwrap();
    let shirt = catalog.create_garment(&section, "Camisa").unwrap();
    let mut project = ProjectDraft::new("Equipe").confirm().unwrap();
    let csv =
        SpreadsheetWorkbook::from_csv("p.csv", "Peça;Grupo;Tam;Qtd\nCamisa;Padrão;M;1").unwrap();
    let rows = project
        .apply_import(&catalog, &csv, None)
        .unwrap()
        .imported_records;
    let key = SizeKey::from_demand(&project.piece_demand(&catalog, &shirt).unwrap()[0]).unwrap();
    let art = project.artwork_mut(&shirt).unwrap();
    let id = art
        .add_piece("Frente", Origin::Rectangle, Operation::Adapt)
        .unwrap();
    let piece = art.piece_mut(id).unwrap();
    let connected = EditorSession {
        state: SessionState::Connected,
        inspect: true,
        select: true,
        bounds: true,
        clip_to_mold: true,
    };
    piece
        .bindings
        .set_master(
            &connected,
            MasterSource {
                reference: "cover.tdraw".into(),
                fingerprint: ws.master_revision_sha256().into(),
            },
        )
        .unwrap();
    piece
        .set_rectangle(key.clone(), PhysicalSize::new(580.0, 840.0))
        .unwrap();
    let mold_uid = doc.pages[0].layers[0].shapes[0].uid.unwrap().to_string();
    let bg_uid = doc.pages[0].layers[0].shapes[1].uid.unwrap().to_string();
    let badge_uid = doc.pages[0].layers[0].shapes[2].uid.unwrap().to_string();
    for (role, uid, w, h) in [
        (BindingRole::Mold, &mold_uid, 580.0, 840.0),
        (BindingRole::Background, &bg_uid, 500.0, 700.0),
        (BindingRole::Element, &badge_uid, 80.0, 80.0),
    ] {
        piece
            .bindings
            .bind(
                &connected,
                key.clone(),
                role,
                EditorObject {
                    page_id: doc.pages[0].id.raw().to_string(),
                    layer_id: layer.raw().to_string(),
                    object_id: uid.clone(),
                    dimensions: PhysicalSize::new(w, h),
                },
            )
            .unwrap();
    }
    piece
        .elements
        .set_rule(
            badge_uid.clone(),
            ElementRule::Protected {
                size: FixedSize::Original,
                placement: None,
            },
        )
        .unwrap();
    piece.layouts.insert(
        key,
        Layout {
            bleed: Insets::default(),
            horizontal: Align::Center,
            vertical: Align::Start,
            offset: Offset::default(),
        },
    );

    // Run once with the real worker to obtain an authentic applied document, then inject +0.02 mm
    // into the protected badge and serve it through an explicit test-only mock worker.
    let valid = render_piece_with_options(
        &mut real,
        &ws,
        &project,
        &catalog,
        &rows[0],
        id,
        PreviewOptions {
            dpi: 25.4,
            adaptation: Some(Adaptation::ClipToMold),
        },
    )
    .unwrap();
    let staged = ws.staging_path("piece-preview.tdraw").unwrap();
    let staged_ws = SessionWorkspace::prepare(&staged).unwrap();
    let mut inspector = ConnectorSession::connect(
        lab_worker(),
        SessionConfig::new(staged_ws.session_dir().into()),
    )
    .unwrap();
    let mut drifted_doc = inspector
        .inspect_working_copy(&staged_ws)
        .unwrap()
        .result
        .document;
    inspector.close().unwrap();
    real.close().unwrap();

    let badge_obj = drifted_doc.pages[0].layers[0].objects[0]
        .children
        .iter_mut()
        .find(|o| o.persistent_uid.as_deref() == Some(badge_uid.as_str()))
        .unwrap();
    badge_obj.raw_engine_bounds_mm.x1_mm += 0.02;

    let session_id = "mock-d03-drift";
    let diag = JsonRpcResponse::ok(
        1,
        serde_json::to_value(DiagnoseSessionResult {
            session_id: session_id.into(),
            contract_version: CONTRACT_VERSION.into(),
            connector_name: "mock-d03-worker".into(),
            connector_version: "0.0.0-test".into(),
            engine_name: "mock".into(),
            engine_version: "0.0.0".into(),
            engine_revision: "test".into(),
            session_state: IpcSessionState::Connected,
            capabilities: [
                "diagnose_session",
                "inspect_working_copy",
                "apply_plan",
                "clip_to_mold",
                "render_preview",
                "close_session",
            ]
            .into_iter()
            .map(|name| CapabilityDescriptor {
                name: name.into(),
                status: CapabilityStatus::Verified,
                note: Some("test mock".into()),
            })
            .collect(),
        })
        .unwrap(),
    );
    let inspect = JsonRpcResponse::ok(
        2,
        serde_json::to_value(InspectWorkingCopyResult {
            session_id: session_id.into(),
            revision_sha256: ws.master_revision_sha256().into(),
            document: initial_doc,
        })
        .unwrap(),
    );
    let apply = JsonRpcResponse::ok(
        3,
        serde_json::to_value(ApplyPlanResult {
            session_id: session_id.into(),
            working_copy_path: staged.to_string_lossy().into_owned(),
            revision_sha256: valid.composition_sha256,
            created_objects: Default::default(),
            text_measurements: Vec::new(),
            document: drifted_doc,
        })
        .unwrap(),
    );
    let close = JsonRpcResponse::ok(
        4,
        serde_json::to_value(CloseSessionResult {
            session_id: session_id.into(),
            closed: true,
        })
        .unwrap(),
    );

    let r1 = dir.path().join("r1.json");
    let r2 = dir.path().join("r2.json");
    let r3 = dir.path().join("r3.json");
    let r4 = dir.path().join("r4.json");
    let sentinel = dir.path().join("RENDER_CALLED");
    fs::write(&r1, format!("{}\n", serde_json::to_string(&diag).unwrap())).unwrap();
    fs::write(
        &r2,
        format!("{}\n", serde_json::to_string(&inspect).unwrap()),
    )
    .unwrap();
    fs::write(&r3, format!("{}\n", serde_json::to_string(&apply).unwrap())).unwrap();
    fs::write(&r4, format!("{}\n", serde_json::to_string(&close).unwrap())).unwrap();

    let script_path = dir.path().join("mock_drift_worker.sh");
    let script = format!(
        "#!/bin/sh\n\
         while IFS= read -r line; do\n\
           case \"$line\" in\n\
             *'\"diagnose_session\"'*) cat '{}' ;;\n\
             *'\"inspect_working_copy\"'*) cat '{}' ;;\n\
             *'\"apply_plan\"'*) cat '{}' ;;\n\
             *'\"render_preview\"'*) touch '{}'; exit 1 ;;\n\
             *'\"close_session\"'*) cat '{}'; exit 0 ;;\n\
           esac\n\
         done\n",
        r1.display(),
        r2.display(),
        r3.display(),
        sentinel.display(),
        r4.display()
    );
    fs::write(&script_path, script).unwrap();
    fs::set_permissions(&script_path, fs::Permissions::from_mode(0o755)).unwrap();

    let mut mock_session =
        ConnectorSession::connect(&script_path, SessionConfig::new(ws.session_dir().into()))
            .unwrap();
    let err = render_piece_with_options(
        &mut mock_session,
        &ws,
        &project,
        &catalog,
        &rows[0],
        id,
        PreviewOptions {
            dpi: 25.4,
            adaptation: Some(Adaptation::ClipToMold),
        },
    )
    .unwrap_err();
    assert!(matches!(
        err,
        PreviewError::GeometricTolerance(ref v)
            if v.iter().any(|x| matches!(
                x,
                VectorViolation::DimensionExceeded {
                    target: VectorTarget::Element(uid),
                    axis: CoordAxis::X,
                    ..
                } if *uid == badge_uid
            ))
    ));
    assert!(
        !sentinel.exists(),
        "render_preview must never be called after a vector tolerance failure"
    );
    assert!(mock_session.close().unwrap().closed);
    assert_eq!(
        sha256_hex(&fs::read(&master).unwrap()),
        ws.master_revision_sha256()
    );
}

#[test]
fn d03_preserves_preexisting_clip_group_uid_and_handles_exact_inch_dpi_grid() {
    let dir = TempTestDir::new("regressions");

    // 1. Pre-existing ClipFrame keeps its own persistent_uid during inspect_working_copy.
    let clip_master = dir.path().join("preexisting_clip.tdraw");
    let mut engine = Engine::new(Document::new("Clip UID", Size::new(100.0, 100.0)));
    let layer = engine.document().pages[0].layers[0].id;
    let mut frame = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Rect {
            rect: Rect::new(10.0, 10.0, 60.0, 60.0),
            radius: 0.0,
            corners: None,
        },
    );
    let mut inner = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Rect {
            rect: Rect::new(0.0, 0.0, 80.0, 80.0),
            radius: 0.0,
            corners: None,
        },
    );
    let mut uid_seed = 777u64;
    let frame_uid = tracedraw_core::document::Uid::next(&mut uid_seed);
    let inner_uid = tracedraw_core::document::Uid::next(&mut uid_seed);
    let clip_uid = tracedraw_core::document::Uid::next(&mut uid_seed);
    frame.uid = Some(frame_uid);
    inner.uid = Some(inner_uid);
    let mut clip = Shape::new(
        engine.new_shape_id(),
        ShapeKind::ClipFrame {
            frame: Box::new(frame),
            contents: vec![inner],
        },
    );
    clip.uid = Some(clip_uid);
    engine
        .run_batch("clip", &[TdCommand::AddShape { layer, shape: clip }])
        .unwrap();
    tracedraw_io::save_native(engine.document(), &clip_master).unwrap();

    let clip_ws = SessionWorkspace::prepare(&clip_master).unwrap();
    let mut clip_session = ConnectorSession::connect(
        lab_worker(),
        SessionConfig::new(clip_ws.session_dir().into()),
    )
    .unwrap();
    let inspected = clip_session
        .inspect_working_copy(&clip_ws)
        .unwrap()
        .result
        .document;
    let obj = &inspected.pages[0].layers[0].objects[0];
    assert_eq!(
        obj.persistent_uid.as_deref(),
        Some(clip_uid.to_string().as_str())
    );
    assert_ne!(
        obj.persistent_uid.as_deref(),
        Some(frame_uid.to_string().as_str())
    );
    clip_session.close().unwrap();

    // 2. Exact inch dimensions (76.2 mm = 3 in at 300 DPI) do not trigger false InvalidArtifact.
    let inch_master = dir.path().join("three_inch.tdraw");
    let mut engine = Engine::new(Document::new("3in", Size::new(76.2, 76.2)));
    let layer = engine.document().pages[0].layers[0].id;
    let mut rect = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Rect {
            rect: Rect::new(0.0, 0.0, 76.2, 76.2),
            radius: 0.0,
            corners: None,
        },
    );
    rect.fill = Fill::Solid(Color::rgb8(16, 43, 76));
    rect.stroke = None;
    engine
        .run_batch("rect", &[TdCommand::AddShape { layer, shape: rect }])
        .unwrap();
    let mut doc = engine.document().clone();
    doc.assign_uids(&mut 123);
    tracedraw_io::save_native(&doc, &inch_master).unwrap();

    let ws = SessionWorkspace::prepare(&inch_master).unwrap();
    let mut session =
        ConnectorSession::connect(lab_worker(), SessionConfig::new(ws.session_dir().into()))
            .unwrap();
    let mut catalog = Catalog::empty();
    let section = catalog.create_section(None, "Clube").unwrap();
    let shirt = catalog.create_garment(&section, "Camisa").unwrap();
    let mut project = ProjectDraft::new("Equipe").confirm().unwrap();
    let csv =
        SpreadsheetWorkbook::from_csv("p.csv", "Peça;Grupo;Tam;Qtd\nCamisa;Padrão;M;1").unwrap();
    let rows = project
        .apply_import(&catalog, &csv, None)
        .unwrap()
        .imported_records;
    let key = SizeKey::from_demand(&project.piece_demand(&catalog, &shirt).unwrap()[0]).unwrap();
    let art = project.artwork_mut(&shirt).unwrap();
    let id = art
        .add_piece("Selo", Origin::Rectangle, Operation::Personalize)
        .unwrap();
    let piece = art.piece_mut(id).unwrap();
    let connected = EditorSession {
        state: SessionState::Connected,
        inspect: true,
        ..Default::default()
    };
    piece
        .bindings
        .set_master(
            &connected,
            MasterSource {
                reference: "three_inch.tdraw".into(),
                fingerprint: ws.master_revision_sha256().into(),
            },
        )
        .unwrap();
    piece
        .set_rectangle(key, PhysicalSize::new(76.2, 76.2))
        .unwrap();
    let preview = render_piece_with_options(
        &mut session,
        &ws,
        &project,
        &catalog,
        &rows[0],
        id,
        PreviewOptions {
            dpi: 300.0,
            adaptation: None,
        },
    )
    .unwrap();
    assert!((f64::from(preview.calibration.width_px) - 900.0).abs() <= 1.0);
    assert!((f64::from(preview.calibration.height_px) - 900.0).abs() <= 1.0);
    session.close().unwrap();
}
