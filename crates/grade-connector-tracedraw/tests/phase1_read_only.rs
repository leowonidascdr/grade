use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use grade_connector_ipc::{
    CONTRACT_VERSION, CapabilityStatus, ConnectorError, ConnectorSession, JsonRpcRequest,
    JsonRpcResponse, METHOD_DIAGNOSE_SESSION, METHOD_INSPECT_WORKING_COPY, ObjectKind,
    RPC_ERR_DOCUMENT_PARSE, RPC_ERR_METHOD_NOT_FOUND, RPC_ERR_REVISION_MISMATCH,
    RPC_ERR_SECURITY_VIOLATION, RPC_ERR_UNSUPPORTED_FORMAT, SessionConfig, SessionState,
    SessionWorkspace, sha256_hex,
};
use serde_json::json;
use tracedraw_core::document::{ParagraphStyle, Shape, ShapeKind, TextAlign, TextSpan};
use tracedraw_core::{Affine, Command as TdCommand, Document, Engine, Point, Rect, Size, Vec2};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

const WORKER_BIN: &str = env!("CARGO_BIN_EXE_grade-connector-tracedraw");
const PINNED_ENGINE_VERSION: &str = "0.60.0";
const PINNED_ENGINE_REVISION: &str = "03e60a940df1db0c940774d67c9dc8d1ef0cb3ef";

struct TempTestDir {
    path: PathBuf,
}

impl TempTestDir {
    fn new(prefix: &str) -> Self {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "grade-td-phase1-{prefix}-{}-{id}",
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

const SAMPLE_SVG_30MM: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="120mm" height="80mm" viewBox="0 0 120 80"><rect id="mold" x="10" y="20" width="30" height="15" fill="#c02030"/></svg>"##;
const SAMPLE_SVG_25MM: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="120mm" height="80mm" viewBox="0 0 120 80"><rect id="mold" x="10" y="20" width="25" height="15" fill="#c02030"/></svg>"##;

#[test]
fn phase1_diagnose_and_inspect_svg_converts_bounds_and_preserves_master() {
    let dir = TempTestDir::new("svg");
    let master = dir.path().join("master.svg");
    fs::write(&master, SAMPLE_SVG_30MM).expect("write master");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&master, fs::Permissions::from_mode(0o444)).expect("readonly master");
    }
    let expected_hash = sha256_hex(SAMPLE_SVG_30MM.as_bytes());

    let ws = SessionWorkspace::prepare(&master).expect("prepare workspace");
    let cfg = SessionConfig::new(ws.session_dir().to_path_buf());
    let mut session = ConnectorSession::connect(Path::new(WORKER_BIN), cfg).expect("connect");

    let diag = session.diagnosis();
    assert_eq!(diag.contract_version, CONTRACT_VERSION);
    assert_eq!(diag.connector_name, "grade-connector-tracedraw");
    assert_eq!(diag.engine_name, "tracedraw");
    assert_eq!(diag.engine_version, PINNED_ENGINE_VERSION);
    assert_eq!(diag.engine_revision, PINNED_ENGINE_REVISION);
    assert_eq!(diag.session_state, SessionState::Connected);

    let cap_status = |name: &str| {
        diag.capabilities
            .iter()
            .find(|c| c.name == name)
            .map(|c| c.status)
    };
    assert_eq!(
        cap_status("diagnose_session"),
        Some(CapabilityStatus::Verified)
    );
    assert_eq!(
        cap_status("inspect_working_copy"),
        Some(CapabilityStatus::Verified)
    );
    assert_eq!(
        cap_status("close_session"),
        Some(CapabilityStatus::Verified)
    );
    assert_eq!(
        cap_status("reconcile_artifacts"),
        Some(CapabilityStatus::Unverified)
    );

    let measured = session.inspect_working_copy(&ws).expect("inspect svg");
    assert_eq!(measured.result.revision_sha256, expected_hash);
    assert!(measured.response_frame_bytes > 0);
    assert_eq!(measured.result.document.format, "svg");
    assert_eq!(measured.result.document.pages.len(), 1);
    let page = &measured.result.document.pages[0];
    assert!((page.width_mm - 120.0).abs() < 1e-4);
    assert!((page.height_mm - 80.0).abs() < 1e-4);
    assert_eq!(page.layers.len(), 1);
    assert_eq!(page.layers[0].objects.len(), 1);

