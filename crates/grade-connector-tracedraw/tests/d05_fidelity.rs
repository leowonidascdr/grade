use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use grade_connector_ipc::{
    ConnectorSession, ExportFormat, ExportRequest, SessionConfig, SessionWorkspace, sha256_hex,
};
use grade_connector_tracedraw::{
    Adaptation, PreviewError, PreviewOptions,
    fidelity::{
        compare_rgba_images, evaluate_tracedraw_vs_reference, export_with_fidelity,
        inspect_document_fidelity, verify_exported_icc_preservation,
    },
    render_piece_with_options,
};
use grade_core::{
    art::{Layout, Operation, Origin, SizeKey},
    bindings::{BindingRole, EditorObject, EditorSession, MasterSource, SessionState},
    catalog::Catalog,
    elements::ElementRule,
    fidelity::{
        ColorConversionPolicy, ColorConversionRequest, ColorModel, CrossEditorEquivalence,
        EditorReferenceEvidence, EffectSupport, EquivalenceUnverifiedReason, FidelityFindingCode,
        FidelitySeverity, FidelityStatus, VisualTolerancePolicy,
    },
    geometry::{Align, Insets, Point as PhysicalPoint, Size as PhysicalSize},
    import::SpreadsheetWorkbook,
    project::ProjectDraft,
};
use tracedraw_core::document::{
    BitmapEffect, DocumentProfile, RasterFx, Shadow, Shape, ShapeKind, TDRAW_FORMAT_VERSION,
};
use tracedraw_core::live::{Effect, Lens, MergeMode};
use tracedraw_core::{Color, Document, Fill, Rect, Size};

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
        let path =
            std::env::temp_dir().join(format!("grade-d05-{prefix}-{}-{seq}", std::process::id()));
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

/// Builds a valid ICC v2 CMYK LUT8 (`mft1`) profile that maps CMYK to a distinctly tinted PCS
/// so ICC activation vs. built-in press fallback is unambiguously observable in rendered pixels.
fn synthetic_distinct_cmyk_icc() -> Vec<u8> {
    let mut profile = vec![0u8; 128];
    // Profile version 2.1.0.0
    profile[8] = 2;
    profile[9] = 0x10;
    // Class: output ("prtr"), ColorSpace: "CMYK", PCS: "XYZ "
    profile[12..16].copy_from_slice(b"prtr");
    profile[16..20].copy_from_slice(b"CMYK");
    profile[20..24].copy_from_slice(b"XYZ ");
    // Signature: "acsp"
    profile[36..40].copy_from_slice(b"acsp");
    // PCS illuminant D50 (0.9642, 1.0, 0.8249) in s15Fixed16
    let s15f16 = |v: f64| ((v * 65536.0).round() as i32).to_be_bytes();
    profile[68..72].copy_from_slice(&s15f16(0.9642));
    profile[72..76].copy_from_slice(&s15f16(1.0));
    profile[76..80].copy_from_slice(&s15f16(0.8249));

    // Tag 1: "desc" (ASCII description)
    let desc_name = b"Grade Synthetic CMYK Press\0";
    let mut desc_tag = Vec::new();
    desc_tag.extend_from_slice(b"desc");
    desc_tag.extend_from_slice(&0u32.to_be_bytes());
    desc_tag.extend_from_slice(&(desc_name.len() as u32).to_be_bytes());
    desc_tag.extend_from_slice(desc_name);
    desc_tag.extend_from_slice(&[0u8; 78]); // minimal trailing fields
    while !desc_tag.len().is_multiple_of(4) {
        desc_tag.push(0);
    }

    // Tag 2: "A2B1" (RelativeColorimetric CMYK -> XYZ) using lut8Type ("mft1"), 2x2x2x2 grid.
    // Deliberately maps every CMYK input to bright warm orange XYZ so it diverges unmistakably
    // from TraceDraw's built-in press model for cyan-heavy CMYK(0.9, 0.1, 0.0, 0.0).
    let mut a2b1 = Vec::new();
    a2b1.extend_from_slice(b"mft1");
    a2b1.extend_from_slice(&0u32.to_be_bytes()); // reserved
    a2b1.push(4); // input channels (CMYK)
    a2b1.push(3); // output channels (XYZ)
    a2b1.push(2); // CLUT grid points per dimension (2^4 = 16 entries)
    a2b1.push(0); // padding
    // 3x3 identity matrix (9 * s15Fixed16)
    let mat = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
    for v in mat {
        a2b1.extend_from_slice(&s15f16(v));
    }
    // 4 input tables (256 bytes each, identity)
    for _ in 0..4 {
        for i in 0u8..=255 {
            a2b1.push(i);
        }
    }
    // CLUT: 16 entries * 3 bytes (XYZ encoded as u8 -> 0..~2.0 in lut8: v/255 * (65535/32768))
    // Approximate warm orange XYZ ~(0.52, 0.35, 0.06) -> encoded bytes ~(66, 45, 8)
    for _ in 0..16 {
        a2b1.extend_from_slice(&[66, 45, 8]);
    }
    // 3 output tables (256 bytes each, identity)
    for _ in 0..3 {
        for i in 0u8..=255 {
            a2b1.push(i);
        }
    }
    while !a2b1.len().is_multiple_of(4) {
        a2b1.push(0);
    }

    // Tag table: 2 tags
    let tag_count = 2u32;
    let header_and_table = 128 + 4 + (tag_count as usize) * 12;
    let desc_off = header_and_table as u32;
    let a2b1_off = desc_off + desc_tag.len() as u32;

    profile.extend_from_slice(&tag_count.to_be_bytes());
    // desc entry
    profile.extend_from_slice(b"desc");
    profile.extend_from_slice(&desc_off.to_be_bytes());
    profile.extend_from_slice(&(desc_tag.len() as u32).to_be_bytes());
    // A2B1 entry
    profile.extend_from_slice(b"A2B1");
    profile.extend_from_slice(&a2b1_off.to_be_bytes());
    profile.extend_from_slice(&(a2b1.len() as u32).to_be_bytes());

    profile.extend_from_slice(&desc_tag);
    profile.extend_from_slice(&a2b1);

    let total_len = profile.len() as u32;
    profile[0..4].copy_from_slice(&total_len.to_be_bytes());

    // Sanity check: TraceDraw's ICC parser must accept this synthetic CMYK profile.
    let parsed = tracedraw_core::icc::Profile::parse(&profile).expect("parse synthetic CMYK ICC");
    assert_eq!(parsed.color_space(), tracedraw_core::icc::ColorSpace::Cmyk);
    profile
}

