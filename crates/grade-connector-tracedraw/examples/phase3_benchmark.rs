#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use grade_connector_ipc::{
    ConnectorSession, ExportFormat, ExportRequest, LatencyStats, MIB, MemoryPolicy, ObjectTarget,
    PlanOperation, SessionConfig, SessionWorkspace, TextOverflowPolicy, sha256_hex,
};
use serde_json::{Value, json};
use tracedraw_core::document::{ParagraphStyle, Shape, ShapeKind, TextAlign, TextSpan};
use tracedraw_core::{Color, Command as TdCommand, Document, Engine, Fill, Point, Rect, Size};

struct TempBenchDir {
    path: PathBuf,
}

impl TempBenchDir {
    fn new() -> Result<Self, String> {
        let path = env::temp_dir().join(format!("grade-phase3-bench-{}", std::process::id()));
        fs::create_dir_all(&path).map_err(|e| format!("create bench dir: {e}"))?;
        Ok(Self { path })
    }
}

impl Drop for TempBenchDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn default_worker_path() -> PathBuf {
    let exe_name = if cfg!(windows) {
        "grade-connector-tracedraw.exe"
    } else {
        "grade-connector-tracedraw"
    };
    PathBuf::from("target").join("release").join(exe_name)
}

#[derive(Default)]
struct BatchOptions {
    repeat_text: bool,
    recycle_every: Option<std::num::NonZeroUsize>,
}

impl BatchOptions {
    fn recycle_after(&self, unit: usize, units: usize) -> bool {
        unit < units
            && self
                .recycle_every
                .is_some_and(|n| unit.is_multiple_of(n.get()))
    }
}

fn parse_args() -> Result<(PathBuf, usize, usize, BatchOptions), String> {
    let mut options = BatchOptions::default();
    let mut args = env::args().skip(1);
    let mut worker = default_worker_path();
    let mut reps: usize = 10;
    let mut batch_units: usize = 320;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--worker" => {
                let v = args
                    .next()
                    .ok_or_else(|| "missing value for --worker".to_string())?;
                worker = PathBuf::from(v);
            }
            "--reps" => {
                let v = args
                    .next()
                    .ok_or_else(|| "missing value for --reps".to_string())?;
                reps = v.parse().map_err(|e| format!("invalid --reps: {e}"))?;
            }
            "--repeat-text" => options.repeat_text = true,
            "--recycle-every" => {
                options.recycle_every = Some(
                    args.next()
                        .ok_or("missing --recycle-every interval")?
                        .parse()
                        .map_err(|_| "expected positive --recycle-every interval")?,
                );
            }
            "--batch" => {
                let v = args
                    .next()
                    .ok_or_else(|| "missing value for --batch".to_string())?;
                batch_units = v.parse().map_err(|e| format!("invalid --batch: {e}"))?;
            }
            other => return Err(format!("unrecognized argument: {other}")),
        }
    }
    if reps < 10 {
        return Err("Phase 3 requires --reps >= 10 for p50/p95 validity".to_string());
    }
    Ok((worker, reps, batch_units, options))
}

