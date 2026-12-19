use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use grade_batch_runner::{
    ApprovalGuard, BatchEvent, BatchRunner, PieceExecutor, RunControl, RunnerConfig, RunnerError,
};
use grade_batch_store::BatchStore;
use grade_connector_ipc::{ConnectorSession, SessionConfig, SessionWorkspace, sha256_hex};
use grade_connector_tracedraw::{
    Adaptation, PreviewOptions,
    batch::{TraceDrawBatchConfig, TraceDrawBatchExecutor, TraceDrawPieceSource},
    editor_objects_from_document, render_piece, render_piece_with_options,
};
use grade_core::{
    approval::ApprovalBook,
    art::{Layout, Operation, Origin, PieceId, SizeKey},
    batch::{
        BatchJob, CollisionPolicy, FailurePolicy, FileStatus, JobStatus, LoadProfile, NameToken,
        OutputFormat, OutputOrganization, OutputProfile, UnitId, UnitStatus, build_approved_queue,
    },
    bindings::{BindingRole, EditorSession, MasterSource, SessionState},
    catalog::Catalog,
    elements::{ElementRule, OverflowPolicy, VariableField, VariableRule},
    fidelity::ColorConversionPolicy,
    geometry::{Align, Insets, Point as PhysicalPoint, Size as PhysicalSize},
    import::SpreadsheetWorkbook,
    project::{Project, ProjectDraft},
    records::RecordId,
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

fn prod_worker() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_grade-connector-tracedraw"))
}

struct TempTestDir {
    path: PathBuf,
}

impl TempTestDir {
    fn new(prefix: &str) -> Self {
        let seq = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "grade-td-batch-{prefix}-{}-{seq}",
            std::process::id()
        ));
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

/// Builds a 200x120 mm single-page personalization template with background, name, and number.
fn save_personalization_master(path: &Path, font: &str, seed: u64) -> (String, String, String) {
    let mut engine = Engine::new(Document::new("BackMaster", Size::new(200.0, 120.0)));
    let layer = engine.document().pages[0].layers[0].id;

    let mut bg = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Rect {
            rect: Rect::new(0.0, 0.0, 200.0, 120.0),
            radius: 0.0,
            corners: None,
        },
    );
    bg.fill = Fill::Solid(Color::rgb8(18, 46, 82));
    bg.stroke = None;

    let mut name_text = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Text {
            spans: vec![TextSpan::new("NOME", font, 28.0)],
            origin: Point::new(24.0, 74.0),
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
            spans: vec![TextSpan::new("000", font, 48.0)],
            origin: Point::new(56.0, 24.0),
            frame: None,
            align: TextAlign::Left,
            para: ParagraphStyle::default(),
            on_path: None,
        },
    );
    num_text.fill = Fill::Solid(Color::rgb8(255, 200, 60));
    num_text.stroke = None;

    engine
        .run_batch(
            "build-back",
            &[bg, name_text, num_text]
                .into_iter()
                .map(|shape| TdCommand::AddShape { layer, shape })
                .collect::<Vec<_>>(),
        )
        .unwrap();
    let mut doc = engine.document().clone();
    let mut uid_seed = seed;
    doc.assign_uids(&mut uid_seed);
    tracedraw_io::save_native(&doc, path).unwrap();

    let shapes = &doc.pages[0].layers[0].shapes;
    (
        shapes[0].uid.unwrap().to_string(),
        shapes[1].uid.unwrap().to_string(),
        shapes[2].uid.unwrap().to_string(),
    )
}

/// Builds a 760x1020 mm front template with 500x700 mm base artwork for integral rectangle adaptation.
fn save_front_rectangle_master(path: &Path, seed: u64) -> String {
    let mut engine = Engine::new(Document::new("FrontRectMaster", Size::new(760.0, 1020.0)));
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

    engine
        .run_batch("build-front", &[TdCommand::AddShape { layer, shape: bg }])
        .unwrap();
    let mut doc = engine.document().clone();
    let mut uid_seed = seed;
    doc.assign_uids(&mut uid_seed);
    tracedraw_io::save_native(&doc, path).unwrap();
    doc.pages[0].layers[0].shapes[0].uid.unwrap().to_string()
}

fn setup_personalization_project(
    master_path: &Path,
    csv_body: &str,
) -> (Catalog, Project, PieceId, Vec<RecordId>, String) {
    let font = fixture_font();
    let (_bg_uid, name_uid, num_uid) = save_personalization_master(master_path, font, 100);
    let master_sha = sha256_hex(&fs::read(master_path).unwrap());

    let mut catalog = Catalog::empty();
    let sec = catalog.create_section(None, "Esportiva").unwrap();
    let shirt = catalog.create_garment(&sec, "Camisa").unwrap();
    let mut project = ProjectDraft::new("Clube Lote").confirm().unwrap();

    let wb = SpreadsheetWorkbook::from_csv("roster.csv", csv_body).unwrap();
    let rows = project
        .apply_import(&catalog, &wb, None)
        .unwrap()
        .imported_records;

    let ws = SessionWorkspace::prepare(master_path).unwrap();
    let mut sess = ConnectorSession::connect(
        lab_worker(),
        SessionConfig::new(ws.session_dir().to_owned()),
    )
    .unwrap();
    let insp = sess.inspect_working_copy(&ws).unwrap().result.document;
    let objs = editor_objects_from_document(&insp);
    sess.close().unwrap();

    let row_keys: Vec<SizeKey> = rows
        .iter()
        .map(|row_id| {
            let rec = project.record(row_id).unwrap();
            SizeKey {
                group: rec.group_id.clone().unwrap(),
                size: rec.size_id.clone().unwrap(),
            }
        })
        .collect();

    let session = connected_session();
    let art = project.artwork_mut(&shirt).unwrap();
    let back = art
        .add_piece("Costas", Origin::ReadyMold, Operation::Personalize)
        .unwrap();
    {
        let piece = art.piece_mut(back).unwrap();
        piece
            .bindings
            .set_master(
                &session,
                MasterSource {
                    reference: master_path.to_string_lossy().into_owned(),
                    fingerprint: master_sha.clone(),
                },
            )
            .unwrap();
        let bg_obj = objs[0].clone();
        for key in row_keys {
            if piece
                .bindings
                .valid_binding(&key, BindingRole::Mold)
                .is_err()
            {
                piece
                    .bindings
                    .bind(&session, key, BindingRole::Mold, bg_obj.clone())
                    .unwrap();
            }
        }
        piece
            .elements
            .set_rule(
                name_uid,
                ElementRule::Variable(VariableRule {
                    field: VariableField::Name,
                    font_family: font.into(),
                    height_mm: 28.0 * 25.4 / 72.0,
                    min_height_mm: 6.0,
                    tracking_mm: 0.0,
                    min_tracking_mm: None,
                    max_width_mm: 170.0,
                    align: Align::Start,
                    uppercase: true,
                    overflow_policy: OverflowPolicy::Block,
                    placement: None,
                }),
            )
            .unwrap();
        piece
            .elements
            .set_rule(
                num_uid,
                ElementRule::Variable(VariableRule {
                    field: VariableField::Number,
                    font_family: font.into(),
                    height_mm: 48.0 * 25.4 / 72.0,
                    min_height_mm: 8.0,
                    tracking_mm: 0.0,
                    min_tracking_mm: None,
                    max_width_mm: 170.0,
                    align: Align::Start,
                    uppercase: true,
                    overflow_policy: OverflowPolicy::Block,
                    placement: None,
                }),
            )
            .unwrap();
    }

    (catalog, project, back, rows, master_sha)
}

