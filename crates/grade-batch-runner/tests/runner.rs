use std::collections::BTreeSet;
use std::fs;
use std::num::{NonZeroU64, NonZeroUsize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use grade_batch_runner::{
    ApprovalGuard, BatchEvent, BatchRunner, ControlAction, ExecutionError, PieceExecutionRequest,
    PieceExecutor, ProducedArtifact, ResourceSample, RunControl, RunnerConfig, RunnerError,
    SessionHealth, validate_artifact_bytes,
};
use grade_batch_store::BatchStore;
use grade_core::approval::{
    ApprovalBook, PieceApprovalStatus, PreviewEvidence, RenderedPieceState,
};
use grade_core::art::{Operation, Origin, SizeKey};
use grade_core::batch::{
    BatchJob, BatchPieceId, CollisionPolicy, FailurePolicy, FailureStage, FileStatus, JobStatus,
    LoadProfile, NameToken, OutputFormat, OutputOrganization, OutputProfile, PieceOutputSpec,
    QueueItemInput, UnitId, UnitStatus, build_approved_queue,
};
use grade_core::bindings::{BindingRole, EditorObject, EditorSession, MasterSource, SessionState};
use grade_core::catalog::Catalog;
use grade_core::geometry::Size;
use grade_core::import::SpreadsheetWorkbook;
use grade_core::project::ProjectDraft;
use grade_core::records::RecordId;

static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "grade-runner-test-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn minimal_pdf(tag: &str) -> Vec<u8> {
    format!("%PDF-1.7\n% Grade test {tag}\nstartxref\n0\n%%EOF\n").into_bytes()
}

fn sample_profile(dest: &Path, format: OutputFormat) -> OutputProfile {
    OutputProfile {
        destination_dir: dest.to_string_lossy().into_owned(),
        format,
        organization: OutputOrganization::BySize,
        name_template: vec![
            NameToken::Size,
            NameToken::Number,
            NameToken::Name,
            NameToken::Piece,
            NameToken::UnitId,
        ],
        separator: "-".to_string(),
        collision_policy: CollisionPolicy::BlockForReview,
    }
}

fn two_piece_items(count: u64) -> Vec<QueueItemInput> {
    (1..=count)
        .map(|i| QueueItemInput {
            record_id: RecordId::new(format!("rec-{i}")),
            quantity: NonZeroU64::new(1).unwrap(),
            garment_name: "Camisa".to_string(),
            variation: None,
            size: "M".to_string(),
            player_name: Some(format!("JOGADOR {i}")),
            player_number: Some(format!("{i:02}")),
            pieces: vec![
                PieceOutputSpec {
                    piece_id: BatchPieceId::new("frente"),
                    piece_name: "Frente".to_string(),
                    model_name: "Home".to_string(),
                    revision: "rev-f".to_string(),
                },
                PieceOutputSpec {
                    piece_id: BatchPieceId::new("costas"),
                    piece_name: "Costas".to_string(),
                    model_name: "Home".to_string(),
                    revision: "rev-c".to_string(),
                },
            ],
        })
        .collect()
}

type ProduceFn = Box<dyn FnMut(&PieceExecutionRequest) -> Result<ProducedArtifact, ExecutionError>>;

struct FakeExecutor {
    formats: Vec<OutputFormat>,
    authorized: bool,
    produce: ProduceFn,
    calls: Vec<(UnitId, String)>,
    recycles: usize,
    closes: usize,
}

impl FakeExecutor {
    fn new(
        produce: impl FnMut(&PieceExecutionRequest) -> Result<ProducedArtifact, ExecutionError>
        + 'static,
    ) -> Self {
        Self {
            formats: vec![
                OutputFormat::Pdf,
                OutputFormat::Png,
                OutputFormat::Svg,
                OutputFormat::Cdr,
                OutputFormat::Tdraw,
            ],
            authorized: true,
            produce: Box::new(produce),
            calls: Vec::new(),
            recycles: 0,
            closes: 0,
        }
    }
}

impl PieceExecutor for FakeExecutor {
    fn supported_formats(&self) -> &[OutputFormat] {
        &self.formats
    }

    fn check_session(&mut self) -> Result<SessionHealth, ExecutionError> {
        if !self.authorized {
            return Err(ExecutionError::AuthorizationDenied {
                message: "commercial license required".to_string(),
            });
        }
        Ok(SessionHealth {
            connector_name: "fake-editor".to_string(),
            engine_name: "fake-engine".to_string(),
            engine_version: "1.0.0".to_string(),
            commercial_authorized: true,
        })
    }