fn build_garment_fixture(
    path: &Path,
    title: &str,
    width_mm: f64,
    height_mm: f64,
    pattern_count: usize,
) -> Result<(usize, u64), String> {
    let doc = Document::new(title, Size::new(width_mm, height_mm));
    let layer = doc.pages[0].layers[0].id;
    let mut engine = Engine::new(doc);

    let mut commands = Vec::with_capacity(pattern_count + 5);

    let mut mold = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Rect {
            rect: Rect::new(10.0, 10.0, width_mm - 10.0, height_mm - 10.0),
            radius: 2.0,
            corners: None,
        },
    );
    mold.name = Some("mold_front".to_string());
    mold.fill = Fill::Solid(Color::rgb8(24, 64, 140));
    commands.push(TdCommand::AddShape { layer, shape: mold });

    let mut stripe = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Rect {
            rect: Rect::new(5.0, height_mm * 0.35, width_mm - 5.0, height_mm * 0.55),
            radius: 0.0,
            corners: None,
        },
    );
    stripe.name = Some("stripe_bg".to_string());
    stripe.fill = Fill::Solid(Color::rgb8(196, 36, 48));
    commands.push(TdCommand::AddShape {
        layer,
        shape: stripe,
    });

    let mut pattern_children = Vec::with_capacity(pattern_count);
    let cols = ((pattern_count as f64).sqrt().ceil() as usize).max(1);
    let cell_w = (width_mm - 30.0) / (cols as f64);
    let cell_h = (height_mm - 30.0) / (cols as f64);
    for idx in 0..pattern_count {
        let col = (idx % cols) as f64;
        let row = (idx / cols) as f64;
        let x0 = 15.0 + col * cell_w;
        let y0 = 15.0 + row * cell_h;
        let mut cell = Shape::new(
            engine.new_shape_id(),
            ShapeKind::Rect {
                rect: Rect::new(x0, y0, x0 + cell_w * 0.7, y0 + cell_h * 0.7),
                radius: 0.5,
                corners: None,
            },
        );
        let r = ((idx * 37) % 220 + 20) as u8;
        let g = ((idx * 73) % 220 + 20) as u8;
        let b = ((idx * 19) % 220 + 20) as u8;
        cell.fill = Fill::Solid(Color::rgb8(r, g, b));
        pattern_children.push(cell);
    }
    if !pattern_children.is_empty() {
        let mut group = Shape::new(
            engine.new_shape_id(),
            ShapeKind::Group {
                children: pattern_children,
            },
        );
        group.name = Some("pattern_group".to_string());
        commands.push(TdCommand::AddShape {
            layer,
            shape: group,
        });
    }

    let mut name_text = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Text {
            spans: vec![TextSpan::new("ATLETA", "Arial", 20.0)],
            origin: Point::new(width_mm * 0.2, height_mm * 0.65),
            frame: None,
            align: TextAlign::default(),
            para: ParagraphStyle::default(),
            on_path: None,
        },
    );
    name_text.name = Some("player_name".to_string());
    name_text.fill = Fill::Solid(Color::WHITE);
    commands.push(TdCommand::AddShape {
        layer,
        shape: name_text,
    });

    let mut num_text = Shape::new(
        engine.new_shape_id(),
        ShapeKind::Text {
            spans: vec![TextSpan::new("000", "Arial", 32.0)],
            origin: Point::new(width_mm * 0.35, height_mm * 0.35),
            frame: None,
            align: TextAlign::default(),
            para: ParagraphStyle::default(),
            on_path: None,
        },
    );
    num_text.name = Some("player_number".to_string());
    num_text.fill = Fill::Solid(Color::WHITE);
    commands.push(TdCommand::AddShape {
        layer,
        shape: num_text,
    });

    engine
        .run_batch("build_fixture", &commands)
        .map_err(|e| format!("build fixture {title}: {e}"))?;
    tracedraw_io::save_native(engine.document(), path)
        .map_err(|e| format!("save fixture {title}: {e}"))?;

    let bytes = fs::metadata(path)
        .map_err(|e| format!("stat fixture {title}: {e}"))?
        .len();
    let total_objects = pattern_count + if pattern_count > 0 { 5 } else { 4 };
    Ok((total_objects, bytes))
}

fn bytes_to_mib(bytes: Option<u64>) -> Option<f64> {
    bytes.map(|b| ((b as f64 / MIB as f64) * 100.0).round() / 100.0)
}

fn stats_json(samples: &[u64]) -> Value {
    match LatencyStats::from_micros(samples) {
        Some(s) => json!({
            "count": s.count,
            "min_ms": ((s.min_us as f64 / 1000.0) * 1000.0).round() / 1000.0,
            "p50_ms": ((s.p50_us as f64 / 1000.0) * 1000.0).round() / 1000.0,
            "p95_ms": ((s.p95_us as f64 / 1000.0) * 1000.0).round() / 1000.0,
            "max_ms": ((s.max_us as f64 / 1000.0) * 1000.0).round() / 1000.0,
            "mean_ms": ((s.mean_us / 1000.0) * 1000.0).round() / 1000.0,
        }),
        None => Value::Null,
    }
}