fn approve_all_personalization_rows(
    master_path: &Path,
    project: &Project,
    catalog: &Catalog,
    piece_id: PieceId,
    rows: &[RecordId],
) -> ApprovalBook {
    let ws = SessionWorkspace::prepare(master_path).unwrap();
    let mut sess = ConnectorSession::connect(
        lab_worker(),
        SessionConfig::new(ws.session_dir().to_owned()),
    )
    .unwrap();
    let mut approvals = ApprovalBook::new();
    for row_id in rows {
        let preview =
            render_piece(&mut sess, &ws, project, catalog, row_id, piece_id, 48.0).unwrap();
        let reviews = preview.review_texts(project, catalog).unwrap().unwrap();
        let evidence = preview.to_approval_evidence(&reviews).unwrap();
        approvals
            .approve_piece_with_fidelity(project, catalog, evidence, preview.fidelity)
            .unwrap();
    }
    sess.close().unwrap();
    approvals
}

#[test]
fn acceptance_i_300_units_in_batches_of_10_on_real_tracedraw_preserves_master_and_bounds_temps() {
    let dir = TempTestDir::new("acc-i-300");
    let master_path = dir.path().join("back_master.tdraw");
    let db_path = dir.path().join("batch.sqlite");
    let out_dir = dir.path().join("exports");
    fs::create_dir_all(&out_dir).unwrap();

    // 30 records x quantity 10 = 300 units with accents and leading-zero numbers (Acceptance I).
    let mut csv = String::from("Peça;Grupo;Tam;Qtd;Nome;Nº\n");
    for i in 1..=30 {
        csv.push_str(&format!("Camisa;Padrão;M;10;JOÃO {i:02};{i:03}\n"));
    }

    let (catalog, project, back, rows, master_sha) =
        setup_personalization_project(&master_path, &csv);
    let approvals = approve_all_personalization_rows(&master_path, &project, &catalog, back, &rows);
    let approved = build_approved_queue(&project, &catalog, &approvals, &rows).unwrap();
    let queue_items: Vec<_> = approved.iter().map(|a| a.queue_item.clone()).collect();
    let profile = OutputProfile {
        destination_dir: out_dir.to_string_lossy().into_owned(),
        format: OutputFormat::Pdf,
        organization: OutputOrganization::ByBatch,
        name_template: vec![
            NameToken::Size,
            NameToken::Number,
            NameToken::Name,
            NameToken::CopyIndex,
            NameToken::UnitId,
        ],
        separator: "-".to_string(),
        collision_policy: CollisionPolicy::BlockForReview,
    };

    let mut executor = TraceDrawBatchExecutor::from_approved_queue(
        &project,
        &catalog,
        &approved,
        |_, _| master_path.clone(),
        TraceDrawBatchConfig {
            worker_binary: lab_worker().to_path_buf(),
            economic_mode: true,
            color_policy: ColorConversionPolicy::PreserveOriginal,
            ..TraceDrawBatchConfig::default()
        },
    );

    let job = BatchJob::plan(
        profile,
        executor.supported_formats(),
        LoadProfile::Manual {
            units_per_batch: NonZeroUsize::new(10).unwrap(),
        },
        FailurePolicy::ContinueOnFailure,
        queue_items,
        &BTreeSet::new(),
    )
    .unwrap();
    assert_eq!(job.batch_chunks().len(), 30);

    let mut store = BatchStore::open(&db_path).unwrap();
    store.create_job("lote-300", &job).unwrap();

    let runner = BatchRunner::new(RunnerConfig {
        recycle_every_batches: Some(10),
        ..RunnerConfig::default()
    });
    let guard = ApprovalGuard::from_approved_queue(&project, &catalog, &approvals, &approved);

    let report = runner
        .run_job(
            &mut store,
            "lote-300",
            &mut executor,
            Some(&guard),
            &RunControl::new(),
        )
        .unwrap();

    assert_eq!(report.progress.status, JobStatus::Completed);
    assert_eq!(report.progress.total_units, 300);
    assert_eq!(report.progress.confirmed_units, 300);
    assert_eq!(report.progress.confirmed_files, 300);
    assert_eq!(report.progress.failed_units, 0);
    assert!(report.max_concurrent_temporaries <= 4);
    assert_eq!(report.batch_recycles, 2);

    let completed_batches = report
        .events
        .iter()
        .filter(|e| matches!(e, BatchEvent::BatchCompleted { .. }))
        .count();
    assert_eq!(completed_batches, 30);

    // Master untouched (SHA-256 identical) and staging completely clean.
    assert_eq!(sha256_hex(&fs::read(&master_path).unwrap()), master_sha);
    let staging_dir = store.staging_dir_for("lote-300", &out_dir).unwrap();
    if staging_dir.exists() {
        assert_eq!(fs::read_dir(&staging_dir).unwrap().count(), 0);
    }

    // Verify all 300 confirmed PDFs exist on disk, match SQLite SHA-256, and represent at least
    // 30 distinct player outputs (PDF metadata timestamps may produce >30 hashes across seconds).
    let mut distinct_hashes = BTreeSet::new();
    for unit in &report.units {
        let FileStatus::Confirmed {
            final_path, sha256, ..
        } = &unit.files[0].status
        else {
            panic!("expected confirmed file");
        };
        let bytes = fs::read(out_dir.join(final_path)).unwrap();
        assert!(bytes.starts_with(b"%PDF-"));
        assert!(bytes.trim_ascii_end().ends_with(b"%%EOF"));
        assert_eq!(sha256_hex(&bytes), *sha256);
        distinct_hashes.insert(sha256.clone());
    }
    assert!(distinct_hashes.len() >= 30);
    // Distinct players (unit 1 = JOÃO 01 vs unit 11 = JOÃO 02) always produce distinct PDFs.
    assert_ne!(
        report.units[0].files[0].status,
        report.units[10].files[0].status
    );
}

