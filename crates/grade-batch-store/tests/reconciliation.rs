use std::collections::BTreeSet;
use std::fs;
use std::num::{NonZeroU64, NonZeroUsize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use grade_batch_store::{BatchStore, StoreError, sha256_hex};
use grade_core::batch::{
    BatchJob, BatchPieceId, CollisionPolicy, FailurePolicy, FileReconciliationAction, FileStatus,
    JobStatus, LoadProfile, NameToken, OutputFormat, OutputOrganization, OutputProfile,
    PieceOutputSpec, QueueItemInput, UnitId, UnitStatus,
};
use grade_core::records::RecordId;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(1);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "grade-batch-store-{}-{}-{}",
            label,
            std::process::id(),
            id
        ));
        if path.exists() {
            let _ = fs::remove_dir_all(&path);
        }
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

fn sample_pieces() -> Vec<PieceOutputSpec> {
    vec![
        PieceOutputSpec {
            piece_id: BatchPieceId::new("frente"),
            piece_name: "Frente".to_string(),
            model_name: "Camisa Raglan".to_string(),
            revision: "rev-1".to_string(),
        },
        PieceOutputSpec {
            piece_id: BatchPieceId::new("costas"),
            piece_name: "Costas".to_string(),
            model_name: "Camisa Raglan".to_string(),
            revision: "rev-1".to_string(),
        },
    ]
}

fn sample_items() -> Vec<QueueItemInput> {
    vec![
        QueueItemInput {
            record_id: RecordId::new("rec-10"),
            quantity: NonZeroU64::new(2).unwrap(),
            garment_name: "Camisa".to_string(),
            variation: Some("Titular".to_string()),
            size: "G".to_string(),
            player_name: Some("JOÃO".to_string()),
            player_number: Some("07".to_string()),
            pieces: sample_pieces(),
        },
        QueueItemInput {
            record_id: RecordId::new("rec-11"),
            quantity: NonZeroU64::new(1).unwrap(),
            garment_name: "Camisa".to_string(),
            variation: Some("Visitante".to_string()),
            size: "M".to_string(),
            player_name: Some("ANA".to_string()),
            player_number: Some("19".to_string()),
            pieces: sample_pieces(),
        },
    ]
}

fn sample_profile(dest: &Path, collision_policy: CollisionPolicy) -> OutputProfile {
    OutputProfile {
        destination_dir: dest.to_string_lossy().into_owned(),
        format: OutputFormat::Jpeg,
        organization: OutputOrganization::BySize,
        name_template: vec![
            NameToken::Size,
            NameToken::Number,
            NameToken::Name,
            NameToken::Piece,
            NameToken::Literal("300dpi|v1".to_string()),
        ],
        separator: "_".to_string(),
        collision_policy,
    }
}

fn plan_job(dest: &Path) -> BatchJob {
    BatchJob::plan(
        sample_profile(dest, CollisionPolicy::GenerateUniqueName),
        &[OutputFormat::Jpeg, OutputFormat::Pdf],
        LoadProfile::Manual {
            units_per_batch: NonZeroUsize::new(2).unwrap(),
        },
        FailurePolicy::ContinueOnFailure,
        sample_items(),
        &BTreeSet::new(),
    )
    .expect("valid batch job")
}

fn complete_unit_with_store(
    store: &mut BatchStore,
    job_id: &str,
    job: &mut BatchJob,
    unit_id: UnitId,
) {
    let pieces = [BatchPieceId::new("frente"), BatchPieceId::new("costas")];
    for piece_id in &pieces {
        let payload = format!("valid-jpeg-{}-{}", unit_id.0, piece_id.as_str()).into_bytes();
        store
            .stage_and_validate_file(job_id, job, unit_id, piece_id, &payload, |bytes| {
                if bytes.starts_with(b"valid-jpeg-") {
                    Ok(())
                } else {
                    Err("invalid image payload".to_string())
                }
            })
            .expect("stage and validate");
        store
            .publish_and_confirm_file(job_id, job, unit_id, piece_id)
            .expect("publish and confirm");
    }
}

