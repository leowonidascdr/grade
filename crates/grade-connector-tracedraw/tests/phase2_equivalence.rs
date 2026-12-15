use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use grade_connector_ipc::{
    AsymmetricBleedMm, BoundsMm, BoxAlign, CapabilityStatus, ConnectorError, ConnectorSession,
    ExportFormat, ExportRequest, FitMode, ObjectInspection, ObjectKind, ObjectTarget,
    PlanOperation, RPC_ERR_FLATTENED_TARGET, RPC_ERR_TARGET_AMBIGUOUS, RPC_ERR_TARGET_NOT_FOUND,
    RPC_ERR_TEXT_OVERFLOW, SessionConfig, SessionWorkspace, TextOverflowPolicy, TransformSpec,
    sha256_hex,
};
use tracedraw_core::document::{ParagraphStyle, Shape, ShapeKind, TextAlign, TextSpan};
use tracedraw_core::{
    Affine, Color, Command as TdCommand, Document, Engine, Fill, Point, Rect, Size, Stroke, Vec2,
};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);
// Full workspace tests build examples. A targeted --test run may omit them.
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
        let path = std::env::temp_dir().join(format!(
            "grade-td-phase2-{prefix}-{}-{id}",
            std::process::id()
        ));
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

fn collect_ids_and_uids(
    obj: &ObjectInspection,
    ids: &mut BTreeSet<u64>,
    uids: &mut BTreeSet<String>,
) {
    ids.insert(obj.local_id);
    if let Some(uid) = &obj.persistent_uid {
        uids.insert(uid.clone());
    }
    for child in &obj.children {
        collect_ids_and_uids(child, ids, uids);
    }
}

fn minimal_1x1_png() -> Vec<u8> {
    let mut pm = tiny_skia::Pixmap::new(1, 1).expect("1x1 pixmap");
    pm.fill(tiny_skia::Color::from_rgba8(200, 30, 40, 255));
    pm.encode_png().expect("encode 1x1 png")
}

#[test]
fn phase2_deep_clone_group_and_clip_frame_mints_fresh_ids_and_uids() {
    let dir = TempTestDir::new("deep-clone");
    let master = dir.path().join("jersey_template.tdraw");

    let doc = Document::new("Jersey Template", Size::new(200.0, 120.0));
    let layer = doc.pages[0].layers[0].id;
    let mut engine = Engine::new(doc);

    let mut badge = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Rect {
            rect: Rect::new(0.0, 0.0, 20.0, 15.0),
            radius: 0.0,
            corners: None,
        },
    );
    badge.name = Some("badge".to_string());
    badge.fill = Fill::Solid(Color::rgb8(200, 32, 48));
    badge.stroke = Some(Stroke::new(Color::BLACK, 0.5));

    let clip_frame = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Rect {
            rect: Rect::new(25.0, 0.0, 45.0, 15.0),
            radius: 0.0,
            corners: None,
        },
    );
    let mut clipped_inner = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Rect {
            rect: Rect::new(27.0, 2.0, 43.0, 13.0),
            radius: 0.0,
            corners: None,
        },
    );
    clipped_inner.name = Some("stripe_inner".to_string());
    let mut nested_clip = Shape::new(
        engine.new_shape_id(),
        ShapeKind::ClipFrame {
            frame: Box::new(clip_frame),
            contents: vec![clipped_inner],
        },
    );
    nested_clip.name = Some("sleeve_clip".to_string());

    let mut group = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Group {
            children: vec![badge, nested_clip],
        },
    );
    group.name = Some("jersey_group".to_string());
    group.transform = Affine::translate(Vec2::new(10.0, 75.0)); // Y-up (10..55, 75..90) => Y-down (10..55, 30..45)

    engine
        .run_batch(
            "build",
            &[TdCommand::AddShape {
                layer,
                shape: group,
            }],
        )
        .expect("build fixture");
    let mut doc = engine.document().clone();
    // Simulate stale IdSource from external converters (e.g. tracedraw-cli convert from SVG)
    // to ensure worker defensively reserves all existing IDs before minting clone IDs.
    doc.set_ids(tracedraw_core::id::IdSource::default());
    tracedraw_io::save_native(&doc, &master).expect("save master");
    let master_hash = sha256_hex(&fs::read(&master).expect("read master"));

    let ws = SessionWorkspace::prepare(&master).expect("prepare");
    let mut session = ConnectorSession::connect(
        lab_worker(),
        SessionConfig::new(ws.session_dir().to_path_buf()),
    )
    .expect("connect");

    let diag = session.diagnosis();
    assert!(
        diag.capabilities
            .iter()
            .any(|c| c.name == "apply_plan" && c.status == CapabilityStatus::Verified)
    );
    assert!(
        diag.capabilities
            .iter()
            .any(|c| c.name == "clip_to_mold" && c.status == CapabilityStatus::Verified)
    );
    assert!(
        diag.capabilities
            .iter()
            .any(|c| c.name == "render_preview" && c.status == CapabilityStatus::Verified)
    );
    assert!(
        diag.capabilities
            .iter()
            .any(|c| c.name == "export_unit" && c.status == CapabilityStatus::Verified)
    );

    let plan = session
        .apply_plan(
            &ws,
            ws.working_copy_path(),
            ws.master_revision_sha256(),
            vec![PlanOperation::CloneObject {
                source: ObjectTarget::Name {
                    name: "jersey_group".to_string(),
                },
                alias: "cloned".to_string(),
                new_name: Some("jersey_clone".to_string()),
                offset_x_mm: 50.0,
                offset_y_mm: 10.0,
            }],
            None,
        )
        .expect("apply clone plan");

    let objs = &plan.result.document.pages[0].layers[0].objects;
    assert_eq!(objs.len(), 2);
    let orig = &objs[0];
    let cloned = &objs[1];
    assert_eq!(orig.name.as_deref(), Some("jersey_group"));
    assert_eq!(cloned.name.as_deref(), Some("jersey_clone"));

    // Original stays at (10..55, 30..45); clone shifts by (+50, +10) in Grade Y-down => (60..105, 40..55).
    assert!((orig.bounds_mm.x_min_mm - 10.0).abs() < 1e-4);
    assert!((orig.bounds_mm.y_top_mm - 30.0).abs() < 1e-4);
    assert!((cloned.bounds_mm.x_min_mm - 60.0).abs() < 1e-4);
    assert!((cloned.bounds_mm.y_top_mm - 40.0).abs() < 1e-4);
    assert!((cloned.bounds_mm.x_max_mm - 105.0).abs() < 1e-4);
    assert!((cloned.bounds_mm.y_bottom_mm - 55.0).abs() < 1e-4);

    // Every local_id and persistent_uid in the cloned subtree (including inside nested ClipFrame) must be disjoint!
    let mut orig_ids = BTreeSet::new();
    let mut orig_uids = BTreeSet::new();
    collect_ids_and_uids(orig, &mut orig_ids, &mut orig_uids);

    let mut clone_ids = BTreeSet::new();
    let mut clone_uids = BTreeSet::new();
    collect_ids_and_uids(cloned, &mut clone_ids, &mut clone_uids);

    assert_eq!(orig_ids.len(), 4);
    assert_eq!(clone_ids.len(), 4);
    assert!(orig_ids.is_disjoint(&clone_ids));
    assert_eq!(clone_uids.len(), 4);
    assert!(orig_uids.is_disjoint(&clone_uids));

    let created = plan
        .result
        .created_objects
        .get("cloned")
        .expect("created alias");
    assert_eq!(created.local_id, cloned.local_id);

    assert!(session.close().expect("close").closed);
    assert_eq!(
        sha256_hex(&fs::read(&master).expect("re-read")),
        master_hash
    );
}