fn write_tdraw(doc: &Document, path: &Path) {
    let mut bytes = Vec::new();
    doc.write_tdraw_version(&mut bytes, TDRAW_FORMAT_VERSION)
        .expect("encode tdraw");
    fs::write(path, bytes).expect("write tdraw");
}

fn cmyk_doc(title: &str, profile: Option<DocumentProfile>) -> Document {
    let mut doc = Document::new(title, Size::new(100.0, 100.0));
    doc.cmyk_profile = profile;
    let id = doc.ids_mut().shape();
    let mut rect = Shape::new(
        id,
        ShapeKind::Rect {
            rect: Rect::new(10.0, 10.0, 90.0, 90.0),
            radius: 0.0,
            corners: None,
        },
    );
    rect.name = Some("bg".into());
    rect.fill = Fill::Solid(Color::Cmyk {
        c: 0.9,
        m: 0.1,
        y: 0.0,
        k: 0.0,
    });
    doc.pages[0].layers[0].shapes.push(rect);
    doc
}

fn center_rgb(png_bytes: &[u8]) -> [u8; 3] {
    let pixmap = tiny_skia::Pixmap::decode_png(png_bytes).expect("decode png");
    let px = pixmap
        .pixel(pixmap.width() / 2, pixmap.height() / 2)
        .expect("center pixel");
    [px.red(), px.green(), px.blue()]
}