#[test]
fn acceptance_j_pause_restart_reconcile_resume_and_confirmed_cancel_never_duplicate_outputs() {
    let dir = TempDir::new("acc-j");
    let db_path = dir.path().join("project.sqlite");
    let out_dir = dir.path().join("exports");
    fs::create_dir_all(&out_dir).unwrap();

    // Session 1: create job, complete unit 1, pause at safe point, persist and close.
    let u1_frente_path;
    let u1_frente_mtime;
    {
        let mut store = BatchStore::open(&db_path).expect("open store");
        let pragmas = store.durability_status().expect("pragmas");
        assert_eq!(pragmas.journal_mode.to_ascii_lowercase(), "wal");
        assert_eq!(pragmas.synchronous, 2); // FULL
        assert_eq!(pragmas.schema_version, 1);

        let mut job = plan_job(&out_dir);
        store.create_job("job-1", &job).expect("create job");
        job.start().unwrap();
        let u1 = job.next_unit().unwrap().unwrap();
        assert_eq!(u1, UnitId(1));
        store.save_job("job-1", &job).unwrap();

        job.request_pause().unwrap();
        assert_eq!(job.status(), JobStatus::PauseRequested);
        store.save_job("job-1", &job).unwrap();

        complete_unit_with_store(&mut store, "job-1", &mut job, u1);
        job.reach_safe_point().unwrap();
        assert_eq!(job.status(), JobStatus::Paused);
        store.save_job("job-1", &job).unwrap();

        u1_frente_path = out_dir.join(&job.unit(u1).unwrap().files[0].relative_path);
        u1_frente_mtime = fs::metadata(&u1_frente_path).unwrap().modified().unwrap();
    }

    // Session 2 (after restart): reconcile keeps unit 1 confirmed untouched, resumes units 2 and 3.
    {
        let mut store = BatchStore::open(&db_path).expect("reopen store");
        let (mut job, report) = store.reconcile_job("job-1").expect("reconcile");
        assert_eq!(report.kept_confirmed_units, 1);
        assert_eq!(report.flagged_for_review_units, 0);
        assert!(report.orphan_staging_files.is_empty());
        assert_eq!(job.status(), JobStatus::Paused);
        assert_eq!(job.unit_status(UnitId(1)), Some(&UnitStatus::Confirmed));
        assert_eq!(job.batch_chunks(), &[vec![UnitId(2), UnitId(3)]]);

        // Confirmed output was neither rewritten nor duplicated.
        assert_eq!(
            fs::metadata(&u1_frente_path).unwrap().modified().unwrap(),
            u1_frente_mtime
        );

        job.resume().unwrap();
        store.save_job("job-1", &job).unwrap();
        while let Some(uid) = job.next_unit().unwrap() {
            assert_ne!(uid, UnitId(1), "confirmed unit must never re-execute");
            store.save_job("job-1", &job).unwrap();
            complete_unit_with_store(&mut store, "job-1", &mut job, uid);
        }
        assert_eq!(job.status(), JobStatus::Completed);
        assert_eq!(job.progress().confirmed_units, 3);
        assert_eq!(job.progress().confirmed_files, 6);
    }

    // Separate cancelled execution: confirmed cancel remains terminal across restart.
    let cancel_out = dir.path().join("exports-cancel");
    fs::create_dir_all(&cancel_out).unwrap();
    {
        let mut store = BatchStore::open(&db_path).unwrap();
        let mut job = plan_job(&cancel_out);
        store.create_job("job-cancel", &job).unwrap();
        job.start().unwrap();
        let u1 = job.next_unit().unwrap().unwrap();
        store.save_job("job-cancel", &job).unwrap();
        complete_unit_with_store(&mut store, "job-cancel", &mut job, u1);
        job.request_cancel().unwrap();
        job.confirm_cancel().unwrap();
        store.save_job("job-cancel", &job).unwrap();
    }
    {
        let mut store = BatchStore::open(&db_path).unwrap();
        let (mut job, report) = store.reconcile_job("job-cancel").unwrap();
        assert_eq!(job.status(), JobStatus::Cancelled);
        assert_eq!(report.kept_confirmed_units, 1);
        assert_eq!(job.next_unit().unwrap(), None);
    }
}