fn measure_ipc_ping(worker: &Path, sample_master: &Path) -> Result<Value, String> {
    let ws = SessionWorkspace::prepare(sample_master).map_err(|e| e.to_string())?;
    let mut session =
        ConnectorSession::connect(worker, SessionConfig::new(ws.session_dir().to_path_buf()))
            .map_err(|e| e.to_string())?;

    // Warmup
    let _ = session.ping(0).map_err(|e| e.to_string())?;

    let mut samples_us = Vec::with_capacity(50);
    let mut frame_bytes = 0usize;
    for seq in 1..=50 {
        let t0 = Instant::now();
        let (_pong, bytes) = session.ping(seq).map_err(|e| e.to_string())?;
        samples_us.push(t0.elapsed().as_micros() as u64);
        frame_bytes = bytes;
    }

    let snap = session.sample_memory_telemetry();
    let _ = session.close().map_err(|e| e.to_string())?;

    Ok(json!({
        "reps": 50,
        "response_frame_bytes": frame_bytes,
        "latency": stats_json(&samples_us),
        "idle_orchestrator_rss_mib": bytes_to_mib(snap.orchestrator.rss_bytes),
        "idle_worker_rss_mib": bytes_to_mib(snap.worker.rss_bytes),
        "idle_consolidated_rss_mib": bytes_to_mib(snap.consolidated_rss_bytes),
    }))
}