    fn produce_piece(
        &mut self,
        request: &PieceExecutionRequest,
    ) -> Result<ProducedArtifact, ExecutionError> {
        self.calls
            .push((request.unit_id, request.piece_id.as_str().to_string()));
        (self.produce)(request)
    }

    fn recycle_session(&mut self) -> Result<(), ExecutionError> {
        self.recycles += 1;
        Ok(())
    }

    fn close_session(&mut self) -> Result<(), ExecutionError> {
        self.closes += 1;
        Ok(())
    }
}

#[test]
fn acceptance_j_mid_command_pause_resume_and_confirmed_cancel_never_duplicate() {
    let dir = TempDir::new("acc-j");
    let db = dir.path().join("batch.sqlite");
    let out = dir.path().join("out");
    fs::create_dir_all(&out).unwrap();

    let mut store = BatchStore::open(&db).unwrap();
    let job = BatchJob::plan(
        sample_profile(&out, OutputFormat::Pdf),
        &[OutputFormat::Pdf],
        LoadProfile::Manual {
            units_per_batch: NonZeroUsize::new(2).unwrap(),
        },
        FailurePolicy::ContinueOnFailure,
        two_piece_items(4),
        &BTreeSet::new(),
    )
    .unwrap();
    store.create_job("job-j", &job).unwrap();

    // Request pause WHILE unit 2 is mid-command; unit 2 must finish cleanly and unit 3 must NOT start.
    let control = RunControl::new();
    let ctrl_in_cmd = control.clone();
    let mut exec1 = FakeExecutor::new(move |req| {
        if req.unit_id == UnitId(2) && req.piece_id.as_str() == "frente" {
            ctrl_in_cmd.request_pause();
        }
        Ok(ProducedArtifact {
            bytes: minimal_pdf(&format!("{}-{}", req.unit_id.0, req.piece_id.as_str())),
            warnings: Vec::new(),
            expected_dimensions_px: None,
            temporary_files_active: 1,
            telemetry: None,
        })
    });

    let runner = BatchRunner::new(RunnerConfig::default());
    let report1 = runner
        .run_job(&mut store, "job-j", &mut exec1, None, &control)
        .unwrap();

    assert_eq!(report1.progress.status, JobStatus::Paused);
    assert_eq!(report1.progress.confirmed_units, 2);
    assert_eq!(report1.progress.confirmed_files, 4);
    assert_eq!(exec1.calls.len(), 4);
    assert!(exec1.closes >= 1);

    // Record hashes of unit 1 and 2 outputs before resume.
    let u1_frente = out.join(&report1.units[0].files[0].relative_path);
    let u1_bytes_before = fs::read(&u1_frente).unwrap();

    // Resume on a fresh store & executor, then request cancel without confirm -> holds,
    // then confirm cancel after unit 3 completes.
    drop(store);
    let mut store2 = BatchStore::open(&db).unwrap();
    control.clear();
    let ctrl_cancel = control.clone();
    let mut exec2 = FakeExecutor::new(move |req| {
        if req.unit_id == UnitId(3) && req.piece_id.as_str() == "costas" {
            ctrl_cancel.request_cancel();
            ctrl_cancel.confirm_cancel();
        }
        Ok(ProducedArtifact {
            bytes: minimal_pdf(&format!("{}-{}", req.unit_id.0, req.piece_id.as_str())),
            warnings: Vec::new(),
            expected_dimensions_px: None,
            temporary_files_active: 1,
            telemetry: None,
        })
    });

    let report2 = runner
        .run_job(&mut store2, "job-j", &mut exec2, None, &control)
        .unwrap();
    assert_eq!(report2.progress.status, JobStatus::Cancelled);
    assert_eq!(report2.progress.confirmed_units, 3);
    assert_eq!(report2.progress.confirmed_files, 6);
    assert_eq!(report2.progress.pending_units, 1);
    // Unit 1 & 2 were NEVER re-executed!
    assert_eq!(exec2.calls.len(), 2);
    assert_eq!(exec2.calls[0].0, UnitId(3));
    assert_eq!(fs::read(&u1_frente).unwrap(), u1_bytes_before);
    assert!(report2.reconciliation.is_some());

    // Calling run_job again on a Cancelled job performs zero editor calls and duplicates nothing.
    let mut exec3 = FakeExecutor::new(|_| panic!("cancelled job must never invoke editor"));
    let report3 = runner
        .run_job(&mut store2, "job-j", &mut exec3, None, &RunControl::new())
        .unwrap();
    assert_eq!(report3.progress.status, JobStatus::Cancelled);
    assert_eq!(report3.progress.confirmed_units, 3);
    assert_eq!(exec3.calls.len(), 0);
    assert_eq!(ControlAction::Continue, RunControl::new().state());
}