#[test]
fn acceptance_k_crash_windows_between_staging_publish_and_confirmation_recover_or_flag_safely() {
    let dir = TempDir::new("acc-k");
    let db_path = dir.path().join("project.sqlite");
    let frente = BatchPieceId::new("frente");
    let costas = BatchPieceId::new("costas");

    // Window 1: crash after staging+validation of Costas, BEFORE publishing to destination.
    let out1 = dir.path().join("window-1");
    fs::create_dir_all(&out1).unwrap();
    {
        let mut store = BatchStore::open(&db_path).unwrap();
        let mut job = plan_job(&out1);
        store.create_job("win-1", &job).unwrap();
        job.start().unwrap();
        let u1 = job.next_unit().unwrap().unwrap();
        store.save_job("win-1", &job).unwrap();

        // Frente fully confirmed; Costas validated in staging only (crash before publish).
        let p1 = b"valid-frente-1";
        let p2 = b"valid-costas-1";
        store
            .stage_and_validate_file("win-1", &mut job, u1, &frente, p1, |_| Ok(()))
            .unwrap();
        store
            .publish_and_confirm_file("win-1", &mut job, u1, &frente)
            .unwrap();
        store
            .stage_and_validate_file("win-1", &mut job, u1, &costas, p2, |_| Ok(()))
            .unwrap();
        assert_eq!(job.unit_status(u1), Some(&UnitStatus::Validated));
    }
    {
        let mut store = BatchStore::open(&db_path).unwrap();
        let (job, report) = store.reconcile_job("win-1").unwrap();
        assert_eq!(report.recovered_confirmed_units, 1);
        assert_eq!(report.flagged_for_review_units, 0);
        assert!(report.orphan_staging_files.is_empty());
        assert_eq!(job.unit_status(UnitId(1)), Some(&UnitStatus::Confirmed));
        assert_eq!(job.status(), JobStatus::Paused);
        let costas_final = out1.join(&job.unit(UnitId(1)).unwrap().files[1].relative_path);
        assert_eq!(fs::read(&costas_final).unwrap(), b"valid-costas-1");
    }

    // Window 2: crash AFTER writing final Costas to destination, BEFORE SQLite Confirmed commit.
    let out2 = dir.path().join("window-2");
    fs::create_dir_all(&out2).unwrap();
    {
        let mut store = BatchStore::open(&db_path).unwrap();
        let mut job = plan_job(&out2);
        store.create_job("win-2", &job).unwrap();
        job.start().unwrap();
        let u1 = job.next_unit().unwrap().unwrap();
        store.save_job("win-2", &job).unwrap();

        let p1 = b"valid-frente-2";
        let p2 = b"valid-costas-2";
        store
            .stage_and_validate_file("win-2", &mut job, u1, &frente, p1, |_| Ok(()))
            .unwrap();
        store
            .publish_and_confirm_file("win-2", &mut job, u1, &frente)
            .unwrap();
        store
            .stage_and_validate_file("win-2", &mut job, u1, &costas, p2, |_| Ok(()))
            .unwrap();

        // Simulate final file already published to destination before process died prior to SQLite commit.
        let costas_final = out2.join(&job.unit(u1).unwrap().files[1].relative_path);
        fs::create_dir_all(costas_final.parent().unwrap()).unwrap();
        fs::write(&costas_final, p2).unwrap();
    }
    {
        let mut store = BatchStore::open(&db_path).unwrap();
        let (job, report) = store.reconcile_job("win-2").unwrap();
        assert_eq!(report.recovered_confirmed_units, 1);
        assert_eq!(report.flagged_for_review_units, 0);
        assert!(report.orphan_staging_files.is_empty());
        assert_eq!(job.unit_status(UnitId(1)), Some(&UnitStatus::Confirmed));
        let u1_summary = &report.unit_summaries[0];
        assert!(matches!(
            u1_summary.file_actions[1].1,
            FileReconciliationAction::ConfirmExistingFinal { .. }
        ));
    }

    // Window 3: partial/corrupt output at destination for Costas -> unit MUST NOT confirm,
    // flagged NeedsReview, job Suspended; repeated reconcile_job is idempotent (no orphan leak,
    // no duplicate reason prefix); after cleanup, store.reprocess_units ONLY reruns Costas!
    let out3 = dir.path().join("window-3");
    fs::create_dir_all(&out3).unwrap();
    let corrupt_path;
    {
        let mut store = BatchStore::open(&db_path).unwrap();
        let mut job = plan_job(&out3);
        store.create_job("win-3", &job).unwrap();
        job.start().unwrap();
        let u1 = job.next_unit().unwrap().unwrap();
        store.save_job("win-3", &job).unwrap();

        store
            .stage_and_validate_file("win-3", &mut job, u1, &frente, b"ok-frente-3", |_| Ok(()))
            .unwrap();
        store
            .publish_and_confirm_file("win-3", &mut job, u1, &frente)
            .unwrap();
        store
            .stage_and_validate_file("win-3", &mut job, u1, &costas, b"ok-costas-3", |_| Ok(()))
            .unwrap();

        // Plant partial/corrupt final file at destination before confirmation.
        corrupt_path = out3.join(&job.unit(u1).unwrap().files[1].relative_path);
        fs::create_dir_all(corrupt_path.parent().unwrap()).unwrap();
        fs::write(&corrupt_path, b"TRUNCATED").unwrap();
    }
    {
        let mut store = BatchStore::open(&db_path).unwrap();
        let (job_first, report1) = store.reconcile_job("win-3").unwrap();
        assert_eq!(report1.flagged_for_review_units, 1);
        assert!(report1.orphan_staging_files.is_empty());
        assert_eq!(job_first.status(), JobStatus::Suspended);
        let reason_first = match job_first.unit_status(UnitId(1)) {
            Some(UnitStatus::NeedsReview { reason }) => reason.clone(),
            other => panic!("expected NeedsReview, got {other:?}"),
        };

        // Re-running reconcile_job is strictly idempotent: identical reason and zero orphans!
        let (mut job, report2) = store.reconcile_job("win-3").unwrap();
        assert_eq!(report2.flagged_for_review_units, 1);
        assert!(report2.orphan_staging_files.is_empty());
        assert_eq!(
            job.unit_status(UnitId(1)),
            Some(&UnitStatus::NeedsReview {
                reason: reason_first
            })
        );
        // Conflicting partial file was NOT overwritten silently.
        assert_eq!(fs::read(&corrupt_path).unwrap(), b"TRUNCATED");
        // Frente remained Confirmed while Costas kept staging evidence in NeedsReview.
        assert!(matches!(
            job.unit(UnitId(1)).unwrap().files[0].status,
            FileStatus::Confirmed { .. }
        ));
        assert!(
            job.unit(UnitId(1)).unwrap().files[1]
                .status
                .staging_path()
                .is_some()
        );

        // Operator removes corrupt output and selectively reprocesses unit 1 via BatchStore
        // (cleaning obsolete staging evidence and recomputing pending chunks).
        fs::remove_file(&corrupt_path).unwrap();
        assert_eq!(
            store
                .reprocess_units("win-3", &mut job, &[UnitId(1)])
                .unwrap(),
            1
        );
        assert_eq!(job.batch_chunks()[0][0], UnitId(1));
        assert!(matches!(
            job.unit(UnitId(1)).unwrap().files[0].status,
            FileStatus::Confirmed { .. }
        ));
        assert_eq!(
            job.unit(UnitId(1)).unwrap().files[1].status,
            FileStatus::Pending
        );

        job.resume().unwrap();
        let u1 = job.next_unit().unwrap().unwrap();
        assert_eq!(u1, UnitId(1));
        store.save_job("win-3", &job).unwrap();

        // Attempting to re-stage already-confirmed Frente fails BEFORE touching disk!
        assert!(
            store
                .stage_and_validate_file("win-3", &mut job, u1, &frente, b"bad", |_| Ok(()))
                .is_err()
        );

        // Only Costas needs re-export and confirmation!
        store
            .stage_and_validate_file("win-3", &mut job, u1, &costas, b"ok-costas-3-fixed", |_| {
                Ok(())
            })
            .unwrap();
        store
            .publish_and_confirm_file("win-3", &mut job, u1, &costas)
            .unwrap();
        assert_eq!(job.unit_status(u1), Some(&UnitStatus::Confirmed));
        assert_eq!(fs::read(&corrupt_path).unwrap(), b"ok-costas-3-fixed");

        // Final reconcile confirms zero orphan staging files remain after recovery.
        let (after, report3) = store.reconcile_job("win-3").unwrap();
        assert!(report3.orphan_staging_files.is_empty());
        assert_eq!(report3.kept_confirmed_units, 1);
        assert_eq!(report3.flagged_for_review_units, 0);
        assert_eq!(after.unit_status(UnitId(1)), Some(&UnitStatus::Confirmed));
    }
}

