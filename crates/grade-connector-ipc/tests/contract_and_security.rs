use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use grade_connector_ipc::{
    BoundsMm, ConnectorError, ConnectorSession, SessionConfig, SessionWorkspace, sha256_hex,
};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempTestDir {
    path: PathBuf,
}

impl TempTestDir {
    fn new(prefix: &str) -> Self {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "grade-ipc-test-{prefix}-{}-{id}",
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

const SAMPLE_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="120mm" height="80mm" viewBox="0 0 120 80"><rect id="mold" x="10" y="20" width="30" height="15" fill="#c02030"/></svg>"##;

#[test]
fn d02_session_workspace_copies_master_verifies_hash_and_preserves_original() {
    let dir = TempTestDir::new("master");
    let master = dir.path().join("master.svg");
    fs::write(&master, SAMPLE_SVG).expect("write master");
    let expected_hash = sha256_hex(SAMPLE_SVG.as_bytes());

    let session_dir;
    {
        let ws = SessionWorkspace::prepare(&master).expect("prepare workspace");
        session_dir = ws.session_dir().to_path_buf();
        assert_eq!(ws.master_revision_sha256(), expected_hash);
        assert_ne!(ws.working_copy_path(), master);
        assert!(ws.working_copy_path().starts_with(ws.session_dir()));
        assert_eq!(
            sha256_hex(&fs::read(ws.working_copy_path()).expect("read copy")),
            expected_hash
        );
        assert!(ws.validate_worker_path(ws.working_copy_path()).is_ok());

        // Direct reference to master or path escaping session directory must be refused.
        assert!(matches!(
            ws.validate_worker_path(&master),
            Err(ConnectorError::MasterSecurityViolation(_))
        ));
        assert!(matches!(
            ws.validate_worker_path(&ws.session_dir().join("..").join("escape.svg")),
            Err(ConnectorError::MasterSecurityViolation(_))
        ));
    }

    assert!(
        !session_dir.exists(),
        "session directory must be cleaned up"
    );
    assert!(master.exists(), "master must never be removed");
    assert_eq!(
        sha256_hex(&fs::read(&master).expect("re-read master")),
        expected_hash
    );
}

#[cfg(unix)]
#[test]
fn d02_rejects_symlink_and_hardlink_masters_and_session_symlinks() {
    use std::os::unix::fs::symlink;

    let dir = TempTestDir::new("links");
    let real = dir.path().join("real.svg");
    fs::write(&real, SAMPLE_SVG).expect("write real");

    let link = dir.path().join("symlink.svg");
    symlink(&real, &link).expect("create symlink");
    assert!(matches!(
        SessionWorkspace::prepare(&link),
        Err(ConnectorError::MasterSecurityViolation(_))
    ));

    let ws = SessionWorkspace::prepare(&real).expect("prepare clean workspace");
    let evil_link = ws.session_dir().join("alias.svg");
    symlink(&real, &evil_link).expect("create symlink in session dir");
    assert!(matches!(
        ws.validate_worker_path(&evil_link),
        Err(ConnectorError::MasterSecurityViolation(_))
    ));

    let hard = dir.path().join("hardlink.svg");
    fs::hard_link(&real, &hard).expect("create hardlink");
    assert!(matches!(
        SessionWorkspace::prepare(&hard),
        Err(ConnectorError::MasterSecurityViolation(_))
    ));
}

#[test]
fn d03_converts_y_up_bounds_to_grade_canonical_y_down_and_rejects_non_finite() {
    // 120x80mm page, TraceDraw Y-up rect at (10, 45)-(40, 60) -> Grade Y-down (10, 20)-(40, 35).
    let b = BoundsMm::from_y_up(80.0, 10.0, 45.0, 40.0, 60.0).expect("valid bounds");
    assert!((b.x_min_mm - 10.0).abs() < 1e-9);
    assert!((b.y_top_mm - 20.0).abs() < 1e-9);
    assert!((b.x_max_mm - 40.0).abs() < 1e-9);
    assert!((b.y_bottom_mm - 35.0).abs() < 1e-9);
    assert!((b.width_mm() - 30.0).abs() < 1e-9);
    assert!((b.height_mm() - 15.0).abs() < 1e-9);

    assert!(BoundsMm::from_y_up(80.0, f64::NAN, 0.0, 10.0, 10.0).is_err());
    assert!(BoundsMm::from_y_up(f64::INFINITY, 0.0, 0.0, 10.0, 10.0).is_err());
    assert!(BoundsMm::from_y_up(80.0, 40.0, 45.0, 10.0, 60.0).is_err());
}

#[test]
fn plg_01_missing_binary_reports_explicit_binary_not_found() {
    let dir = TempTestDir::new("missing-bin");
    let nonexistent = dir.path().join("no-such-connector-binary");
    let config = SessionConfig::new(dir.path().to_path_buf());
    let err = ConnectorSession::connect(&nonexistent, config).unwrap_err();
    assert!(matches!(err, ConnectorError::BinaryNotFound(_)));
}

#[cfg(unix)]
fn write_mock_worker_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let script = dir.join(name);
    fs::write(&script, format!("#!/bin/sh\n{body}\n")).expect("write script");
    let mut perms = fs::metadata(&script).expect("meta").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&script, perms).expect("chmod");
    script
}