#[test]
fn acceptance_o_mixed_front_rectangle_and_back_mold_under_same_unit_and_invalidation_blocks() {
    let dir = TempTestDir::new("acc-o-mixed");
    let front_master = dir.path().join("front_rect.tdraw");
    let back_master = dir.path().join("back_mold.tdraw");
    let db_path = dir.path().join("batch.sqlite");
    let out_dir = dir.path().join("exports");
    fs::create_dir_all(&out_dir).unwrap();

    let font = fixture_font();
    let front_bg_uid = save_front_rectangle_master(&front_master, 300);
    let (_back_bg, back_name_uid, back_num_uid) =
        save_personalization_master(&back_master, font, 400);
    let front_sha = sha256_hex(&fs::read(&front_master).unwrap());
    let back_sha = sha256_hex(&fs::read(&back_master).unwrap());

    let mut catalog = Catalog::empty();
    let sec = catalog.create_section(None, "Clube").unwrap();
    let shirt = catalog.create_garment(&sec, "Camisa").unwrap();
    let mut project = ProjectDraft::new("Misto").confirm().unwrap();
    let wb = SpreadsheetWorkbook::from_csv(
        "lista.csv",
        "Peça;Grupo;Tam;Qtd;Nome;Nº\nCamisa;Padrão;M;1;GABRIEL;07\nCamisa;Padrão;M;1;LUCAS;10\n",
    )
    .unwrap();
    let rows = project
        .apply_import(&catalog, &wb, None)
        .unwrap()
        .imported_records;
    let rec0 = project.record(&rows[0]).unwrap();
    let size_key = SizeKey {
        group: rec0.group_id.clone().unwrap(),
        size: rec0.size_id.clone().unwrap(),
    };

    // Inspect both masters with lab worker.
    let front_ws = SessionWorkspace::prepare(&front_master).unwrap();
    let mut front_sess = ConnectorSession::connect(
        lab_worker(),
        SessionConfig::new(front_ws.session_dir().to_owned()),
    )
    .unwrap();
    let front_objs = editor_objects_from_document(
        &front_sess
            .inspect_working_copy(&front_ws)
            .unwrap()
            .result
            .document,
    );

    let back_ws = SessionWorkspace::prepare(&back_master).unwrap();
    let mut back_sess = ConnectorSession::connect(
        lab_worker(),
        SessionConfig::new(back_ws.session_dir().to_owned()),
    )
    .unwrap();
    let back_objs = editor_objects_from_document(
        &back_sess
            .inspect_working_copy(&back_ws)
            .unwrap()
            .result
            .document,
    );

    let session = connected_session();
    let art = project.artwork_mut(&shirt).unwrap();
    let front = art
        .add_piece("Frente", Origin::Rectangle, Operation::Adapt)
        .unwrap();
    let back = art
        .add_piece("Costas", Origin::ReadyMold, Operation::Personalize)
        .unwrap();
    {
        let p = art.piece_mut(front).unwrap();
        p.set_rectangle(size_key.clone(), PhysicalSize::new(580.0, 840.0))
            .unwrap();
        p.layouts.insert(
            size_key.clone(),
            Layout {
                bleed: Insets {
                    top: 10.0,
                    right: 10.0,
                    bottom: 10.0,
                    left: 10.0,
                },
                horizontal: Align::Center,
                vertical: Align::Start,
                offset: PhysicalPoint::default(),
            },
        );
        p.bindings
            .set_master(
                &session,
                MasterSource {
                    reference: front_master.to_string_lossy().into_owned(),
                    fingerprint: front_sha.clone(),
                },
            )
            .unwrap();
        p.bindings
            .bind(
                &session,
                size_key.clone(),
                BindingRole::Background,
                front_objs[0].clone(),
            )
            .unwrap();
        p.elements
            .set_rule(front_bg_uid, ElementRule::BaseArt)
            .unwrap();
    }
    {
        let p = art.piece_mut(back).unwrap();
        p.bindings
            .set_master(
                &session,
                MasterSource {
                    reference: back_master.to_string_lossy().into_owned(),
                    fingerprint: back_sha.clone(),
                },
            )
            .unwrap();
        p.bindings
            .bind(&session, size_key, BindingRole::Mold, back_objs[0].clone())
            .unwrap();
        p.elements
            .set_rule(
                back_name_uid,
                ElementRule::Variable(VariableRule {
                    field: VariableField::Name,
                    font_family: font.into(),
                    height_mm: 28.0 * 25.4 / 72.0,
                    min_height_mm: 6.0,
                    tracking_mm: 0.0,
                    min_tracking_mm: None,
                    max_width_mm: 170.0,
                    align: Align::Start,
                    uppercase: true,
                    overflow_policy: OverflowPolicy::Block,
                    placement: None,
                }),
            )
            .unwrap();
        p.elements
            .set_rule(
                back_num_uid,
                ElementRule::Variable(VariableRule {
                    field: VariableField::Number,
                    font_family: font.into(),
                    height_mm: 48.0 * 25.4 / 72.0,
                    min_height_mm: 8.0,
                    tracking_mm: 0.0,
                    min_tracking_mm: None,
                    max_width_mm: 170.0,
                    align: Align::Start,
                    uppercase: true,
                    overflow_policy: OverflowPolicy::Block,
                    placement: None,
                }),
            )
            .unwrap();
    }

    // Approve both pieces for both records via real previews (D03 + D05).
    let mut approvals = ApprovalBook::new();
    let front_origin = PhysicalPoint { x: 90.0, y: 70.0 };
    for row_id in &rows {
        let pf = render_piece_with_options(
            &mut front_sess,
            &front_ws,
            &project,
            &catalog,
            row_id,
            front,
            PreviewOptions {
                dpi: 25.4,
                adaptation: Some(Adaptation::Full {
                    origin: front_origin,
                }),
            },
        )
        .unwrap();
        let ev_f = pf.to_approval_evidence(&[]).unwrap();
        approvals
            .approve_piece_with_fidelity(&project, &catalog, ev_f, pf.fidelity)
            .unwrap();

        let pb = render_piece(
            &mut back_sess,
            &back_ws,
            &project,
            &catalog,
            row_id,
            back,
            48.0,
        )
        .unwrap();
        let reviews = pb.review_texts(&project, &catalog).unwrap().unwrap();
        let ev_b = pb.to_approval_evidence(&reviews).unwrap();
        approvals
            .approve_piece_with_fidelity(&project, &catalog, ev_b, pb.fidelity)
            .unwrap();
    }
    front_sess.close().unwrap();
    back_sess.close().unwrap();

    let approved = build_approved_queue(&project, &catalog, &approvals, &rows).unwrap();
    let profile = OutputProfile {
        destination_dir: out_dir.to_string_lossy().into_owned(),
        format: OutputFormat::Pdf,
        organization: OutputOrganization::ByPlayer,
        name_template: vec![NameToken::Piece, NameToken::Number, NameToken::UnitId],
        separator: "-".to_string(),
        collision_policy: CollisionPolicy::BlockForReview,
    };

    let mut executor = TraceDrawBatchExecutor::from_approved_queue(
        &project,
        &catalog,
        &approved,
        |_, pid| {
            if pid == front {
                front_master.clone()
            } else {
                back_master.clone()
            }
        },
        TraceDrawBatchConfig {
            worker_binary: lab_worker().to_path_buf(),
            ..TraceDrawBatchConfig::default()
        },
    );
    let queue_items: Vec<_> = approved.iter().map(|a| a.queue_item.clone()).collect();
    let job = BatchJob::plan(
        profile.clone(),
        executor.supported_formats(),
        LoadProfile::BalancedAuto,
        FailurePolicy::ContinueOnFailure,
        queue_items.clone(),
        &BTreeSet::new(),
    )
    .unwrap();

    let mut store = BatchStore::open(&db_path).unwrap();
    store.create_job("mixed-o", &job).unwrap();

    let runner = BatchRunner::new(RunnerConfig::default());
    let guard = ApprovalGuard::from_approved_queue(&project, &catalog, &approvals, &approved);
    let report = runner
        .run_job(
            &mut store,
            "mixed-o",
            &mut executor,
            Some(&guard),
            &RunControl::new(),
        )
        .unwrap();

    assert_eq!(report.progress.status, JobStatus::Completed);
    assert_eq!(report.progress.confirmed_units, 2);
    assert_eq!(report.progress.confirmed_files, 4);
    assert_eq!(sha256_hex(&fs::read(&front_master).unwrap()), front_sha);
    assert_eq!(sha256_hex(&fs::read(&back_master).unwrap()), back_sha);
    drop(executor);

    // Mutating record 1 invalidates its approval and diverges from plan -> refused (VAL-03 / H5).
    project
        .set_record_name(&rows[0], Some("RAFAEL".to_string()))
        .unwrap();
    let job2 = BatchJob::plan(
        profile,
        &[OutputFormat::Pdf],
        LoadProfile::BalancedAuto,
        FailurePolicy::ContinueOnFailure,
        queue_items,
        &BTreeSet::new(),
    )
    .unwrap();
    store.create_job("mixed-o-stale", &job2).unwrap();
    let mut executor2 = TraceDrawBatchExecutor::from_approved_queue(
        &project,
        &catalog,
        &approved,
        |_, pid| {
            if pid == front {
                front_master.clone()
            } else {
                back_master.clone()
            }
        },
        TraceDrawBatchConfig {
            worker_binary: lab_worker().to_path_buf(),
            ..TraceDrawBatchConfig::default()
        },
    );
    let stale_guard = ApprovalGuard::from_approved_queue(&project, &catalog, &approvals, &approved);
    let err = runner
        .run_job(
            &mut store,
            "mixed-o-stale",
            &mut executor2,
            Some(&stale_guard),
            &RunControl::new(),
        )
        .unwrap_err();
    assert!(matches!(err, RunnerError::ApprovalPlanMismatch { .. }));
}