    let obj = &page.layers[0].objects[0];
    assert_eq!(obj.name.as_deref(), Some("mold"));
    // Grade canonical Y-down coordinates: (10, 20)-(40, 35) mm.
    assert!((obj.bounds_mm.x_min_mm - 10.0).abs() < 1e-3);
    assert!((obj.bounds_mm.y_top_mm - 20.0).abs() < 1e-3);
    assert!((obj.bounds_mm.x_max_mm - 40.0).abs() < 1e-3);
    assert!((obj.bounds_mm.y_bottom_mm - 35.0).abs() < 1e-3);
    // Raw TraceDraw Y-up coordinates preserved: (10, 45)-(40, 60) mm.
    assert!((obj.raw_engine_bounds_mm.x0_mm - 10.0).abs() < 1e-3);
    assert!((obj.raw_engine_bounds_mm.y0_mm - 45.0).abs() < 1e-3);
    assert!((obj.raw_engine_bounds_mm.x1_mm - 40.0).abs() < 1e-3);
    assert!((obj.raw_engine_bounds_mm.y1_mm - 60.0).abs() < 1e-3);

    let closed = session.close().expect("close");
    assert!(closed.closed);

    assert_eq!(
        sha256_hex(&fs::read(&master).expect("re-read master")),
        expected_hash
    );
}

#[test]
fn phase1_inspects_native_tdraw_with_persistent_uids_groups_locked_layer_and_missing_font() {
    let dir = TempTestDir::new("tdraw");
    let master = dir.path().join("synthetic.tdraw");

    let mut doc = Document::new("Jersey Front", Size::new(120.0, 80.0));
    let layer1 = doc.pages[0].layers[0].id;
    let layer2_id = doc.ids_mut().layer();
    doc.pages[0].layers.push(tracedraw_core::document::Layer {
        id: layer2_id,
        name: "Locked Guides".to_string(),
        visible: true,
        printable: false,
        locked: true,
        shapes: Vec::new(),
        scope: Default::default(),
        page_range: None,
        in_front: false,
        desktop: false,
    });

    let mut engine = Engine::new(doc);

    // Transformed group containing two shapes sharing the same name "logo".
    let child1_id = engine.new_shape_id();
    let mut child1 = Shape::new(
        child1_id,
        ShapeKind::Rect {
            rect: Rect::new(0.0, 0.0, 20.0, 10.0),
            radius: 0.0,
            corners: None,
        },
    );
    child1.name = Some("logo".to_string());

    let child2_id = engine.new_shape_id();
    let mut child2 = Shape::new(
        child2_id,
        ShapeKind::Rect {
            rect: Rect::new(30.0, 0.0, 50.0, 10.0),
            radius: 0.0,
            corners: None,
        },
    );
    child2.name = Some("logo".to_string());

    let group_id = engine.new_shape_id();
    let mut group = Shape::new(
        group_id,
        ShapeKind::Group {
            children: vec![child1, child2],
        },
    );
    group.name = Some("crest_group".to_string());
    group.transform = Affine::translate(Vec2::new(10.0, 5.0));

    // Artistic text "07" using a guaranteed non-existent font family.
    let text_id = engine.new_shape_id();
    let mut text = Shape::new(
        text_id,
        ShapeKind::Text {
            spans: vec![TextSpan::new("07", "GradeNonExistentFontXYZ", 24.0)],
            origin: Point::new(15.0, 40.0),
            frame: None,
            align: TextAlign::default(),
            para: ParagraphStyle::default(),
            on_path: None,
        },
    );
    text.name = Some("player_number".to_string());

    engine
        .run_batch(
            "build fixture",
            &[
                TdCommand::AddShape {
                    layer: layer1,
                    shape: group,
                },
                TdCommand::AddShape {
                    layer: layer1,
                    shape: text,
                },
            ],
        )
        .expect("build tdraw fixture");

    tracedraw_io::save_native(engine.document(), &master).expect("save tdraw");
    let expected_hash = sha256_hex(&fs::read(&master).expect("read tdraw"));

    let ws = SessionWorkspace::prepare(&master).expect("prepare");
    let cfg = SessionConfig::new(ws.session_dir().to_path_buf());
    let mut session = ConnectorSession::connect(Path::new(WORKER_BIN), cfg).expect("connect");

    let measured = session.inspect_working_copy(&ws).expect("inspect tdraw");
    let doc_info = &measured.result.document;
    assert_eq!(doc_info.format, "tdraw");
    assert_eq!(doc_info.title, "Jersey Front");
    assert_eq!(doc_info.pages[0].layers.len(), 2);
    assert!(!doc_info.pages[0].layers[0].locked);
    assert!(doc_info.pages[0].layers[1].locked);

    let objects = &doc_info.pages[0].layers[0].objects;
    assert_eq!(objects.len(), 2);

    let grp = &objects[0];
    assert_eq!(grp.kind, ObjectKind::Group);
    assert!(grp.persistent_uid.as_ref().is_some_and(|u| u.len() == 32));
    assert_eq!(grp.children.len(), 2);
    assert_eq!(grp.children[0].name.as_deref(), Some("logo"));
    assert_eq!(grp.children[1].name.as_deref(), Some("logo"));
    assert_ne!(
        grp.children[0].persistent_uid,
        grp.children[1].persistent_uid
    );
    // Child 1 rect (0..20, 0..10) translated by group +(10, 5) => Y-up (10..30, 5..15) => Y-down (10..30, 65..75).
    assert!((grp.children[0].bounds_mm.x_min_mm - 10.0).abs() < 1e-4);
    assert!((grp.children[0].bounds_mm.x_max_mm - 30.0).abs() < 1e-4);
    assert!((grp.children[0].bounds_mm.y_top_mm - 65.0).abs() < 1e-4);
    assert!((grp.children[0].bounds_mm.y_bottom_mm - 75.0).abs() < 1e-4);

    let txt_obj = &objects[1];
    assert_eq!(txt_obj.kind, ObjectKind::Text);
    assert!(txt_obj.persistent_uid.is_some());
    let txt = txt_obj.text.as_ref().expect("text metadata");
    assert_eq!(txt.content, "07");
    assert_eq!(txt.font_family.as_deref(), Some("GradeNonExistentFontXYZ"));
    assert!(txt.missing_font);
    assert!(
        doc_info
            .missing_fonts
            .iter()
            .any(|f| f.requested_family == "GradeNonExistentFontXYZ")
    );

    let closed = session.close().expect("close");
    assert!(closed.closed);
    assert_eq!(
        sha256_hex(&fs::read(&master).expect("re-read")),
        expected_hash
    );
}