#[test]
fn rec02_detects_tampered_or_missing_confirmed_files_unexpected_outputs_and_orphan_staging() {
    let dir = TempDir::new("rec02-anomalies");
    let db_path = dir.path().join("project.sqlite");
    let out_dir = dir.path().join("exports");
    fs::create_dir_all(&out_dir).unwrap();

    let u1_frente;
    let u2_frente;
    {
        let mut store = BatchStore::open(&db_path).unwrap();
        let mut job = plan_job(&out_dir);
        store.create_job("anom", &job).unwrap();
        job.start().unwrap();
        let u1 = job.next_unit().unwrap().unwrap();
        store.save_job("anom", &job).unwrap();
        complete_unit_with_store(&mut store, "anom", &mut job, u1);
        job.request_pause().unwrap();
        job.reach_safe_point().unwrap();
        store.save_job("anom", &job).unwrap();

        u1_frente = out_dir.join(&job.unit(UnitId(1)).unwrap().files[0].relative_path);
        u2_frente = out_dir.join(&job.unit(UnitId(2)).unwrap().files[0].relative_path);

        // 1. Tamper confirmed unit 1 file on disk.
        fs::write(&u1_frente, b"TAMPERED-BYTES").unwrap();
        // 2. Plant unexpected unconfirmed output at destination for pending unit 2.
        fs::create_dir_all(u2_frente.parent().unwrap()).unwrap();
        fs::write(&u2_frente, b"UNEXPECTED-EXISTING").unwrap();
        // 3. Plant an orphan staging file (crash before DB staging record).
        let staging_dir = store.staging_dir_for("anom", &out_dir).unwrap();
        fs::create_dir_all(&staging_dir).unwrap();
        fs::write(staging_dir.join("orphan.tmp"), b"orphan").unwrap();
    }

    let mut store = BatchStore::open(&db_path).unwrap();
    let (job, report) = store.reconcile_job("anom").unwrap();
    assert_eq!(job.status(), JobStatus::Suspended);
    assert_eq!(report.flagged_for_review_units, 2);
    assert_eq!(report.orphan_staging_files, vec!["orphan.tmp".to_string()]);
    assert!(matches!(
        job.unit_status(UnitId(1)),
        Some(UnitStatus::NeedsReview { .. })
    ));
    assert!(matches!(
        job.unit_status(UnitId(2)),
        Some(UnitStatus::NeedsReview { .. })
    ));
    // Neither the tampered file nor the unexpected file was overwritten.
    assert_eq!(fs::read(&u1_frente).unwrap(), b"TAMPERED-BYTES");
    assert_eq!(fs::read(&u2_frente).unwrap(), b"UNEXPECTED-EXISTING");

    // Separate clean job: deleting a genuinely Confirmed file triggers missing-output review.
    let out_missing = dir.path().join("exports-missing");
    fs::create_dir_all(&out_missing).unwrap();
    let mut job_m = plan_job(&out_missing);
    store.create_job("missing-conf", &job_m).unwrap();
    job_m.start().unwrap();
    let u1 = job_m.next_unit().unwrap().unwrap();
    store.save_job("missing-conf", &job_m).unwrap();
    complete_unit_with_store(&mut store, "missing-conf", &mut job_m, u1);
    let confirmed_file = out_missing.join(&job_m.unit(u1).unwrap().files[0].relative_path);
    fs::remove_file(&confirmed_file).unwrap();

    let (job_m2, report_m) = store.reconcile_job("missing-conf").unwrap();
    assert_eq!(job_m2.status(), JobStatus::Suspended);
    assert_eq!(report_m.flagged_for_review_units, 1);
    assert_eq!(job_m2.progress().confirmed_files, 1);
    assert!(matches!(
        &report_m.unit_summaries[0].file_actions[0].1,
        FileReconciliationAction::FlagForReview { reason } if reason.contains("missing")
    ));
}