#[test]
fn phase2_fit_to_box_asymmetric_bleed_rotation_and_no_double_transform() {
    let dir = TempTestDir::new("transform");
    let master = dir.path().join("group_transform.tdraw");

    let doc = Document::new("Transform Fixture", Size::new(200.0, 120.0));
    let layer = doc.pages[0].layers[0].id;
    let mut engine = Engine::new(doc);

    let mut left = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Rect {
            rect: Rect::new(0.0, 0.0, 10.0, 10.0),
            radius: 0.0,
            corners: None,
        },
    );
    left.name = Some("left_half".to_string());

    let mut right = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Rect {
            rect: Rect::new(10.0, 0.0, 20.0, 10.0),
            radius: 0.0,
            corners: None,
        },
    );
    right.name = Some("right_half".to_string());

    let mut group = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Group {
            children: vec![left, right],
        },
    );
    group.name = Some("artwork_group".to_string());

    engine
        .run_batch(
            "build",
            &[TdCommand::AddShape {
                layer,
                shape: group,
            }],
        )
        .expect("build");
    tracedraw_io::save_native(engine.document(), &master).expect("save");

    let ws = SessionWorkspace::prepare(&master).expect("prepare");
    let mut session = ConnectorSession::connect(
        lab_worker(),
        SessionConfig::new(ws.session_dir().to_path_buf()),
    )
    .expect("connect");

    // Target box (20, 15)-(60, 35) [40x20] + bleed (top 2, right 4, bottom 6, left 2) => (18, 13)-(64, 41) [46x28].
    let plan = session
        .apply_plan(
            &ws,
            ws.working_copy_path(),
            ws.master_revision_sha256(),
            vec![
                PlanOperation::CloneObject {
                    source: ObjectTarget::Name {
                        name: "artwork_group".to_string(),
                    },
                    alias: "rotated".to_string(),
                    new_name: Some("rotated_group".to_string()),
                    offset_x_mm: 0.0,
                    offset_y_mm: 0.0,
                },
                PlanOperation::TransformObject {
                    target: ObjectTarget::Name {
                        name: "artwork_group".to_string(),
                    },
                    transform: TransformSpec::FitToBox {
                        target_box_mm: BoundsMm::new(20.0, 15.0, 60.0, 35.0).expect("box"),
                        bleed_mm: AsymmetricBleedMm {
                            top_mm: 2.0,
                            right_mm: 4.0,
                            bottom_mm: 6.0,
                            left_mm: 2.0,
                        },
                        mode: FitMode::Stretch,
                        align: BoxAlign::Center,
                        rotation_deg: 0.0,
                    },
                },
                PlanOperation::TransformObject {
                    target: ObjectTarget::CreatedAlias {
                        alias: "rotated".to_string(),
                    },
                    transform: TransformSpec::FitToBox {
                        target_box_mm: BoundsMm::new(100.0, 20.0, 140.0, 40.0).expect("box2"),
                        bleed_mm: AsymmetricBleedMm::default(),
                        mode: FitMode::Stretch,
                        align: BoxAlign::Center,
                        rotation_deg: 90.0,
                    },
                },
            ],
            None,
        )
        .expect("apply transform plan");

    let objs = &plan.result.document.pages[0].layers[0].objects;
    let fitted = &objs[0];
    assert!((fitted.bounds_mm.x_min_mm - 18.0).abs() < 1e-3);
    assert!((fitted.bounds_mm.y_top_mm - 13.0).abs() < 1e-3);
    assert!((fitted.bounds_mm.x_max_mm - 64.0).abs() < 1e-3);
    assert!((fitted.bounds_mm.y_bottom_mm - 41.0).abs() < 1e-3);

    // No double transformation (COB-03): the two halves divide the 46mm width into exact 23mm halves.
    let left_child = &fitted.children[0];
    let right_child = &fitted.children[1];
    assert!((left_child.bounds_mm.x_min_mm - 18.0).abs() < 1e-3);
    assert!((left_child.bounds_mm.x_max_mm - 41.0).abs() < 1e-3);
    assert!((right_child.bounds_mm.x_min_mm - 41.0).abs() < 1e-3);
    assert!((right_child.bounds_mm.x_max_mm - 64.0).abs() < 1e-3);

    // Rotated 90 deg around center of (100..140, 20..40) [40x20] => centered 20x40 box at (110..130, 10..50).
    let rotated = &objs[1];
    assert!((rotated.bounds_mm.width_mm() - 20.0).abs() < 1e-3);
    assert!((rotated.bounds_mm.height_mm() - 40.0).abs() < 1e-3);
    assert!((rotated.bounds_mm.x_min_mm - 110.0).abs() < 1e-3);
    assert!((rotated.bounds_mm.y_top_mm - 10.0).abs() < 1e-3);

    assert!(session.close().expect("close").closed);
}