fn bench_fixture(
    worker: &Path,
    label: &str,
    master_path: &Path,
    object_count: usize,
    file_bytes: u64,
    reps: usize,
) -> Result<Value, String> {
    // 1. Cold runs: fresh worker process per iteration
    let mut cold_connect_us = Vec::with_capacity(reps);
    let mut cold_inspect_us = Vec::with_capacity(reps);
    let mut cold_preview_us = Vec::with_capacity(reps);
    let mut cold_ttfp_us = Vec::with_capacity(reps);

    for i in 0..reps {
        let ws = SessionWorkspace::prepare(master_path).map_err(|e| e.to_string())?;
        let t_total = Instant::now();

        let t0 = Instant::now();
        let mut session =
            ConnectorSession::connect(worker, SessionConfig::new(ws.session_dir().to_path_buf()))
                .map_err(|e| e.to_string())?;
        cold_connect_us.push(t0.elapsed().as_micros() as u64);

        let t1 = Instant::now();
        let _ = session
            .inspect_working_copy(&ws)
            .map_err(|e| e.to_string())?;
        cold_inspect_us.push(t1.elapsed().as_micros() as u64);

        let preview_path = ws
            .staging_path(&format!("cold-preview-{i}.png"))
            .map_err(|e| e.to_string())?;
        let t2 = Instant::now();
        let _ = session
            .render_preview(
                &ws,
                ws.working_copy_path(),
                ws.master_revision_sha256(),
                0,
                96.0,
                &preview_path,
            )
            .map_err(|e| e.to_string())?;
        cold_preview_us.push(t2.elapsed().as_micros() as u64);
        cold_ttfp_us.push(t_total.elapsed().as_micros() as u64);

        let _ = session.close().map_err(|e| e.to_string())?;
    }

    // 2. Warm runs: reuse live worker session (1 warmup + `reps` measured)
    let ws = SessionWorkspace::prepare(master_path).map_err(|e| e.to_string())?;
    let mut session =
        ConnectorSession::connect(worker, SessionConfig::new(ws.session_dir().to_path_buf()))
            .map_err(|e| e.to_string())?;

    let mut warm_inspect_us = Vec::with_capacity(reps);
    let mut warm_plan_us = Vec::with_capacity(reps);
    let mut warm_preview_us = Vec::with_capacity(reps);
    let mut warm_pdf_us = Vec::with_capacity(reps);
    let mut warm_cdr_us = Vec::with_capacity(reps);
    let mut warm_svg_us = Vec::with_capacity(reps);
    let mut warm_png_us = Vec::with_capacity(reps);
    let mut inspect_frame_bytes = 0usize;
    let mut plan_frame_bytes = 0usize;
    let mut preview_frame_bytes = 0usize;
    let mut export_frame_bytes = 0usize;

    for iter in 0..=reps {
        let t_ins = Instant::now();
        let ins = session
            .inspect_working_copy(&ws)
            .map_err(|e| e.to_string())?;
        let d_ins = t_ins.elapsed().as_micros() as u64;

        let state_out = ws
            .staging_path("warm-state.tdraw")
            .map_err(|e| e.to_string())?;
        let t_plan = Instant::now();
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
                        new_text: format!("JOÃO ÁVILA {iter:02}"),
                        overflow_policy: TextOverflowPolicy::ReportOnly,
                    },
                    PlanOperation::SetText {
                        target: ObjectTarget::Name {
                            name: "player_number".to_string(),
                        },
                        new_text: format!("{iter:02}"),
                        overflow_policy: TextOverflowPolicy::ReportOnly,
                    },
                    PlanOperation::ClipToMold {
                        mold: ObjectTarget::Name {
                            name: "mold_front".to_string(),
                        },
                        contents: vec![ObjectTarget::Name {
                            name: "stripe_bg".to_string(),
                        }],
                    },
                ],
                Some(&state_out),
            )
            .map_err(|e| e.to_string())?;
        let d_plan = t_plan.elapsed().as_micros() as u64;

        let edited_path = PathBuf::from(&plan.result.working_copy_path);
        let edited_sha = plan.result.revision_sha256.clone();

        let prev_out = ws
            .staging_path("warm-preview.png")
            .map_err(|e| e.to_string())?;
        let t_prev = Instant::now();
        let prev = session
            .render_preview(&ws, &edited_path, &edited_sha, 0, 96.0, &prev_out)
            .map_err(|e| e.to_string())?;
        let d_prev = t_prev.elapsed().as_micros() as u64;

        let pdf_out = ws.staging_path("warm.pdf").map_err(|e| e.to_string())?;
        let t_pdf = Instant::now();
        let exp_pdf = session
            .export_unit(
                &ws,
                ExportRequest {
                    working_copy_path: edited_path.clone(),
                    expected_revision_sha256: edited_sha.clone(),
                    format: ExportFormat::Pdf,
                    output_path: pdf_out,
                    page_index: 0,
                    dpi: None,
                    cdr_version: None,
                    text_as_curves: false,
                },
            )
            .map_err(|e| e.to_string())?;
        let d_pdf = t_pdf.elapsed().as_micros() as u64;

        let cdr_out = ws.staging_path("warm.cdr").map_err(|e| e.to_string())?;
        let t_cdr = Instant::now();
        let _ = session
            .export_unit(
                &ws,
                ExportRequest {
                    working_copy_path: edited_path.clone(),
                    expected_revision_sha256: edited_sha.clone(),
                    format: ExportFormat::Cdr,
                    output_path: cdr_out,
                    page_index: 0,
                    dpi: None,
                    cdr_version: Some(27),
                    text_as_curves: false,
                },
            )
            .map_err(|e| e.to_string())?;
        let d_cdr = t_cdr.elapsed().as_micros() as u64;

        let svg_out = ws.staging_path("warm.svg").map_err(|e| e.to_string())?;
        let t_svg = Instant::now();
        let _ = session
            .export_unit(
                &ws,
                ExportRequest {
                    working_copy_path: edited_path.clone(),
                    expected_revision_sha256: edited_sha.clone(),
                    format: ExportFormat::Svg,
                    output_path: svg_out,
                    page_index: 0,
                    dpi: None,
                    cdr_version: None,
                    text_as_curves: false,
                },
            )
            .map_err(|e| e.to_string())?;
        let d_svg = t_svg.elapsed().as_micros() as u64;

        let png_out = ws.staging_path("warm-exp.png").map_err(|e| e.to_string())?;
        let t_png = Instant::now();
        let _ = session
            .export_unit(
                &ws,
                ExportRequest {
                    working_copy_path: edited_path,
                    expected_revision_sha256: edited_sha,
                    format: ExportFormat::Png,
                    output_path: png_out,
                    page_index: 0,
                    dpi: Some(96.0),
                    cdr_version: None,
                    text_as_curves: false,
                },
            )
            .map_err(|e| e.to_string())?;
        let d_png = t_png.elapsed().as_micros() as u64;

        if iter > 0 {
            warm_inspect_us.push(d_ins);
            warm_plan_us.push(d_plan);
            warm_preview_us.push(d_prev);
            warm_pdf_us.push(d_pdf);
            warm_cdr_us.push(d_cdr);
            warm_svg_us.push(d_svg);
            warm_png_us.push(d_png);
            inspect_frame_bytes = ins.response_frame_bytes;
            plan_frame_bytes = plan.response_frame_bytes;
            preview_frame_bytes = prev.response_frame_bytes;
            export_frame_bytes = exp_pdf.response_frame_bytes;
        }
    }

    let snap = session.sample_memory_telemetry();
    let eval = MemoryPolicy::official_default().evaluate(&snap);
    let _ = session.close().map_err(|e| e.to_string())?;

    Ok(json!({
        "fixture": label,
        "object_count": object_count,
        "master_file_bytes": file_bytes,
        "reps": reps,
        "cold": {
            "connect_handshake": stats_json(&cold_connect_us),
            "inspect": stats_json(&cold_inspect_us),
            "first_preview": stats_json(&cold_preview_us),
            "time_to_first_preview": stats_json(&cold_ttfp_us),
        },
        "warm": {
            "inspect": stats_json(&warm_inspect_us),
            "apply_plan": stats_json(&warm_plan_us),
            "render_preview_96dpi": stats_json(&warm_preview_us),
            "export_pdf": stats_json(&warm_pdf_us),
            "export_cdr_v27": stats_json(&warm_cdr_us),
            "export_svg": stats_json(&warm_svg_us),
            "export_png_96dpi": stats_json(&warm_png_us),
        },
        "frame_bytes": {
            "inspect": inspect_frame_bytes,
            "apply_plan": plan_frame_bytes,
            "render_preview": preview_frame_bytes,
            "export_unit": export_frame_bytes,
        },
        "memory_mib": {
            "orchestrator_rss": bytes_to_mib(snap.orchestrator.rss_bytes),
            "orchestrator_peak_rss": bytes_to_mib(snap.orchestrator.peak_rss_bytes),
            "worker_rss": bytes_to_mib(snap.worker.rss_bytes),
            "worker_peak_rss": bytes_to_mib(snap.worker.peak_rss_bytes),
            "consolidated_rss": bytes_to_mib(snap.consolidated_rss_bytes),
            "consolidated_peak_rss": bytes_to_mib(snap.consolidated_peak_rss_bytes),
            "consolidated_alert_triggered": eval.consolidated_alert_triggered,
            "adaptive_action": eval.adaptive_action,
        }
    }))
}