#[cfg(unix)]
#[test]
fn plg_04_handles_timeout_invalid_json_id_mismatch_oversized_frame_and_incompatible_contract() {
    use std::time::Duration;

    let dir = TempTestDir::new("faults");

    // 1. Handshake timeout
    let slow = write_mock_worker_script(dir.path(), "slow.sh", "exec sleep 5");
    let mut cfg = SessionConfig::new(dir.path().to_path_buf());
    cfg.handshake_timeout = Duration::from_millis(150);
    assert!(matches!(
        ConnectorSession::connect(&slow, cfg),
        Err(ConnectorError::HandshakeTimeout(_))
    ));

    // 2. Invalid JSON on stdout
    let garbage =
        write_mock_worker_script(dir.path(), "garbage.sh", "read line; printf 'not-json\\n'");
    let cfg = SessionConfig::new(dir.path().to_path_buf());
    assert!(matches!(
        ConnectorSession::connect(&garbage, cfg),
        Err(ConnectorError::InvalidJsonFrame(_))
    ));

    // 3. Mismatched response id
    let bad_id = write_mock_worker_script(
        dir.path(),
        "bad_id.sh",
        "read line; printf '{\"jsonrpc\":\"2.0\",\"id\":999,\"result\":{}}\\n'",
    );
    let cfg = SessionConfig::new(dir.path().to_path_buf());
    assert!(matches!(
        ConnectorSession::connect(&bad_id, cfg),
        Err(ConnectorError::MismatchedResponseId {
            expected: 1,
            actual: 999
        })
    ));

    // 4. Oversized frame
    let big = write_mock_worker_script(dir.path(), "big.sh", "read line; printf '%0*d\\n' 512 0");
    let mut cfg = SessionConfig::new(dir.path().to_path_buf());
    cfg.max_frame_bytes = 128;
    assert!(matches!(
        ConnectorSession::connect(&big, cfg),
        Err(ConnectorError::FrameTooLarge { limit: 128, .. })
    ));

    // 5. Incompatible contract version
    let incompat = write_mock_worker_script(
        dir.path(),
        "incompat.sh",
        "read line; printf '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"session_id\":\"s1\",\"contract_version\":\"99.0.0\",\"connector_name\":\"mock\",\"connector_version\":\"0.1.0\",\"engine_name\":\"mock\",\"engine_version\":\"0.0.1\",\"engine_revision\":\"deadbeef\",\"session_state\":\"connected\",\"capabilities\":[]}}\\n'",
    );
    let cfg = SessionConfig::new(dir.path().to_path_buf());
    assert!(matches!(
        ConnectorSession::connect(&incompat, cfg),
        Err(ConnectorError::IncompatibleContract { .. })
    ));

    // 6. Unexpected EOF (worker exits cleanly without answering)
    let eof = write_mock_worker_script(dir.path(), "eof.sh", "read line; exit 0");
    let cfg = SessionConfig::new(dir.path().to_path_buf());
    assert!(matches!(
        ConnectorSession::connect(&eof, cfg),
        Err(ConnectorError::UnexpectedEof)
    ));
}