#[test]
fn phase1_inspects_cdr_v27_with_parse_report_and_zero_skipped_objects() {
    let dir = TempTestDir::new("cdr");
    let master = dir.path().join("sample.cdr");

    let doc = Document::new("CDR Fixture", Size::new(120.0, 80.0));
    let layer = doc.pages[0].layers[0].id;
    let mut engine = Engine::new(doc);
    let s1 = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Rect {
            rect: Rect::new(10.0, 45.0, 40.0, 60.0),
            radius: 0.0,
            corners: None,
        },
    );
    let s2 = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Rect {
            rect: Rect::new(55.0, 45.0, 85.0, 60.0),
            radius: 0.0,
            corners: None,
        },
    );
    engine
        .run_batch(
            "add two rects",
            &[
                TdCommand::AddShape { layer, shape: s1 },
                TdCommand::AddShape { layer, shape: s2 },
            ],
        )
        .expect("add rects");

    let cdr_bytes = tracedraw_cdr::write::document_to_cdr_version(engine.document(), 27);
    fs::write(&master, &cdr_bytes).expect("write cdr");
    let expected_hash = sha256_hex(&cdr_bytes);

    let ws = SessionWorkspace::prepare(&master).expect("prepare");
    let cfg = SessionConfig::new(ws.session_dir().to_path_buf());
    let mut session = ConnectorSession::connect(Path::new(WORKER_BIN), cfg).expect("connect");

    let measured = session.inspect_working_copy(&ws).expect("inspect cdr");
    assert_eq!(measured.result.document.format, "cdr");
    assert_eq!(measured.result.document.skipped_objects, 0);
    let total_objects: usize = measured.result.document.pages[0]
        .layers
        .iter()
        .map(|l| l.objects.len())
        .sum();
    assert_eq!(total_objects, 2);

    let closed = session.close().expect("close");
    assert!(closed.closed);
    assert_eq!(
        sha256_hex(&fs::read(&master).expect("re-read")),
        expected_hash
    );
}