#[test]
fn phase2_clip_to_mold_powerclip_and_bitmap_mold_refusal() {
    let dir = TempTestDir::new("clip");
    let master = dir.path().join("clip_fixture.tdraw");

    let doc = Document::new("Clip Fixture", Size::new(120.0, 80.0));
    let layer = doc.pages[0].layers[0].id;
    let mut engine = Engine::new(doc);

    let mut mold = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Rect {
            rect: Rect::new(10.0, 10.0, 60.0, 70.0), // Y-down: (10..60, 10..70)
            radius: 0.0,
            corners: None,
        },
    );
    mold.name = Some("mold_front".to_string());

    let mut stripe = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Rect {
            rect: Rect::new(0.0, 25.0, 100.0, 55.0), // Y-down: (0..100, 25..55)
            radius: 0.0,
            corners: None,
        },
    );
    stripe.name = Some("stripe_bg".to_string());

    let mut open = tracedraw_core::BezPath::new();
    open.move_to((10., 10.));
    open.line_to((60., 10.));
    open.line_to((60., 70.));
    let mut invalid = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Path {
            path: open,
            closed: false,
        },
    );
    invalid.name = Some("open_frame".into());

    let mut raster = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Bitmap {
            rect: Rect::new(70.0, 10.0, 110.0, 50.0),
            width_px: 1,
            height_px: 1,
            png: minimal_1x1_png().into(),
            fx: None,
        },
    );
    raster.name = Some("flat_raster".to_string());

    engine
        .run_batch(
            "build",
            &[
                TdCommand::AddShape {
                    layer,
                    shape: invalid,
                },
                TdCommand::AddShape { layer, shape: mold },
                TdCommand::AddShape {
                    layer,
                    shape: stripe,
                },
                TdCommand::AddShape {
                    layer,
                    shape: raster,
                },
            ],
        )
        .expect("build");
    tracedraw_io::save_native(engine.document(), &master).expect("save");

    let ws = SessionWorkspace::prepare(&master).expect("prepare");
    let mut session = ConnectorSession::connect(
        lab_worker(),
        SessionConfig::new(ws.session_dir().to_path_buf()),
    )
    .expect("connect");

    // 1. Flattened bitmap cannot be used as a vector mold (N).
    let err = session
        .apply_plan(
            &ws,
            ws.working_copy_path(),
            ws.master_revision_sha256(),
            vec![PlanOperation::ClipToMold {
                mold: ObjectTarget::Name {
                    name: "flat_raster".to_string(),
                },
                contents: vec![ObjectTarget::Name {
                    name: "stripe_bg".to_string(),
                }],
            }],
            None,
        )
        .unwrap_err();
    assert!(matches!(
        err,
        ConnectorError::RemoteError {
            code: RPC_ERR_FLATTENED_TARGET,
            ..
        }
    ));

    let open_result = session.apply_plan(
        &ws,
        ws.working_copy_path(),
        ws.master_revision_sha256(),
        vec![PlanOperation::ClipToMold {
            mold: ObjectTarget::Name {
                name: "open_frame".into(),
            },
            contents: vec![ObjectTarget::Name {
                name: "stripe_bg".into(),
            }],
        }],
        None,
    );
    assert!(open_result.is_err(), "open contour was accepted");
    assert!(matches!(
        open_result,
        Err(ConnectorError::RemoteError {
            code: grade_connector_ipc::RPC_ERR_CLIP_FAILED,
            ..
        })
    ));

    // 2. Valid PowerClip into vector mold preserves mold bounds and child page position (COB-04 / D / L).
    let plan = session
        .apply_plan(
            &ws,
            ws.working_copy_path(),
            ws.master_revision_sha256(),
            vec![PlanOperation::ClipToMold {
                mold: ObjectTarget::Name {
                    name: "mold_front".to_string(),
                },
                contents: vec![ObjectTarget::Name {
                    name: "stripe_bg".to_string(),
                }],
            }],
            None,
        )
        .expect("clip to mold");

    let clipped = plan.result.document.pages[0].layers[0]
        .objects
        .iter()
        .find(|o| o.kind == ObjectKind::ClipGroup)
        .expect("clip group present");
    assert!((clipped.bounds_mm.x_min_mm - 10.0).abs() < 1e-4);
    assert!((clipped.bounds_mm.x_max_mm - 60.0).abs() < 1e-4);
    assert!((clipped.bounds_mm.y_top_mm - 10.0).abs() < 1e-4);
    assert!((clipped.bounds_mm.y_bottom_mm - 70.0).abs() < 1e-4);
    assert_eq!(clipped.children.len(), 1);
    assert_eq!(clipped.children[0].name.as_deref(), Some("stripe_bg"));
    assert!((clipped.children[0].bounds_mm.x_min_mm - 0.0).abs() < 1e-4);
    assert!((clipped.children[0].bounds_mm.x_max_mm - 100.0).abs() < 1e-4);

    assert!(session.close().expect("close").closed);
}