#[cfg(unix)]
#[test]
fn plg_01_valid_test_worker_completes_handshake_inspect_and_close_with_stderr_separated() {
    use grade_connector_ipc::{CONTRACT_VERSION, CapabilityStatus, SessionState};

    let dir = TempTestDir::new("ok-worker");
    let master = dir.path().join("master.svg");
    fs::write(&master, SAMPLE_SVG).expect("write master");
    let ws = SessionWorkspace::prepare(&master).expect("prepare");
    let rev = ws.master_revision_sha256().to_string();

    let script_body = format!(
        r#"
printf 'diag: worker boot\n' >&2
read req1
printf '{{"jsonrpc":"2.0","id":1,"result":{{"session_id":"sess-1","contract_version":"{CONTRACT_VERSION}","connector_name":"test-stub","connector_version":"0.1.0","engine_name":"stub","engine_version":"0.0.1","engine_revision":"test","session_state":"connected","capabilities":[{{"name":"inspect_working_copy","status":"verified","note":"test stub"}}]}}}}\n'
read req2
printf '{{"jsonrpc":"2.0","id":2,"result":{{"session_id":"sess-1","revision_sha256":"{rev}","document":{{"title":"copy","format":"svg","pages":[],"warnings":[],"skipped_objects":0,"missing_fonts":[]}}}}}}\n'
read req3
printf '{{"jsonrpc":"2.0","id":3,"result":{{"session_id":"sess-1","closed":true}}}}\n'
"#
    );
    let worker = write_mock_worker_script(dir.path(), "ok_worker.sh", &script_body);
    let cfg = SessionConfig::new(ws.session_dir().to_path_buf());
    let mut session = ConnectorSession::connect(&worker, cfg).expect("connect");

    assert_eq!(session.diagnosis().session_state, SessionState::Connected);
    assert_eq!(
        session.diagnosis().capabilities[0].status,
        CapabilityStatus::Verified
    );

    let unrelated = SessionWorkspace::prepare(&master).expect("independent workspace");
    assert!(matches!(
        session.inspect_working_copy(&unrelated),
        Err(ConnectorError::MasterSecurityViolation(_))
    ));
    let measured = session.inspect_working_copy(&ws).expect("inspect");
    assert_eq!(measured.result.revision_sha256, rev);
    assert!(measured.response_frame_bytes > 0);
    let stderr_deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
    while !session.stderr_diagnostics().contains("diag: worker boot")
        && std::time::Instant::now() < stderr_deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(
        session.stderr_diagnostics().contains("diag: worker boot"),
        "sanitized stderr emitted during session must be visible before close_session, got {:?}",
        session.stderr_diagnostics()
    );

    let (close, final_stderr) = session
        .close_with_diagnostics()
        .expect("close with diagnostics");
    assert!(close.closed);
    assert!(final_stderr.contains("diag: worker boot"));
}