#[test]
fn val04_production_tracedraw_binary_blocks_batch_and_jpeg_is_explicitly_rejected() {
    let dir = TempTestDir::new("val04-prod");
    let master_path = dir.path().join("back_master.tdraw");
    let db_path = dir.path().join("batch.sqlite");
    let out_dir = dir.path().join("exports");
    fs::create_dir_all(&out_dir).unwrap();

    let (catalog, project, back, rows, master_sha) = setup_personalization_project(
        &master_path,
        "Peça;Grupo;Tam;Qtd;Nome;Nº\nCamisa;Padrão;M;1;ANA;07\n",
    );
    let approvals = approve_all_personalization_rows(&master_path, &project, &catalog, back, &rows);
    let approved = build_approved_queue(&project, &catalog, &approvals, &rows).unwrap();
    let queue_items: Vec<_> = approved.iter().map(|a| a.queue_item.clone()).collect();

    // Production binary (grade-connector-tracedraw) MUST refuse batch execution without license.
    let mut prod_exec = TraceDrawBatchExecutor::from_approved_queue(
        &project,
        &catalog,
        &approved,
        |_, _| master_path.clone(),
        TraceDrawBatchConfig {
            worker_binary: prod_worker().to_path_buf(),
            ..TraceDrawBatchConfig::default()
        },
    );
    assert!(!prod_exec.supported_formats().contains(&OutputFormat::Jpeg));
    assert!(prod_exec.supported_formats().contains(&OutputFormat::Pdf));

    let profile = OutputProfile {
        destination_dir: out_dir.to_string_lossy().into_owned(),
        format: OutputFormat::Pdf,
        organization: OutputOrganization::Flat,
        name_template: vec![NameToken::Number, NameToken::UnitId],
        separator: "-".to_string(),
        collision_policy: CollisionPolicy::BlockForReview,
    };
    let job = BatchJob::plan(
        profile,
        prod_exec.supported_formats(),
        LoadProfile::Economic,
        FailurePolicy::ContinueOnFailure,
        queue_items,
        &BTreeSet::new(),
    )
    .unwrap();
    let mut store = BatchStore::open(&db_path).unwrap();
    store.create_job("prod-blocked", &job).unwrap();

    let runner = BatchRunner::new(RunnerConfig::default());
    let guard = ApprovalGuard::from_approved_queue(&project, &catalog, &approvals, &approved);
    let err = runner
        .run_job(
            &mut store,
            "prod-blocked",
            &mut prod_exec,
            Some(&guard),
            &RunControl::new(),
        )
        .unwrap_err();
    assert!(matches!(err, RunnerError::AuthorizationDenied(_)));
    assert_eq!(fs::read_dir(&out_dir).unwrap().count(), 0);
    assert_eq!(sha256_hex(&fs::read(&master_path).unwrap()), master_sha);
}

#[test]
fn acceptance_j_and_k_real_tracedraw_pause_resume_and_master_tamper_isolation() {
    let dir = TempTestDir::new("acc-jk-td");
    let master_path = dir.path().join("back_master.tdraw");
    let db_path = dir.path().join("batch.sqlite");
    let out_dir = dir.path().join("exports");
    fs::create_dir_all(&out_dir).unwrap();

    let (catalog, project, back, rows, master_sha) = setup_personalization_project(
        &master_path,
        concat!(
            "Peça;Grupo;Tam;Qtd;Nome;Nº\n",
            "Camisa;Padrão;M;1;JOÃO;07\n",
            "Camisa;Padrão;M;1;PEDRO;10\n",
            "Camisa;Padrão;M;1;CARLOS;11\n",
        ),
    );
    let approvals = approve_all_personalization_rows(&master_path, &project, &catalog, back, &rows);
    let approved = build_approved_queue(&project, &catalog, &approvals, &rows).unwrap();
    let queue_items: Vec<_> = approved.iter().map(|a| a.queue_item.clone()).collect();

    let profile = OutputProfile {
        destination_dir: out_dir.to_string_lossy().into_owned(),
        format: OutputFormat::Png,
        organization: OutputOrganization::Flat,
        name_template: vec![NameToken::Number, NameToken::Name, NameToken::UnitId],
        separator: "-".to_string(),
        collision_policy: CollisionPolicy::BlockForReview,
    };

    let mut store = BatchStore::open(&db_path).unwrap();
    let job = BatchJob::plan(
        profile,
        &[OutputFormat::Png],
        LoadProfile::Economic,
        FailurePolicy::ContinueOnFailure,
        queue_items,
        &BTreeSet::new(),
    )
    .unwrap();
    store.create_job("jk-real", &job).unwrap();

    // Pause before starting, then run 1 unit, pause, resume, and verify all 3 PNGs valid.
    let control = RunControl::new();
    control.request_pause();
    let mut exec1 = TraceDrawBatchExecutor::from_approved_queue(
        &project,
        &catalog,
        &approved,
        |_, _| master_path.clone(),
        TraceDrawBatchConfig {
            worker_binary: lab_worker().to_path_buf(),
            png_dpi: 48.0,
            ..TraceDrawBatchConfig::default()
        },
    );
    let runner = BatchRunner::new(RunnerConfig::default());
    let guard = ApprovalGuard::from_approved_queue(&project, &catalog, &approvals, &approved);
    let paused = runner
        .run_job(&mut store, "jk-real", &mut exec1, Some(&guard), &control)
        .unwrap();
    assert_eq!(paused.progress.status, JobStatus::Paused);
    assert_eq!(paused.progress.confirmed_units, 0);

    // Tamper the master file on disk -> TraceDraw executor MUST fail units at PrepareCopy
    // without confirming any corrupted file, then restoring master + reprocess completes cleanly!
    let original_master_bytes = fs::read(&master_path).unwrap();
    fs::write(&master_path, b"corrupted-master").unwrap();
    control.clear();
    let mut exec_tampered = TraceDrawBatchExecutor::from_approved_queue(
        &project,
        &catalog,
        &approved,
        |_, _| master_path.clone(),
        TraceDrawBatchConfig {
            worker_binary: lab_worker().to_path_buf(),
            png_dpi: 48.0,
            ..TraceDrawBatchConfig::default()
        },
    );
    let failed_report = runner
        .run_job(
            &mut store,
            "jk-real",
            &mut exec_tampered,
            Some(&guard),
            &control,
        )
        .unwrap();
    assert_eq!(failed_report.progress.status, JobStatus::Paused);
    assert_eq!(failed_report.progress.confirmed_units, 0);
    assert_eq!(failed_report.progress.failed_units, 3);
    assert!(matches!(
        failed_report.units[0].status,
        UnitStatus::Failed(_)
    ));

    // Restore exact original master, selectively reprocess all failed units, and run to completion.
    fs::write(&master_path, &original_master_bytes).unwrap();
    assert_eq!(sha256_hex(&fs::read(&master_path).unwrap()), master_sha);

    let mut reloaded = store.load_job("jk-real").unwrap();
    assert_eq!(
        store
            .reprocess_units("jk-real", &mut reloaded, &[UnitId(1), UnitId(2), UnitId(3)])
            .unwrap(),
        3
    );

    let mut exec_ok = TraceDrawBatchExecutor::from_approved_queue(
        &project,
        &catalog,
        &approved,
        |_, _| master_path.clone(),
        TraceDrawBatchConfig {
            worker_binary: lab_worker().to_path_buf(),
            png_dpi: 48.0,
            ..TraceDrawBatchConfig::default()
        },
    );
    let final_report = runner
        .run_job(
            &mut store,
            "jk-real",
            &mut exec_ok,
            Some(&guard),
            &RunControl::new(),
        )
        .unwrap();

    assert_eq!(final_report.progress.status, JobStatus::Completed);
    assert_eq!(final_report.progress.confirmed_units, 3);
    assert_eq!(final_report.progress.confirmed_files, 3);
    assert_eq!(sha256_hex(&fs::read(&master_path).unwrap()), master_sha);
    for unit in &final_report.units {
        let FileStatus::Confirmed { final_path, .. } = &unit.files[0].status else {
            panic!("expected confirmed PNG");
        };
        let bytes = fs::read(out_dir.join(final_path)).unwrap();
        assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    }
}