#[test]
fn d05_worker_clears_cmyk_icc_state_between_documents_in_same_session() {
    let dir = TempTestDir::new("icc-isolation");
    let icc_bytes = synthetic_distinct_cmyk_icc();
    let doc_with_icc = cmyk_doc(
        "with-icc",
        Some(DocumentProfile::new(
            "Grade Synthetic CMYK Press",
            icc_bytes,
        )),
    );
    let doc_plain = cmyk_doc("plain-cmyk", None);

    let path_icc = dir.path().join("with_icc.tdraw");
    let path_plain = dir.path().join("plain.tdraw");
    write_tdraw(&doc_with_icc, &path_icc);
    write_tdraw(&doc_plain, &path_plain);

    // 1. Reference render of doc_plain in a completely clean worker process.
    let ws_clean = SessionWorkspace::prepare(&path_plain).expect("ws clean");
    let mut s_clean = ConnectorSession::connect(
        lab_worker(),
        SessionConfig::new(ws_clean.session_dir().to_path_buf()),
    )
    .expect("connect clean");
    let out_clean = ws_clean.staging_path("clean.png").expect("staging clean");
    let r_clean = s_clean
        .render_preview(
            &ws_clean,
            ws_clean.working_copy_path(),
            ws_clean.master_revision_sha256(),
            0,
            25.4,
            &out_clean,
        )
        .expect("render clean");
    let rgb_plain_clean = center_rgb(&fs::read(&r_clean.result.output_path).expect("read clean"));
    s_clean.close().expect("close clean");

    // 2. Render doc_with_icc followed by doc_plain inside the SAME worker session.
    let ws_shared = SessionWorkspace::prepare(&path_icc).expect("ws shared");
    let plain_in_session = ws_shared
        .staging_path("plain-copy.tdraw")
        .expect("plain path");
    let plain_bytes = fs::read(&path_plain).expect("read plain bytes");
    let plain_sha = sha256_hex(&plain_bytes);
    fs::write(&plain_in_session, &plain_bytes).expect("copy plain to session");

    let mut s_shared = ConnectorSession::connect(
        lab_worker(),
        SessionConfig::new(ws_shared.session_dir().to_path_buf()),
    )
    .expect("connect shared");

    let out_a = ws_shared.staging_path("a.png").expect("out a");
    let r_a = s_shared
        .render_preview(
            &ws_shared,
            ws_shared.working_copy_path(),
            ws_shared.master_revision_sha256(),
            0,
            25.4,
            &out_a,
        )
        .expect("render with icc");
    let rgb_with_icc = center_rgb(&fs::read(&r_a.result.output_path).expect("read a"));
    assert_ne!(
        rgb_with_icc, rgb_plain_clean,
        "synthetic CMYK ICC profile must produce a distinct render from built-in CMYK fallback"
    );

    let out_b = ws_shared.staging_path("b.png").expect("out b");
    let r_b = s_shared
        .render_preview(&ws_shared, &plain_in_session, &plain_sha, 0, 25.4, &out_b)
        .expect("render plain after icc");
    let rgb_plain_after_icc = center_rgb(&fs::read(&r_b.result.output_path).expect("read b"));

    // 3. Also test valid ICC -> corrupted ICC in the same worker: corrupted ICC must clear state,
    // never inherit doc A's valid ICC profile!
    let doc_corrupt = cmyk_doc(
        "corrupt-cmyk",
        Some(DocumentProfile::new("Corrupt", b"bad-icc".to_vec())),
    );
    let corrupt_in_session = ws_shared
        .staging_path("corrupt-copy.tdraw")
        .expect("corrupt path");
    write_tdraw(&doc_corrupt, &corrupt_in_session);
    let corrupt_sha = sha256_hex(&fs::read(&corrupt_in_session).expect("read corrupt"));

    // Re-activate valid ICC first, then immediately render corrupted ICC.
    let out_a2 = ws_shared.staging_path("a2.png").expect("out a2");
    s_shared
        .render_preview(
            &ws_shared,
            ws_shared.working_copy_path(),
            ws_shared.master_revision_sha256(),
            0,
            25.4,
            &out_a2,
        )
        .expect("re-render with icc");
    let out_c = ws_shared.staging_path("c.png").expect("out c");
    let r_c = s_shared
        .render_preview(
            &ws_shared,
            &corrupt_in_session,
            &corrupt_sha,
            0,
            25.4,
            &out_c,
        )
        .expect("render corrupt after icc");
    let rgb_corrupt_after_icc = center_rgb(&fs::read(&r_c.result.output_path).expect("read c"));
    s_shared.close().expect("close shared");

    assert_eq!(
        rgb_plain_after_icc, rgb_plain_clean,
        "CMYK ICC profile from document A must NOT leak into document B within the same worker"
    );
    assert_eq!(
        rgb_corrupt_after_icc, rgb_plain_clean,
        "CMYK ICC profile from document A must NOT leak when document C carries a corrupted ICC profile"
    );
}

