use std::collections::BTreeSet;
use std::num::{NonZeroU64, NonZeroUsize};

use grade_core::batch::{
    BatchError, BatchJob, BatchPieceId, CollisionPolicy, FailurePolicy, FailureStage, JobStatus,
    LoadProfile, NameToken, OutputFormat, OutputOrganization, OutputProfile, PieceOutputSpec,
    QueueItemInput, UnitId, UnitStatus,
};
use grade_core::records::RecordId;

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

fn sample_profile(collision_policy: CollisionPolicy) -> OutputProfile {
    OutputProfile {
        destination_dir: "/exports/lote-01".to_string(),
        format: OutputFormat::Jpeg,
        organization: OutputOrganization::BySize,
        name_template: vec![
            NameToken::Size,
            NameToken::Number,
            NameToken::Name,
            NameToken::Piece,
        ],
        separator: "_".to_string(),
        collision_policy,
    }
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

#[test]
fn sai01_and_lot01_expand_queue_separate_units_and_files_and_preserve_leading_zeros() {
    let profile = sample_profile(CollisionPolicy::GenerateUniqueName);
    let supported = [OutputFormat::Pdf, OutputFormat::Jpeg];
    let job = BatchJob::plan(
        profile,
        &supported,
        LoadProfile::Manual {
            units_per_batch: NonZeroUsize::new(2).unwrap(),
        },
        FailurePolicy::ContinueOnFailure,
        sample_items(),
        &BTreeSet::new(),
    )
    .expect("valid plan");

    let progress = job.progress();
    assert_eq!(progress.total_units, 3);
    assert_eq!(progress.total_files, 6);
    assert_eq!(progress.pending_units, 3);
    assert_eq!(progress.confirmed_units, 0);
    assert_eq!(progress.confirmed_files, 0);
    assert_eq!(job.batch_chunks().len(), 2);
    assert_eq!(job.batch_chunks()[0], vec![UnitId(1), UnitId(2)]);
    assert_eq!(job.batch_chunks()[1], vec![UnitId(3)]);

    // Leading zero "07" is preserved and copy 2 gets a deterministic unique suffix.
    let u1 = job.unit(UnitId(1)).unwrap();
    let u2 = job.unit(UnitId(2)).unwrap();
    let u3 = job.unit(UnitId(3)).unwrap();
    assert_eq!(u1.record_id, RecordId::new("rec-10"));
    assert_eq!(u1.copy_index, 1);
    assert_eq!(u2.copy_index, 2);
    assert_eq!(u1.files[0].relative_path, "G/G_07_JOÃO_Frente.jpg");
    assert_eq!(u2.files[0].relative_path, "G/G_07_JOÃO_Frente-2.jpg");
    assert_eq!(u3.files[1].relative_path, "M/M_19_ANA_Costas.jpg");
}

#[test]
fn sai01_rejects_unsupported_format_empty_destination_collisions_and_sanitizes_traversal() {
    let supported = [OutputFormat::Pdf];
    let err = BatchJob::plan(
        sample_profile(CollisionPolicy::BlockForReview),
        &supported,
        LoadProfile::BalancedAuto,
        FailurePolicy::ContinueOnFailure,
        sample_items(),
        &BTreeSet::new(),
    )
    .unwrap_err();
    assert_eq!(err, BatchError::UnsupportedFormat(OutputFormat::Jpeg));

    // Collision with existing file under BlockForReview must block.
    let mut existing = BTreeSet::new();
    existing.insert("M/M_19_ANA_Frente.jpg".to_string());
    let single = vec![sample_items().pop().unwrap()];
    let err = BatchJob::plan(
        sample_profile(CollisionPolicy::BlockForReview),
        &[OutputFormat::Jpeg],
        LoadProfile::BalancedAuto,
        FailurePolicy::ContinueOnFailure,
        single.clone(),
        &existing,
    )
    .unwrap_err();
    assert!(matches!(err, BatchError::PathCollision { .. }));

    // OverwriteWithAuthorization requires a non-empty reason.
    let err = BatchJob::plan(
        sample_profile(CollisionPolicy::OverwriteWithAuthorization {
            reason: "   ".to_string(),
        }),
        &[OutputFormat::Jpeg],
        LoadProfile::BalancedAuto,
        FailurePolicy::ContinueOnFailure,
        single.clone(),
        &existing,
    )
    .unwrap_err();
    assert_eq!(err, BatchError::MissingOverwriteAuthorization);

    // Valid overwrite marks only the colliding pre-existing file as overwrote_existing.
    let job = BatchJob::plan(
        sample_profile(CollisionPolicy::OverwriteWithAuthorization {
            reason: "Reimpressão autorizada pelo operador".to_string(),
        }),
        &[OutputFormat::Jpeg],
        LoadProfile::BalancedAuto,
        FailurePolicy::ContinueOnFailure,
        single,
        &existing,
    )
    .expect("authorized overwrite");
    let u1 = job.unit(UnitId(1)).unwrap();
    assert!(u1.files[0].overwrote_existing);
    assert!(!u1.files[1].overwrote_existing);

    // Internal collision within the same job is still rejected even under OverwriteWithAuthorization.
    let err = BatchJob::plan(
        sample_profile(CollisionPolicy::OverwriteWithAuthorization {
            reason: "Autorizado".to_string(),
        }),
        &[OutputFormat::Jpeg],
        LoadProfile::BalancedAuto,
        FailurePolicy::ContinueOnFailure,
        sample_items(),
        &BTreeSet::new(),
    )
    .unwrap_err();
    assert!(matches!(err, BatchError::PathCollision { .. }));

    // Path traversal characters in user data are sanitized and never escape destination.
    let mut tricky = sample_items().pop().unwrap();
    tricky.player_name = Some("../../etc/passwd".to_string());
    tricky.size = "../GG".to_string();
    let job = BatchJob::plan(
        sample_profile(CollisionPolicy::BlockForReview),
        &[OutputFormat::Jpeg],
        LoadProfile::Economic,
        FailurePolicy::ContinueOnFailure,
        vec![tricky],
        &BTreeSet::new(),
    )
    .expect("sanitized path");
    let path = &job.unit(UnitId(1)).unwrap().files[0].relative_path;
    assert!(!path.contains(".."));
    assert!(!path.starts_with('/'));
}

#[test]
fn rec01_pause_resume_and_confirmed_cancel_respect_safe_points() {
    let mut job = BatchJob::plan(
        sample_profile(CollisionPolicy::GenerateUniqueName),
        &[OutputFormat::Jpeg],
        LoadProfile::BalancedAuto,
        FailurePolicy::ContinueOnFailure,
        sample_items(),
        &BTreeSet::new(),
    )
    .unwrap();

    let frente = BatchPieceId::new("frente");
    let costas = BatchPieceId::new("costas");

    job.start().unwrap();
    assert_eq!(job.status(), JobStatus::Running);

    let u1 = job.next_unit().unwrap().unwrap();
    assert_eq!(u1, UnitId(1));

    // Request pause while unit 1 is in progress -> PauseRequested, no new units started.
    job.request_pause().unwrap();
    assert_eq!(job.status(), JobStatus::PauseRequested);
    assert_eq!(job.next_unit().unwrap(), None);

    // Finish unit 1 completely (both pieces staged -> validated -> confirmed).
    for pid in [&frente, &costas] {
        job.mark_file_staged(u1, pid, format!("/tmp/stage-{}.jpg", pid.as_str()))
            .unwrap();
        job.mark_file_validated(u1, pid, format!("sha256-{}", pid.as_str()))
            .unwrap();
        job.confirm_file(u1, pid).unwrap();
    }
    assert_eq!(job.unit_status(u1), Some(&UnitStatus::Confirmed));

    // Safe point reached -> Paused.
    job.reach_safe_point().unwrap();
    assert_eq!(job.status(), JobStatus::Paused);
    assert_eq!(job.progress().confirmed_units, 1);
    assert_eq!(job.progress().confirmed_files, 2);

    // Request cancel while paused, then abort cancel -> stays Paused.
    job.request_cancel().unwrap();
    assert_eq!(job.status(), JobStatus::CancelRequested);
    job.abort_cancel_request().unwrap();
    assert_eq!(job.status(), JobStatus::Paused);

    // Resume continues from unit 2 without losing unit 1.
    job.resume().unwrap();
    assert_eq!(job.status(), JobStatus::Running);
    let u2 = job.next_unit().unwrap().unwrap();
    assert_eq!(u2, UnitId(2));

    // Cancel requires safe point + explicit confirmation.
    job.request_cancel().unwrap();
    assert_eq!(
        job.confirm_cancel().unwrap_err(),
        BatchError::UnitInProgress(u2)
    );
    for pid in [&frente, &costas] {
        job.mark_file_staged(u2, pid, format!("/tmp/stage-u2-{}.jpg", pid.as_str()))
            .unwrap();
        job.mark_file_validated(u2, pid, format!("sha256-u2-{}", pid.as_str()))
            .unwrap();
        job.confirm_file(u2, pid).unwrap();
    }
    job.confirm_cancel().unwrap();
    assert_eq!(job.status(), JobStatus::Cancelled);
    assert_eq!(job.progress().confirmed_units, 2);
    assert_eq!(job.progress().pending_units, 1);
    assert_eq!(job.next_unit().unwrap(), None);
}

#[test]
fn rec03_multi_piece_partial_failure_never_confirms_unit_and_allows_selective_reprocess() {
    let mut job = BatchJob::plan(
        sample_profile(CollisionPolicy::GenerateUniqueName),
        &[OutputFormat::Jpeg],
        LoadProfile::BalancedAuto,
        FailurePolicy::ContinueOnFailure,
        sample_items(),
        &BTreeSet::new(),
    )
    .unwrap();

    let frente = BatchPieceId::new("frente");
    let costas = BatchPieceId::new("costas");

    job.start().unwrap();
    let u1 = job.next_unit().unwrap().unwrap();

    // Piece 1 succeeds and is confirmed, but Piece 2 fails during staging.
    job.mark_file_staged(u1, &frente, "/tmp/p1.jpg".to_string())
        .unwrap();
    job.mark_file_validated(u1, &frente, "sha-p1".to_string())
        .unwrap();
    job.confirm_file(u1, &frente).unwrap();

    // Unit is NOT confirmed yet because Piece 2 is still pending.
    assert_eq!(job.unit_status(u1), Some(&UnitStatus::InProgress));
    assert_eq!(job.progress().confirmed_units, 0);
    assert_eq!(job.progress().confirmed_files, 1);

    job.fail_file(
        u1,
        &costas,
        FailureStage::ExportStaging,
        "disco cheio no staging".to_string(),
    )
    .unwrap();

    assert!(matches!(job.unit_status(u1), Some(UnitStatus::Failed(_))));
    assert_eq!(job.progress().failed_units, 1);
    assert_eq!(job.progress().confirmed_units, 0);

    // Unit 2 proceeds normally under ContinueOnFailure and is confirmed.
    let u2 = job.next_unit().unwrap().unwrap();
    for pid in [&frente, &costas] {
        job.mark_file_staged(u2, pid, format!("/tmp/u2-{}.jpg", pid.as_str()))
            .unwrap();
        job.mark_file_validated(u2, pid, format!("sha-u2-{}", pid.as_str()))
            .unwrap();
        job.confirm_file(u2, pid).unwrap();
    }
    assert_eq!(job.unit_status(u2), Some(&UnitStatus::Confirmed));

    // Reprocessing a confirmed unit is refused.
    assert_eq!(
        job.reprocess_units(&[u2]).unwrap_err(),
        BatchError::UnitAlreadyConfirmed(u2)
    );

    // Reprocessing failed unit 1 resets it to Pending without touching unit 2.
    let reset = job.reprocess_all_failed().unwrap();
    assert_eq!(reset, 1);
    assert_eq!(job.unit_status(u1), Some(&UnitStatus::Pending));
    assert_eq!(job.unit_status(u2), Some(&UnitStatus::Confirmed));
}

#[test]
fn lot03_suspend_on_failure_and_adaptive_batch_resize_until_completion() {
    let mut job = BatchJob::plan(
        sample_profile(CollisionPolicy::GenerateUniqueName),
        &[OutputFormat::Jpeg],
        LoadProfile::Performance,
        FailurePolicy::SuspendOnFailure,
        sample_items(),
        &BTreeSet::new(),
    )
    .unwrap();

    let frente = BatchPieceId::new("frente");
    let costas = BatchPieceId::new("costas");

    job.start().unwrap();
    let u1 = job.next_unit().unwrap().unwrap();
    job.fail_file(
        u1,
        &frente,
        FailureStage::ValidateArtifact,
        "dimensão divergente".to_string(),
    )
    .unwrap();
    assert_eq!(job.status(), JobStatus::Suspended);
    assert_eq!(job.next_unit().unwrap(), None);

    // Reprocess failed unit, reduce batch size to 1, and resume to completion.
    assert_eq!(job.reprocess_all_failed().unwrap(), 1);
    job.adjust_batch_size(NonZeroUsize::new(1).unwrap());
    assert_eq!(job.batch_chunks().len(), 3);

    job.resume().unwrap();
    while let Some(uid) = job.next_unit().unwrap() {
        for pid in [&frente, &costas] {
            job.mark_file_staged(uid, pid, format!("/tmp/{}-{}.jpg", uid.0, pid.as_str()))
                .unwrap();
            job.mark_file_validated(uid, pid, format!("sha-{}-{}", uid.0, pid.as_str()))
                .unwrap();
            job.confirm_file(uid, pid).unwrap();
        }
    }

    assert_eq!(job.status(), JobStatus::Completed);
    let progress = job.progress();
    assert_eq!(progress.confirmed_units, 3);
    assert_eq!(progress.confirmed_files, 6);
    assert_eq!(progress.failed_units, 0);
}