fn dir_size_bytes(dir: &Path) -> u64 {
    fs::read_dir(dir)
        .ok()
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|e| e.metadata().ok())
                .map(|m| m.len())
                .sum()
        })
        .unwrap_or(0)
}

fn bench_batch_units(
    worker: &Path,
    master_path: &Path,
    units: usize,
    options: &BatchOptions,
) -> Result<Value, String> {
    let master_sha_before = sha256_hex(&fs::read(master_path).map_err(|e| e.to_string())?);
    let logical_cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);

    let session_dir_copy;
    let total_wall_ms;
    let mut unit_latencies_us = Vec::with_capacity(units);
    let mut checkpoints = Vec::new();
    let mut peak_disk_bytes = 0u64;
    let mut max_worker_rss_bytes = 0u64;
    let mut max_consolidated_rss_bytes = 0u64;
    let mut any_alert_triggered = false;
    let mut previous_cpu_ms = 0u64;
    let mut previous_peak = None;
    let mut recycled = 0;
    let mut cpu_start_ms;
    let cpu_end_ms;
    let final_snap;

    {
        let ws = SessionWorkspace::prepare(master_path).map_err(|e| e.to_string())?;
        session_dir_copy = ws.session_dir().to_path_buf();
        let mut session =
            ConnectorSession::connect(worker, SessionConfig::new(ws.session_dir().to_path_buf()))
                .map_err(|e| e.to_string())?;
        let policy = MemoryPolicy::official_default();

        let start_snap = session.sample_memory_telemetry();
        cpu_start_ms = start_snap.worker.cpu_time_ms.unwrap_or(0);
        let t_batch = Instant::now();

        let state_out = ws
            .staging_path("batch-unit-state.tdraw")
            .map_err(|e| e.to_string())?;
        let pdf_out = ws
            .staging_path("batch-unit-out.pdf")
            .map_err(|e| e.to_string())?;
        let prev_out = ws
            .staging_path("batch-unit-preview.png")
            .map_err(|e| e.to_string())?;

        for unit in 1..=units {
            let text_id = if options.repeat_text { 1 } else { unit };
            let t_u = Instant::now();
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
                            new_text: format!("ATLETA {text_id:03} ÁVILA"),
                            overflow_policy: TextOverflowPolicy::ReportOnly,
                        },
                        PlanOperation::SetText {
                            target: ObjectTarget::Name {
                                name: "player_number".to_string(),
                            },
                            new_text: format!("{text_id:03}"),
                            overflow_policy: TextOverflowPolicy::ReportOnly,
                        },
                    ],
                    Some(&state_out),
                )
                .map_err(|e| format!("batch unit {unit} apply_plan: {e}"))?;

            let edited_path = PathBuf::from(&plan.result.working_copy_path);
            let edited_sha = plan.result.revision_sha256.clone();

            let _ = session
                .export_unit(
                    &ws,
                    ExportRequest {
                        working_copy_path: edited_path.clone(),
                        expected_revision_sha256: edited_sha.clone(),
                        format: ExportFormat::Pdf,
                        output_path: pdf_out.clone(),
                        page_index: 0,
                        dpi: None,
                        cdr_version: None,
                        text_as_curves: false,
                    },
                )
                .map_err(|e| format!("batch unit {unit} export_pdf: {e}"))?;

            if unit % 32 == 0 {
                let _ = session
                    .render_preview(&ws, &edited_path, &edited_sha, 0, 96.0, &prev_out)
                    .map_err(|e| format!("batch unit {unit} preview: {e}"))?;
            }

            unit_latencies_us.push(t_u.elapsed().as_micros() as u64);
            peak_disk_bytes = peak_disk_bytes.max(dir_size_bytes(ws.session_dir()));

            let recycle = options.recycle_after(unit, units);
            if unit == 1 || unit % 50 == 0 || unit == units || recycle {
                let snap = session.sample_memory_telemetry();
                let eval = policy.evaluate(&snap);
                if let Some(w_rss) = snap.worker.rss_bytes {
                    max_worker_rss_bytes = max_worker_rss_bytes.max(w_rss);
                }
                if let Some(c_rss) = snap.consolidated_rss_bytes {
                    max_consolidated_rss_bytes = max_consolidated_rss_bytes.max(c_rss);
                }
                if eval.consolidated_alert_triggered {
                    any_alert_triggered = true;
                }
                checkpoints.push(json!({
                    "unit": unit,
                    "worker_generation": recycled,
                    "orchestrator_rss_mib": bytes_to_mib(snap.orchestrator.rss_bytes),
                    "worker_rss_mib": bytes_to_mib(snap.worker.rss_bytes),
                    "worker_peak_rss_mib": bytes_to_mib(snap.worker.peak_rss_bytes),
                    "consolidated_rss_mib": bytes_to_mib(snap.consolidated_rss_bytes),
                    "adaptive_action": eval.adaptive_action,
                }));
                if recycle {
                    // Only after every requested artifact for this unit was verified.
                    previous_cpu_ms += snap
                        .worker
                        .cpu_time_ms
                        .unwrap_or(0)
                        .saturating_sub(cpu_start_ms);
                    previous_peak = previous_peak.max(snap.worker.peak_rss_bytes);
                    let id = session.diagnosis().session_id.clone();
                    let closed = session.close().map_err(|e| e.to_string())?;
                    if !closed.closed || closed.session_id != id {
                        return Err("unconfirmed worker close at batch boundary".into());
                    }
                    session = ConnectorSession::connect(
                        worker,
                        SessionConfig::new(ws.session_dir().to_owned()),
                    )
                    .map_err(|e| e.to_string())?;
                    cpu_start_ms = session
                        .sample_memory_telemetry()
                        .worker
                        .cpu_time_ms
                        .unwrap_or(0);
                    recycled += 1;
                }
            }
        }

        total_wall_ms = t_batch.elapsed().as_secs_f64() * 1000.0;
        final_snap = session.sample_memory_telemetry();
        cpu_end_ms = final_snap.worker.cpu_time_ms.unwrap_or(0);
        let _ = session.close().map_err(|e| e.to_string())?;
    }

    let session_cleaned = !session_dir_copy.exists();
    let master_sha_after = sha256_hex(&fs::read(master_path).map_err(|e| e.to_string())?);
    let worker_cpu_delta_ms = previous_cpu_ms + cpu_end_ms.saturating_sub(cpu_start_ms);
    let cpu_normalized_pct = if total_wall_ms > 0.0 {
        let pct = (worker_cpu_delta_ms as f64 / (total_wall_ms * logical_cores as f64)) * 100.0;
        Some((pct * 100.0).round() / 100.0)
    } else {
        None
    };

    Ok(json!({
        "units": units,
        "repeat_text": options.repeat_text,
        "recycle_every": options.recycle_every,
        "recycled_workers": recycled,
        "max_worker_peak_rss_mib": bytes_to_mib(previous_peak.max(final_snap.worker.peak_rss_bytes)),
        "logical_cores": logical_cores,
        "total_wall_secs": ((total_wall_ms / 1000.0) * 100.0).round() / 100.0,
        "throughput_units_per_sec": (((units as f64) / (total_wall_ms / 1000.0)) * 100.0).round() / 100.0,
        "per_unit_latency": stats_json(&unit_latencies_us),
        "worker_cpu_ms": worker_cpu_delta_ms,
        "worker_cpu_normalized_pct": cpu_normalized_pct,
        "peak_session_disk_kib": ((peak_disk_bytes as f64 / 1024.0) * 100.0).round() / 100.0,
        "max_worker_rss_mib": bytes_to_mib(Some(max_worker_rss_bytes)),
        "max_consolidated_rss_mib": bytes_to_mib(Some(max_consolidated_rss_bytes)),
        "final_worker_peak_rss_mib": bytes_to_mib(final_snap.worker.peak_rss_bytes),
        "consolidated_alert_ever_triggered": any_alert_triggered,
        "session_dir_cleaned_on_drop": session_cleaned,
        "master_sha256_intact": master_sha_before == master_sha_after,
        "telemetry_checkpoints": checkpoints,
    }))
}