#[test]
fn phase2_text_personalization_accents_leading_zero_overflow_fit_and_invalidation() {
    let dir = TempTestDir::new("text");
    let master = dir.path().join("text_fixture.tdraw");

    let doc = Document::new("Text Fixture", Size::new(150.0, 100.0));
    let layer = doc.pages[0].layers[0].id;
    let mut engine = Engine::new(doc);

    let mut name_text = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Text {
            spans: vec![TextSpan::new("NOME", "Arial", 24.0)],
            origin: Point::new(20.0, 65.0),
            frame: None,
            align: TextAlign::default(),
            para: ParagraphStyle::default(),
            on_path: None,
        },
    );
    name_text.name = Some("player_name".to_string());

    let mut num_text = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Text {
            spans: vec![TextSpan::new("00", "Arial", 36.0)],
            origin: Point::new(20.0, 35.0),
            frame: None,
            align: TextAlign::default(),
            para: ParagraphStyle::default(),
            on_path: None,
        },
    );
    num_text.name = Some("player_number".to_string());

    let mut para_text = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Text {
            spans: vec![TextSpan::new("OK", "Arial", 16.0)],
            origin: Point::new(90.0, 70.0),
            frame: Some(Size::new(25.0, 8.0)),
            align: TextAlign::default(),
            para: ParagraphStyle::default(),
            on_path: None,
        },
    );
    para_text.name = Some("sponsor_box".to_string());

    let mut flat_bitmap = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Bitmap {
            rect: Rect::new(90.0, 10.0, 130.0, 30.0),
            width_px: 1,
            height_px: 1,
            png: minimal_1x1_png().into(),
            fx: None,
        },
    );
    flat_bitmap.name = Some("flat_name_bitmap".to_string());

    let mut dup1 = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Rect {
            rect: Rect::new(5.0, 5.0, 10.0, 10.0),
            radius: 0.0,
            corners: None,
        },
    );
    dup1.name = Some("dup_slot".to_string());
    let mut dup2 = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Rect {
            rect: Rect::new(15.0, 5.0, 20.0, 10.0),
            radius: 0.0,
            corners: None,
        },
    );
    dup2.name = Some("dup_slot".to_string());

    engine
        .run_batch(
            "build",
            &[
                TdCommand::AddShape {
                    layer,
                    shape: name_text,
                },
                TdCommand::AddShape {
                    layer,
                    shape: num_text,
                },
                TdCommand::AddShape {
                    layer,
                    shape: para_text,
                },
                TdCommand::AddShape {
                    layer,
                    shape: flat_bitmap,
                },
                TdCommand::AddShape { layer, shape: dup1 },
                TdCommand::AddShape { layer, shape: dup2 },
            ],
        )
        .expect("build");
    tracedraw_io::save_native(engine.document(), &master).expect("save");

    let ws = SessionWorkspace::prepare(&master).expect("prepare");
    let mut session = ConnectorSession::connect(
        lab_worker(),
        SessionConfig::new(ws.session_dir().to_path_buf()),
    )
    .expect("connect");

    // 1. Personalize accents + leading zero "07" (ELE-03 / E).
    let plan = session
        .apply_plan(
            &ws,
            ws.working_copy_path(),
            ws.master_revision_sha256(),
            vec![
                PlanOperation::SetText {
                    target: ObjectTarget::Name {
                        name: "player_name".to_string(),
                    },
                    new_text: "JOÃO ÁVILA".to_string(),
                    overflow_policy: TextOverflowPolicy::ReportOnly,
                },
                PlanOperation::SetText {
                    target: ObjectTarget::Name {
                        name: "player_number".to_string(),
                    },
                    new_text: "07".to_string(),
                    overflow_policy: TextOverflowPolicy::ReportOnly,
                },
            ],
            None,
        )
        .expect("personalize text");

    assert_eq!(plan.result.text_measurements.len(), 2);
    assert_eq!(plan.result.text_measurements[0].content, "JOÃO ÁVILA");
    assert_eq!(plan.result.text_measurements[1].content, "07");
    let state_path = PathBuf::from(&plan.result.working_copy_path);
    let state_hash = plan.result.revision_sha256.clone();

    // 2. Artistic text overflow blocked atomically (ELE-04 / H).
    let err = session
        .apply_plan(
            &ws,
            &state_path,
            &state_hash,
            vec![PlanOperation::SetText {
                target: ObjectTarget::Name {
                    name: "player_name".to_string(),
                },
                new_text: "ALEXANDRE CONSTANTINOPLA FILHO".to_string(),
                overflow_policy: TextOverflowPolicy::BlockIfExceeds {
                    max_width_mm: Some(25.0),
                    max_height_mm: None,
                },
            }],
            Some(&state_path),
        )
        .unwrap_err();
    assert!(matches!(
        err,
        ConnectorError::RemoteError {
            code: RPC_ERR_TEXT_OVERFLOW,
            ..
        }
    ));
    // Working copy on disk must remain byte-identical after rollback.
    assert_eq!(
        sha256_hex(&fs::read(&state_path).expect("re-read")),
        state_hash
    );

    // 3a. FitWidth refuses when required horizontal compression falls below min_horizontal_scale (ELE-04 / H).
    let min_scale_err = session
        .apply_plan(
            &ws,
            &state_path,
            &state_hash,
            vec![PlanOperation::SetText {
                target: ObjectTarget::Name {
                    name: "player_name".to_string(),
                },
                new_text: "ALEXANDRE CONSTANTINOPLA FILHO".to_string(),
                overflow_policy: TextOverflowPolicy::FitWidth {
                    max_width_mm: 20.0,
                    min_horizontal_scale: 0.85,
                },
            }],
            Some(&state_path),
        )
        .unwrap_err();
    assert!(matches!(
        min_scale_err,
        ConnectorError::RemoteError {
            code: RPC_ERR_TEXT_OVERFLOW,
            ..
        }
    ));

    // 3b. Long name horizontal fit succeeds within max_width_mm (ELE-04 / H).
    let fitted = session
        .apply_plan(
            &ws,
            &state_path,
            &state_hash,
            vec![PlanOperation::SetText {
                target: ObjectTarget::Name {
                    name: "player_name".to_string(),
                },
                new_text: "ALEXANDRE CONSTANTINOPLA FILHO".to_string(),
                overflow_policy: TextOverflowPolicy::FitWidth {
                    max_width_mm: 35.0,
                    min_horizontal_scale: 0.10,
                },
            }],
            Some(&state_path),
        )
        .expect("fit long name");
    let fit_meas = &fitted.result.text_measurements[0];
    assert!(fit_meas.bounds_mm.width_mm() <= 35.05);
    assert!(fit_meas.horizontal_scale_applied < 1.0);
    let state_hash = fitted.result.revision_sha256.clone();

    // 4. Paragraph text frame overflow blocked (ELE-04 / H).
    let para_err = session
        .apply_plan(
            &ws,
            &state_path,
            &state_hash,
            vec![PlanOperation::SetText {
                target: ObjectTarget::Name {
                    name: "sponsor_box".to_string(),
                },
                new_text:
                    "Linha um muito longa\nLinha dois muito longa\nLinha tres estoura o quadro"
                        .to_string(),
                overflow_policy: TextOverflowPolicy::BlockIfExceeds {
                    max_width_mm: None,
                    max_height_mm: None,
                },
            }],
            Some(&state_path),
        )
        .unwrap_err();
    assert!(matches!(
        para_err,
        ConnectorError::RemoteError {
            code: RPC_ERR_TEXT_OVERFLOW,
            ..
        }
    ));

    // 5. Flattened bitmap targeted as text -> RPC_ERR_FLATTENED_TARGET (N).
    let flat_err = session
        .apply_plan(
            &ws,
            &state_path,
            &state_hash,
            vec![PlanOperation::SetText {
                target: ObjectTarget::Name {
                    name: "flat_name_bitmap".to_string(),
                },
                new_text: "09".to_string(),
                overflow_policy: TextOverflowPolicy::ReportOnly,
            }],
            Some(&state_path),
        )
        .unwrap_err();
    assert!(matches!(
        flat_err,
        ConnectorError::RemoteError {
            code: RPC_ERR_FLATTENED_TARGET,
            ..
        }
    ));

    // 6. Missing target (M) and ambiguous target (M) both fail without mutating working copy.
    let missing_err = session
        .apply_plan(
            &ws,
            &state_path,
            &state_hash,
            vec![PlanOperation::SetText {
                target: ObjectTarget::Name {
                    name: "does_not_exist".to_string(),
                },
                new_text: "10".to_string(),
                overflow_policy: TextOverflowPolicy::ReportOnly,
            }],
            Some(&state_path),
        )
        .unwrap_err();
    assert!(matches!(
        missing_err,
        ConnectorError::RemoteError {
            code: RPC_ERR_TARGET_NOT_FOUND,
            ..
        }
    ));

    let ambig_err = session
        .apply_plan(
            &ws,
            &state_path,
            &state_hash,
            vec![
                // Valid first operation must roll back when second operation fails ambiguously!
                PlanOperation::SetText {
                    target: ObjectTarget::Name {
                        name: "player_number".to_string(),
                    },
                    new_text: "99".to_string(),
                    overflow_policy: TextOverflowPolicy::ReportOnly,
                },
                PlanOperation::CloneObject {
                    source: ObjectTarget::Name {
                        name: "dup_slot".to_string(),
                    },
                    alias: "bad".to_string(),
                    new_name: None,
                    offset_x_mm: 5.0,
                    offset_y_mm: 0.0,
                },
            ],
            Some(&state_path),
        )
        .unwrap_err();
    assert!(matches!(
        ambig_err,
        ConnectorError::RemoteError {
            code: RPC_ERR_TARGET_AMBIGUOUS,
            ..
        }
    ));
    assert_eq!(
        sha256_hex(&fs::read(&state_path).expect("re-read")),
        state_hash
    );

    // D05: an optional field must clear the placeholder in the copy only.
    let cleared = session
        .apply_plan(
            &ws,
            &state_path,
            &state_hash,
            vec![PlanOperation::SetText {
                target: ObjectTarget::Name {
                    name: "player_number".into(),
                },
                new_text: String::new(),
                overflow_policy: TextOverflowPolicy::ReportOnly,
            }],
            Some(&state_path),
        )
        .expect("clear optional number");
    let copy = tracedraw_io::load_native(Path::new(&cleared.result.working_copy_path)).unwrap();
    let number = copy.pages[0].layers[0]
        .shapes
        .iter()
        .find(|s| s.name.as_deref() == Some("player_number"))
        .unwrap();
    let ShapeKind::Text { spans, .. } = &number.kind else {
        panic!("expected editable text")
    };
    assert!(spans.iter().all(|s| s.text.is_empty()));
    assert_eq!(
        sha256_hex(&fs::read(&master).unwrap()),
        ws.master_revision_sha256()
    );

    assert!(session.close().expect("close").closed);
}