#[test]
fn acceptance_k_partial_unit_failure_keeps_first_piece_unpublished_and_allows_selective_reprocess()
{
    let dir = TempDir::new("acc-k");
    let db = dir.path().join("batch.sqlite");
    let out = dir.path().join("out");
    fs::create_dir_all(&out).unwrap();

    let mut store = BatchStore::open(&db).unwrap();
    let job = BatchJob::plan(
        sample_profile(&out, OutputFormat::Pdf),
        &[OutputFormat::Pdf],
        LoadProfile::BalancedAuto,
        FailurePolicy::ContinueOnFailure,
        two_piece_items(2),
        &BTreeSet::new(),
    )
    .unwrap();
    store.create_job("job-k", &job).unwrap();

    // Unit 1 Costas emits corrupt PDF bytes -> validation fails before unit 1 is published!
    let mut exec_fail = FakeExecutor::new(|req| {
        if req.unit_id == UnitId(1) && req.piece_id.as_str() == "costas" {
            Ok(ProducedArtifact {
                bytes: b"NOT-A-VALID-PDF".to_vec(),
                warnings: Vec::new(),
                expected_dimensions_px: None,
                temporary_files_active: 1,
                telemetry: None,
            })
        } else {
            Ok(ProducedArtifact {
                bytes: minimal_pdf(&format!("{}-{}", req.unit_id.0, req.piece_id.as_str())),
                warnings: Vec::new(),
                expected_dimensions_px: None,
                temporary_files_active: 1,
                telemetry: None,
            })
        }
    });

    let runner = BatchRunner::new(RunnerConfig::default());
    let report1 = runner
        .run_job(
            &mut store,
            "job-k",
            &mut exec_fail,
            None,
            &RunControl::new(),
        )
        .unwrap();

    // Unit 1 failed without publishing Frente; Unit 2 succeeded (ContinueOnFailure).
    // Status MUST transition out of Running to Paused (H7).
    assert_eq!(report1.progress.status, JobStatus::Paused);
    assert_eq!(report1.progress.confirmed_units, 1);
    assert_eq!(report1.progress.failed_units, 1);
    let u1_frente_path = out.join(&report1.units[0].files[0].relative_path);
    assert!(
        !u1_frente_path.exists(),
        "Frente of failed unit 1 must NOT be prematurely published to final destination"
    );
    let u2_frente_path = out.join(&report1.units[1].files[0].relative_path);
    assert!(u2_frente_path.exists());
    // CSV report captures failure_stage on failed piece (M9).
    let fail_csv = report1.to_csv_report();
    assert!(fail_csv.contains("failure_stage"));
    assert!(fail_csv.contains("ValidateArtifact"));

    // Selectively reprocess only failed unit 1, then run with healthy executor.
    let mut reloaded = store.load_job("job-k").unwrap();
    assert_eq!(reloaded.status(), JobStatus::Paused);
    assert_eq!(
        store
            .reprocess_units("job-k", &mut reloaded, &[UnitId(1)])
            .unwrap(),
        1
    );

    let mut exec_ok = FakeExecutor::new(|req| {
        Ok(ProducedArtifact {
            bytes: minimal_pdf(&format!(
                "fixed-{}-{}",
                req.unit_id.0,
                req.piece_id.as_str()
            )),
            warnings: vec!["ok-warning".to_string()],
            expected_dimensions_px: None,
            temporary_files_active: 1,
            telemetry: None,
        })
    });
    let report2 = runner
        .run_job(&mut store, "job-k", &mut exec_ok, None, &RunControl::new())
        .unwrap();

    assert_eq!(report2.progress.status, JobStatus::Completed);
    assert_eq!(report2.progress.confirmed_units, 2);
    assert_eq!(report2.progress.confirmed_files, 4);
    // Unit 2 was never re-exported.
    assert!(exec_ok.calls.iter().all(|(uid, _)| *uid == UnitId(1)));
    assert!(u1_frente_path.exists());

    // REC-04 CSV report carries traceable unit, piece, path, digest, stage, and warning columns.
    let csv = report2.to_csv_report();
    assert!(csv.contains("unit_id,record_id"));
    assert!(csv.contains("JOGADOR 1"));
    assert!(csv.contains("Confirmed"));
    assert!(csv.contains("ok-warning"));
}