#[test]
fn phase1_distinguishes_homonymous_documents_with_colliding_local_ids() {
    let dir_a = TempTestDir::new("homonym-a");
    let dir_b = TempTestDir::new("homonym-b");
    let master_a = dir_a.path().join("master.svg");
    let master_b = dir_b.path().join("master.svg");
    fs::write(&master_a, SAMPLE_SVG_30MM).expect("write a");
    fs::write(&master_b, SAMPLE_SVG_25MM).expect("write b");

    let ws_a = SessionWorkspace::prepare(&master_a).expect("ws a");
    let ws_b = SessionWorkspace::prepare(&master_b).expect("ws b");

    let mut sess_a = ConnectorSession::connect(
        Path::new(WORKER_BIN),
        SessionConfig::new(ws_a.session_dir().to_path_buf()),
    )
    .expect("connect a");
    let res_a = sess_a.inspect_working_copy(&ws_a).expect("inspect a");
    sess_a.close().expect("close a");

    let mut sess_b = ConnectorSession::connect(
        Path::new(WORKER_BIN),
        SessionConfig::new(ws_b.session_dir().to_path_buf()),
    )
    .expect("connect b");
    let res_b = sess_b.inspect_working_copy(&ws_b).expect("inspect b");
    sess_b.close().expect("close b");

    // Local ShapeId and name collide across independent SVG imports,
    // while revision hash and f64 geometry unambiguously distinguish them.
    let obj_a = &res_a.result.document.pages[0].layers[0].objects[0];
    let obj_b = &res_b.result.document.pages[0].layers[0].objects[0];
    assert_eq!(obj_a.local_id, obj_b.local_id);
    assert_eq!(obj_a.name, obj_b.name);
    assert_ne!(res_a.result.revision_sha256, res_b.result.revision_sha256);
    assert!((obj_a.bounds_mm.width_mm() - 30.0).abs() < 1e-3);
    assert!((obj_b.bounds_mm.width_mm() - 25.0).abs() < 1e-3);
}