#[test]
fn d05_fidelity_block_in_batch_refuses_implicit_cmyk_to_svg_conversion() {
    let dir = TempTestDir::new("d05-batch");
    let master_path = dir.path().join("cmyk_master.tdraw");
    let db_path = dir.path().join("batch.sqlite");
    let out_dir = dir.path().join("exports");
    fs::create_dir_all(&out_dir).unwrap();

    // Build a valid single-page .tdraw document with a CMYK fill (valid in preview, blocked in SVG
    // under ColorConversionPolicy::PreserveOriginal).
    let mut engine = Engine::new(Document::new("CmykMaster", Size::new(200.0, 120.0)));
    let layer = engine.document().pages[0].layers[0].id;
    let mut rect = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Rect {
            rect: Rect::new(0.0, 0.0, 200.0, 120.0),
            radius: 0.0,
            corners: None,
        },
    );
    rect.fill = Fill::Solid(Color::cmyk_pct(100.0, 20.0, 0.0, 0.0));
    rect.stroke = None;
    engine
        .run_batch("cmyk-bg", &[TdCommand::AddShape { layer, shape: rect }])
        .unwrap();
    let mut doc = engine.document().clone();
    doc.assign_uids(&mut 900);
    tracedraw_io::save_native(&doc, &master_path).unwrap();
    let master_sha = sha256_hex(&fs::read(&master_path).unwrap());

    let mut catalog = Catalog::empty();
    let sec = catalog.create_section(None, "Clube").unwrap();
    let shirt = catalog.create_garment(&sec, "Camisa").unwrap();
    let mut project = ProjectDraft::new("CMYK").confirm().unwrap();
    let wb = SpreadsheetWorkbook::from_csv(
        "lista.csv",
        "Peça;Grupo;Tam;Qtd;Nome;Nº\nCamisa;Padrão;M;1;ANA;07\n",
    )
    .unwrap();
    let rows = project
        .apply_import(&catalog, &wb, None)
        .unwrap()
        .imported_records;
    let rec0 = project.record(&rows[0]).unwrap();
    let size_key = SizeKey {
        group: rec0.group_id.clone().unwrap(),
        size: rec0.size_id.clone().unwrap(),
    };

    let ws = SessionWorkspace::prepare(&master_path).unwrap();
    let mut sess = ConnectorSession::connect(
        lab_worker(),
        SessionConfig::new(ws.session_dir().to_owned()),
    )
    .unwrap();
    let objs =
        editor_objects_from_document(&sess.inspect_working_copy(&ws).unwrap().result.document);

    let session = connected_session();
    let art = project.artwork_mut(&shirt).unwrap();
    let front = art
        .add_piece("Frente", Origin::ReadyMold, Operation::Personalize)
        .unwrap();
    {
        let p = art.piece_mut(front).unwrap();
        p.bindings
            .set_master(
                &session,
                MasterSource {
                    reference: master_path.to_string_lossy().into_owned(),
                    fingerprint: master_sha.clone(),
                },
            )
            .unwrap();
        p.bindings
            .bind(&session, size_key, BindingRole::Mold, objs[0].clone())
            .unwrap();
    }

    let preview = render_piece(&mut sess, &ws, &project, &catalog, &rows[0], front, 48.0).unwrap();
    let evidence = preview.to_approval_evidence(&[]).unwrap();
    let mut approvals = ApprovalBook::new();
    approvals
        .approve_piece_with_fidelity(&project, &catalog, evidence, preview.fidelity)
        .unwrap();
    sess.close().unwrap();

    let approved = build_approved_queue(&project, &catalog, &approvals, &rows).unwrap();

    let profile = OutputProfile {
        destination_dir: out_dir.to_string_lossy().into_owned(),
        format: OutputFormat::Svg,
        organization: OutputOrganization::Flat,
        name_template: vec![NameToken::UnitId],
        separator: "-".to_string(),
        collision_policy: CollisionPolicy::BlockForReview,
    };
    let mut executor = TraceDrawBatchExecutor::from_approved_queue(
        &project,
        &catalog,
        &approved,
        |_, _| master_path.clone(),
        TraceDrawBatchConfig {
            worker_binary: lab_worker().to_path_buf(),
            color_policy: ColorConversionPolicy::PreserveOriginal,
            ..TraceDrawBatchConfig::default()
        },
    );
    let queue_items: Vec<_> = approved.iter().map(|a| a.queue_item.clone()).collect();
    let job = BatchJob::plan(
        profile,
        executor.supported_formats(),
        LoadProfile::Economic,
        FailurePolicy::SuspendOnFailure,
        queue_items,
        &BTreeSet::new(),
    )
    .unwrap();
    let mut store = BatchStore::open(&db_path).unwrap();
    store.create_job("d05-svg", &job).unwrap();

    let runner = BatchRunner::new(RunnerConfig::default());
    let guard = ApprovalGuard::from_approved_queue(&project, &catalog, &approvals, &approved);
    let report = runner
        .run_job(
            &mut store,
            "d05-svg",
            &mut executor,
            Some(&guard),
            &RunControl::new(),
        )
        .unwrap();

    assert_eq!(report.progress.status, JobStatus::Suspended);
    assert_eq!(report.progress.confirmed_units, 0);
    assert_eq!(report.progress.failed_units, 1);
    assert!(matches!(
        &report.units[0].status,
        UnitStatus::Failed(errs) if errs[0].message.contains("FidelityBlocked")
    ));
    assert!(!out_dir.join("0001.svg").exists());
    assert_eq!(sha256_hex(&fs::read(&master_path).unwrap()), master_sha);
}