#[test]
fn d05_preserves_cmyk_icc_in_tdraw_pdf_and_cdr_and_blocks_svg_png_without_explicit_conversion() {
    let dir = TempTestDir::new("export-icc");
    let icc_bytes = synthetic_distinct_cmyk_icc();
    let expected_icc_sha = sha256_hex(&icc_bytes);

    let mut doc = cmyk_doc(
        "cmyk-transparent",
        Some(DocumentProfile::new(
            "Grade Synthetic CMYK Press",
            icc_bytes,
        )),
    );
    // Add a semi-transparent overlay with Multiply blend mode and a drop shadow.
    let overlay_id = doc.ids_mut().shape();
    let mut overlay = Shape::new(
        overlay_id,
        ShapeKind::Rect {
            rect: Rect::new(25.0, 25.0, 75.0, 75.0),
            radius: 0.0,
            corners: None,
        },
    );
    overlay.name = Some("overlay".into());
    overlay.fill = Fill::Solid(Color::Cmyk {
        c: 0.0,
        m: 0.85,
        y: 0.85,
        k: 0.0,
    });
    overlay.opacity = 0.6;
    overlay.shadow = Some(Shadow {
        offset: tracedraw_core::Vec2::new(2.0, -2.0),
        blur: 1.5,
        opacity: 0.4,
        color: Color::Cmyk {
            c: 0.0,
            m: 0.0,
            y: 0.0,
            k: 0.8,
        },
        merge: MergeMode::Multiply,
        ..Default::default()
    });
    doc.pages[0].layers[0].shapes.push(overlay);

    let master = dir.path().join("master.tdraw");
    write_tdraw(&doc, &master);
    let master_sha = sha256_hex(&fs::read(&master).expect("read master"));

    let ws = SessionWorkspace::prepare(&master).expect("prepare ws");
    let mut session = ConnectorSession::connect(
        lab_worker(),
        SessionConfig::new(ws.session_dir().to_path_buf()),
    )
    .expect("connect");

    // 1. Default policy preserves ICC in TDRAW, PDF (via PDF/X-4), and CDR v27.
    for (format, file_name) in [
        (ExportFormat::Tdraw, "out.tdraw"),
        (ExportFormat::Pdf, "out.pdf"),
        (ExportFormat::Cdr, "out.cdr"),
    ] {
        let out_path = ws.staging_path(file_name).expect("staging path");
        let res = export_with_fidelity(
            &mut session,
            &ws,
            ExportRequest {
                working_copy_path: ws.working_copy_path().to_path_buf(),
                expected_revision_sha256: ws.master_revision_sha256().to_string(),
                format,
                output_path: out_path.clone(),
                page_index: 0,
                dpi: None,
                cdr_version: Some(27),
                text_as_curves: false,
            },
            &ColorConversionPolicy::PreserveOriginal,
        )
        .unwrap_or_else(|e| panic!("expected {format:?} export to preserve ICC, got {e:?}"));

        assert_eq!(res.fidelity.status, FidelityStatus::Preserved);
        assert!(res.fidelity.icc_preserved);
        assert!(
            res.icc_verified_in_artifact,
            "ICC profile SHA-256 must be verified inside exported {format:?}"
        );
        let bytes = fs::read(&out_path).expect("read exported bytes");
        assert!(
            verify_exported_icc_preservation(format, &bytes, &expected_icc_sha)
                .expect("verify icc")
        );
        if format == ExportFormat::Pdf {
            let pdf_text = String::from_utf8_lossy(&bytes);
            assert!(
                pdf_text.contains("/OutputIntents") && pdf_text.contains("/DestOutputProfile"),
                "PDF export with CMYK ICC must embed OutputIntent DestOutputProfile"
            );
            assert!(
                pdf_text.contains("/ca 0.6"),
                "PDF export must preserve live transparency without flattening"
            );
        }
    }

    // 2. Default policy BLOCKS CDR v14/v15 (no ICC support), SVG, and PNG before writing any file.
    let cdr15_out = ws.staging_path("blocked_v15.cdr").expect("cdr15 path");
    let err_cdr15 = export_with_fidelity(
        &mut session,
        &ws,
        ExportRequest {
            working_copy_path: ws.working_copy_path().to_path_buf(),
            expected_revision_sha256: ws.master_revision_sha256().to_string(),
            format: ExportFormat::Cdr,
            output_path: cdr15_out.clone(),
            page_index: 0,
            dpi: None,
            cdr_version: Some(15),
            text_as_curves: false,
        },
        &ColorConversionPolicy::PreserveOriginal,
    )
    .expect_err("CDR v15 does not embed CMYK ICC and must block under PreserveOriginal");
    assert!(matches!(
        err_cdr15,
        PreviewError::FidelityBlocked(ref rep)
            if rep.findings.iter().any(|f| f.code == FidelityFindingCode::IccProfileDropped)
    ));
    assert!(!cdr15_out.exists());

    for (format, file_name) in [
        (ExportFormat::Svg, "blocked.svg"),
        (ExportFormat::Png, "blocked.png"),
    ] {
        let out_path = ws.staging_path(file_name).expect("staging path");
        let err = export_with_fidelity(
            &mut session,
            &ws,
            ExportRequest {
                working_copy_path: ws.working_copy_path().to_path_buf(),
                expected_revision_sha256: ws.master_revision_sha256().to_string(),
                format,
                output_path: out_path.clone(),
                page_index: 0,
                dpi: Some(72.0),
                cdr_version: None,
                text_as_curves: false,
            },
            &ColorConversionPolicy::PreserveOriginal,
        )
        .expect_err("SVG/PNG must be blocked under PreserveOriginal");

        match err {
            PreviewError::FidelityBlocked(report) => {
                assert!(report.findings.iter().any(|f| {
                    f.severity == FidelitySeverity::Blocking
                        && f.code == FidelityFindingCode::ImplicitColorConversion
                }));
                assert!(report.findings.iter().any(|f| {
                    f.severity == FidelitySeverity::Blocking
                        && f.code == FidelityFindingCode::IccProfileDropped
                }));
            }
            other => panic!("expected FidelityBlocked, got {other:?}"),
        }
        assert!(
            !out_path.exists(),
            "blocked export must not create staged output artifact"
        );
    }

    // 3. Explicit conversion allows PNG export and records the conversions in the report.
    let png_out = ws.staging_path("explicit.png").expect("png path");
    let png_res = export_with_fidelity(
        &mut session,
        &ws,
        ExportRequest {
            working_copy_path: ws.working_copy_path().to_path_buf(),
            expected_revision_sha256: ws.master_revision_sha256().to_string(),
            format: ExportFormat::Png,
            output_path: png_out.clone(),
            page_index: 0,
            dpi: Some(72.0),
            cdr_version: None,
            text_as_curves: false,
        },
        &ColorConversionPolicy::ExplicitConversion(ColorConversionRequest {
            target_color_space: Some(ColorModel::Rgb),
            allow_icc_drop: true,
            allow_spot_fallback: false,
            allow_transparency_flattening: false,
            allow_overprint_drop: false,
            reason: "Explicit RGB PNG raster proof approved".into(),
        }),
    )
    .expect("explicit PNG conversion succeeds");
    assert_eq!(png_res.fidelity.status, FidelityStatus::ConvertedExplicitly);
    assert!(!png_res.fidelity.icc_preserved);
    assert!(!png_res.icc_verified_in_artifact);
    assert!(png_out.is_file());

    session.close().expect("close");
    assert_eq!(
        sha256_hex(&fs::read(&master).expect("master intact")),
        master_sha
    );
}