#[test]
fn phase2_calibrated_preview_render_matches_canonical_mm_pixel_grid() {
    let dir = TempTestDir::new("preview");
    let master = dir.path().join("calibration.tdraw");

    let doc = Document::new("Calibration", Size::new(120.0, 80.0));
    let layer = doc.pages[0].layers[0].id;
    let mut engine = Engine::new(doc);

    // Canonical Grade Y-down (20, 15)-(60, 45) on 80mm page => TraceDraw Y-up (20, 35)-(60, 65).
    let mut red_rect = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Rect {
            rect: Rect::new(20.0, 35.0, 60.0, 65.0),
            radius: 0.0,
            corners: None,
        },
    );
    red_rect.fill = Fill::Solid(Color::rgb8(255, 0, 0));
    red_rect.stroke = None;

    engine
        .run_batch(
            "add red",
            &[TdCommand::AddShape {
                layer,
                shape: red_rect,
            }],
        )
        .expect("add red");
    tracedraw_io::save_native(engine.document(), &master).expect("save");

    let ws = SessionWorkspace::prepare(&master).expect("prepare");
    let mut session = ConnectorSession::connect(
        lab_worker(),
        SessionConfig::new(ws.session_dir().to_path_buf()),
    )
    .expect("connect");

    let preview_path = ws.staging_path("preview.png").expect("staging path");
    let rendered = session
        .render_preview(
            &ws,
            ws.working_copy_path(),
            ws.master_revision_sha256(),
            0,
            96.0,
            &preview_path,
        )
        .expect("render preview");

    let png_bytes = fs::read(&preview_path).expect("read png");
    let pixmap = tiny_skia::Pixmap::decode_png(&png_bytes).expect("decode png");
    let cal = rendered.result.calibration;
    assert_eq!(pixmap.width(), cal.width_px);
    assert_eq!(pixmap.height(), cal.height_px);

    let sample = |x_mm: f64, y_top_mm: f64| -> (u8, u8, u8) {
        let (x_px, y_px) = cal.mm_to_px(x_mm, y_top_mm);
        let px = pixmap
            .pixel(x_px.floor() as u32, y_px.floor() as u32)
            .expect("pixel in bounds");
        (px.red(), px.green(), px.blue())
    };

    // Inside canonical Y-down (20..60, 15..45) -> bright red.
    for (x, y) in [
        (40.0, 30.0),
        (22.0, 17.0),
        (58.0, 17.0),
        (22.0, 43.0),
        (58.0, 43.0),
    ] {
        let (r, g, b) = sample(x, y);
        assert!(
            r > 240 && g < 15 && b < 15,
            "expected red at ({x}, {y}), got ({r},{g},{b})"
        );
    }
    // Outside canonical Y-down (20..60, 15..45) -> white background.
    for (x, y) in [(18.0, 30.0), (62.0, 30.0), (40.0, 13.0), (40.0, 47.0)] {
        let (r, g, b) = sample(x, y);
        assert!(
            r > 240 && g > 240 && b > 240,
            "expected white at ({x}, {y}), got ({r},{g},{b})"
        );
    }

    assert!(session.close().expect("close").closed);
}

#[test]
fn phase2_staged_export_all_five_formats_and_master_integrity() {
    let dir = TempTestDir::new("export");
    let master = dir.path().join("unit_master.tdraw");

    let doc = Document::new("Export Unit", Size::new(120.0, 80.0));
    let layer = doc.pages[0].layers[0].id;
    let mut engine = Engine::new(doc);

    let mut mold = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Rect {
            rect: Rect::new(10.0, 10.0, 110.0, 70.0),
            radius: 0.0,
            corners: None,
        },
    );
    mold.name = Some("mold".to_string());
    mold.fill = Fill::Solid(Color::rgb8(30, 80, 160));

    let mut label = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Text {
            spans: vec![TextSpan::new("00", "Arial", 22.0)],
            origin: Point::new(40.0, 35.0),
            frame: None,
            align: TextAlign::default(),
            para: ParagraphStyle::default(),
            on_path: None,
        },
    );
    label.name = Some("num".to_string());
    label.fill = Fill::Solid(Color::WHITE);

    engine
        .run_batch(
            "build",
            &[
                TdCommand::AddShape { layer, shape: mold },
                TdCommand::AddShape {
                    layer,
                    shape: label,
                },
            ],
        )
        .expect("build");
    tracedraw_io::save_native(engine.document(), &master).expect("save");
    let master_hash = sha256_hex(&fs::read(&master).expect("read master"));

    let ws = SessionWorkspace::prepare(&master).expect("prepare");
    let mut session = ConnectorSession::connect(
        lab_worker(),
        SessionConfig::new(ws.session_dir().to_path_buf()),
    )
    .expect("connect");

    let plan = session
        .apply_plan(
            &ws,
            ws.working_copy_path(),
            ws.master_revision_sha256(),
            vec![PlanOperation::SetText {
                target: ObjectTarget::Name {
                    name: "num".to_string(),
                },
                new_text: "07".to_string(),
                overflow_policy: TextOverflowPolicy::ReportOnly,
            }],
            None,
        )
        .expect("apply edit");

    let edited_path = PathBuf::from(&plan.result.working_copy_path);
    let edited_hash = plan.result.revision_sha256.clone();

    // Reject exporting outside session_dir.
    let outside_err = session
        .export_unit(
            &ws,
            ExportRequest {
                working_copy_path: edited_path.clone(),
                expected_revision_sha256: edited_hash.clone(),
                format: ExportFormat::Pdf,
                output_path: dir.path().join("escape.pdf"),
                page_index: 0,
                dpi: None,
                cdr_version: None,
                text_as_curves: false,
            },
        )
        .unwrap_err();
    assert!(matches!(
        outside_err,
        ConnectorError::MasterSecurityViolation(_)
    ));

    // 1. .tdraw
    let out_tdraw = ws.staging_path("unit.tdraw").expect("staging");
    let res_tdraw = session
        .export_unit(
            &ws,
            ExportRequest {
                working_copy_path: edited_path.clone(),
                expected_revision_sha256: edited_hash.clone(),
                format: ExportFormat::Tdraw,
                output_path: out_tdraw.clone(),
                page_index: 0,
                dpi: None,
                cdr_version: None,
                text_as_curves: false,
            },
        )
        .expect("export tdraw");
    let reloaded = Document::from_tdraw_bytes(&fs::read(&out_tdraw).expect("read tdraw"))
        .expect("reload tdraw");
    assert_eq!(reloaded.pages[0].layers[0].shapes.len(), 2);
    assert!(res_tdraw.result.output_bytes > 0);

    // 2. .svg
    let out_svg = ws.staging_path("unit.svg").expect("staging");
    let _res_svg = session
        .export_unit(
            &ws,
            ExportRequest {
                working_copy_path: edited_path.clone(),
                expected_revision_sha256: edited_hash.clone(),
                format: ExportFormat::Svg,
                output_path: out_svg.clone(),
                page_index: 0,
                dpi: None,
                cdr_version: None,
                text_as_curves: false,
            },
        )
        .expect("export svg");
    let svg_text = fs::read_to_string(&out_svg).expect("read svg");
    assert!(svg_text.contains("<svg"));
    assert!(svg_text.contains("07"));

    // 3. .pdf
    let out_pdf = ws.staging_path("unit.pdf").expect("staging");
    let _res_pdf = session
        .export_unit(
            &ws,
            ExportRequest {
                working_copy_path: edited_path.clone(),
                expected_revision_sha256: edited_hash.clone(),
                format: ExportFormat::Pdf,
                output_path: out_pdf.clone(),
                page_index: 0,
                dpi: None,
                cdr_version: None,
                text_as_curves: false,
            },
        )
        .expect("export pdf");
    let pdf_bytes = fs::read(&out_pdf).expect("read pdf");
    assert!(pdf_bytes.starts_with(b"%PDF-"));
    assert!(pdf_bytes.ends_with(b"%%EOF\n") || pdf_bytes.ends_with(b"%%EOF"));

    // 4. .png
    let out_png = ws.staging_path("unit.png").expect("staging");
    let _res_png = session
        .export_unit(
            &ws,
            ExportRequest {
                working_copy_path: edited_path.clone(),
                expected_revision_sha256: edited_hash.clone(),
                format: ExportFormat::Png,
                output_path: out_png.clone(),
                page_index: 0,
                dpi: Some(96.0),
                cdr_version: None,
                text_as_curves: false,
            },
        )
        .expect("export png");
    let png_bytes = fs::read(&out_png).expect("read png");
    let pm = tiny_skia::Pixmap::decode_png(&png_bytes).expect("decode exported png");
    assert!(pm.width() > 400 && pm.height() > 250);

    // 5. .cdr v27
    let out_cdr = ws.staging_path("unit.cdr").expect("staging");
    let _res_cdr = session
        .export_unit(
            &ws,
            ExportRequest {
                working_copy_path: edited_path,
                expected_revision_sha256: edited_hash,
                format: ExportFormat::Cdr,
                output_path: out_cdr.clone(),
                page_index: 0,
                dpi: None,
                cdr_version: Some(27),
                text_as_curves: false,
            },
        )
        .expect("export cdr");
    let cdr_bytes = fs::read(&out_cdr).expect("read cdr");
    let (cdr_doc, cdr_report) =
        tracedraw_cdr::open_bytes(&cdr_bytes, "unit").expect("reopen exported cdr");
    assert_eq!(cdr_report.skipped_objects, 0);
    assert!(!cdr_doc.pages[0].layers[0].shapes.is_empty());
    let findings = tracedraw_cdr::check::check_bytes(&cdr_bytes).expect("check exported cdr");
    assert!(
        findings.is_empty(),
        "expected zero CDR check findings, got: {findings:?}"
    );

    assert!(session.close().expect("close").closed);
    assert_eq!(
        sha256_hex(&fs::read(&master).expect("re-read master")),
        master_hash
    );
}