#[test]
fn rec01_cancelled_job_never_publishes_staged_files_on_reconcile() {
    let dir = TempDir::new("cancel-no-promote");
    let db_path = dir.path().join("project.sqlite");
    let out_dir = dir.path().join("exports");
    fs::create_dir_all(&out_dir).unwrap();

    let frente = BatchPieceId::new("frente");
    let costas = BatchPieceId::new("costas");

    let mut store = BatchStore::open(&db_path).unwrap();
    let mut job = plan_job(&out_dir);
    store.create_job("canc", &job).unwrap();
    job.start().unwrap();
    let u1 = job.next_unit().unwrap().unwrap();
    store.save_job("canc", &job).unwrap();

    // Validate Frente in staging, fail Costas -> unit becomes Failed -> cancel confirmed!
    store
        .stage_and_validate_file("canc", &mut job, u1, &frente, b"staged-frente", |_| Ok(()))
        .unwrap();
    assert!(
        store
            .stage_and_validate_file("canc", &mut job, u1, &costas, b"bad", |_| {
                Err("invalid".to_string())
            })
            .is_err()
    );
    job.request_cancel().unwrap();
    job.confirm_cancel().unwrap();
    store.save_job("canc", &job).unwrap();

    let frente_final = out_dir.join(&job.unit(u1).unwrap().files[0].relative_path);
    assert!(!frente_final.exists());

    // Reconciling a cancelled job MUST NEVER publish Frente to destination.
    let (reconciled, report) = store.reconcile_job("canc").unwrap();
    assert_eq!(reconciled.status(), JobStatus::Cancelled);
    assert_eq!(report.recovered_confirmed_units, 0);
    assert!(!frente_final.exists());
}

#[test]
fn d09_validator_failure_never_confirms_and_hash_helper_is_deterministic() {
    // NIST FIPS 180-4 test vector for "abc".
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );

    let dir = TempDir::new("d09-val");
    let db_path = dir.path().join("project.sqlite");
    let out_dir = dir.path().join("exports");
    fs::create_dir_all(&out_dir).unwrap();

    let mut store = BatchStore::open(&db_path).unwrap();
    let mut job = plan_job(&out_dir);
    store.create_job("val-fail", &job).unwrap();
    job.start().unwrap();
    let u1 = job.next_unit().unwrap().unwrap();
    store.save_job("val-fail", &job).unwrap();

    let frente = BatchPieceId::new("frente");
    let err = store
        .stage_and_validate_file("val-fail", &mut job, u1, &frente, b"bad", |_| {
            Err("dimension mismatch: expected 7113x9629".to_string())
        })
        .unwrap_err();
    assert!(matches!(err, StoreError::ValidationFailed(_)));
    assert!(matches!(job.unit_status(u1), Some(UnitStatus::Failed(_))));
    assert_eq!(job.progress().confirmed_units, 0);

    // Reload from SQLite confirms failure was durably persisted.
    let loaded = store.load_job("val-fail").unwrap();
    assert!(matches!(
        loaded.unit_status(u1),
        Some(UnitStatus::Failed(_))
    ));
}