fn run() -> Result<(), String> {
    let (worker, reps, batch_units, options) = parse_args()?;
    if !worker.is_file() {
        return Err(format!(
            "worker binary not found at {}; build release binary first",
            worker.display()
        ));
    }
    let worker_bin_bytes = fs::metadata(&worker)
        .map_err(|e| format!("stat worker: {e}"))?
        .len();

    let dir = TempBenchDir::new()?;
    let small_path = dir.path.join("small.tdraw");
    let medium_path = dir.path.join("medium.tdraw");
    let large_path = dir.path.join("large.tdraw");

    let (small_n, small_b) = build_garment_fixture(&small_path, "Small Kit", 120.0, 80.0, 2)?;
    let (med_n, med_b) = build_garment_fixture(&medium_path, "Medium Kit", 300.0, 200.0, 45)?;
    let (large_n, large_b) = build_garment_fixture(&large_path, "Large Kit", 600.0, 400.0, 245)?;

    let ping = measure_ipc_ping(&worker, &small_path)?;
    let small = bench_fixture(&worker, "small", &small_path, small_n, small_b, reps)?;
    let medium = bench_fixture(&worker, "medium", &medium_path, med_n, med_b, reps)?;
    let large = bench_fixture(&worker, "large", &large_path, large_n, large_b, reps)?;
    let batch = bench_batch_units(&worker, &medium_path, batch_units, &options)?;

    let output = json!({
        "worker_binary_path": worker.to_string_lossy(),
        "worker_binary_mib": ((worker_bin_bytes as f64 / MIB as f64) * 100.0).round() / 100.0,
        "ipc_ping_transport": ping,
        "fixtures": [small, medium, large],
        "batch_300_plus": batch,
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&output).map_err(|e| e.to_string())?
    );
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("phase3_benchmark: {msg}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recycle_only_between_complete_segments_with_more_work_pending() {
        let options = BatchOptions {
            recycle_every: std::num::NonZeroUsize::new(400),
            ..Default::default()
        };
        let boundaries = |n| {
            (1..=n)
                .filter(|&i| options.recycle_after(i, n))
                .collect::<Vec<_>>()
        };
        assert!(boundaries(400).is_empty());
        assert_eq!(boundaries(401), [400]);
        assert_eq!(boundaries(3200), [400, 800, 1200, 1600, 2000, 2400, 2800]);
        assert!(!BatchOptions::default().recycle_after(400, 3200));
    }
}