#[test]
fn phase3_ping_and_live_separated_telemetry_measure_worker_and_orchestrator() {
    use grade_connector_ipc::MemoryPolicy;

    let dir = TempTestDir::new("ping-telemetry");
    let master = dir.path().join("small.svg");
    fs::write(
        &master,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="120mm" height="80mm" viewBox="0 0 120 80"><rect id="mold" x="10" y="20" width="30" height="15" fill="#c02030"/></svg>"##,
    )
    .expect("write svg");

    let ws = SessionWorkspace::prepare(&master).expect("prepare");
    let mut session = ConnectorSession::connect(
        lab_worker(),
        SessionConfig::new(ws.session_dir().to_path_buf()),
    )
    .expect("connect");

    for seq in 1..=5 {
        let (pong, bytes) = session.ping(seq).expect("ping worker");
        assert_eq!(pong.seq, seq);
        assert!(bytes > 0 && bytes < 256);
    }

    let _ = session.inspect_working_copy(&ws).expect("inspect");

    let snap = session.sample_memory_telemetry();
    assert_eq!(snap.orchestrator.pid, std::process::id());
    assert_eq!(snap.worker.pid, session.worker_pid());
    assert_ne!(snap.orchestrator.pid, snap.worker.pid);
    #[cfg(target_os = "linux")]
    {
        assert!(snap.orchestrator.rss_bytes.is_some_and(|v| v > 0));
        assert!(snap.worker.rss_bytes.is_some_and(|v| v > 0));
        assert!(snap.consolidated_rss_bytes.is_some_and(|v| v > 0));
    }

    let eval = MemoryPolicy::official_default().evaluate(&snap);
    assert!(eval.hard_quota_kill_forbidden);
    assert!(!eval.consolidated_alert_triggered);

    assert!(session.close().expect("close").closed);
}