#[test]
fn phase1_worker_enforces_corrupt_file_confinement_revision_and_read_only_boundaries() {
    let dir = TempTestDir::new("negative");
    let master = dir.path().join("master.svg");
    fs::write(&master, SAMPLE_SVG_30MM).expect("write master");
    let bad = dir.path().join("corrupt.svg");
    fs::write(&bad, "not an svg").expect("write corrupt");

    // 1. Corrupt SVG via supervisor -> RPC_ERR_DOCUMENT_PARSE
    let ws_bad = SessionWorkspace::prepare(&bad).expect("ws bad");
    let mut sess = ConnectorSession::connect(
        Path::new(WORKER_BIN),
        SessionConfig::new(ws_bad.session_dir().to_path_buf()),
    )
    .expect("connect");
    let err = sess.inspect_working_copy(&ws_bad).unwrap_err();
    assert!(matches!(
        err,
        ConnectorError::RemoteError {
            code: RPC_ERR_DOCUMENT_PARSE,
            ..
        }
    ));
    assert!(sess.close().expect("close after parse error").closed);

    // 2. Direct worker invocation (bypassing supervisor) trying to read master outside --session-dir,
    //    wrong revision hash, and unauthorized mutation method.
    let ws_ok = SessionWorkspace::prepare(&master).expect("ws ok");
    let mut child = Command::new(WORKER_BIN)
        .arg("--session-dir")
        .arg(ws_ok.session_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn raw worker");
    let mut stdin = child.stdin.take().expect("stdin");
    let mut stdout = BufReader::new(child.stdout.take().expect("stdout"));

    let mut send = |req: JsonRpcRequest| -> JsonRpcResponse {
        let mut line = serde_json::to_string(&req).expect("serialize");
        line.push('\n');
        stdin.write_all(line.as_bytes()).expect("write");
        stdin.flush().expect("flush");
        let mut resp_line = String::new();
        stdout.read_line(&mut resp_line).expect("read");
        serde_json::from_str(&resp_line).expect("parse response")
    };

    let diag = send(JsonRpcRequest::new(
        1,
        METHOD_DIAGNOSE_SESSION,
        json!({
            "client_name": "security-test",
            "client_contract_version": CONTRACT_VERSION
        }),
    ));
    let session_id = diag
        .result
        .expect("diag result")
        .get("session_id")
        .and_then(|v| v.as_str())
        .expect("session_id")
        .to_string();

    // Direct master path outside session_dir must be refused by worker itself.
    let escape_resp = send(JsonRpcRequest::new(
        2,
        METHOD_INSPECT_WORKING_COPY,
        json!({
            "session_id": session_id,
            "working_copy_path": master.to_string_lossy(),
            "expected_revision_sha256": ws_ok.master_revision_sha256()
        }),
    ));
    assert_eq!(
        escape_resp.error.as_ref().map(|e| e.code),
        Some(RPC_ERR_SECURITY_VIOLATION)
    );

    // Wrong expected revision hash must be refused.
    let mismatch_resp = send(JsonRpcRequest::new(
        3,
        METHOD_INSPECT_WORKING_COPY,
        json!({
            "session_id": session_id,
            "working_copy_path": ws_ok.working_copy_path().to_string_lossy(),
            "expected_revision_sha256": "0000000000000000000000000000000000000000000000000000000000000000"
        }),
    ));
    assert_eq!(
        mismatch_resp.error.as_ref().map(|e| e.code),
        Some(RPC_ERR_REVISION_MISMATCH)
    );

    // Arbitrary script / mutation method must be refused.
    let mutate_resp = send(JsonRpcRequest::new(
        4,
        "run_script",
        json!({"source": "1+1"}),
    ));
    assert_eq!(
        mutate_resp.error.as_ref().map(|e| e.code),
        Some(RPC_ERR_METHOD_NOT_FOUND)
    );

    drop(stdin);
    let status = child.wait().expect("wait child");
    assert!(status.success());
}

#[test]
fn phase1_inspects_clip_frame_svgz_and_rejects_unsupported_format() {
    use flate2::{Compression, write::GzEncoder};

    let dir = TempTestDir::new("clip-svgz-unsupported");

    // 1. Native .tdraw with a translated ClipFrame (PowerClip) containing a child rect.
    let clip_path = dir.path().join("powerclip.tdraw");
    let doc = Document::new("PowerClip Fixture", Size::new(120.0, 80.0));
    let layer = doc.pages[0].layers[0].id;
    let mut engine = Engine::new(doc);

    let frame_shape = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Rect {
            rect: Rect::new(0.0, 0.0, 40.0, 30.0),
            radius: 0.0,
            corners: None,
        },
    );
    let mut clipped_child = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Rect {
            rect: Rect::new(5.0, 5.0, 25.0, 15.0),
            radius: 0.0,
            corners: None,
        },
    );
    clipped_child.name = Some("pattern_fill".to_string());
    let mut clip = Shape::new(
        engine.new_shape_id(),
        ShapeKind::ClipFrame {
            frame: Box::new(frame_shape),
            contents: vec![clipped_child],
        },
    );
    clip.name = Some("mold_clip".to_string());
    clip.transform = Affine::translate(Vec2::new(10.0, 20.0));

    engine
        .run_batch("add clip", &[TdCommand::AddShape { layer, shape: clip }])
        .expect("add clip");
    tracedraw_io::save_native(engine.document(), &clip_path).expect("save clip");

    let ws_clip = SessionWorkspace::prepare(&clip_path).expect("ws clip");
    let mut sess = ConnectorSession::connect(
        Path::new(WORKER_BIN),
        SessionConfig::new(ws_clip.session_dir().to_path_buf()),
    )
    .expect("connect clip");
    let res = sess.inspect_working_copy(&ws_clip).expect("inspect clip");
    let clip_obj = &res.result.document.pages[0].layers[0].objects[0];
    assert_eq!(clip_obj.kind, ObjectKind::ClipGroup);
    assert_eq!(clip_obj.name.as_deref(), Some("mold_clip"));
    assert_eq!(clip_obj.children.len(), 1);
    let inner = &clip_obj.children[0];
    assert_eq!(inner.name.as_deref(), Some("pattern_fill"));
    // Child (5..25, 5..15) translated by clip +(10, 20) => Y-up (15..35, 25..35) => Y-down (15..35, 45..55).
    assert!((inner.bounds_mm.x_min_mm - 15.0).abs() < 1e-4);
    assert!((inner.bounds_mm.x_max_mm - 35.0).abs() < 1e-4);
    assert!((inner.bounds_mm.y_top_mm - 45.0).abs() < 1e-4);
    assert!((inner.bounds_mm.y_bottom_mm - 55.0).abs() < 1e-4);
    assert!(sess.close().expect("close clip").closed);

    // 2. Gzip-compressed .svgz.
    let svgz_path = dir.path().join("compressed.svgz");
    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    gz.write_all(SAMPLE_SVG_30MM.as_bytes()).expect("gz write");
    let compressed = gz.finish().expect("gz finish");
    fs::write(&svgz_path, &compressed).expect("write svgz");

    let ws_svgz = SessionWorkspace::prepare(&svgz_path).expect("ws svgz");
    let mut sess = ConnectorSession::connect(
        Path::new(WORKER_BIN),
        SessionConfig::new(ws_svgz.session_dir().to_path_buf()),
    )
    .expect("connect svgz");
    let svgz_res = sess.inspect_working_copy(&ws_svgz).expect("inspect svgz");
    assert_eq!(svgz_res.result.document.format, "svgz");
    assert_eq!(
        svgz_res.result.document.pages[0].layers[0].objects[0]
            .name
            .as_deref(),
        Some("mold")
    );
    assert!(sess.close().expect("close svgz").closed);

    // 3. Unsupported format extension -> RPC_ERR_UNSUPPORTED_FORMAT.
    let bin_path = dir.path().join("unsupported.bin");
    fs::write(&bin_path, b"raw binary bytes").expect("write bin");
    let ws_bin = SessionWorkspace::prepare(&bin_path).expect("ws bin");
    let mut sess = ConnectorSession::connect(
        Path::new(WORKER_BIN),
        SessionConfig::new(ws_bin.session_dir().to_path_buf()),
    )
    .expect("connect bin");
    let err = sess.inspect_working_copy(&ws_bin).unwrap_err();
    assert!(matches!(
        err,
        ConnectorError::RemoteError {
            code: RPC_ERR_UNSUPPORTED_FORMAT,
            ..
        }
    ));
    assert!(sess.close().expect("close bin").closed);
}