#[cfg(unix)]
#[test]
fn plg04_real_tracedraw_worker_crash_mid_batch_suspends_and_recovers_without_duplicating() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TempTestDir::new("plg04-real");
    let master_path = dir.path().join("back_master.tdraw");
    let db_path = dir.path().join("batch.sqlite");
    let out_dir = dir.path().join("exports");
    fs::create_dir_all(&out_dir).unwrap();

    let (catalog, project, back, rows, master_sha) = setup_personalization_project(
        &master_path,
        concat!(
            "Peça;Grupo;Tam;Qtd;Nome;Nº\n",
            "Camisa;Padrão;M;1;JOÃO;07\n",
            "Camisa;Padrão;M;1;PEDRO;10\n",
            "Camisa;Padrão;M;1;CARLOS;11\n",
        ),
    );
    let approvals = approve_all_personalization_rows(&master_path, &project, &catalog, back, &rows);
    let approved = build_approved_queue(&project, &catalog, &approvals, &rows).unwrap();
    let queue_items: Vec<_> = approved.iter().map(|a| a.queue_item.clone()).collect();

    // Wrapper binary that forwards to real tracedraw_lab_worker but aborts on the 2nd export_unit
    // frame (simulating a real OS crash mid-export after unit 1 was confirmed).
    let crashing_worker = dir.path().join("crashing_worker.py");
    let script = format!(
        r#"#!/usr/bin/env python3
import json, subprocess, sys
proc = subprocess.Popen([{real_bin:?}] + sys.argv[1:], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
exports = 0
for line in sys.stdin.buffer:
    req = json.loads(line.decode("utf-8"))
    if req.get("method") == "export_unit":
        exports += 1
        if exports == 2:
            proc.kill()
            sys.exit(137)
    proc.stdin.write(line)
    proc.stdin.flush()
    resp = proc.stdout.readline()
    if not resp:
        break
    sys.stdout.buffer.write(resp)
    sys.stdout.buffer.flush()
proc.wait()
"#,
        real_bin = lab_worker().to_string_lossy()
    );
    fs::write(&crashing_worker, script).unwrap();
    fs::set_permissions(&crashing_worker, fs::Permissions::from_mode(0o755)).unwrap();

    let profile = OutputProfile {
        destination_dir: out_dir.to_string_lossy().into_owned(),
        format: OutputFormat::Pdf,
        organization: OutputOrganization::Flat,
        name_template: vec![NameToken::Number, NameToken::Name, NameToken::UnitId],
        separator: "-".to_string(),
        collision_policy: CollisionPolicy::BlockForReview,
    };
    let job = BatchJob::plan(
        profile,
        &[OutputFormat::Pdf],
        LoadProfile::BalancedAuto,
        FailurePolicy::ContinueOnFailure, // PLG-04 MUST still suspend!
        queue_items,
        &BTreeSet::new(),
    )
    .unwrap();
    let mut store = BatchStore::open(&db_path).unwrap();
    store.create_job("crash-real", &job).unwrap();

    let runner = BatchRunner::new(RunnerConfig::default());
    let guard = ApprovalGuard::from_approved_queue(&project, &catalog, &approvals, &approved);

    let mut crashing_exec = TraceDrawBatchExecutor::from_approved_queue(
        &project,
        &catalog,
        &approved,
        |_, _| master_path.clone(),
        TraceDrawBatchConfig {
            worker_binary: crashing_worker,
            ..TraceDrawBatchConfig::default()
        },
    );
    let crash_report = runner
        .run_job(
            &mut store,
            "crash-real",
            &mut crashing_exec,
            Some(&guard),
            &RunControl::new(),
        )
        .unwrap();

    assert_eq!(crash_report.progress.status, JobStatus::Suspended);
    assert_eq!(crash_report.progress.confirmed_units, 1);
    assert_eq!(crash_report.progress.needs_review_units, 1);
    assert_eq!(crash_report.progress.pending_units, 1);
    assert!(matches!(
        crash_report.units[1].status,
        UnitStatus::NeedsReview { .. }
    ));
    assert_eq!(crash_report.units[2].status, UnitStatus::Pending);

    // Save unit 1 output bytes to confirm zero modification/duplication on recovery.
    let u1_path = out_dir.join(&crash_report.units[0].files[0].relative_path);
    let u1_bytes = fs::read(&u1_path).unwrap();

    // Operator reviews & explicitly marks unit 2 for reprocessing, then reconnects healthy worker.
    let mut reloaded = store.load_job("crash-real").unwrap();
    assert_eq!(
        store
            .reprocess_units("crash-real", &mut reloaded, &[UnitId(2)])
            .unwrap(),
        1
    );

    let mut healthy_exec = TraceDrawBatchExecutor::from_approved_queue(
        &project,
        &catalog,
        &approved,
        |_, _| master_path.clone(),
        TraceDrawBatchConfig {
            worker_binary: lab_worker().to_path_buf(),
            ..TraceDrawBatchConfig::default()
        },
    );
    let recovered = runner
        .run_job(
            &mut store,
            "crash-real",
            &mut healthy_exec,
            Some(&guard),
            &RunControl::new(),
        )
        .unwrap();

    assert_eq!(recovered.progress.status, JobStatus::Completed);
    assert_eq!(recovered.progress.confirmed_units, 3);
    assert_eq!(recovered.progress.confirmed_files, 3);
    assert_eq!(fs::read(&u1_path).unwrap(), u1_bytes);
    assert_eq!(sha256_hex(&fs::read(&master_path).unwrap()), master_sha);
}