#[test]
fn val01_native_preview_follows_the_selected_record_without_reusing_pixels() {
    use grade_connector_tracedraw::{PreviewError, render_piece};
    use grade_core::{
        art::{Operation, Origin, SizeKey},
        bindings::{EditorSession, MasterSource, SessionState},
        catalog::Catalog,
        elements::{ElementRule, OverflowPolicy, VariableField, VariableRule},
        geometry::{Align, Size as PhysicalSize},
        import::SpreadsheetWorkbook,
        project::ProjectDraft,
    };
    let dir = TempTestDir::new("val01");
    let master = dir.path().join("jersey.tdraw");
    let font = ["DejaVu Sans", "Arial", "Liberation Sans"]
        .into_iter()
        .find(|f| tracedraw_text::fonts().has_family(f))
        .expect("fixture font");
    let mut engine = Engine::new(Document::new("Jersey", Size::new(200., 120.)));
    let layer = engine.document().pages[0].layers[0].id;
    let mut background = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Rect {
            rect: Rect::new(0., 0., 200., 120.),
            radius: 0.,
            corners: None,
        },
    );
    background.fill = Fill::Solid(Color::rgb8(16, 43, 76));
    background.stroke = None;
    let mut commands = vec![TdCommand::AddShape {
        layer,
        shape: background,
    }];
    for (label, y, pt, color) in [
        ("NOME", 88., 52., Color::WHITE),
        ("00", 20., 140., Color::rgb8(255, 199, 62)),
    ] {
        let mut shape = Shape::new(
            engine.new_shape_id(),
            ShapeKind::Text {
                spans: vec![TextSpan::new(label, font, pt)],
                origin: Point::new(16., y),
                frame: None,
                align: TextAlign::Left,
                para: ParagraphStyle::default(),
                on_path: None,
            },
        );
        shape.fill = Fill::Solid(color);
        shape.stroke = None;
        commands.push(TdCommand::AddShape { layer, shape });
    }
    engine.run_batch("fixture", &commands).unwrap();
    let mut doc = engine.document().clone();
    doc.assign_uids(&mut 42);
    tracedraw_io::save_native(&doc, &master).unwrap();
    let ws = SessionWorkspace::prepare(&master).unwrap();
    let mut session =
        ConnectorSession::connect(lab_worker(), SessionConfig::new(ws.session_dir().into()))
            .unwrap();
    let mut catalog = Catalog::empty();
    let section = catalog.create_section(None, "Clube").unwrap();
    let shirt = catalog.create_garment(&section, "Camisa").unwrap();
    let mut project = ProjectDraft::new("Time").confirm().unwrap();
    let csv = SpreadsheetWorkbook::from_csv(
        "players.csv",
        concat!(
            "Peça;Grupo;Tam;Qtd;Nome;Nº\n",
            "Camisa;Padrão;M;2;João;07\n",
            "Camisa;Padrão;M;1;Ana;19\n",
            "Camisa;Padrão;G;1;Bia;03\n",
            "Camisa;Padrão;M;1;João;19\n",
            "Camisa;Padrão;M;1;João;"
        ),
    )
    .unwrap();
    let rows = project
        .apply_import(&catalog, &csv, None)
        .unwrap()
        .imported_records;
    let variation = project.add_variation(&shirt, "Visitante").unwrap();
    project
        .set_record_variation(&rows[1], Some(&variation))
        .unwrap();
    let keys: Vec<_> = project
        .records()
        .iter()
        .map(|r| SizeKey {
            group: r.group_id.clone().unwrap(),
            size: r.size_id.clone().unwrap(),
        })
        .collect();
    let art = project.artwork_mut(&shirt).unwrap();
    let id = art
        .add_piece("Costas", Origin::Rectangle, Operation::Personalize)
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
                reference: "jersey.tdraw".into(),
                fingerprint: ws.master_revision_sha256().into(),
            },
        )
        .unwrap();
    piece
        .set_rectangle(keys[0].clone(), PhysicalSize::new(200., 120.))
        .unwrap();
    piece
        .set_rectangle(keys[2].clone(), PhysicalSize::new(220., 132.))
        .unwrap();
    for (shape, (field, pt)) in doc.pages[0].layers[0].shapes[1..]
        .iter()
        .zip([(VariableField::Name, 52.), (VariableField::Number, 140.)])
    {
        piece
            .elements
            .set_rule(
                shape.uid.unwrap().to_string(),
                ElementRule::Variable(VariableRule {
                    field,
                    font_family: font.into(),
                    height_mm: pt * 25.4 / 72.,
                    min_height_mm: 10.,
                    tracking_mm: 0.,
                    min_tracking_mm: None,
                    max_width_mm: 170.,
                    align: Align::Start,
                    uppercase: true,
                    overflow_policy: OverflowPolicy::Block,
                    placement: None,
                }),
            )
            .unwrap();
    }
    let render = |session: &mut ConnectorSession, index: usize| {
        render_piece(session, &ws, &project, &catalog, &rows[index], id, 96.)
    };
    let prior = ws.staging_path("working-state.tdraw").unwrap();
    fs::write(&prior, b"existing working state").unwrap();
    let first = render(&mut session, 0).unwrap();
    assert!(fs::read(&prior).unwrap() == b"existing working state");
    let second = render(&mut session, 1).unwrap();
    assert_eq!(first.record.id, rows[0]);
    assert_eq!(first.record.garment_id.as_ref(), Some(&shirt));
    assert_eq!(first.piece_id, id);
    assert_eq!(first.size, keys[0]);
    assert_eq!(second.record.variation_id.as_ref(), Some(&variation));
    assert!(first.measurements.iter().any(|m| m.content == "JOÃO"));
    assert!(first.measurements.iter().any(|m| m.content == "07"));
    assert!(second.measurements.iter().any(|m| m.content == "19"));
    let decode = |bytes: &[u8]| tiny_skia::Pixmap::decode_png(bytes).unwrap();
    let a = decode(&first.png);
    let b = decode(&second.png);
    assert_eq!(
        (a.width(), a.height()),
        (first.calibration.width_px, first.calibration.height_px)
    );
    let third = render(&mut session, 3).unwrap();
    let c = decode(&third.png);
    let split = 4 * a.width() as usize * a.height() as usize / 2;
    let (name_a, num_a) = a.data().split_at(split);
    let (name_b, num_b) = b.data().split_at(split);
    let (name_c, num_c) = c.data().split_at(split);
    assert_eq!(name_a, name_c);
    assert_ne!(name_a, name_b);
    assert_eq!(num_b, num_c);
    assert_ne!(num_a, num_b);
    let blank = decode(&render(&mut session, 4).unwrap().png);
    assert!(
        blank.data()[split..]
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| *p == [16, 43, 76, 255])
    );
    assert!(matches!(
        render_piece(&mut session, &ws, &project, &catalog, &rows[0], id, 1200.),
        Err(PreviewError::InvalidResolution)
    ));
    assert_eq!(first.png_sha256, sha256_hex(&first.png));
    assert_ne!(first.composition_sha256, second.composition_sha256);
    assert!(matches!(
        render_piece(
            &mut session,
            &ws,
            &project,
            &catalog,
            &rows[0],
            id,
            f64::NAN
        ),
        Err(PreviewError::InvalidResolution)
    ));
    assert!(matches!(
        render(&mut session, 2),
        Err(PreviewError::SizeMismatch)
    ));
    assert_eq!(first.png, render(&mut session, 0).unwrap().png);
    assert_eq!(
        sha256_hex(&fs::read(&master).unwrap()),
        ws.master_revision_sha256()
    );
    assert_eq!(
        sha256_hex(&fs::read(ws.working_copy_path()).unwrap()),
        ws.master_revision_sha256()
    );
    session.close().unwrap();
    let mut production = ConnectorSession::connect(
        Path::new(env!("CARGO_BIN_EXE_grade-connector-tracedraw")),
        SessionConfig::new(ws.session_dir().into()),
    )
    .unwrap();
    assert!(matches!(
        render(&mut production, 0),
        Err(PreviewError::Unavailable(_))
    ));
    production.close().unwrap();

    let mut session =
        ConnectorSession::connect(lab_worker(), SessionConfig::new(ws.session_dir().into()))
            .unwrap();
    let uid = doc.pages[0].layers[0].shapes[1].uid.unwrap().to_string();
    let piece = project.artwork_mut(&shirt).unwrap().piece_mut(id).unwrap();
    let rule = piece.elements.remove_rule(&uid).unwrap();
    piece.elements.set_rule("absent", rule).unwrap();
    assert!(matches!(
        render_piece(&mut session, &ws, &project, &catalog, &rows[0], id, 96.),
        Err(PreviewError::InvalidTarget(_))
    ));
    project
        .artwork_mut(&shirt)
        .unwrap()
        .piece_mut(id)
        .unwrap()
        .bindings
        .set_master(
            &connected,
            MasterSource {
                reference: "other.tdraw".into(),
                fingerprint: "a".repeat(64),
            },
        )
        .unwrap();
    assert!(matches!(
        render_piece(&mut session, &ws, &project, &catalog, &rows[0], id, 96.),
        Err(PreviewError::MasterMismatch)
    ));
    session.close().unwrap();
}