#[cfg(unix)]
#[test]
fn rec02_rejects_symlink_at_destination_without_following_or_overwriting() {
    use std::os::unix::fs::symlink;

    let dir = TempDir::new("symlink");
    let db_path = dir.path().join("project.sqlite");
    let out_dir = dir.path().join("exports");
    let outside = dir.path().join("outside-secret.txt");
    fs::create_dir_all(&out_dir).unwrap();
    fs::write(&outside, b"DO-NOT-TOUCH").unwrap();

    let mut store = BatchStore::open(&db_path).unwrap();
    let mut job = plan_job(&out_dir);
    store.create_job("sym", &job).unwrap();
    job.start().unwrap();
    let u1 = job.next_unit().unwrap().unwrap();
    store.save_job("sym", &job).unwrap();

    let frente = BatchPieceId::new("frente");
    let final_path = out_dir.join(&job.unit(u1).unwrap().files[0].relative_path);
    fs::create_dir_all(final_path.parent().unwrap()).unwrap();
    symlink(&outside, &final_path).unwrap();

    store
        .stage_and_validate_file("sym", &mut job, u1, &frente, b"valid-bytes", |_| Ok(()))
        .unwrap();
    let err = store
        .publish_and_confirm_file("sym", &mut job, u1, &frente)
        .unwrap_err();
    assert!(matches!(err, StoreError::PathConfinement(_)));
    assert_eq!(fs::read(&outside).unwrap(), b"DO-NOT-TOUCH");
}

#[cfg(unix)]
#[test]
fn rec02_rejects_symlink_on_grade_staging_root_without_creating_outside_dirs() {
    use std::os::unix::fs::symlink;

    let dir = TempDir::new("staging-sym");
    let db_path = dir.path().join("project.sqlite");
    let out_dir = dir.path().join("exports");
    let outside_dir = dir.path().join("outside-target");
    fs::create_dir_all(&out_dir).unwrap();
    fs::create_dir_all(&outside_dir).unwrap();

    // Symlink .grade-staging -> outside_dir before any staging write!
    symlink(&outside_dir, out_dir.join(".grade-staging")).unwrap();

    let mut store = BatchStore::open(&db_path).unwrap();
    let mut job = plan_job(&out_dir);
    store.create_job("st-sym", &job).unwrap();
    job.start().unwrap();
    let u1 = job.next_unit().unwrap().unwrap();
    store.save_job("st-sym", &job).unwrap();

    let frente = BatchPieceId::new("frente");
    let err = store
        .stage_and_validate_file("st-sym", &mut job, u1, &frente, b"bytes", |_| Ok(()))
        .unwrap_err();
    assert!(matches!(err, StoreError::PathConfinement(_)));
    // Must NEVER have created outside_dir/st-sym!
    assert!(!outside_dir.join("st-sym").exists());

    // Even if attacker pre-creates outside_dir/st-sym, reconcile_job rejects .grade-staging symlink!
    fs::create_dir_all(outside_dir.join("st-sym")).unwrap();
    let err = store.reconcile_job("st-sym").unwrap_err();
    assert!(matches!(err, StoreError::PathConfinement(_)));
}

#[test]
fn rec02_incremental_checkpoints_persist_job_unit_and_file_states_and_survive_reopen() {
    let dir = TempDir::new("inc-ckpt");
    let db_path = dir.path().join("project.sqlite");
    let out_dir = dir.path().join("exports");
    fs::create_dir_all(&out_dir).unwrap();

    let frente = BatchPieceId::new("frente");
    let costas = BatchPieceId::new("costas");

    {
        let mut store = BatchStore::open(&db_path).unwrap();
        let mut job = plan_job(&out_dir);
        store.create_job("inc-1", &job).unwrap();

        job.start().unwrap();
        store.checkpoint_job_state("inc-1", &job).unwrap();

        let u1 = job.next_unit().unwrap().unwrap();
        store.checkpoint_unit_state("inc-1", &job, u1).unwrap();

        // Confirm Frente, then mark Costas NeedsReview (PLG-04) via O(1) file checkpoint.
        store
            .stage_and_validate_file("inc-1", &mut job, u1, &frente, b"ok-f", |_| Ok(()))
            .unwrap();
        store
            .publish_and_confirm_file("inc-1", &mut job, u1, &frente)
            .unwrap();

        job.flag_file_for_review(u1, &costas, "worker crashed mid-export".to_string())
            .unwrap();
        store
            .checkpoint_file_state("inc-1", &job, u1, &costas)
            .unwrap();

        job.adjust_batch_size(std::num::NonZeroUsize::new(1).unwrap());
        store.checkpoint_job_state("inc-1", &job).unwrap();
    }

    // Reopen fresh store and verify durability + reconciliation preserves NeedsReview.
    let mut reopened = BatchStore::open(&db_path).unwrap();
    let loaded = reopened.load_job("inc-1").unwrap();
    assert_eq!(loaded.status(), JobStatus::Suspended);
    assert_eq!(loaded.current_batch_size().get(), 1);
    assert!(matches!(
        loaded.unit_status(UnitId(1)),
        Some(UnitStatus::NeedsReview { reason }) if reason.contains("worker crashed")
    ));

    let (reconciled, report) = reopened.reconcile_job("inc-1").unwrap();
    assert_eq!(reconciled.status(), JobStatus::Suspended);
    assert_eq!(report.flagged_for_review_units, 1);
    assert_eq!(reconciled.progress().confirmed_files, 1);
}