#[test]
fn d05_blocks_corrupted_icc_and_unprepared_bitmap_effects_and_accepts_prepared_gaussian() {
    // 1. Unprepared bitmap effect (`sharpen`) is reported as UnpreparedOrStaleRaster.
    let mut doc_bad_fx = cmyk_doc("bad-fx", None);
    doc_bad_fx.pages[0].layers[0].shapes[0].fill = Fill::Solid(Color::rgb8(30, 80, 180));
    doc_bad_fx.pages[0].layers[0].shapes[0].raster_fx = Some(Box::new(RasterFx {
        effects: vec![BitmapEffect {
            id: "sharpen".into(),
            visible: true,
            params: BTreeMap::from([("amount".into(), 1.5)]),
        }],
        rect: Rect::new(10.0, 10.0, 90.0, 90.0),
        width_px: 0,
        height_px: 0,
        png: Vec::new().into(),
        source: 0,
    }));
    let bad_fx_profile = inspect_document_fidelity(&doc_bad_fx).expect("inspect bad fx");
    assert!(bad_fx_profile.effects.iter().any(|e| {
        e.kind.contains("sharpen") && e.support == EffectSupport::UnpreparedOrStaleRaster
    }));

    // Verify end-to-end via isolated worker that unprepared `sharpen` emits worker warning AND blocks export.
    let dir_fx = TempTestDir::new("worker-unprepared-fx");
    let fx_master = dir_fx.path().join("bad_fx.tdraw");
    write_tdraw(&doc_bad_fx, &fx_master);
    let ws_fx = SessionWorkspace::prepare(&fx_master).expect("ws fx");
    let mut sess_fx = ConnectorSession::connect(
        lab_worker(),
        SessionConfig::new(ws_fx.session_dir().to_path_buf()),
    )
    .expect("connect fx");
    let inspected_fx = sess_fx.inspect_working_copy(&ws_fx).expect("inspect fx");
    assert!(
        inspected_fx
            .result
            .document
            .warnings
            .iter()
            .any(|w| w.contains("unprepared or stale bitmap effect") && w.contains("sharpen")),
        "worker must warn on unprepared raster effect 'sharpen'"
    );
    let blocked_fx_out = ws_fx.staging_path("blocked_fx.tdraw").expect("fx out");
    let err_fx = export_with_fidelity(
        &mut sess_fx,
        &ws_fx,
        ExportRequest {
            working_copy_path: ws_fx.working_copy_path().to_path_buf(),
            expected_revision_sha256: ws_fx.master_revision_sha256().to_string(),
            format: ExportFormat::Tdraw,
            output_path: blocked_fx_out.clone(),
            page_index: 0,
            dpi: None,
            cdr_version: None,
            text_as_curves: false,
        },
        &ColorConversionPolicy::PreserveOriginal,
    )
    .expect_err("unprepared sharpen effect must block export");
    assert!(matches!(
        err_fx,
        PreviewError::FidelityBlocked(ref rep)
            if rep.findings.iter().any(|f| f.code == FidelityFindingCode::UnpreparedOrStaleEffect)
    ));
    assert!(!blocked_fx_out.exists());
    sess_fx.close().expect("close fx");

    // 2. Supported Gaussian bitmap effect gets prepared by TraceDraw and is classified PreparedRaster.
    let mut doc_good_fx = cmyk_doc("good-fx", None);
    doc_good_fx.pages[0].layers[0].shapes[0].fill = Fill::Solid(Color::rgb8(30, 80, 180));
    doc_good_fx.pages[0].layers[0].shapes[0].raster_fx = Some(Box::new(RasterFx {
        effects: vec![BitmapEffect {
            id: "gaussian_blur".into(),
            visible: true,
            params: BTreeMap::from([("radius".into(), 2.0), ("kernel_extent".into(), 2.0)]),
        }],
        rect: Rect::new(10.0, 10.0, 90.0, 90.0),
        width_px: 0,
        height_px: 0,
        png: Vec::new().into(),
        source: 0,
    }));
    let prepared_count = tracedraw_render::bitmap_effects::prepare(&mut doc_good_fx);
    assert_eq!(prepared_count, 1);
    let good_fx_profile = inspect_document_fidelity(&doc_good_fx).expect("inspect good fx");
    assert!(good_fx_profile.effects.iter().any(|e| {
        e.kind.contains("gaussian_blur") && e.support == EffectSupport::PreparedRaster
    }));

    // 3. Corrupted ICC profile blocks render_piece_with_options before returning a misleading preview.
    let dir = TempTestDir::new("corrupt-icc-preview");
    let mut doc_bad_icc = cmyk_doc(
        "bad-icc",
        Some(DocumentProfile::new(
            "Broken ICC",
            b"not-a-valid-icc".to_vec(),
        )),
    );
    let bg_uid = tracedraw_core::document::Uid::next(&mut 42);
    doc_bad_icc.pages[0].layers[0].shapes[0].uid = Some(bg_uid);
    let master = dir.path().join("bad_icc.tdraw");
    write_tdraw(&doc_bad_icc, &master);

    let ws = SessionWorkspace::prepare(&master).expect("ws");
    let mut session = ConnectorSession::connect(
        lab_worker(),
        SessionConfig::new(ws.session_dir().to_path_buf()),
    )
    .expect("connect");

    let mut catalog = Catalog::empty();
    let sec = catalog.create_section(None, "Esportiva").unwrap();
    let shirt = catalog.create_garment(&sec, "Camisa").unwrap();
    let mut project = ProjectDraft::new("Bad ICC Preview").confirm().unwrap();
    let csv = SpreadsheetWorkbook::from_csv(
        "lista.csv",
        "Peça;Grupo;Tam;Qtd;Nome;Nº\nCamisa;Padrão;M;1;;",
    )
    .unwrap();
    let row = project
        .apply_import(&catalog, &csv, None)
        .unwrap()
        .imported_records[0]
        .clone();
    let rec = project.record(&row).unwrap();
    let size_key = SizeKey {
        group: rec.group_id.clone().unwrap(),
        size: rec.size_id.clone().unwrap(),
    };
    let ed = EditorSession {
        state: SessionState::Connected,
        inspect: true,
        select: true,
        bounds: true,
        clip_to_mold: true,
    };
    let art = project.artwork_mut(&shirt).unwrap();
    let piece = art
        .add_piece("Frente", Origin::Rectangle, Operation::Adapt)
        .unwrap();
    {
        let p = art.piece_mut(piece).unwrap();
        p.set_rectangle(size_key.clone(), PhysicalSize::new(80.0, 80.0))
            .unwrap();
        p.layouts.insert(
            size_key.clone(),
            Layout {
                bleed: Insets::default(),
                horizontal: Align::Center,
                vertical: Align::Start,
                offset: PhysicalPoint::default(),
            },
        );
        p.bindings
            .set_master(
                &ed,
                MasterSource {
                    reference: master.to_string_lossy().into_owned(),
                    fingerprint: ws.master_revision_sha256().to_string(),
                },
            )
            .unwrap();
        p.bindings
            .bind(
                &ed,
                size_key,
                BindingRole::Background,
                EditorObject {
                    page_id: doc_bad_icc.pages[0].id.raw().to_string(),
                    layer_id: doc_bad_icc.pages[0].layers[0].id.raw().to_string(),
                    object_id: bg_uid.to_string(),
                    dimensions: PhysicalSize::new(80.0, 80.0),
                },
            )
            .unwrap();
        p.elements
            .set_rule(bg_uid.to_string(), ElementRule::BaseArt)
            .unwrap();
    }

    let err = render_piece_with_options(
        &mut session,
        &ws,
        &project,
        &catalog,
        &row,
        piece,
        PreviewOptions {
            dpi: 25.4,
            adaptation: Some(Adaptation::Full {
                origin: PhysicalPoint { x: 10.0, y: 10.0 },
            }),
        },
    )
    .expect_err("corrupted ICC must block preview");
    match err {
        PreviewError::FidelityBlocked(report) => {
            assert!(report.findings.iter().any(|f| {
                f.code == FidelityFindingCode::InvalidIccProfile
                    && f.severity == FidelitySeverity::Blocking
            }));
        }
        other => panic!("expected FidelityBlocked, got {other:?}"),
    }
    session.close().expect("close");
}