#[test]
fn sanitize_diagnostic_text_handles_unterminated_escapes_bidi_c1_and_idempotent_truncation() {
    use grade_connector_ipc::sanitize_diagnostic_text;

    // Malformed CSI crossing newline must NOT swallow 'F' in FATAL.
    assert_eq!(
        sanitize_diagnostic_text("\x1b[31\nFATAL: crash", 1024),
        "\nFATAL: crash"
    );
    // Unterminated OSC must abort at newline without swallowing subsequent log lines.
    assert_eq!(
        sanitize_diagnostic_text("\x1b]0;unterminated-title\nFATAL: crash", 1024),
        "\nFATAL: crash"
    );
    // Properly terminated CSI, OSC, C1 CSI (\u{009B}), and Unicode Bidi overrides must be stripped.
    assert_eq!(
        sanitize_diagnostic_text(
            "ok\x1b[32m\x1b]0;title\x07\u{009B}31m\u{202E}safe\t\nend",
            1024
        ),
        "oksafe\t\nend"
    );
    // Multi-byte UTF-8 truncation must stay within max_bytes and be strictly idempotent.
    let multibyte = "á".repeat(40);
    for limit in [25usize, 26, 27, 32, 48, 64] {
        let once = sanitize_diagnostic_text(&multibyte, limit);
        assert!(once.len() <= limit, "exceeded limit {limit}: {once:?}");
        let twice = sanitize_diagnostic_text(&once, limit);
        assert_eq!(
            once, twice,
            "sanitizer must be idempotent at limit {limit}: once={once:?}, twice={twice:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn stderr_over_64kib_drains_without_crashing_worker_and_handshake_failure_preserves_stderr() {
    use grade_connector_ipc::CONTRACT_VERSION;

    let dir = TempTestDir::new("verbose-stderr");

    // 1. Worker emits > 80 KiB to stderr (well above 64 KiB cap) and must stay alive for ping + close.
    let noisy_script = format!(
        r#"
i=0
while [ $i -lt 900 ]; do
  printf '0123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890123456789\n' >&2
  i=$((i + 1))
done
read req1
printf '{{"jsonrpc":"2.0","id":1,"result":{{"session_id":"noisy-1","contract_version":"{CONTRACT_VERSION}","connector_name":"stub","connector_version":"0.1.0","engine_name":"stub","engine_version":"0.1.0","engine_revision":"test","session_state":"connected","capabilities":[]}}}}\n'
read req2
printf '{{"jsonrpc":"2.0","id":2,"result":{{"session_id":"noisy-1","seq":1}}}}\n'
read req3
printf '{{"jsonrpc":"2.0","id":3,"result":{{"session_id":"noisy-1","closed":true}}}}\n'
"#
    );
    let noisy_worker = write_mock_worker_script(dir.path(), "noisy_worker.sh", &noisy_script);
    let cfg = SessionConfig::new(dir.path().to_path_buf());
    let mut session = ConnectorSession::connect(&noisy_worker, cfg).expect("connect noisy worker");
    let (pong, _) = session
        .ping(1)
        .expect("ping after >80KiB stderr must succeed");
    assert_eq!(pong.seq, 1);
    let (closed, stderr) = session
        .close_with_diagnostics()
        .expect("close noisy worker");
    assert!(closed.closed);
    assert!(stderr.len() <= 64 * 1024);
    assert!(stderr.contains("[log truncado]"));

    // 2. Startup crash before handshake must preserve captured stderr diagnostics.
    let crash_worker = write_mock_worker_script(
        dir.path(),
        "crash_startup.sh",
        "printf 'startup fatal: missing font config\\n' >&2\nexit 1\n",
    );
    let cfg2 = SessionConfig::new(dir.path().to_path_buf());
    let (err, startup_stderr) =
        ConnectorSession::connect_with_diagnostics(&crash_worker, cfg2).expect_err("must fail");
    assert!(matches!(err, ConnectorError::UnexpectedEof));
    assert!(
        startup_stderr.contains("startup fatal: missing font config"),
        "expected startup stderr to be preserved on handshake failure, got {startup_stderr:?}"
    );
}

#[test]
fn phase2_preview_calibration_and_asymmetric_bleed_are_exact_and_reject_invalid() {
    use grade_connector_ipc::{AsymmetricBleedMm, PreviewCalibration};

    // Asymmetric bleed expands canonical Y-down box outward on each side independently.
    let mold = BoundsMm::new(10.0, 20.0, 40.0, 35.0).expect("valid mold");
    let bleed = AsymmetricBleedMm {
        top_mm: 5.0,
        right_mm: 3.0,
        bottom_mm: 7.0,
        left_mm: 2.0,
    };
    let expanded = mold.expand_bleed(bleed).expect("valid bleed");
    assert!((expanded.x_min_mm - 8.0).abs() < 1e-9);
    assert!((expanded.y_top_mm - 15.0).abs() < 1e-9);
    assert!((expanded.x_max_mm - 43.0).abs() < 1e-9);
    assert!((expanded.y_bottom_mm - 42.0).abs() < 1e-9);

    let negative_bleed = AsymmetricBleedMm {
        top_mm: -1.0,
        ..AsymmetricBleedMm::default()
    };
    assert!(mold.expand_bleed(negative_bleed).is_err());

    // Preview calibration maps canonical mm <-> px exactly for whole-pixel page renders.
    let cal = PreviewCalibration::from_page_render(120.0, 80.0, 454, 303, 96.0).expect("valid cal");
    let (px_x, px_y) = cal.mm_to_px(10.0, 20.0);
    let (back_x, back_y) = cal.px_to_mm(px_x, px_y);
    assert!((back_x - 10.0).abs() < 1e-9);
    assert!((back_y - 20.0).abs() < 1e-9);

    let (x0, y0, x1, y1) = cal.bounds_mm_to_px(mold);
    assert!(x1 > x0 && y1 > y0);
    assert!((x0 - 10.0 * (454.0 / 120.0)).abs() < 1e-9);
    assert!((y0 - 20.0 * (303.0 / 80.0)).abs() < 1e-9);

    assert!(PreviewCalibration::from_page_render(0.0, 80.0, 454, 303, 96.0).is_err());
    assert!(PreviewCalibration::from_page_render(120.0, 80.0, 0, 303, 96.0).is_err());
}

#[test]
fn phase2_atomic_confined_staging_writes_inside_session_and_blocks_escapes() {
    use grade_connector_ipc::{validate_confined_output_path, write_atomic_confined};

    let dir = TempTestDir::new("staging");
    let master = dir.path().join("master.svg");
    fs::write(&master, SAMPLE_SVG).expect("write master");
    let ws = SessionWorkspace::prepare(&master).expect("prepare");

    let out_target = ws.staging_path("export.pdf").expect("staging path");
    let (written_path, digest) =
        write_atomic_confined(ws.session_dir(), &out_target, b"%PDF-1.4\n").expect("write staged");
    assert_eq!(digest, sha256_hex(b"%PDF-1.4\n"));
    assert!(written_path.starts_with(ws.session_dir()));
    assert_eq!(fs::read(&written_path).expect("read staged"), b"%PDF-1.4\n");

    // Reject escape paths and invalid staging filenames.
    assert!(ws.staging_path("../escape.pdf").is_err());
    assert!(ws.staging_path("sub/escape.pdf").is_err());
    assert!(matches!(
        validate_confined_output_path(ws.session_dir(), &dir.path().join("outside.pdf")),
        Err(ConnectorError::MasterSecurityViolation(_))
    ));
    assert!(matches!(
        validate_confined_output_path(
            ws.session_dir(),
            &ws.session_dir().join("..").join("bad.pdf")
        ),
        Err(ConnectorError::MasterSecurityViolation(_))
    ));
}

#[test]
fn phase3_separated_memory_telemetry_never_hides_worker_excess_and_forbids_hard_quotas() {
    use grade_connector_ipc::{
        AdaptiveAction, CONSOLIDATED_ALERT_THRESHOLD_BYTES, LatencyStats, MIB, MemoryPolicy,
        MemoryTelemetrySnapshot, ORCHESTRATOR_IDLE_TARGET_BYTES, ORCHESTRATOR_NORMAL_TARGET_BYTES,
        ProcessMemorySample, sample_process_memory,
    };

    let policy = MemoryPolicy::official_default();
    assert_eq!(policy.orchestrator_idle_target_bytes, 100 * MIB);
    assert_eq!(policy.orchestrator_normal_target_bytes, 300 * MIB);
    assert_eq!(policy.consolidated_alert_threshold_bytes, 500 * MIB);
    assert_eq!(ORCHESTRATOR_IDLE_TARGET_BYTES, 100 * MIB);
    assert_eq!(ORCHESTRATOR_NORMAL_TARGET_BYTES, 300 * MIB);
    assert_eq!(CONSOLIDATED_ALERT_THRESHOLD_BYTES, 500 * MIB);

    // 1. Healthy baseline: orchestrator 30 MiB, worker 60 MiB => 90 MiB consolidated.
    let healthy = MemoryTelemetrySnapshot::from_samples(
        ProcessMemorySample {
            pid: 100,
            rss_bytes: Some(30 * MIB),
            peak_rss_bytes: Some(35 * MIB),
            cpu_time_ms: Some(10),
        },
        ProcessMemorySample {
            pid: 200,
            rss_bytes: Some(60 * MIB),
            peak_rss_bytes: Some(70 * MIB),
            cpu_time_ms: Some(40),
        },
    );
    assert_eq!(healthy.consolidated_rss_bytes, Some(90 * MIB));
    let eval = policy.evaluate(&healthy);
    assert!(!eval.orchestrator_above_idle_target);
    assert!(!eval.orchestrator_above_normal_target);
    assert!(!eval.consolidated_alert_triggered);
    assert_eq!(eval.adaptive_action, AdaptiveAction::KeepDefault);
    assert!(eval.hard_quota_kill_forbidden);

    // 2. Low orchestrator (20 MiB) + heavy worker (490 MiB) => 510 MiB consolidated MUST alert (§4.1).
    let heavy_worker = MemoryTelemetrySnapshot::from_samples(
        ProcessMemorySample {
            pid: 100,
            rss_bytes: Some(20 * MIB),
            peak_rss_bytes: Some(25 * MIB),
            cpu_time_ms: None,
        },
        ProcessMemorySample {
            pid: 200,
            rss_bytes: Some(490 * MIB),
            peak_rss_bytes: Some(520 * MIB),
            cpu_time_ms: None,
        },
    );
    assert_eq!(heavy_worker.consolidated_rss_bytes, Some(510 * MIB));
    let eval_heavy = policy.evaluate(&heavy_worker);
    assert!(!eval_heavy.orchestrator_above_idle_target);
    assert!(eval_heavy.consolidated_alert_triggered);
    assert_eq!(
        eval_heavy.adaptive_action,
        AdaptiveAction::SerializeBatchWork
    );
    assert!(eval_heavy.hard_quota_kill_forbidden);

    // 3. Heavy orchestrator (320 MiB) + worker (200 MiB) => both orchestrator and consolidated flagged.
    let heavy_both = MemoryTelemetrySnapshot::from_samples(
        ProcessMemorySample {
            pid: 100,
            rss_bytes: Some(320 * MIB),
            peak_rss_bytes: Some(330 * MIB),
            cpu_time_ms: None,
        },
        ProcessMemorySample {
            pid: 200,
            rss_bytes: Some(200 * MIB),
            peak_rss_bytes: Some(210 * MIB),
            cpu_time_ms: None,
        },
    );
    let eval_both = policy.evaluate(&heavy_both);
    assert!(eval_both.orchestrator_above_idle_target);
    assert!(eval_both.orchestrator_above_normal_target);
    assert!(eval_both.consolidated_alert_triggered);
    assert_eq!(
        eval_both.adaptive_action,
        AdaptiveAction::PauseAndReconcileAdvised
    );
    assert!(eval_both.hard_quota_kill_forbidden);

    // 4. Real self-process sampling on Linux returns non-zero RSS and peak >= RSS.
    let self_sample = sample_process_memory(std::process::id());
    assert_eq!(self_sample.pid, std::process::id());
    #[cfg(target_os = "linux")]
    {
        let rss = self_sample.rss_bytes.expect("linux proc VmRSS");
        let peak = self_sample.peak_rss_bytes.expect("linux proc VmHWM");
        assert!(rss > 0);
        assert!(peak >= rss);
    }

    // 5. LatencyStats computes exact min, p50, p95, max, mean and returns None on empty input.
    assert!(LatencyStats::from_micros(&[]).is_none());
    let stats = LatencyStats::from_micros(&[100, 200, 300, 400, 500, 600, 700, 800, 900, 1000])
        .expect("10 samples");
    assert_eq!(stats.count, 10);
    assert_eq!(stats.min_us, 100);
    assert_eq!(stats.p50_us, 550);
    assert_eq!(stats.p95_us, 1000);
    assert_eq!(stats.max_us, 1000);
    assert!((stats.mean_us - 550.0).abs() < 1e-9);
}

#[cfg(unix)]
#[test]
fn phase4_suspend_on_lost_mutation_reply_before_or_after_staging() {
    use grade_connector_ipc::CONTRACT_VERSION;
    for (fault, staged) in [
        (
            r#"printf '{"jsonrpc":"2.0","id":2,"result":{"session_id":"other"},"error":{"code":-32111,"message":"ambiguous"}}\n'"#,
            true,
        ),
        (
            r#"printf '{"jsonrpc":"2.0","id":2,"result":{"session_id":"wrong-session","working_copy_path":"%s/pending.tdraw","revision_sha256":"tampered","document":{"title":"copy","format":"tdraw","pages":[]}}}\n' "$2""#,
            true,
        ),
        (
            r#"printf '{"jsonrpc":"2.0","id":2,"result":{"session_id":"sess-1","working_copy_path":"%s/pending.tdraw","revision_sha256":"tampered","document":{"title":"copy","format":"tdraw","pages":[]}}}\n' "$2""#,
            true,
        ),
        ("exit 1", false),
        ("read next", false),
        ("exit 1", true),
        ("read next", true),
        ("echo broken", true),
        ("printf '{'", true),
        ("printf '%2048s\\n' a", true),
    ] {
        let dir = TempTestDir::new("fault-worker");
        let master = dir.path().join("master.svg");
        fs::write(&master, SAMPLE_SVG).unwrap();
        let confirmed = dir.path().join("confirmed.pdf");
        fs::write(&confirmed, b"confirmed").unwrap();
        let ws = SessionWorkspace::prepare(&master).unwrap();
        let out = ws.staging_path("pending.tdraw").unwrap();
        let write = if staged {
            r#"printf pending > "$2/pending.tdraw""#
        } else {
            ":"
        };
        let script = format!(
            r#"
read req
printf '{{"jsonrpc":"2.0","id":1,"result":{{"session_id":"sess-1","contract_version":"{CONTRACT_VERSION}","connector_name":"test-stub","connector_version":"0.1.0","engine_name":"stub","engine_version":"0.0.1","engine_revision":"test","session_state":"connected","capabilities":[]}}}}\n'
read req
{write}
{fault}
"#
        );
        let worker = write_mock_worker_script(dir.path(), "fault.sh", &script);
        let mut cfg = SessionConfig::new(ws.session_dir().to_owned());
        cfg.max_frame_bytes = 1024;
        cfg.request_timeout = std::time::Duration::from_millis(300);
        let mut session = ConnectorSession::connect(&worker, cfg).unwrap();
        let err = session
            .apply_plan(
                &ws,
                ws.working_copy_path(),
                ws.master_revision_sha256(),
                vec![],
                Some(&out),
            )
            .unwrap_err();
        assert!(
            matches!(session.ping(1), Err(ConnectorError::SessionClosed)),
            "{fault}: {err}"
        );
        let ConnectorError::Indeterminate { method, source } = err else {
            panic!("{err}")
        };
        assert_eq!(method, "apply_plan");
        match fault {
            "read next" => assert!(matches!(*source, ConnectorError::RequestTimeout(_))),
            "exit 1" => assert!(matches!(*source, ConnectorError::UnexpectedEof)),
            f if f.contains("wrong-session") => {
                assert!(matches!(*source, ConnectorError::InvalidJsonFrame(_)))
            }
            f if f.contains("tampered") => {
                assert!(matches!(*source, ConnectorError::RevisionMismatch { .. }))
            }
            f if f.contains("2048") => {
                assert!(matches!(*source, ConnectorError::FrameTooLarge { .. }))
            }
            _ => assert!(matches!(*source, ConnectorError::InvalidJsonFrame(_))),
        }
        assert_eq!(out.exists(), staged);
        assert_eq!(fs::read_to_string(&master).unwrap(), SAMPLE_SVG);
        assert_eq!(fs::read(&confirmed).unwrap(), b"confirmed");
    }
}

#[test]
fn phase4_staging_never_reuses_existing_temporary_files() {
    use grade_connector_ipc::write_atomic_confined;

    let dir = TempTestDir::new("occupied");
    // Reserve several names so this test also works alongside parallel staging tests.
    let occupied: Vec<_> = (0..16)
        .map(|seq| {
            let path = dir
                .path()
                .join(format!(".grade-stage-{}-{seq}.tmp", std::process::id()));
            fs::write(&path, "other owner").unwrap();
            path
        })
        .collect();
    let target = dir.path().join("export.pdf");
    write_atomic_confined(dir.path(), &target, b"staged").unwrap();
    assert_eq!(fs::read(target).unwrap(), b"staged");
    for path in occupied {
        assert_eq!(fs::read(path).unwrap(), b"other owner");
    }
}

#[cfg(unix)]
#[test]
fn phase4_refuses_aliases_and_never_removes_replaced_session_root() {
    use std::os::unix::fs::symlink;
    let dir = TempTestDir::new("replacement");
    let master = dir.path().join("master.svg");
    fs::write(&master, SAMPLE_SVG).unwrap();
    let ws = SessionWorkspace::prepare(&master).unwrap();
    let alias = dir.path().join("alias");
    symlink(ws.session_dir(), &alias).unwrap();
    assert!(
        ws.validate_staging_output(&alias.join("output.pdf"))
            .is_err()
    );
    assert!(
        ws.validate_worker_path(&alias.join("working-copy.svg"))
            .is_err()
    );

    let root = ws.session_dir().to_owned();
    fs::rename(&root, dir.path().join("old")).unwrap();
    fs::create_dir(&root).unwrap();
    let marker = root.join("marker");
    fs::write(&marker, "other owner").unwrap();
    let refused = ws
        .validate_staging_output(&root.join("output.pdf"))
        .is_err();
    drop(ws);
    let remaining = fs::read(&marker);
    if remaining.is_ok() {
        fs::remove_file(marker).unwrap();
        fs::remove_dir(root).unwrap();
    }
    assert!(refused);
    assert_eq!(remaining.unwrap(), b"other owner");
}

#[cfg(unix)]
#[test]
fn phase4_headless_worker_gets_only_session_home_cwd_and_temp_dir() {
    let dir = TempTestDir::new("headless");
    let worker = write_mock_worker_script(
        dir.path(),
        "env.sh",
        r#"
read req
if [ "$PWD" = "$2" ] && [ "$HOME" = "$2" ] && [ "$TMPDIR" = "$2" ] && [ -z "$CARGO_MANIFEST_DIR" ]; then
    printf '{"jsonrpc":"2.0","id":1,"error":{"code":-32111,"message":"ok"}}\n'
else
    echo invalid
fi"#,
    );
    let cfg = SessionConfig::new(dir.path().canonicalize().unwrap());
    assert!(matches!(
        ConnectorSession::connect(&worker, cfg),
        Err(ConnectorError::RemoteError { code: -32111, .. })
    ));
}

#[cfg(unix)]
#[test]
fn phase4_handshake_deadline_includes_blocked_stdin() {
    use std::time::{Duration, Instant};
    let dir = TempTestDir::new("blocked");
    let worker = write_mock_worker_script(dir.path(), "blocked.sh", "exec sleep 2");
    let mut cfg = SessionConfig::new(dir.path().to_owned());
    cfg.client_name = "x".repeat(2 * 1024 * 1024);
    cfg.handshake_timeout = Duration::from_millis(100);
    let start = Instant::now();
    assert!(matches!(
        ConnectorSession::connect(&worker, cfg),
        Err(ConnectorError::HandshakeTimeout(_))
    ));
    assert!(start.elapsed() < Duration::from_millis(1500));
}

#[cfg(target_os = "linux")]
#[test]
fn phase4_linux_network_isolation_is_explicit_and_never_falls_back() {
    let dir = TempTestDir::new("network");
    let worker = write_mock_worker_script(
        dir.path(),
        "network.sh",
        r#"
read req
/usr/bin/readlink /proc/self/ns/net > "$2/network"
printf '{"jsonrpc":"2.0","id":1,"error":{"code":-32111,"message":"ok"}}\n'
"#,
    );
    let cfg = SessionConfig::new(dir.path().to_owned()).with_isolated_network();
    let result = ConnectorSession::connect(&worker, cfg);
    let observed = dir.path().join("network");
    match result {
        Err(ConnectorError::RemoteError { code: -32111, .. }) => {
            let parent = fs::read_link("/proc/self/ns/net").unwrap();
            assert_ne!(
                fs::read_to_string(observed).unwrap().trim(),
                parent.to_str().unwrap()
            );
        }
        // Some distros disable user namespaces. In that case the worker must not execute.
        Err(ConnectorError::SpawnFailed(_) | ConnectorError::UnexpectedEof) => {
            assert!(!observed.exists())
        }
        other => panic!("unexpected isolation result: {other:?}"),
    }
}

#[test]
fn phase4_multiblock_copy_preserves_digest_and_permissions() {
    let dir = TempTestDir::new("large-master");
    let master = dir.path().join("master.tdraw");
    let mut bytes = vec![b'x'; 150_000];
    bytes.extend_from_slice(b"tail");
    fs::write(&master, &bytes).unwrap();
    let ws = SessionWorkspace::prepare(&master).unwrap();
    assert_eq!(ws.master_revision_sha256(), sha256_hex(&bytes));
    assert_eq!(fs::read(ws.working_copy_path()).unwrap(), bytes);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for (path, expected) in [(ws.session_dir(), 0o700), (ws.working_copy_path(), 0o600)] {
            assert_eq!(
                fs::metadata(path).unwrap().permissions().mode() & 0o777,
                expected
            );
        }
    }
}