#[test]
fn val01_cover_and_clip_preserve_the_same_physical_composition() {
    use grade_connector_tracedraw::{
        Adaptation, PreviewError, PreviewOptions, render_piece_with_options,
    };
    use grade_core::{
        art::{Layout, Operation, Origin, SizeKey},
        bindings::{BindingRole, EditorObject, EditorSession, MasterSource, SessionState},
        catalog::Catalog,
        elements::{ElementRule, FixedSize},
        geometry::{Align, Insets, Point as Offset, Size as PhysicalSize},
        import::SpreadsheetWorkbook,
        project::ProjectDraft,
    };
    let dir = TempTestDir::new("cover");
    let master = dir.path().join("cover.tdraw");
    let mut engine = Engine::new(Document::new("Coverage", Size::new(700., 940.)));
    let layer = engine.document().pages[0].layers[0].id;
    // Concave jersey outline, including a neck opening and side cutouts.
    let mut outline = tracedraw_core::BezPath::new();
    outline.move_to((150., 50.));
    for point in [
        (550., 50.),
        (550., 635.),
        (640., 600.),
        (640., 785.),
        (455., 890.),
        (410., 890.),
        (350., 830.),
        (290., 890.),
        (245., 890.),
        (60., 785.),
        (60., 600.),
        (150., 635.),
    ] {
        outline.line_to(point);
    }
    outline.close_path();
    let mut mold = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Path {
            path: outline,
            closed: true,
        },
    );
    mold.stroke = None;
    let mut art = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Rect {
            rect: Rect::new(20., 30., 520., 730.),
            radius: 0.,
            corners: None,
        },
    );
    art.fill = Fill::Solid(Color::rgb8(16, 43, 76));
    art.stroke = None;
    // A group with asymmetric stripes must receive exactly one global transform.
    let mut children = vec![art];
    for (y, h, color) in [
        (540., 50., Color::rgb8(21, 135, 156)),
        (523., 8., Color::WHITE),
        (105., 18., Color::rgb8(21, 135, 156)),
    ] {
        let mut stripe = Shape::new(
            engine.new_shape_id(),
            ShapeKind::Rect {
                rect: Rect::new(20., y, 520., y + h),
                radius: 0.,
                corners: None,
            },
        );
        stripe.fill = Fill::Solid(color);
        stripe.stroke = None;
        children.push(stripe);
    }
    let mut art = Shape::new(engine.new_shape_id(), ShapeKind::Group { children });
    art.stroke = None;
    let mut badge = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Rect {
            rect: Rect::new(230., 340., 310., 420.),
            radius: 0.,
            corners: None,
        },
    );
    badge.fill = Fill::Solid(Color::rgb8(255, 199, 62));
    badge.stroke = None;
    engine
        .run_batch(
            "fixture",
            &[mold, art, badge]
                .into_iter()
                .map(|shape| TdCommand::AddShape { layer, shape })
                .collect::<Vec<_>>(),
        )
        .unwrap();
    let mut doc = engine.document().clone();
    doc.assign_uids(&mut 76);
    tracedraw_io::save_native(&doc, &master).unwrap();
    let ws = SessionWorkspace::prepare(&master).unwrap();
    let mut session =
        ConnectorSession::connect(lab_worker(), SessionConfig::new(ws.session_dir().into()))
            .unwrap();
    let mut catalog = Catalog::empty();
    let section = catalog.create_section(None, "Clube").unwrap();
    let shirt = catalog.create_garment(&section, "Camisa").unwrap();
    let mut project = ProjectDraft::new("Equipe").confirm().unwrap();
    let csv = SpreadsheetWorkbook::from_csv("players.csv", "Peça;Grupo;Tam;Qtd\nCamisa;Padrão;M;1")
        .unwrap();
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
        .set_rectangle(key.clone(), PhysicalSize::new(580., 840.))
        .unwrap();
    let obj = |index: usize, w, h| EditorObject {
        page_id: doc.pages[0].id.raw().to_string(),
        layer_id: layer.raw().to_string(),
        object_id: doc.pages[0].layers[0].shapes[index]
            .uid
            .unwrap()
            .to_string(),
        dimensions: PhysicalSize::new(w, h),
    };
    let badge = obj(2, 80., 80.);
    for (role, object) in [
        (BindingRole::Background, obj(1, 500., 700.)),
        (BindingRole::Element, badge.clone()),
    ] {
        piece
            .bindings
            .bind(&connected, key.clone(), role, object)
            .unwrap();
    }
    piece.layouts.insert(
        key.clone(),
        Layout {
            bleed: Insets::default(),
            horizontal: Align::Center,
            vertical: Align::Start,
            offset: Offset::default(),
        },
    );
    let full = Adaptation::Full {
        origin: Offset { x: 60., y: 50. },
    };
    let clip = Adaptation::ClipToMold;
    let mut render = |p: &grade_core::project::Project, mode| {
        render_piece_with_options(
            &mut session,
            &ws,
            p,
            &catalog,
            &rows[0],
            id,
            PreviewOptions {
                adaptation: Some(mode),
                dpi: 25.4,
            },
        )
    };
    assert!(matches!(
        render(&project, clip),
        Err(PreviewError::MissingMold)
    ));
    // The full page also contains a frame that has not been associated yet.
    assert!(matches!(
        render(&project, full),
        Err(PreviewError::UnsupportedTemplate)
    ));
    let piece = project.artwork_mut(&shirt).unwrap().piece_mut(id).unwrap();
    piece
        .bindings
        .bind(
            &connected,
            key.clone(),
            BindingRole::Mold,
            obj(0, 580., 840.),
        )
        .unwrap();
    let decode = |bytes: &[u8]| tiny_skia::Pixmap::decode_png(bytes).unwrap();
    let navy = [16, 43, 76];
    let gold = [255, 199, 62];
    let white = [255, 255, 255];
    let pixel = |image: &tiny_skia::Pixmap, x, y| {
        let px = image.pixel(x, y).unwrap();
        [px.red(), px.green(), px.blue()]
    };
    let integral = render(&project, full).unwrap();
    let image = decode(&integral.png);
    assert_eq!(integral.coverage.unwrap().scale(), 1.2);
    for (x, y) in [(51, 51), (648, 888), (70, 75)] {
        assert_eq!(pixel(&image, x, y), navy);
    }
    for (x, y) in [(48, 470), (652, 470), (350, 48), (350, 892)] {
        assert_eq!(pixel(&image, x, y), white);
    }
    assert_eq!(pixel(&image, 305, 470), gold);
    assert_eq!(pixel(&image, 350, 240), [21, 135, 156]);
    assert_eq!(pixel(&image, 350, 295), white);
    assert_eq!(pixel(&image, 350, 790), [21, 135, 156]);
    let clipped = render(&project, clip).unwrap();
    let mask = decode(&clipped.png);
    for (x, y) in [(70, 75), (350, 75), (100, 470)] {
        assert_eq!(pixel(&mask, x, y), white);
        assert_eq!(pixel(&image, x, y), navy);
    }
    for (x, y) in [(350, 470), (350, 125), (350, 840), (305, 470)] {
        assert_eq!(pixel(&mask, x, y), pixel(&image, x, y));
    }
    let piece = project.artwork_mut(&shirt).unwrap().piece_mut(id).unwrap();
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
    let protected = decode(&render(&project, clip).unwrap().png);
    assert_eq!(pixel(&protected, 305, 470), navy);
    assert_eq!(pixel(&protected, 312, 470), gold);
    assert_eq!(pixel(&protected, 350, 240), [21, 135, 156]);
    let piece = project.artwork_mut(&shirt).unwrap().piece_mut(id).unwrap();
    piece.layouts.get_mut(&key).unwrap().bleed = Insets {
        left: 6.,
        right: 14.,
        top: 18.,
        bottom: 10.,
    };
    let bleed = decode(&render(&project, full).unwrap().png);
    // 620 x 868, with 10 mm of excess per side. Origin (44,40) in page coordinates.
    for (x, y) in [(45, 33), (662, 898)] {
        assert_eq!(pixel(&bleed, x, y), navy);
    }
    for (x, y) in [(42, 470), (666, 470), (350, 30), (350, 902)] {
        assert_eq!(pixel(&bleed, x, y), white);
    }
    assert!(matches!(
        render(
            &project,
            Adaptation::Full {
                origin: Offset::default()
            }
        ),
        Err(PreviewError::OutsidePage)
    ));
    assert_eq!(
        sha256_hex(&fs::read(&master).unwrap()),
        ws.master_revision_sha256()
    );
    session.close().unwrap();
}