#[test]
fn d05_flags_svg_incompatibilities_for_lens_xor_blend_and_overprint_while_tdraw_preserves_them() {
    let dir = TempTestDir::new("fx-incompat");
    let mut doc = Document::new("fx-incompat", Size::new(100.0, 100.0));
    let id = doc.ids_mut().shape();
    let mut rect = Shape::new(
        id,
        ShapeKind::Rect {
            rect: Rect::new(10.0, 10.0, 70.0, 70.0),
            radius: 0.0,
            corners: None,
        },
    );
    rect.name = Some("special-fx".into());
    rect.fill = Fill::Solid(Color::rgb8(20, 120, 220));
    rect.overprint_fill = true;
    rect.effects
        .push(Effect::Lens(Lens::Brighten { rate: 25.0 }));
    rect.effects.push(Effect::Transparency {
        mask: Fill::Solid(Color::rgb8(128, 128, 128)),
        merge: MergeMode::Xor,
        target: 2,
    });
    doc.pages[0].layers[0].shapes.push(rect);

    let master = dir.path().join("fx.tdraw");
    write_tdraw(&doc, &master);
    let ws = SessionWorkspace::prepare(&master).expect("ws");
    let mut session = ConnectorSession::connect(
        lab_worker(),
        SessionConfig::new(ws.session_dir().to_path_buf()),
    )
    .expect("connect");

    // SVG export must block and flag Lens, Xor blend mode, and Overprint.
    let svg_out = ws.staging_path("fx.svg").expect("svg out");
    let err = export_with_fidelity(
        &mut session,
        &ws,
        ExportRequest {
            working_copy_path: ws.working_copy_path().to_path_buf(),
            expected_revision_sha256: ws.master_revision_sha256().to_string(),
            format: ExportFormat::Svg,
            output_path: svg_out.clone(),
            page_index: 0,
            dpi: None,
            cdr_version: None,
            text_as_curves: false,
        },
        &ColorConversionPolicy::PreserveOriginal,
    )
    .expect_err("SVG must block Lens + Xor + Overprint");
    match err {
        PreviewError::FidelityBlocked(report) => {
            assert!(
                report
                    .findings
                    .iter()
                    .any(|f| f.code == FidelityFindingCode::IncompatibleEffect)
            );
            assert!(
                report
                    .findings
                    .iter()
                    .any(|f| f.code == FidelityFindingCode::IncompatibleBlendMode)
            );
            assert!(
                report
                    .findings
                    .iter()
                    .any(|f| f.code == FidelityFindingCode::IncompatibleTransparency)
            );
        }
        other => panic!("expected FidelityBlocked, got {other:?}"),
    }
    assert!(!svg_out.exists());

    // PDF export must ALSO block Effect::Lens (tracedraw-io degrades lenses to opacity *= 0.5).
    let pdf_out = ws.staging_path("fx.pdf").expect("pdf out");
    let err_pdf = export_with_fidelity(
        &mut session,
        &ws,
        ExportRequest {
            working_copy_path: ws.working_copy_path().to_path_buf(),
            expected_revision_sha256: ws.master_revision_sha256().to_string(),
            format: ExportFormat::Pdf,
            output_path: pdf_out.clone(),
            page_index: 0,
            dpi: None,
            cdr_version: None,
            text_as_curves: false,
        },
        &ColorConversionPolicy::PreserveOriginal,
    )
    .expect_err("PDF must block Effect::Lens and MergeMode::Xor");
    assert!(matches!(
        err_pdf,
        PreviewError::FidelityBlocked(ref rep)
            if rep.findings.iter().any(|f| f.code == FidelityFindingCode::IncompatibleEffect)
                && rep.findings.iter().any(|f| f.code == FidelityFindingCode::IncompatibleBlendMode)
    ));
    assert!(!pdf_out.exists());

    // Native TDRAW preserves all three cleanly.
    let tdraw_out = ws.staging_path("fx_out.tdraw").expect("tdraw out");
    let ok = export_with_fidelity(
        &mut session,
        &ws,
        ExportRequest {
            working_copy_path: ws.working_copy_path().to_path_buf(),
            expected_revision_sha256: ws.master_revision_sha256().to_string(),
            format: ExportFormat::Tdraw,
            output_path: tdraw_out.clone(),
            page_index: 0,
            dpi: None,
            cdr_version: None,
            text_as_curves: false,
        },
        &ColorConversionPolicy::PreserveOriginal,
    )
    .expect("TDRAW preserves lens, blend mode, and overprint");
    assert_eq!(ok.fidelity.status, FidelityStatus::Preserved);
    assert!(tdraw_out.is_file());

    session.close().expect("close");
}