#[test]
fn tdraw_and_cdr_batch_exports_preserve_distinct_staging_and_verify_page_dimensions() {
    let dir = TempTestDir::new("tdraw-cdr");
    let master_path = dir.path().join("back_master.tdraw");
    let db_path = dir.path().join("batch.sqlite");
    let out_tdraw = dir.path().join("out_tdraw");
    let out_cdr = dir.path().join("out_cdr");
    fs::create_dir_all(&out_tdraw).unwrap();
    fs::create_dir_all(&out_cdr).unwrap();

    let (catalog, project, back, rows, master_sha) = setup_personalization_project(
        &master_path,
        "Peça;Grupo;Tam;Qtd;Nome;Nº\nCamisa;Padrão;M;1;JOÃO;07\nCamisa;Padrão;M;1;LUCAS;10\n",
    );
    let approvals = approve_all_personalization_rows(&master_path, &project, &catalog, back, &rows);
    let approved = build_approved_queue(&project, &catalog, &approvals, &rows).unwrap();
    let queue_items: Vec<_> = approved.iter().map(|a| a.queue_item.clone()).collect();
    let runner = BatchRunner::new(RunnerConfig::default());
    let guard = ApprovalGuard::from_approved_queue(&project, &catalog, &approvals, &approved);
    let mut store = BatchStore::open(&db_path).unwrap();

    // 1. Export .tdraw (verifies H4 no input/output aliasing + M3 page dimensions check).
    let profile_tdraw = OutputProfile {
        destination_dir: out_tdraw.to_string_lossy().into_owned(),
        format: OutputFormat::Tdraw,
        organization: OutputOrganization::Flat,
        name_template: vec![NameToken::Number, NameToken::UnitId],
        separator: "-".to_string(),
        collision_policy: CollisionPolicy::BlockForReview,
    };
    let job_tdraw = BatchJob::plan(
        profile_tdraw,
        &[OutputFormat::Tdraw],
        LoadProfile::BalancedAuto,
        FailurePolicy::ContinueOnFailure,
        queue_items.clone(),
        &BTreeSet::new(),
    )
    .unwrap();
    store.create_job("exp-tdraw", &job_tdraw).unwrap();
    let mut exec_tdraw = TraceDrawBatchExecutor::from_approved_queue(
        &project,
        &catalog,
        &approved,
        |_, _| master_path.clone(),
        TraceDrawBatchConfig {
            worker_binary: lab_worker().to_path_buf(),
            ..TraceDrawBatchConfig::default()
        },
    );
    let rep_tdraw = runner
        .run_job(
            &mut store,
            "exp-tdraw",
            &mut exec_tdraw,
            Some(&guard),
            &RunControl::new(),
        )
        .unwrap();
    assert_eq!(rep_tdraw.progress.status, JobStatus::Completed);
    assert_eq!(rep_tdraw.progress.confirmed_units, 2);
    for u in &rep_tdraw.units {
        let FileStatus::Confirmed { final_path, .. } = &u.files[0].status else {
            panic!("expected confirmed .tdraw");
        };
        let doc =
            Document::from_tdraw_bytes(&fs::read(out_tdraw.join(final_path)).unwrap()).unwrap();
        assert_eq!(doc.pages.len(), 1);
        assert!((doc.pages[0].size.width - 200.0).abs() < 0.01);
        assert!((doc.pages[0].size.height - 120.0).abs() < 0.01);
    }

    // 2. Export .cdr v27 (verifies M3 CDR container & page dimensions check).
    let profile_cdr = OutputProfile {
        destination_dir: out_cdr.to_string_lossy().into_owned(),
        format: OutputFormat::Cdr,
        organization: OutputOrganization::Flat,
        name_template: vec![NameToken::Number, NameToken::UnitId],
        separator: "-".to_string(),
        collision_policy: CollisionPolicy::BlockForReview,
    };
    let job_cdr = BatchJob::plan(
        profile_cdr,
        &[OutputFormat::Cdr],
        LoadProfile::BalancedAuto,
        FailurePolicy::ContinueOnFailure,
        queue_items,
        &BTreeSet::new(),
    )
    .unwrap();
    store.create_job("exp-cdr", &job_cdr).unwrap();
    let mut exec_cdr = TraceDrawBatchExecutor::from_approved_queue(
        &project,
        &catalog,
        &approved,
        |_, _| master_path.clone(),
        TraceDrawBatchConfig {
            worker_binary: lab_worker().to_path_buf(),
            cdr_version: Some(27),
            ..TraceDrawBatchConfig::default()
        },
    );
    let rep_cdr = runner
        .run_job(
            &mut store,
            "exp-cdr",
            &mut exec_cdr,
            Some(&guard),
            &RunControl::new(),
        )
        .unwrap();
    assert_eq!(rep_cdr.progress.status, JobStatus::Completed);
    assert_eq!(rep_cdr.progress.confirmed_units, 2);
    assert_eq!(sha256_hex(&fs::read(&master_path).unwrap()), master_sha);
}

#[test]
fn overflow_warn_and_review_blocks_without_approval_flag_and_succeeds_with_approved_queue() {
    let dir = TempTestDir::new("warn-overflow");
    let master_path = dir.path().join("back_master.tdraw");
    let db_path = dir.path().join("batch.sqlite");
    let out_dir = dir.path().join("exports");
    fs::create_dir_all(&out_dir).unwrap();

    let font = fixture_font();
    let (_bg_uid, name_uid, num_uid) = save_personalization_master(&master_path, font, 700);
    let master_sha = sha256_hex(&fs::read(&master_path).unwrap());

    let mut catalog = Catalog::empty();
    let sec = catalog.create_section(None, "Clube").unwrap();
    let shirt = catalog.create_garment(&sec, "Camisa").unwrap();
    let mut project = ProjectDraft::new("Overflow").confirm().unwrap();
    let wb = SpreadsheetWorkbook::from_csv(
        "lista.csv",
        "Peça;Grupo;Tam;Qtd;Nome;Nº\nCamisa;Padrão;M;1;NOME MUITO LONGO PARA O LIMITE;07\n",
    )
    .unwrap();
    let rows = project
        .apply_import(&catalog, &wb, None)
        .unwrap()
        .imported_records;
    let rec0 = project.record(&rows[0]).unwrap();
    let size_key = SizeKey {
        group: rec0.group_id.clone().unwrap(),
        size: rec0.size_id.clone().unwrap(),
    };

    let ws = SessionWorkspace::prepare(&master_path).unwrap();
    let mut sess = ConnectorSession::connect(
        lab_worker(),
        SessionConfig::new(ws.session_dir().to_owned()),
    )
    .unwrap();
    let objs =
        editor_objects_from_document(&sess.inspect_working_copy(&ws).unwrap().result.document);

    let session = connected_session();
    let art = project.artwork_mut(&shirt).unwrap();
    let back = art
        .add_piece("Costas", Origin::ReadyMold, Operation::Personalize)
        .unwrap();
    {
        let piece = art.piece_mut(back).unwrap();
        piece
            .bindings
            .set_master(
                &session,
                MasterSource {
                    reference: master_path.to_string_lossy().into_owned(),
                    fingerprint: master_sha.clone(),
                },
            )
            .unwrap();
        piece
            .bindings
            .bind(&session, size_key, BindingRole::Mold, objs[0].clone())
            .unwrap();
        piece
            .elements
            .set_rule(
                name_uid,
                ElementRule::Variable(VariableRule {
                    field: VariableField::Name,
                    font_family: font.into(),
                    height_mm: 28.0 * 25.4 / 72.0,
                    min_height_mm: 6.0,
                    tracking_mm: 0.0,
                    min_tracking_mm: None,
                    max_width_mm: 40.0, // deliberately smaller than the long name
                    align: Align::Start,
                    uppercase: true,
                    overflow_policy: OverflowPolicy::WarnAndReview,
                    placement: None,
                }),
            )
            .unwrap();
        piece
            .elements
            .set_rule(
                num_uid,
                ElementRule::Variable(VariableRule {
                    field: VariableField::Number,
                    font_family: font.into(),
                    height_mm: 48.0 * 25.4 / 72.0,
                    min_height_mm: 8.0,
                    tracking_mm: 0.0,
                    min_tracking_mm: None,
                    max_width_mm: 170.0,
                    align: Align::Start,
                    uppercase: true,
                    overflow_policy: OverflowPolicy::Block,
                    placement: None,
                }),
            )
            .unwrap();
    }

    // Preview detects overflow; explicit user acceptance is required before approving!
    let preview = render_piece(&mut sess, &ws, &project, &catalog, &rows[0], back, 48.0).unwrap();
    let mut reviews = preview.review_texts(&project, &catalog).unwrap().unwrap();
    for review in &mut reviews {
        let _ = review.accept_preview();
    }
    let evidence = preview.to_approval_evidence(&reviews).unwrap();
    let mut approvals = ApprovalBook::new();
    approvals
        .approve_piece_with_fidelity(&project, &catalog, evidence, preview.fidelity)
        .unwrap();
    sess.close().unwrap();

    let approved = build_approved_queue(&project, &catalog, &approvals, &rows).unwrap();
    let queue_items: Vec<_> = approved.iter().map(|a| a.queue_item.clone()).collect();
    let profile = OutputProfile {
        destination_dir: out_dir.to_string_lossy().into_owned(),
        format: OutputFormat::Pdf,
        organization: OutputOrganization::Flat,
        name_template: vec![NameToken::UnitId],
        separator: "-".to_string(),
        collision_policy: CollisionPolicy::BlockForReview,
    };
    let mut store = BatchStore::open(&db_path).unwrap();
    let runner = BatchRunner::new(RunnerConfig::default());

    // 1. Without allow_approved_warn_overflow (unapproved manual source): overflow is blocked (H8)!
    let mut unapproved_sources = BTreeMap::new();
    let p0 = &approved[0].pieces[0];
    unapproved_sources.insert(
        p0.batch_piece_id.clone(),
        TraceDrawPieceSource {
            piece_id: p0.piece_id,
            master_path: master_path.clone(),
            expected_master_sha256: p0.master_sha256.clone(),
            adaptation: None,
            adaptation_by_record: BTreeMap::new(),
            allow_approved_warn_overflow: false,
        },
    );
    let job_unapproved = BatchJob::plan(
        profile.clone(),
        &[OutputFormat::Pdf],
        LoadProfile::Economic,
        FailurePolicy::ContinueOnFailure,
        queue_items.clone(),
        &BTreeSet::new(),
    )
    .unwrap();
    store.create_job("warn-blocked", &job_unapproved).unwrap();
    let mut exec_unapproved = TraceDrawBatchExecutor::new(
        &project,
        &catalog,
        unapproved_sources,
        TraceDrawBatchConfig {
            worker_binary: lab_worker().to_path_buf(),
            ..TraceDrawBatchConfig::default()
        },
    );
    let rep_blocked = runner
        .run_job(
            &mut store,
            "warn-blocked",
            &mut exec_unapproved,
            None,
            &RunControl::new(),
        )
        .unwrap();
    assert_eq!(rep_blocked.progress.status, JobStatus::Paused);
    assert_eq!(rep_blocked.progress.failed_units, 1);
    assert!(!out_dir.join("0001.pdf").exists());

    // 2. Via from_approved_queue + ApprovalGuard: accepted overflow succeeds and logs warning!
    let job_approved = BatchJob::plan(
        profile,
        &[OutputFormat::Pdf],
        LoadProfile::Economic,
        FailurePolicy::ContinueOnFailure,
        queue_items,
        &BTreeSet::new(),
    )
    .unwrap();
    store.create_job("warn-approved", &job_approved).unwrap();
    let mut exec_approved = TraceDrawBatchExecutor::from_approved_queue(
        &project,
        &catalog,
        &approved,
        |_, _| master_path.clone(),
        TraceDrawBatchConfig {
            worker_binary: lab_worker().to_path_buf(),
            ..TraceDrawBatchConfig::default()
        },
    );
    let guard = ApprovalGuard::from_approved_queue(&project, &catalog, &approvals, &approved);
    let rep_ok = runner
        .run_job(
            &mut store,
            "warn-approved",
            &mut exec_approved,
            Some(&guard),
            &RunControl::new(),
        )
        .unwrap();
    assert_eq!(rep_ok.progress.status, JobStatus::Completed);
    assert!(!rep_ok.warnings.is_empty());
    assert!(rep_ok.to_csv_report().contains("exceeds its limits"));
}