#[test]
fn plg04_indeterminate_session_error_suspends_immediately_and_blocks_naive_retry() {
    let dir = TempDir::new("plg04");
    let db = dir.path().join("batch.sqlite");
    let out = dir.path().join("out");
    fs::create_dir_all(&out).unwrap();

    let mut store = BatchStore::open(&db).unwrap();
    let job = BatchJob::plan(
        sample_profile(&out, OutputFormat::Pdf),
        &[OutputFormat::Pdf],
        LoadProfile::BalancedAuto,
        FailurePolicy::ContinueOnFailure, // PLG-04 MUST still halt!
        two_piece_items(3),
        &BTreeSet::new(),
    )
    .unwrap();
    store.create_job("job-plg04", &job).unwrap();

    let mut exec_crash = FakeExecutor::new(|req| {
        if req.unit_id == UnitId(2) && req.piece_id.as_str() == "costas" {
            return Err(ExecutionError::IndeterminateSession {
                stage: FailureStage::ExportStaging,
                message: "worker crashed without response".to_string(),
            });
        }
        Ok(ProducedArtifact {
            bytes: minimal_pdf(&format!("{}-{}", req.unit_id.0, req.piece_id.as_str())),
            warnings: Vec::new(),
            expected_dimensions_px: None,
            temporary_files_active: 1,
            telemetry: None,
        })
    });

    let runner = BatchRunner::new(RunnerConfig::default());
    let report = runner
        .run_job(
            &mut store,
            "job-plg04",
            &mut exec_crash,
            None,
            &RunControl::new(),
        )
        .unwrap();

    assert_eq!(report.progress.status, JobStatus::Suspended);
    assert_eq!(report.progress.confirmed_units, 1);
    assert_eq!(report.progress.needs_review_units, 1);
    // Unit 3 must NEVER have been called after unit 2 became indeterminate!
    assert!(exec_crash.calls.iter().all(|(uid, _)| *uid != UnitId(3)));
    assert!(report.events.iter().any(|e| matches!(
        e,
        BatchEvent::SessionIndeterminate {
            unit_id: UnitId(2),
            ..
        }
    )));

    // Calling run_job again before resolving NeedsReview MUST NOT re-run unit 2 or start unit 3.
    let mut exec_probe = FakeExecutor::new(|_| panic!("must stay suspended until reviewed"));
    let report_again = runner
        .run_job(
            &mut store,
            "job-plg04",
            &mut exec_probe,
            None,
            &RunControl::new(),
        )
        .unwrap();
    assert_eq!(report_again.progress.status, JobStatus::Suspended);
    assert_eq!(exec_probe.calls.len(), 0);
}

#[test]
fn lot03_adaptive_memory_alert_shrinks_batch_and_recycles_and_critical_pressure_suspends_cleanly() {
    let dir = TempDir::new("lot03-mem");
    let db = dir.path().join("batch.sqlite");
    let out = dir.path().join("out");
    fs::create_dir_all(&out).unwrap();

    let mut store = BatchStore::open(&db).unwrap();
    let job = BatchJob::plan(
        sample_profile(&out, OutputFormat::Pdf),
        &[OutputFormat::Pdf],
        LoadProfile::BalancedAuto, // initial batch size = 10
        FailurePolicy::ContinueOnFailure,
        two_piece_items(4),
        &BTreeSet::new(),
    )
    .unwrap();
    store.create_job("job-mem", &job).unwrap();

    let mut exec = FakeExecutor::new(|req| {
        let telemetry = match req.unit_id.0 {
            // Unit 1 triggers >= 500 MiB consolidated alert -> shrink batch & recycle between units.
            1 => Some(ResourceSample {
                orchestrator_rss_bytes: Some(40 * 1024 * 1024),
                worker_rss_bytes: Some(480 * 1024 * 1024),
                consolidated_rss_bytes: Some(520 * 1024 * 1024),
                available_memory_pct: Some(22.0),
            }),
            // Unit 2 triggers critical memory (< 15%) -> cleanly suspend at safe point after unit 2.
            2 => Some(ResourceSample {
                orchestrator_rss_bytes: Some(40 * 1024 * 1024),
                worker_rss_bytes: Some(300 * 1024 * 1024),
                consolidated_rss_bytes: Some(340 * 1024 * 1024),
                available_memory_pct: Some(12.0),
            }),
            _ => None,
        };
        Ok(ProducedArtifact {
            bytes: minimal_pdf(&format!("{}-{}", req.unit_id.0, req.piece_id.as_str())),
            warnings: Vec::new(),
            expected_dimensions_px: None,
            temporary_files_active: 2,
            telemetry,
        })
    });

    let runner = BatchRunner::new(RunnerConfig::default());
    let report = runner
        .run_job(&mut store, "job-mem", &mut exec, None, &RunControl::new())
        .unwrap();

    assert_eq!(report.progress.status, JobStatus::Suspended);
    assert_eq!(report.progress.confirmed_units, 2);
    assert_eq!(report.progress.pending_units, 2);
    assert!(report.batch_recycles >= 1);
    assert!(exec.recycles >= 1);
    assert!(report.events.iter().any(|e| matches!(
        e,
        BatchEvent::BatchSizeAdjusted {
            previous_size: 10,
            new_size: 5
        }
    )));
    assert!(
        report
            .events
            .iter()
            .any(|e| matches!(e, BatchEvent::MemoryPressurePaused { .. }))
    );

    // Verify batch size shrink persisted to SQLite.
    let loaded = store.load_job("job-mem").unwrap();
    assert_eq!(loaded.current_batch_size().get(), 5);
    assert_eq!(loaded.unit(UnitId(3)).unwrap().status, UnitStatus::Pending);
    assert!(matches!(
        loaded.unit(UnitId(1)).unwrap().files[0].status,
        FileStatus::Confirmed { .. }
    ));
}