#[test]
fn acceptance_l_unavailable_clip_blocks_and_visual_diff_remains_unverified_without_d05_tolerances()
{
    // 1. Production worker without commercial authorization reports clip_to_mold unavailable -> blocked.
    let dir = TempTestDir::new("accept-l");
    let doc = cmyk_doc("plain", None);
    let master = dir.path().join("plain.tdraw");
    write_tdraw(&doc, &master);
    let ws = SessionWorkspace::prepare(&master).expect("ws");
    let prod_session = ConnectorSession::connect(
        prod_worker(),
        SessionConfig::new(ws.session_dir().to_path_buf()),
    )
    .expect("connect prod");
    let prod_diag = prod_session.diagnosis().clone();
    prod_session.close().expect("close prod");

    let external_ref = EditorReferenceEvidence {
        editor_name: "CorelDRAW".into(),
        engine_version: "2024".into(),
        operation: "clip_to_mold".into(),
        capability_available: true,
        capability_note: None,
        icc_preserved: true,
        output_dimensions_mm: Some(PhysicalSize::new(100.0, 100.0)),
        pixel_dimensions: Some((4, 4)),
        fidelity_blocked: false,
    };

    let unavailable = evaluate_tracedraw_vs_reference(
        &prod_diag,
        "clip_to_mold",
        true,
        Some(PhysicalSize::new(100.0, 100.0)),
        Some((4, 4)),
        false,
        &external_ref,
        None,
        &VisualTolerancePolicy::Unapproved,
    );
    assert!(matches!(
        unavailable,
        CrossEditorEquivalence::CapabilityUnavailable {
            ref editor,
            ref operation,
            ..
        } if editor == "tracedraw" && operation == "clip_to_mold"
    ));

    // 2. Real pixel Delta-E00 measurement on RGBA buffers (including transparent pixel invariance),
    // and under D05 Unapproved tolerances the equivalence verdict MUST stay Unverified.
    let ref_rgba: Vec<u8> = [200u8, 40, 60, 255].repeat(16);
    let same_metrics = compare_rgba_images(4, 4, &ref_rgba, &ref_rgba).expect("compare identical");
    assert_eq!(same_metrics.compared_pixels, 16);
    assert_eq!(same_metrics.differing_pixels, 0);
    assert_eq!(same_metrics.max_rgb_channel_diff, 0);
    assert_eq!(same_metrics.max_alpha_diff, 0);
    assert!(same_metrics.max_delta_e00 < 1e-6);

    // Fully transparent pixels (alpha == 0) with different hidden RGB must not report divergence.
    let transparent_a = [0u8, 0, 0, 0, 200, 40, 60, 255];
    let transparent_b = [255u8, 128, 64, 0, 200, 40, 60, 255];
    let transp_metrics =
        compare_rgba_images(2, 1, &transparent_a, &transparent_b).expect("compare transparent");
    assert_eq!(transp_metrics.differing_pixels, 0);
    assert_eq!(transp_metrics.max_rgb_channel_diff, 0);
    assert_eq!(transp_metrics.max_delta_e00, 0.0);

    // PDF /Info title spoof containing "/DestOutputProfile 99 0 R" must NOT break ICC verification.
    let icc_bytes = synthetic_distinct_cmyk_icc();
    let icc_sha = sha256_hex(&icc_bytes);
    let mut spoof_doc = cmyk_doc(
        "Spoof /DestOutputProfile 99 0 R title",
        Some(DocumentProfile::new("Spoof Proof", icc_bytes)),
    );
    spoof_doc.title = "Spoof /DestOutputProfile 99 0 R title".into();
    let spoof_master = dir.path().join("spoof.tdraw");
    write_tdraw(&spoof_doc, &spoof_master);
    let ws_spoof = SessionWorkspace::prepare(&spoof_master).expect("ws spoof");
    let mut sess_spoof = ConnectorSession::connect(
        lab_worker(),
        SessionConfig::new(ws_spoof.session_dir().to_path_buf()),
    )
    .expect("connect spoof");
    let spoof_pdf = ws_spoof.staging_path("spoof.pdf").expect("spoof pdf");
    let spoof_res = export_with_fidelity(
        &mut sess_spoof,
        &ws_spoof,
        ExportRequest {
            working_copy_path: ws_spoof.working_copy_path().to_path_buf(),
            expected_revision_sha256: ws_spoof.master_revision_sha256().to_string(),
            format: ExportFormat::Pdf,
            output_path: spoof_pdf,
            page_index: 0,
            dpi: None,
            cdr_version: None,
            text_as_curves: false,
        },
        &ColorConversionPolicy::PreserveOriginal,
    )
    .expect("PDF with /DestOutputProfile in /Title must still verify OutputIntent ICC");
    assert!(spoof_res.icc_verified_in_artifact);
    let spoof_bytes = fs::read(&spoof_res.export.result.output_path).expect("read spoof pdf");
    assert!(verify_exported_icc_preservation(ExportFormat::Pdf, &spoof_bytes, &icc_sha).unwrap());
    sess_spoof.close().expect("close spoof");

    let mut shifted_rgba = ref_rgba.clone();
    shifted_rgba[0] = 212;
    shifted_rgba[3] = 240;
    let diff_metrics = compare_rgba_images(4, 4, &ref_rgba, &shifted_rgba).expect("compare diff");
    assert_eq!(diff_metrics.differing_pixels, 1);
    assert_eq!(diff_metrics.max_rgb_channel_diff, 12);
    assert_eq!(diff_metrics.max_alpha_diff, 15);
    assert!(diff_metrics.max_delta_e00 > 1.0);

    let lab_session = ConnectorSession::connect(
        lab_worker(),
        SessionConfig::new(ws.session_dir().to_path_buf()),
    )
    .expect("connect lab");
    let lab_diag = lab_session.diagnosis().clone();
    lab_session.close().expect("close lab");

    let verdict = evaluate_tracedraw_vs_reference(
        &lab_diag,
        "clip_to_mold",
        true,
        Some(PhysicalSize::new(100.0, 100.0)),
        Some((4, 4)),
        false,
        &external_ref,
        Some(same_metrics),
        &VisualTolerancePolicy::Unapproved,
    );
    assert_eq!(
        verdict,
        CrossEditorEquivalence::Unverified(EquivalenceUnverifiedReason::TolerancesNotApproved {
            measured: Some(same_metrics),
        })
    );
}