#[test]
fn rec03_reconcile_never_promotes_validated_sibling_of_failed_unit() {
    let dir = TempDir::new("sibling-fail");
    let db_path = dir.path().join("project.sqlite");
    let out_dir = dir.path().join("exports");
    fs::create_dir_all(&out_dir).unwrap();

    let frente = BatchPieceId::new("frente");
    let costas = BatchPieceId::new("costas");

    let mut store = BatchStore::open(&db_path).unwrap();
    let mut job = plan_job(&out_dir);
    store.create_job("sib-1", &job).unwrap();
    job.start().unwrap();
    let u1 = job.next_unit().unwrap().unwrap();
    store.checkpoint_unit_state("sib-1", &job, u1).unwrap();

    // Stage & validate Frente, then fail Costas -> unit 1 is Failed while Frente is Validated.
    store
        .stage_and_validate_file("sib-1", &mut job, u1, &frente, b"valid-frente", |_| Ok(()))
        .unwrap();
    assert!(
        store
            .stage_and_validate_file("sib-1", &mut job, u1, &costas, b"bad", |_| {
                Err("invalid".to_string())
            })
            .is_err()
    );
    let frente_final = out_dir.join(&job.unit(u1).unwrap().files[0].relative_path);
    assert!(!frente_final.exists());

    // Reconciling BEFORE reprocess MUST NOT promote Frente of a Failed unit to final output!
    let (reconciled, report) = store.reconcile_job("sib-1").unwrap();
    assert!(!frente_final.exists());
    assert_eq!(report.recovered_confirmed_units, 0);
    assert_eq!(report.kept_failed_units, 1);
    assert!(matches!(
        reconciled.unit_status(u1),
        Some(UnitStatus::Failed(_))
    ));
    assert!(report.orphan_staging_files.is_empty());
}

#[test]
fn rec03_phase_a_crash_and_release_unit_to_pending_never_publish_partial_unit() {
    let dir = TempDir::new("phase-a-atomic");
    let db_path = dir.path().join("project.sqlite");
    let out_dir = dir.path().join("exports");
    fs::create_dir_all(&out_dir).unwrap();

    let frente = BatchPieceId::new("frente");

    // Scenario 1: process crashes after validating Frente while Costas is still Pending.
    let mut store = BatchStore::open(&db_path).unwrap();
    let mut job = plan_job(&out_dir);
    store.create_job("pa-crash", &job).unwrap();
    job.start().unwrap();
    let u1 = job.next_unit().unwrap().unwrap();
    store.checkpoint_unit_state("pa-crash", &job, u1).unwrap();
    store
        .stage_and_validate_file("pa-crash", &mut job, u1, &frente, b"valid-frente", |_| {
            Ok(())
        })
        .unwrap();
    let frente_final = out_dir.join(&job.unit(u1).unwrap().files[0].relative_path);

    let (reconciled, report) = store.reconcile_job("pa-crash").unwrap();
    assert!(!frente_final.exists());
    assert_eq!(report.recovered_confirmed_units, 0);
    assert_eq!(report.reset_to_pending_units, 1);
    assert!(report.orphan_staging_files.is_empty());
    assert_eq!(reconciled.unit_status(u1), Some(&UnitStatus::Pending));

    // Scenario 2: release_unit_to_pending rolls back Phase-A validated Frente and cleans staging.
    let mut job2 = plan_job(&out_dir);
    store.create_job("pa-release", &job2).unwrap();
    job2.start().unwrap();
    let u1_b = job2.next_unit().unwrap().unwrap();
    store
        .checkpoint_unit_state("pa-release", &job2, u1_b)
        .unwrap();
    store
        .stage_and_validate_file("pa-release", &mut job2, u1_b, &frente, b"staged-f", |_| {
            Ok(())
        })
        .unwrap();
    // Guard: checkpoint_unit_state rejects file-bearing statuses (L5).
    assert!(
        store
            .checkpoint_unit_state("pa-release", &job2, u1_b)
            .is_err()
            || matches!(job2.unit_status(u1_b), Some(UnitStatus::InProgress))
    );

    store
        .release_unit_to_pending("pa-release", &mut job2, u1_b)
        .unwrap();
    assert_eq!(job2.unit_status(u1_b), Some(&UnitStatus::Pending));
    let staging_dir = store.staging_dir_for("pa-release", &out_dir).unwrap();
    assert_eq!(fs::read_dir(&staging_dir).unwrap().count(), 0);
    let reloaded = store.load_job("pa-release").unwrap();
    assert_eq!(reloaded.unit_status(u1_b), Some(&UnitStatus::Pending));
}