#[test]
fn phase4_production_worker_requires_authorization_before_any_output() {
    use grade_connector_ipc::{ExportFormat, ExportRequest, RPC_ERR_SECURITY_VIOLATION};
    let dir = TempTestDir::new("production-locked");
    let master = dir.path().join("master.svg");
    fs::write(&master, SAMPLE_SVG_30MM).unwrap();
    let ws = SessionWorkspace::prepare(&master).unwrap();
    let mut session = ConnectorSession::connect(
        Path::new(WORKER_BIN),
        SessionConfig::new(ws.session_dir().to_owned()),
    )
    .unwrap();
    session.inspect_working_copy(&ws).unwrap();
    let output = ws.staging_path("protected.png").unwrap();
    let src = ws.working_copy_path();
    let hash = ws.master_revision_sha256();
    let errors = [
        session
            .render_preview(&ws, src, hash, 0, 96., &output)
            .unwrap_err(),
        session
            .apply_plan(&ws, src, hash, vec![], Some(&output))
            .unwrap_err(),
        session
            .export_unit(
                &ws,
                ExportRequest {
                    working_copy_path: src.into(),
                    expected_revision_sha256: hash.into(),
                    output_path: output.clone(),
                    format: ExportFormat::Pdf,
                    page_index: 0,
                    dpi: None,
                    cdr_version: None,
                    text_as_curves: false,
                },
            )
            .unwrap_err(),
    ];
    for err in errors {
        assert!(
            matches!(
                err,
                ConnectorError::RemoteError {
                    code: RPC_ERR_SECURITY_VIOLATION,
                    ..
                }
            ),
            "{err}"
        );
    }
    assert!(
        session
            .diagnosis()
            .capabilities
            .iter()
            .filter(|c| matches!(
                c.name.as_str(),
                "render_preview" | "apply_plan" | "export_unit" | "clip_to_mold"
            ))
            .all(|c| c.status == CapabilityStatus::Unavailable)
    );
    assert!(!output.exists());
    session.close().unwrap();
}