#[test]
fn val03_and_val04_and_sai01_block_invalidated_approval_missing_auth_and_unsupported_format() {
    let dir = TempDir::new("guards");
    let db = dir.path().join("batch.sqlite");
    let out = dir.path().join("out");
    fs::create_dir_all(&out).unwrap();

    // 1. Build approved project.
    let mut catalog = Catalog::empty();
    let sec = catalog.create_section(None, "Clube").unwrap();
    let garment = catalog.create_garment(&sec, "Camisa").unwrap();
    let mut project = ProjectDraft::new("Teste Guardas").confirm().unwrap();
    let csv = SpreadsheetWorkbook::from_csv(
        "lista.csv",
        "Peça;Grupo;Tam;Qtd;Nome;Nº\nCamisa;Padrão;M;1;ANA;09\n",
    )
    .unwrap();
    let rows = project
        .apply_import(&catalog, &csv, None)
        .unwrap()
        .imported_records;
    let rec_id = rows[0].clone();
    let rec = project.record(&rec_id).unwrap();
    let size_key = SizeKey {
        group: rec.group_id.clone().unwrap(),
        size: rec.size_id.clone().unwrap(),
    };
    let art = project.artwork_mut(&garment).unwrap();
    let front = art
        .add_piece("Frente", Origin::ReadyMold, Operation::Personalize)
        .unwrap();
    let session = EditorSession {
        state: SessionState::Connected,
        inspect: true,
        select: true,
        bounds: true,
        clip_to_mold: true,
    };
    let master = MasterSource {
        reference: "front.tdraw".into(),
        fingerprint: "a".repeat(64),
    };
    {
        let p = art.piece_mut(front).unwrap();
        p.bindings.set_master(&session, master.clone()).unwrap();
        p.bindings
            .bind(
                &session,
                size_key,
                BindingRole::Mold,
                EditorObject {
                    page_id: "1".into(),
                    layer_id: "1".into(),
                    object_id: "m1".into(),
                    dimensions: Size::new(500.0, 700.0),
                },
            )
            .unwrap();
    }

    let mut approvals = ApprovalBook::new();
    let rendered = RenderedPieceState::capture(&project, &catalog, &rec_id, front).unwrap();
    approvals
        .approve_piece(
            &project,
            &catalog,
            PreviewEvidence {
                project_id: project.id().clone(),
                record_id: rec_id.clone(),
                piece_id: front,
                rendered_state: rendered,
                adaptation: None,
                master_sha256: master.fingerprint.clone(),
                composition_sha256: "b".repeat(64),
                preview_sha256: "c".repeat(64),
                dpi: 96.0,
                text_decisions: Vec::new(),
            },
        )
        .unwrap();

    let approved = build_approved_queue(
        &project,
        &catalog,
        &approvals,
        std::slice::from_ref(&rec_id),
    )
    .unwrap();
    let queue_items: Vec<_> = approved.iter().map(|a| a.queue_item.clone()).collect();

    let mut store = BatchStore::open(&db).unwrap();
    // 2. Unsupported JPEG format rejected BEFORE running.
    let job_jpeg = BatchJob::plan(
        sample_profile(&out, OutputFormat::Jpeg),
        &[OutputFormat::Jpeg],
        LoadProfile::Economic,
        FailurePolicy::ContinueOnFailure,
        queue_items.clone(),
        &BTreeSet::new(),
    )
    .unwrap();
    store.create_job("job-jpeg", &job_jpeg).unwrap();
    let runner = BatchRunner::new(RunnerConfig::default());
    let mut exec_ok = FakeExecutor::new(|_| panic!("must not run unsupported format"));
    let err = runner
        .run_job(
            &mut store,
            "job-jpeg",
            &mut exec_ok,
            None,
            &RunControl::new(),
        )
        .unwrap_err();
    assert!(matches!(
        err,
        RunnerError::UnsupportedFormat(OutputFormat::Jpeg)
    ));

    // 3. Unauthorized connector rejected before starting.
    let job_pdf = BatchJob::plan(
        sample_profile(&out, OutputFormat::Pdf),
        &[OutputFormat::Pdf],
        LoadProfile::Economic,
        FailurePolicy::ContinueOnFailure,
        queue_items,
        &BTreeSet::new(),
    )
    .unwrap();
    store.create_job("job-pdf", &job_pdf).unwrap();
    let mut exec_unauth = FakeExecutor::new(|_| panic!("must not run unauthorized"));
    exec_unauth.authorized = false;
    let guard_ok = ApprovalGuard::from_approved_queue(&project, &catalog, &approvals, &approved);
    let err = runner
        .run_job(
            &mut store,
            "job-pdf",
            &mut exec_unauth,
            Some(&guard_ok),
            &RunControl::new(),
        )
        .unwrap_err();
    assert!(matches!(err, RunnerError::AuthorizationDenied(_)));

    // 4. Editing the record invalidates ApprovalBook -> runner refuses to start (VAL-03 / H5).
    project
        .set_record_name(&rec_id, Some("CARLA".to_string()))
        .unwrap();
    let guard_stale = ApprovalGuard::from_approved_queue(&project, &catalog, &approvals, &approved);
    let mut exec_never = FakeExecutor::new(|_| panic!("must not run with invalidated approval"));
    let err = runner
        .run_job(
            &mut store,
            "job-pdf",
            &mut exec_never,
            Some(&guard_stale),
            &RunControl::new(),
        )
        .unwrap_err();
    assert!(matches!(err, RunnerError::ApprovalPlanMismatch { .. }));

    // Even if CARLA is re-approved on the same master, the stale job planned for ANA is blocked (H5)!
    let rendered2 = RenderedPieceState::capture(&project, &catalog, &rec_id, front).unwrap();
    approvals
        .approve_piece(
            &project,
            &catalog,
            PreviewEvidence {
                project_id: project.id().clone(),
                record_id: rec_id.clone(),
                piece_id: front,
                rendered_state: rendered2,
                adaptation: None,
                master_sha256: master.fingerprint.clone(),
                composition_sha256: "d".repeat(64),
                preview_sha256: "e".repeat(64),
                dpi: 96.0,
                text_decisions: Vec::new(),
            },
        )
        .unwrap();
    let guard_reapproved =
        ApprovalGuard::from_approved_queue(&project, &catalog, &approvals, &approved);
    let err = runner
        .run_job(
            &mut store,
            "job-pdf",
            &mut exec_never,
            Some(&guard_reapproved),
            &RunControl::new(),
        )
        .unwrap_err();
    assert!(matches!(err, RunnerError::ApprovalPlanMismatch { .. }));

    // Restore ANA name without re-approving -> ApprovalBook catches Invalidated status!
    project
        .set_record_name(&rec_id, Some("ANA".to_string()))
        .unwrap();
    let guard_inv = ApprovalGuard::from_approved_queue(&project, &catalog, &approvals, &approved);
    let err = runner
        .run_job(
            &mut store,
            "job-pdf",
            &mut exec_never,
            Some(&guard_inv),
            &RunControl::new(),
        )
        .unwrap_err();
    assert!(matches!(
        err,
        RunnerError::ApprovalRequired { status, .. }
            if matches!(*status, PieceApprovalStatus::Invalidated { .. })
    ));

    // 5. Structural artifact validator checks all 6 formats rigorously (M4).
    assert!(validate_artifact_bytes(OutputFormat::Pdf, b"", None).is_err());
    assert!(validate_artifact_bytes(OutputFormat::Pdf, b"%PDF-%%EOF", None).is_err());
    assert!(validate_artifact_bytes(OutputFormat::Pdf, &minimal_pdf("ok"), None).is_ok());

    assert!(validate_artifact_bytes(OutputFormat::Svg, b"<svg></svg>", None).is_ok());
    assert!(validate_artifact_bytes(OutputFormat::Svg, b"</svg><svg>", None).is_err());
    assert!(validate_artifact_bytes(OutputFormat::Svg, b"<svg></svg>trailing", None).is_err());
    assert!(validate_artifact_bytes(OutputFormat::Svg, b"<html></html>", None).is_err());

    // Truncated ZIP CDR rejected; valid ZIP EOCD or RIFF CDR accepted.
    assert!(validate_artifact_bytes(OutputFormat::Cdr, b"PK\x03\x04xxxx", None).is_err());
    let mut valid_zip_cdr = b"PK\x03\x04payload".to_vec();
    valid_zip_cdr.extend_from_slice(
        b"PK\x05\x06\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00",
    );
    assert!(validate_artifact_bytes(OutputFormat::Cdr, &valid_zip_cdr, None).is_ok());
    let mut valid_riff_cdr = b"RIFF".to_vec();
    valid_riff_cdr.extend_from_slice(&4u32.to_le_bytes());
    valid_riff_cdr.extend_from_slice(b"CDR9");
    assert!(validate_artifact_bytes(OutputFormat::Cdr, &valid_riff_cdr, None).is_ok());
    assert!(validate_artifact_bytes(OutputFormat::Cdr, b"BAD", None).is_err());

    // TDRAW rejects 1-byte '{' and random "x!", accepts valid JSON/zlib.
    assert!(validate_artifact_bytes(OutputFormat::Tdraw, b"{", None).is_err());
    assert!(validate_artifact_bytes(OutputFormat::Tdraw, b"x!", None).is_err());
    assert!(validate_artifact_bytes(OutputFormat::Tdraw, b"{}", None).is_ok());
    assert!(validate_artifact_bytes(OutputFormat::Tdraw, &[0x78, 0x9C, 0, 0, 0, 0], None).is_ok());

    // PNG chunk walking: rejects missing IDAT / truncated IEND / wrong dimensions.
    let mut valid_png = b"\x89PNG\r\n\x1a\n".to_vec();
    valid_png.extend_from_slice(&13u32.to_be_bytes());
    valid_png.extend_from_slice(b"IHDR");
    valid_png.extend_from_slice(&100u32.to_be_bytes());
    valid_png.extend_from_slice(&200u32.to_be_bytes());
    valid_png.extend_from_slice(&[8, 2, 0, 0, 0]);
    valid_png.extend_from_slice(&[0u8; 4]);
    valid_png.extend_from_slice(&4u32.to_be_bytes());
    valid_png.extend_from_slice(b"IDAT");
    valid_png.extend_from_slice(b"data");
    valid_png.extend_from_slice(&[0u8; 4]);
    valid_png.extend_from_slice(b"\x00\x00\x00\x00IEND\xae\x42\x60\x82");
    assert!(validate_artifact_bytes(OutputFormat::Png, &valid_png, Some((100, 200))).is_ok());
    assert!(validate_artifact_bytes(OutputFormat::Png, &valid_png, Some((99, 200))).is_err());
    assert!(
        validate_artifact_bytes(OutputFormat::Png, &valid_png[..valid_png.len() - 1], None)
            .is_err()
    );

    // JPEG marker walking: rejects empty FF D8 FF D9, enforces SOF0 dimensions.
    assert!(validate_artifact_bytes(OutputFormat::Jpeg, &[0xFF, 0xD8, 0xFF, 0xD9], None).is_err());
    let valid_jpg = vec![
        0xFF, 0xD8, // SOI
        0xFF, 0xC0, 0x00, 0x0B, 0x08, // SOF0
        0x01, 0x2C, // height = 300
        0x01, 0x90, // width = 400
        0x03, 0x01, 0x11, 0x00, // component
        0xFF, 0xD9, // EOI
    ];
    assert!(validate_artifact_bytes(OutputFormat::Jpeg, &valid_jpg, Some((400, 300))).is_ok());
    assert!(validate_artifact_bytes(OutputFormat::Jpeg, &valid_jpg, Some((401, 300))).is_err());

    // Config validation rejects inverted thresholds (L4).
    let bad_cfg = RunnerConfig {
        critical_available_pct: 30.0,
        attention_available_pct: 20.0,
        ..RunnerConfig::default()
    };
    assert!(matches!(
        BatchRunner::new(bad_cfg).run_job(
            &mut store,
            "job-pdf",
            &mut exec_never,
            None,
            &RunControl::new()
        ),
        Err(RunnerError::InvalidConfig(_))
    ));
}