#[cfg(unix)]
#[test]
fn master_replaced_with_symlink_between_units_is_rejected_without_following() {
    use std::os::unix::fs::symlink;

    let dir = TempTestDir::new("master-symlink");
    let master_path = dir.path().join("back_master.tdraw");
    let backup_path = dir.path().join("backup_master.tdraw");
    let db_path = dir.path().join("batch.sqlite");
    let out_dir = dir.path().join("exports");
    fs::create_dir_all(&out_dir).unwrap();

    let (catalog, project, back, rows, _master_sha) = setup_personalization_project(
        &master_path,
        "Peça;Grupo;Tam;Qtd;Nome;Nº\nCamisa;Padrão;M;1;JOÃO;07\nCamisa;Padrão;M;1;PEDRO;10\n",
    );
    fs::copy(&master_path, &backup_path).unwrap();
    let approvals = approve_all_personalization_rows(&master_path, &project, &catalog, back, &rows);
    let approved = build_approved_queue(&project, &catalog, &approvals, &rows).unwrap();
    let queue_items: Vec<_> = approved.iter().map(|a| a.queue_item.clone()).collect();

    let mut store = BatchStore::open(&db_path).unwrap();
    let profile = OutputProfile {
        destination_dir: out_dir.to_string_lossy().into_owned(),
        format: OutputFormat::Pdf,
        organization: OutputOrganization::Flat,
        name_template: vec![NameToken::UnitId],
        separator: "-".to_string(),
        collision_policy: CollisionPolicy::BlockForReview,
    };
    let job = BatchJob::plan(
        profile,
        &[OutputFormat::Pdf],
        LoadProfile::BalancedAuto,
        FailurePolicy::ContinueOnFailure,
        queue_items,
        &BTreeSet::new(),
    )
    .unwrap();
    store.create_job("sym-master", &job).unwrap();

    let mut exec = TraceDrawBatchExecutor::from_approved_queue(
        &project,
        &catalog,
        &approved,
        |_, _| master_path.clone(),
        TraceDrawBatchConfig {
            worker_binary: lab_worker().to_path_buf(),
            ..TraceDrawBatchConfig::default()
        },
    );
    // Run unit 1 cleanly via pause after unit 1? Better: produce unit 1 directly via executor to
    // warm the active session, then swap master_path for a symlink to identical-content backup_path!
    let u1_req = grade_batch_runner::PieceExecutionRequest {
        job_id: "sym-master".to_string(),
        unit_id: UnitId(1),
        record_id: rows[0].clone(),
        copy_index: 1,
        copy_total: 1,
        garment_name: "Camisa".to_string(),
        variation: None,
        size: "M".to_string(),
        player_name: Some("JOÃO".to_string()),
        player_number: Some("07".to_string()),
        piece_id: approved[0].pieces[0].batch_piece_id.clone(),
        piece_name: "Costas".to_string(),
        model_name: "Clube Lote".to_string(),
        revision: approved[0].pieces[0].master_sha256.clone(),
        output_format: OutputFormat::Pdf,
        relative_path: "0001.pdf".to_string(),
    };
    assert!(exec.produce_piece(&u1_req).is_ok());

    // Replace master_path with a symlink pointing to an identical copy (same SHA-256!).
    fs::remove_file(&master_path).unwrap();
    symlink(&backup_path, &master_path).unwrap();

    // Even though SHA-256 of the target matches, verified_file_sha256 MUST reject the symlink (H3)!
    let err = exec.produce_piece(&u1_req).unwrap_err();
    assert!(matches!(
        err,
        grade_batch_runner::ExecutionError::UnitFailure { message, .. }
            if message.contains("symlink")
    ));
}