#[test]
fn open_colocated_rejects_foreign_future_missing_tables_and_symlinks() {
    let dir = TempDir::new("colocated-guards");

    // 1. Non-existent DB fails without creating a file.
    let missing = dir.path().join("does-not-exist.sqlite");
    assert!(BatchStore::open_colocated(&missing).is_err());
    assert!(!missing.exists());

    // 2. Foreign user_version = 0 DB is rejected AND left byte-for-byte untouched.
    let foreign = dir.path().join("foreign.sqlite");
    {
        let conn = rusqlite::Connection::open(&foreign).unwrap();
        conn.execute_batch("CREATE TABLE unrelated (x TEXT);")
            .unwrap();
    }
    let foreign_bytes = fs::read(&foreign).unwrap();
    assert!(matches!(
        BatchStore::open_colocated(&foreign),
        Err(StoreError::CorruptedStore(_))
    ));
    assert_eq!(fs::read(&foreign).unwrap(), foreign_bytes);

    // 3. Future user_version = 99 DB is rejected AND left byte-for-byte untouched.
    let future = dir.path().join("future.sqlite");
    {
        let conn = rusqlite::Connection::open(&future).unwrap();
        conn.execute_batch("PRAGMA user_version = 99; CREATE TABLE batch_jobs (id TEXT);")
            .unwrap();
    }
    let future_bytes = fs::read(&future).unwrap();
    assert!(matches!(
        BatchStore::open_colocated(&future),
        Err(StoreError::CorruptedStore(_))
    ));
    assert_eq!(fs::read(&future).unwrap(), future_bytes);

    // 4. Wrong application_id ("GRDG" global store) is rejected byte-for-byte untouched.
    let wrong_app = dir.path().join("global-like.sqlite");
    {
        let conn = rusqlite::Connection::open(&wrong_app).unwrap();
        conn.execute_batch(
            "PRAGMA application_id = 0x47524447;
             PRAGMA user_version = 1;
             CREATE TABLE batch_jobs (id TEXT);
             CREATE TABLE batch_units (id TEXT);
             CREATE TABLE batch_files (id TEXT);",
        )
        .unwrap();
    }
    let wrong_app_bytes = fs::read(&wrong_app).unwrap();
    assert!(matches!(
        BatchStore::open_colocated(&wrong_app),
        Err(StoreError::CorruptedStore(_))
    ));
    assert_eq!(fs::read(&wrong_app).unwrap(), wrong_app_bytes);

    // 5. Missing required batch_files table is rejected.
    let incomplete = dir.path().join("incomplete.sqlite");
    {
        let conn = rusqlite::Connection::open(&incomplete).unwrap();
        conn.execute_batch(
            "PRAGMA application_id = 0x47524450;
             PRAGMA user_version = 1;
             CREATE TABLE batch_jobs (id TEXT);
             CREATE TABLE batch_units (id TEXT);",
        )
        .unwrap();
    }
    assert!(matches!(
        BatchStore::open_colocated(&incomplete),
        Err(StoreError::CorruptedStore(_))
    ));

    // 6. Valid co-located DB succeeds, and symlink / grandparent / sidecar attacks are blocked.
    let valid = dir.path().join("valid-colocated.sqlite");
    let _s = BatchStore::open(&valid).unwrap();
    drop(_s);
    assert!(BatchStore::open_colocated(&valid).is_ok());

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let link_db = dir.path().join("link-colocated.sqlite");
        symlink(&valid, &link_db).unwrap();
        assert!(matches!(
            BatchStore::open_colocated(&link_db),
            Err(StoreError::PathConfinement(_))
        ));

        let real_sub = dir.path().join("real").join("sub");
        fs::create_dir_all(&real_sub).unwrap();
        let nested_db = real_sub.join("proj.sqlite");
        fs::copy(&valid, &nested_db).unwrap();
        let link_dir = dir.path().join("link-dir");
        symlink(dir.path().join("real"), &link_dir).unwrap();
        assert!(matches!(
            BatchStore::open_colocated(link_dir.join("sub").join("proj.sqlite")),
            Err(StoreError::PathConfinement(_))
        ));

        let with_bad_wal = dir.path().join("bad-wal.sqlite");
        fs::copy(&valid, &with_bad_wal).unwrap();
        let decoy = dir.path().join("decoy.txt");
        fs::write(&decoy, b"decoy").unwrap();
        let mut wal = with_bad_wal.as_os_str().to_os_string();
        wal.push("-wal");
        symlink(&decoy, PathBuf::from(wal)).unwrap();
        assert!(matches!(
            BatchStore::open_colocated(&with_bad_wal),
            Err(StoreError::PathConfinement(_))
        ));
    }

    #[cfg(windows)]
    {
        use std::process::Command;
        let real_sub = dir.path().join("real_win").join("sub");
        fs::create_dir_all(&real_sub).unwrap();
        let nested_db = real_sub.join("proj.sqlite");
        fs::copy(&valid, &nested_db).unwrap();
        let junction = dir.path().join("junc_win");
        let status = Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                junction.to_str().unwrap(),
                dir.path().join("real_win").to_str().unwrap(),
            ])
            .status()
            .expect("invoke mklink /J");
        assert!(status.success());
        assert!(matches!(
            BatchStore::open_colocated(junction.join("sub").join("proj.sqlite")),
            Err(StoreError::PathConfinement(_))
        ));
        let _ = fs::remove_dir(&junction);
    }
}