#[test]
fn review_regressions_piece2_pressure_performance_shrink_and_control_before_auth() {
    let dir = TempDir::new("rev-reg");
    let db = dir.path().join("batch.sqlite");
    let out = dir.path().join("out");
    fs::create_dir_all(&out).unwrap();

    // 1. Piece 2 CriticalMemoryPressure rolls back Piece 1 staging and suspends cleanly (H1 + H2).
    let mut store = BatchStore::open(&db).unwrap();
    let job = BatchJob::plan(
        sample_profile(&out, OutputFormat::Pdf),
        &[OutputFormat::Pdf],
        LoadProfile::Performance, // initial_batch_size = 20 (tests H6 shrink too!)
        FailurePolicy::ContinueOnFailure,
        two_piece_items(3),
        &BTreeSet::new(),
    )
    .unwrap();
    store.create_job("p2-pressure", &job).unwrap();

    let mut exec_p2 = FakeExecutor::new(|req| {
        if req.unit_id == UnitId(1) && req.piece_id.as_str() == "costas" {
            return Err(ExecutionError::CriticalMemoryPressure {
                message: "RAM < 15% on piece 2".to_string(),
            });
        }
        Ok(ProducedArtifact {
            bytes: minimal_pdf("p1"),
            warnings: Vec::new(),
            expected_dimensions_px: None,
            temporary_files_active: 1,
            telemetry: None,
        })
    });
    let runner = BatchRunner::new(RunnerConfig::default());
    let rep_p2 = runner
        .run_job(
            &mut store,
            "p2-pressure",
            &mut exec_p2,
            None,
            &RunControl::new(),
        )
        .unwrap();
    assert_eq!(rep_p2.progress.status, JobStatus::Suspended);
    assert_eq!(rep_p2.units[0].status, UnitStatus::Pending);
    let u1_frente = out.join(&rep_p2.units[0].files[0].relative_path);
    assert!(!u1_frente.exists());
    // Single close_session call (L1).
    assert_eq!(exec_p2.closes, 1);

    // 2. Resume under LoadProfile::Performance with piece-1 520 MiB spike + piece-2 normal RAM:
    //    telemetry aggregation catches piece-1 spike and shrinks batch 20 -> 10 (H6 + M7).
    let mut exec_perf = FakeExecutor::new(|req| {
        let telemetry = if req.unit_id == UnitId(1) && req.piece_id.as_str() == "frente" {
            Some(ResourceSample {
                orchestrator_rss_bytes: Some(30 * 1024 * 1024),
                worker_rss_bytes: Some(490 * 1024 * 1024),
                consolidated_rss_bytes: Some(520 * 1024 * 1024),
                available_memory_pct: Some(40.0),
            })
        } else {
            Some(ResourceSample {
                orchestrator_rss_bytes: Some(30 * 1024 * 1024),
                worker_rss_bytes: Some(80 * 1024 * 1024),
                consolidated_rss_bytes: Some(110 * 1024 * 1024),
                available_memory_pct: Some(50.0),
            })
        };
        Ok(ProducedArtifact {
            bytes: minimal_pdf(&format!("{}-{}", req.unit_id.0, req.piece_id.as_str())),
            warnings: Vec::new(),
            expected_dimensions_px: None,
            temporary_files_active: 1,
            telemetry,
        })
    });
    let rep_perf = runner
        .run_job(
            &mut store,
            "p2-pressure",
            &mut exec_perf,
            None,
            &RunControl::new(),
        )
        .unwrap();
    assert_eq!(rep_perf.progress.status, JobStatus::Completed);
    assert_eq!(rep_perf.progress.confirmed_units, 3);
    assert!(rep_perf.events.iter().any(|e| matches!(
        e,
        BatchEvent::BatchSizeAdjusted {
            previous_size: 20,
            new_size: 10
        }
    )));
    assert_eq!(exec_perf.recycles, 1);

    // 3. CancelConfirmed and AbortCancel preserve state WITHOUT spawning/authorizing editor (M6).
    let out_ctrl = dir.path().join("out_ctrl");
    fs::create_dir_all(&out_ctrl).unwrap();
    let job_ctrl = BatchJob::plan(
        sample_profile(&out_ctrl, OutputFormat::Pdf),
        &[OutputFormat::Pdf],
        LoadProfile::Economic,
        FailurePolicy::ContinueOnFailure,
        two_piece_items(1),
        &BTreeSet::new(),
    )
    .unwrap();
    store.create_job("ctrl-no-editor", &job_ctrl).unwrap();
    let mut exec_unauth = FakeExecutor::new(|_| panic!("editor must not be invoked"));
    exec_unauth.authorized = false;
    let ctrl = RunControl::new();
    ctrl.request_pause();
    let rep_paused = runner
        .run_job(&mut store, "ctrl-no-editor", &mut exec_unauth, None, &ctrl)
        .unwrap();
    assert_eq!(rep_paused.progress.status, JobStatus::Paused);

    ctrl.request_cancel();
    let rep_req = runner
        .run_job(&mut store, "ctrl-no-editor", &mut exec_unauth, None, &ctrl)
        .unwrap();
    assert_eq!(rep_req.progress.status, JobStatus::CancelRequested);

    // AbortCancel restores Paused WITHOUT auto-resuming or calling editor!
    ctrl.abort_cancel();
    let rep_aborted = runner
        .run_job(&mut store, "ctrl-no-editor", &mut exec_unauth, None, &ctrl)
        .unwrap();
    assert_eq!(rep_aborted.progress.status, JobStatus::Paused);
    assert_eq!(exec_unauth.calls.len(), 0);
}
