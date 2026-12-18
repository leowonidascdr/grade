//! TraceDraw-side graphical fidelity inspection, ICC preservation verification,
//! output policy enforcement, and cross-editor visual diagnostics (PLG-02, D05, Acceptance L).

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::io::Read;
use std::path::Path;

use flate2::read::{GzDecoder, ZlibDecoder};
use grade_connector_ipc::{
    CapabilityStatus, ConnectorSession, DiagnoseSessionResult, ExportFormat, ExportRequest,
    MeasuredExport, SessionWorkspace, sha256_hex,
};
use grade_core::{
    fidelity::{
        ColorConversionPolicy, ColorModel, CrossEditorEquivalence, DocumentFidelityProfile,
        EditorReferenceEvidence, EffectFeature, EffectSupport, FidelityReport, IccColorSpace,
        IccProfileInfo, OutputFormatCapabilities, SpotInkInfo, TransparencyFeature,
        TransparencyFeatureKind, VisualComparisonMetrics, VisualTolerancePolicy,
        evaluate_cross_editor_equivalence, evaluate_output_fidelity,
    },
    geometry::Size,
};
use tracedraw_core::document::{RasterFx, Shape, ShapeKind, TextSpan};
use tracedraw_core::live::{Effect, Lens, MergeMode};
use tracedraw_core::table::EdgeBorder;
use tracedraw_core::{Color, Document, Fill, Stroke};

use crate::PreviewError;

const MAX_SVGZ_BYTES: u64 = 128 * 1024 * 1024;
const MAX_NESTING_DEPTH: usize = 256;
const MAX_HEADLESS_RASTER_FX_LEN: usize = 64;

/// Result of exporting a working copy with D05 graphical-fidelity enforcement.
#[derive(Debug)]
pub struct FidelityExportResult {
    pub export: MeasuredExport,
    pub fidelity: FidelityReport,
    /// `true` when the document carried a valid ICC profile, the policy required preserving it,
    /// and the exported artifact on disk was verified byte-for-byte to contain that exact profile.
    pub icc_verified_in_artifact: bool,
}

/// Inspects a loaded TraceDraw [`Document`] and extracts its editor-agnostic graphical fidelity
/// profile (color models, ICC profiles, spot inks, transparencies, blend modes, overprint, and
/// live/raster effects).
///
/// # Errors
///
/// Returns [`PreviewError::InvalidArtifact`] if shape nesting exceeds the safety ceiling.
pub fn inspect_document_fidelity(doc: &Document) -> Result<DocumentFidelityProfile, PreviewError> {
    inspect_document_fidelity_inner(doc, false)
}

fn inspect_document_fidelity_inner(
    doc: &Document,
    allow_headless_supported_gaussian: bool,
) -> Result<DocumentFidelityProfile, PreviewError> {
    let mut profile = DocumentFidelityProfile::default();

    if let Some(cmyk_prof) = &doc.cmyk_profile {
        let parsed = tracedraw_core::icc::Profile::parse(&cmyk_prof.data);
        let (color_space, valid) = match parsed {
            Ok(p) => {
                let cs = map_icc_color_space(p.color_space());
                (cs, p.color_space() == tracedraw_core::icc::ColorSpace::Cmyk)
            }
            Err(_) => (IccColorSpace::Other, false),
        };
        profile.icc_profiles.push(IccProfileInfo {
            name: cmyk_prof.name.clone(),
            color_space,
            sha256: sha256_hex(&cmyk_prof.data),
            valid,
        });
    }

    for ink in &doc.inks {
        profile.spot_inks.push(SpotInkInfo {
            name: ink.name.clone(),
            cmyk_fallback: ink.cmyk,
        });
    }

    let mut ctx = WalkCtx {
        doc,
        profile: &mut profile,
        visiting_symbols: HashSet::new(),
        allow_headless_supported_gaussian,
    };

    for layer in &doc.master {
        if layer.visible {
            for shape in &layer.shapes {
                walk_shape(shape, &mut ctx, 0)?;
            }
        }
    }
    for page in &doc.pages {
        if let Some(bg) = &page.background {
            collect_fill_colors(bg, &None, &mut ctx, 0)?;
        }
        for layer in &page.layers {
            if layer.visible {
                for shape in &layer.shapes {
                    walk_shape(shape, &mut ctx, 0)?;
                }
            }
        }
    }

    Ok(profile)
}

/// Loads a session-confined working copy (never a master file), verifies its SHA-256 against
/// `expected_revision_sha256`, and returns its real [`DocumentFidelityProfile`] without running
/// rasterization in the host process.
///
/// # Errors
///
/// Returns [`PreviewError::MasterMismatch`] if the file hash differs from `expected_revision_sha256`,
/// or [`PreviewError`] on confinement, read, parse, or nesting limit failures.
pub fn inspect_working_copy_fidelity(
    workspace: &SessionWorkspace,
    working_copy_path: &Path,
    expected_revision_sha256: &str,
) -> Result<DocumentFidelityProfile, PreviewError> {
    let confined = workspace.validate_worker_path(working_copy_path)?;
    let bytes = fs::read(&confined).map_err(PreviewError::Read)?;
    if sha256_hex(&bytes) != expected_revision_sha256 {
        return Err(PreviewError::MasterMismatch);
    }

    let ext = confined
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let title = confined
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("document");

    let doc = match ext.as_str() {
        "tdraw" => Document::from_tdraw_bytes(&bytes).map_err(|_| PreviewError::InvalidArtifact)?,
        "svg" | "svgz" => {
            let text = decode_svg_text(&bytes)?;
            let mut ids = tracedraw_core::id::IdSource::default();
            let imported = tracedraw_io::svg_import::parse(&text, &mut ids)
                .map_err(|_| PreviewError::InvalidArtifact)?;
            let mut d = Document::new(title, imported.size);
            d.pages[0].layers[0].shapes = imported.shapes;
            d.set_ids(ids);
            d
        }
        "cdr" | "cdt" | "cdrt" | "cmx" => {
            let (d, _) = tracedraw_cdr::open_bytes(&bytes, title)
                .map_err(|_| PreviewError::InvalidArtifact)?;
            d
        }
        _ => return Err(PreviewError::UnsupportedTemplate),
    };

    // Do NOT execute raster bitmap_effects::prepare inside the host process; evaluate statically
    // whether any uncached raster_fx stack is supported by the isolated worker's headless prep.
    inspect_document_fidelity_inner(&doc, true)
}

/// Returns the honest format capabilities of the pinned TraceDraw `0.60.0` (`03e60a9`) exporter.
pub fn tracedraw_output_capabilities(
    format: ExportFormat,
    cdr_version: Option<u16>,
    has_valid_cmyk_profile: bool,
) -> OutputFormatCapabilities {
    match format {
        ExportFormat::Tdraw => OutputFormatCapabilities {
            format_name: "tdraw".into(),
            preserves_cmyk: true,
            preserves_spot: true,
            preserves_lab: true,
            preserves_icc_profile: true,
            preserves_transparency: true,
            preserves_opacity_mask: true,
            preserves_group_isolation: true,
            preserves_overprint: true,
            preserves_lenses: true,
            preserves_blend_if: true,
            supported_blend_modes: None,
            flattens_transparency: false,
            forces_rgb: false,
            forces_cmyk: false,
        },
        ExportFormat::Pdf => OutputFormatCapabilities {
            format_name: "pdf".into(),
            preserves_cmyk: true,
            preserves_spot: true,
            preserves_lab: false,
            // Worker emits PDF/X-4 OutputIntent when a valid CMYK ICC profile is present.
            preserves_icc_profile: has_valid_cmyk_profile,
            preserves_transparency: true,
            preserves_opacity_mask: true,
            preserves_group_isolation: true,
            preserves_overprint: true,
            // tracedraw-io/src/pdf.rs turns Lens::Cut invisible and other lenses into opacity *= 0.5.
            preserves_lenses: false,
            preserves_blend_if: false,
            supported_blend_modes: Some(pdf_supported_blend_modes()),
            flattens_transparency: false,
            forces_rgb: false,
            forces_cmyk: false,
        },
        ExportFormat::Cdr => {
            let version = cdr_version.unwrap_or(27);
            OutputFormatCapabilities {
                format_name: format!("cdr-v{version}"),
                preserves_cmyk: true,
                // CDR writer outputs spot colours as process CMYK for interoperability (private
                // tracedraw/document.json sidecar is ignored by CorelDRAW and absent in RIFF < v14).
                preserves_spot: false,
                preserves_lab: false,
                // ZIP v16+ containers embed color/profiles/cmyk/*.icc; v14–15 and RIFF v7–13 do not.
                preserves_icc_profile: version >= 16,
                preserves_transparency: true,
                preserves_opacity_mask: false,
                preserves_group_isolation: false,
                preserves_overprint: false,
                preserves_lenses: false,
                preserves_blend_if: false,
                // Tagged merge modes are only written for CDR v13+; older versions drop them silently.
                supported_blend_modes: if version >= 13 {
                    None
                } else {
                    Some(BTreeSet::from(["normal".into()]))
                },
                flattens_transparency: false,
                forces_rgb: false,
                forces_cmyk: false,
            }
        }
        ExportFormat::Svg => OutputFormatCapabilities {
            format_name: "svg".into(),
            preserves_cmyk: false,
            preserves_spot: false,
            preserves_lab: false,
            preserves_icc_profile: false,
            preserves_transparency: true,
            preserves_opacity_mask: true,
            preserves_group_isolation: false,
            preserves_overprint: false,
            preserves_lenses: false,
            preserves_blend_if: false,
            supported_blend_modes: Some(svg_supported_blend_modes()),
            flattens_transparency: false,
            forces_rgb: true,
            forces_cmyk: false,
        },
        ExportFormat::Png => OutputFormatCapabilities {
            format_name: "png".into(),
            preserves_cmyk: false,
            preserves_spot: false,
            preserves_lab: false,
            preserves_icc_profile: false,
            preserves_transparency: true,
            preserves_opacity_mask: true,
            preserves_group_isolation: true,
            preserves_overprint: false,
            preserves_lenses: true,
            preserves_blend_if: true,
            supported_blend_modes: None,
            flattens_transparency: false,
            forces_rgb: true,
            forces_cmyk: false,
        },
    }
}

/// Evaluates D05 output fidelity before invoking the worker's `export_unit`, refusing any implicit
/// color conversion, silent ICC/spot drop, or incompatible transparency/effect before writing files,
/// and verifies byte-for-byte ICC preservation on disk for formats that carry ICC profiles.
///
/// # Errors
///
/// Returns [`PreviewError::FidelityBlocked`] if fidelity rules block export, or [`PreviewError`]
/// on connector, confinement, or artifact verification failures (removing invalid staged output).
pub fn export_with_fidelity(
    session: &mut ConnectorSession,
    workspace: &SessionWorkspace,
    request: ExportRequest,
    policy: &ColorConversionPolicy,
) -> Result<FidelityExportResult, PreviewError> {
    if !session.diagnosis().capabilities.iter().any(|c| {
        c.name == grade_connector_ipc::METHOD_EXPORT_UNIT && c.status == CapabilityStatus::Verified
    }) {
        return Err(PreviewError::Unavailable(
            grade_connector_ipc::METHOD_EXPORT_UNIT,
        ));
    }

    let profile = inspect_working_copy_fidelity(
        workspace,
        &request.working_copy_path,
        &request.expected_revision_sha256,
    )?;
    let caps = tracedraw_output_capabilities(
        request.format,
        request.cdr_version,
        profile.has_valid_cmyk_icc(),
    );
    let report = evaluate_output_fidelity(&profile, &caps, policy);
    if report.is_blocked() {
        return Err(PreviewError::FidelityBlocked(Box::new(report)));
    }

    let expected_cmyk_icc_sha = profile
        .icc_profiles
        .iter()
        .find(|p| p.valid && p.color_space == IccColorSpace::Cmyk)
        .map(|p| p.sha256.clone());

    let format = request.format;
    let export = session.export_unit(workspace, request)?;

    let mut icc_verified_in_artifact = false;
    if report.icc_preserved
        && let Some(expected_sha) = expected_cmyk_icc_sha
    {
        let out_path = workspace.validate_worker_path(Path::new(&export.result.output_path))?;
        let bytes = fs::read(&out_path).map_err(PreviewError::Read)?;
        if !verify_exported_icc_preservation(format, &bytes, &expected_sha)? {
            let _ = fs::remove_file(&out_path);
            return Err(PreviewError::InvalidArtifact);
        }
        icc_verified_in_artifact = true;
    }

    Ok(FidelityExportResult {
        export,
        fidelity: report,
        icc_verified_in_artifact,
    })
}

/// Verifies that an exported `.tdraw`, `.cdr`, or `.pdf` artifact actually carries the exact CMYK
/// ICC profile identified by `expected_cmyk_icc_sha256`.
///
/// # Errors
///
/// Returns [`PreviewError::InvalidArtifact`] if the exported bytes cannot be parsed for the format.
pub fn verify_exported_icc_preservation(
    format: ExportFormat,
    exported_bytes: &[u8],
    expected_cmyk_icc_sha256: &str,
) -> Result<bool, PreviewError> {
    match format {
        ExportFormat::Tdraw => {
            let doc = Document::from_tdraw_bytes(exported_bytes)
                .map_err(|_| PreviewError::InvalidArtifact)?;
            Ok(doc
                .cmyk_profile
                .as_ref()
                .is_some_and(|p| sha256_hex(&p.data) == expected_cmyk_icc_sha256))
        }
        ExportFormat::Cdr => {
            let (doc, _) = tracedraw_cdr::open_bytes(exported_bytes, "verify")
                .map_err(|_| PreviewError::InvalidArtifact)?;
            Ok(doc
                .cmyk_profile
                .as_ref()
                .is_some_and(|p| sha256_hex(&p.data) == expected_cmyk_icc_sha256))
        }
        ExportFormat::Pdf => Ok(extract_pdf_dest_output_profile(exported_bytes)
            .is_some_and(|icc| sha256_hex(&icc) == expected_cmyk_icc_sha256)),
        ExportFormat::Svg | ExportFormat::Png => Ok(false),
    }
}

/// Computes digital pixel-level sRGB CIEDE2000 and RGBA channel differences between two same-size
/// straight-RGBA images (D05 diagnostic measurement; never implies print proofing or approved
/// tolerances by itself). Fully transparent pixels (`alpha == 0` in both images) are treated as
/// visually equivalent regardless of hidden RGB channels.
///
/// # Errors
///
/// Returns [`PreviewError::InvalidArtifact`] if dimensions are zero, buffer lengths do not match
/// `width * height * 4`, or a non-finite delta is encountered.
pub fn compare_rgba_images(
    width: u32,
    height: u32,
    reference_rgba: &[u8],
    candidate_rgba: &[u8],
) -> Result<VisualComparisonMetrics, PreviewError> {
    let pixel_count = (width as usize)
        .checked_mul(height as usize)
        .ok_or(PreviewError::InvalidArtifact)?;
    let byte_len = pixel_count
        .checked_mul(4)
        .ok_or(PreviewError::InvalidArtifact)?;
    if pixel_count == 0 || reference_rgba.len() != byte_len || candidate_rgba.len() != byte_len {
        return Err(PreviewError::InvalidArtifact);
    }

    let (ref_px, _) = reference_rgba.as_chunks::<4>();
    let (cand_px, _) = candidate_rgba.as_chunks::<4>();

    let mut differing_pixels = 0u64;
    let mut sum_de00 = 0.0f64;
    let mut max_de00 = 0.0f64;
    let mut max_rgb = 0u8;
    let mut max_alpha = 0u8;

    for (a, b) in ref_px.iter().zip(cand_px.iter()) {
        if a == b || (a[3] == 0 && b[3] == 0) {
            continue;
        }
        differing_pixels += 1;
        for ch in 0..3 {
            max_rgb = max_rgb.max(a[ch].abs_diff(b[ch]));
        }
        max_alpha = max_alpha.max(a[3].abs_diff(b[3]));

        let de =
            f64::from(Color::rgb8(a[0], a[1], a[2]).delta_e2000(Color::rgb8(b[0], b[1], b[2])));
        if !de.is_finite() {
            return Err(PreviewError::InvalidArtifact);
        }
        sum_de00 += de;
        max_de00 = max_de00.max(de);
    }

    Ok(VisualComparisonMetrics {
        compared_pixels: pixel_count as u64,
        differing_pixels,
        mean_delta_e00: sum_de00 / (pixel_count as f64),
        max_delta_e00: max_de00,
        max_rgb_channel_diff: max_rgb,
        max_alpha_diff: max_alpha,
    })
}

/// Evaluates TraceDraw against an independent reference editor for a given operation under `policy`
/// (PLG-02, D05, Acceptance L).
#[allow(clippy::too_many_arguments)]
pub fn evaluate_tracedraw_vs_reference(
    diagnosis: &DiagnoseSessionResult,
    operation: &str,
    tracedraw_icc_preserved: bool,
    tracedraw_output_dimensions_mm: Option<Size>,
    tracedraw_pixel_dimensions: Option<(u32, u32)>,
    tracedraw_fidelity_blocked: bool,
    reference_editor: &EditorReferenceEvidence,
    metrics: Option<VisualComparisonMetrics>,
    policy: &VisualTolerancePolicy,
) -> CrossEditorEquivalence {
    let cap = diagnosis.capabilities.iter().find(|c| c.name == operation);
    let capability_available = cap.is_some_and(|c| c.status == CapabilityStatus::Verified);
    let capability_note = if capability_available {
        None
    } else {
        Some(
            cap.and_then(|c| c.note.clone())
                .unwrap_or_else(|| format!("capability '{operation}' unavailable in TraceDraw")),
        )
    };

    let candidate = EditorReferenceEvidence {
        editor_name: diagnosis.engine_name.clone(),
        engine_version: diagnosis.engine_version.clone(),
        operation: operation.to_owned(),
        capability_available,
        capability_note,
        icc_preserved: tracedraw_icc_preserved,
        output_dimensions_mm: tracedraw_output_dimensions_mm,
        pixel_dimensions: tracedraw_pixel_dimensions,
        fidelity_blocked: tracedraw_fidelity_blocked,
    };

    evaluate_cross_editor_equivalence(reference_editor, &candidate, metrics, policy)
}

struct WalkCtx<'a> {
    doc: &'a Document,
    profile: &'a mut DocumentFidelityProfile,
    visiting_symbols: HashSet<usize>,
    allow_headless_supported_gaussian: bool,
}

fn walk_shape(shape: &Shape, ctx: &mut WalkCtx<'_>, depth: usize) -> Result<(), PreviewError> {
    if !shape.visible {
        return Ok(());
    }
    if depth > MAX_NESTING_DEPTH {
        return Err(PreviewError::InvalidArtifact);
    }

    let obj_id = shape
        .uid
        .map(|u| u.to_string())
        .or_else(|| shape.name.clone())
        .or_else(|| Some(shape.id.raw().to_string()));

    collect_fill_colors(&shape.fill, &obj_id, ctx, depth)?;
    for extra in &shape.extra_fills {
        collect_fill_colors(extra, &obj_id, ctx, depth)?;
    }
    if let Some(stroke) = &shape.stroke {
        collect_stroke_colors(stroke, &obj_id, ctx, depth)?;
    }
    for extra in &shape.extra_strokes {
        collect_stroke_colors(extra, &obj_id, ctx, depth)?;
    }
    if let Some(looks) = &shape.fill_looks {
        for look in looks.iter() {
            if look.blur.abs() > 1e-9 {
                ctx.profile.effects.push(EffectFeature {
                    object_id: obj_id.clone(),
                    kind: "gaussian_blur".into(),
                    support: EffectSupport::PreservedLive,
                });
            }
        }
    }

    if shape.cmyk_bitmap || shape.picture_inks.is_some() {
        ctx.profile.color_models.insert(ColorModel::Cmyk);
    }

    if shape.opacity < 1.0 - 1e-6 {
        ctx.profile.transparencies.push(TransparencyFeature {
            object_id: obj_id.clone(),
            kind: TransparencyFeatureKind::UniformOpacity,
        });
    }
    if shape.opacity_mask.is_some() {
        ctx.profile.transparencies.push(TransparencyFeature {
            object_id: obj_id.clone(),
            kind: TransparencyFeatureKind::OpacityMask,
        });
    }
    if shape.group_look.is_some_and(|g| !g.is_plain()) {
        ctx.profile.transparencies.push(TransparencyFeature {
            object_id: obj_id.clone(),
            kind: TransparencyFeatureKind::GroupIsolationOrKnockout,
        });
    }
    if shape.overprint_fill || shape.overprint_outline {
        ctx.profile.transparencies.push(TransparencyFeature {
            object_id: obj_id.clone(),
            kind: TransparencyFeatureKind::Overprint,
        });
    }

    if let Some(shadow) = &shape.shadow {
        record_color(shadow.color, ctx.profile);
        ctx.profile.transparencies.push(TransparencyFeature {
            object_id: obj_id.clone(),
            kind: TransparencyFeatureKind::UniformOpacity,
        });
        ctx.profile.effects.push(EffectFeature {
            object_id: obj_id.clone(),
            kind: "drop_shadow".into(),
            support: EffectSupport::PreservedLive,
        });
        if shadow.merge != MergeMode::Normal {
            ctx.profile.transparencies.push(TransparencyFeature {
                object_id: obj_id.clone(),
                kind: TransparencyFeatureKind::BlendMode(canonical_merge_name(shadow.merge)),
            });
        }
    }

    for effect in &shape.effects {
        inspect_effect(effect, &obj_id, ctx, depth)?;
    }

    if let Some(fx) = &shape.raster_fx {
        let prepared_on_disk = !fx.png.is_empty() && fx.source == shape.raster_source();
        let supported_for_worker_prep =
            ctx.allow_headless_supported_gaussian && is_headless_supported_raster_fx(fx, ctx.doc);
        let support = if prepared_on_disk || supported_for_worker_prep {
            EffectSupport::PreparedRaster
        } else {
            EffectSupport::UnpreparedOrStaleRaster
        };
        for item in &fx.effects {
            if item.visible {
                ctx.profile.effects.push(EffectFeature {
                    object_id: obj_id.clone(),
                    kind: format!("raster:{}", item.id),
                    support,
                });
            }
        }
    }

    match &shape.kind {
        ShapeKind::Text { spans, para, .. } => {
            if let Some(frame_fill) = &para.frame_fill {
                collect_fill_colors(frame_fill, &obj_id, ctx, depth)?;
            }
            inspect_text_spans(spans, &obj_id, ctx, depth)?;
        }
        ShapeKind::Group { children } => {
            for child in children {
                walk_shape(child, ctx, depth + 1)?;
            }
        }
        ShapeKind::ClipFrame { frame, contents } => {
            walk_shape(frame, ctx, depth + 1)?;
            for child in contents {
                walk_shape(child, ctx, depth + 1)?;
            }
        }
        ShapeKind::SymbolInstance { index } => {
            if let Some(symbol) = ctx.doc.symbols.get(*index)
                && ctx.visiting_symbols.insert(*index)
            {
                let res = walk_shape(&symbol.shape, ctx, depth + 1);
                ctx.visiting_symbols.remove(index);
                res?;
            }
        }
        ShapeKind::Table(table) => {
            collect_fill_colors(&table.cell_fill, &obj_id, ctx, depth)?;
            if let Some(border) = &table.border {
                collect_stroke_colors(border, &obj_id, ctx, depth)?;
            }
            for cell in &table.cells {
                if let Some(fill) = &cell.fill {
                    collect_fill_colors(fill, &obj_id, ctx, depth)?;
                }
                for edge in [
                    &cell.borders.top,
                    &cell.borders.right,
                    &cell.borders.bottom,
                    &cell.borders.left,
                ] {
                    if let EdgeBorder::Stroke(stroke) = edge {
                        collect_stroke_colors(stroke, &obj_id, ctx, depth)?;
                    }
                }
                inspect_text_spans(&cell.text, &obj_id, ctx, depth)?;
                if let Some(graphic) = &cell.graphic {
                    walk_shape(&graphic.shape, ctx, depth + 1)?;
                }
            }
        }
        ShapeKind::Bitmap { .. } if !shape.cmyk_bitmap && shape.picture_inks.is_none() => {
            ctx.profile.color_models.insert(ColorModel::Rgb);
        }
        _ => {}
    }

    Ok(())
}

/// Mirrors `tracedraw_render::bitmap_effects::make` support constraints without rasterizing in host.
fn is_headless_supported_raster_fx(fx: &RasterFx, doc: &Document) -> bool {
    let dpi = doc.metadata.resolution_dpi;
    if fx.effects.is_empty()
        || fx.effects.len() > MAX_HEADLESS_RASTER_FX_LEN
        || !dpi.is_finite()
        || !(1.0..=9600.0).contains(&dpi)
    {
        return false;
    }
    fx.effects.iter().all(|e| {
        let Some(radius) = e.params.get("radius").copied() else {
            return false;
        };
        let valid_extent = match e.params.get("kernel_extent") {
            None => true,
            Some(extent) => *extent == 2.0,
        };
        e.id == "gaussian_blur"
            && valid_extent
            && radius.is_finite()
            && (0.0..=250.0).contains(&radius)
    })
}

fn inspect_text_spans(
    spans: &[TextSpan],
    obj_id: &Option<String>,
    ctx: &mut WalkCtx<'_>,
    depth: usize,
) -> Result<(), PreviewError> {
    for span in spans {
        if let Some(fill) = &span.fill {
            collect_fill_colors(fill, obj_id, ctx, depth)?;
        }
        if let Some(bg) = &span.background {
            collect_fill_colors(bg, obj_id, ctx, depth)?;
        }
        if let Some(outline) = &span.outline {
            collect_stroke_colors(outline, obj_id, ctx, depth)?;
        }
        if span.overprint_fill == Some(true) || span.overprint_outline == Some(true) {
            ctx.profile.transparencies.push(TransparencyFeature {
                object_id: obj_id.clone(),
                kind: TransparencyFeatureKind::Overprint,
            });
        }
    }
    Ok(())
}

fn collect_stroke_colors(
    stroke: &Stroke,
    obj_id: &Option<String>,
    ctx: &mut WalkCtx<'_>,
    depth: usize,
) -> Result<(), PreviewError> {
    record_color(stroke.color, ctx.profile);
    if let Some(fill) = &stroke.fill {
        collect_fill_colors(fill, obj_id, ctx, depth)?;
    }
    Ok(())
}

fn inspect_effect(
    effect: &Effect,
    obj_id: &Option<String>,
    ctx: &mut WalkCtx<'_>,
    depth: usize,
) -> Result<(), PreviewError> {
    match effect {
        Effect::Lens(lens) => {
            let (name, support) = match lens {
                Lens::Brighten { .. } => ("lens:brighten", EffectSupport::PreservedLive),
                Lens::ColorAdd { color, .. } => {
                    record_color(*color, ctx.profile);
                    ("lens:color_add", EffectSupport::PreservedLive)
                }
                Lens::ColorLimit { color, .. } => {
                    record_color(*color, ctx.profile);
                    ("lens:color_limit", EffectSupport::PreservedLive)
                }
                Lens::CustomColorMap { from, to, .. } => {
                    record_color(*from, ctx.profile);
                    record_color(*to, ctx.profile);
                    ("lens:custom_color_map", EffectSupport::PreservedLive)
                }
                Lens::FishEye { .. } => ("lens:fisheye", EffectSupport::PreservedLive),
                Lens::HeatMap { .. } => ("lens:heat_map", EffectSupport::PreservedLive),
                Lens::Invert => ("lens:invert", EffectSupport::PreservedLive),
                Lens::Magnify { .. } => ("lens:magnify", EffectSupport::PreservedLive),
                Lens::TintedGrayscale { color } => {
                    record_color(*color, ctx.profile);
                    ("lens:tinted_grayscale", EffectSupport::PreservedLive)
                }
                Lens::Transparency { color, .. } => {
                    record_color(*color, ctx.profile);
                    ctx.profile.transparencies.push(TransparencyFeature {
                        object_id: obj_id.clone(),
                        kind: TransparencyFeatureKind::UniformOpacity,
                    });
                    ("lens:transparency", EffectSupport::PreservedLive)
                }
                Lens::Wireframe { fill, outline } => {
                    record_color(*fill, ctx.profile);
                    record_color(*outline, ctx.profile);
                    ("lens:wireframe", EffectSupport::PreservedLive)
                }
                // Headless worker never installs the GUI PIXEL_EFFECTS callback; Lens::Effects
                // becomes a silent no-op even in PNG previews.
                Lens::Effects { .. } => (
                    "lens:bitmap_effects",
                    EffectSupport::UnpreparedOrStaleRaster,
                ),
                Lens::Cut { shadow_color, .. } => {
                    record_color(*shadow_color, ctx.profile);
                    ("lens:cut", EffectSupport::PreservedLive)
                }
            };
            ctx.profile.effects.push(EffectFeature {
                object_id: obj_id.clone(),
                kind: name.into(),
                support,
            });
        }
        Effect::Transparency { mask, merge, .. } => {
            collect_fill_colors(mask, obj_id, ctx, depth)?;
            ctx.profile.transparencies.push(TransparencyFeature {
                object_id: obj_id.clone(),
                kind: TransparencyFeatureKind::NonUniformMask,
            });
            if *merge != MergeMode::Normal {
                ctx.profile.transparencies.push(TransparencyFeature {
                    object_id: obj_id.clone(),
                    kind: TransparencyFeatureKind::BlendMode(canonical_merge_name(*merge)),
                });
            }
        }
        Effect::InnerShadow { color, merge, .. } | Effect::OuterShadow { color, merge, .. } => {
            record_color(*color, ctx.profile);
            ctx.profile.transparencies.push(TransparencyFeature {
                object_id: obj_id.clone(),
                kind: TransparencyFeatureKind::UniformOpacity,
            });
            let kind = if matches!(effect, Effect::InnerShadow { .. }) {
                "inner_shadow"
            } else {
                "outer_shadow"
            };
            ctx.profile.effects.push(EffectFeature {
                object_id: obj_id.clone(),
                kind: kind.into(),
                support: EffectSupport::PreservedLive,
            });
            if *merge != MergeMode::Normal {
                ctx.profile.transparencies.push(TransparencyFeature {
                    object_id: obj_id.clone(),
                    kind: TransparencyFeatureKind::BlendMode(canonical_merge_name(*merge)),
                });
            }
        }
        Effect::Glow { color, merge, .. } => {
            record_color(*color, ctx.profile);
            ctx.profile.transparencies.push(TransparencyFeature {
                object_id: obj_id.clone(),
                kind: TransparencyFeatureKind::UniformOpacity,
            });
            if *merge != MergeMode::Normal {
                ctx.profile.transparencies.push(TransparencyFeature {
                    object_id: obj_id.clone(),
                    kind: TransparencyFeatureKind::BlendMode(canonical_merge_name(*merge)),
                });
            }
            ctx.profile.effects.push(EffectFeature {
                object_id: obj_id.clone(),
                kind: "glow".into(),
                support: EffectSupport::PreservedLive,
            });
        }
        Effect::ColorOverlay { color, opacity } => {
            record_color(*color, ctx.profile);
            if *opacity < 1.0 - 1e-6 {
                ctx.profile.transparencies.push(TransparencyFeature {
                    object_id: obj_id.clone(),
                    kind: TransparencyFeatureKind::UniformOpacity,
                });
            }
            ctx.profile.effects.push(EffectFeature {
                object_id: obj_id.clone(),
                kind: "color_overlay".into(),
                support: EffectSupport::PreservedLive,
            });
        }
        Effect::GradientOverlay {
            from, to, opacity, ..
        } => {
            record_color(*from, ctx.profile);
            record_color(*to, ctx.profile);
            if *opacity < 1.0 - 1e-6 {
                ctx.profile.transparencies.push(TransparencyFeature {
                    object_id: obj_id.clone(),
                    kind: TransparencyFeatureKind::UniformOpacity,
                });
            }
            ctx.profile.effects.push(EffectFeature {
                object_id: obj_id.clone(),
                kind: "gradient_overlay".into(),
                support: EffectSupport::PreservedLive,
            });
        }
        Effect::FillOpacity { opacity } => {
            if *opacity < 1.0 - 1e-6 {
                ctx.profile.transparencies.push(TransparencyFeature {
                    object_id: obj_id.clone(),
                    kind: TransparencyFeatureKind::UniformOpacity,
                });
            }
        }
        Effect::Feather { .. } => {
            ctx.profile.transparencies.push(TransparencyFeature {
                object_id: obj_id.clone(),
                kind: TransparencyFeatureKind::NonUniformMask,
            });
            ctx.profile.effects.push(EffectFeature {
                object_id: obj_id.clone(),
                kind: "feather".into(),
                support: EffectSupport::PreservedLive,
            });
        }
        Effect::BlendIf { .. } => {
            ctx.profile.transparencies.push(TransparencyFeature {
                object_id: obj_id.clone(),
                kind: TransparencyFeatureKind::NonUniformMask,
            });
            ctx.profile.effects.push(EffectFeature {
                object_id: obj_id.clone(),
                kind: "blend_if".into(),
                support: EffectSupport::PreservedLive,
            });
        }
        Effect::Blend { end, .. } => {
            ctx.profile.effects.push(EffectFeature {
                object_id: obj_id.clone(),
                kind: "blend".into(),
                support: EffectSupport::PreservedLive,
            });
            walk_shape(end, ctx, depth + 1)?;
        }
        Effect::PathPattern { pattern, .. } => {
            ctx.profile.effects.push(EffectFeature {
                object_id: obj_id.clone(),
                kind: "path_pattern".into(),
                support: EffectSupport::PreservedLive,
            });
            walk_shape(pattern, ctx, depth + 1)?;
        }
        Effect::Contour {
            fill_to,
            outline_to,
            fill_end_to,
            ..
        } => {
            record_color(*fill_to, ctx.profile);
            if let Some(c) = outline_to {
                record_color(*c, ctx.profile);
            }
            if let Some(c) = fill_end_to {
                record_color(*c, ctx.profile);
            }
            ctx.profile.effects.push(EffectFeature {
                object_id: obj_id.clone(),
                kind: "contour".into(),
                support: EffectSupport::PreservedLive,
            });
        }
        Effect::Extrude {
            shade_from,
            shade_to,
            solid,
            ..
        } => {
            if let Some(c) = shade_from {
                record_color(*c, ctx.profile);
            }
            if let Some(c) = shade_to {
                record_color(*c, ctx.profile);
            }
            if let Some(c) = solid {
                record_color(*c, ctx.profile);
            }
            ctx.profile.effects.push(EffectFeature {
                object_id: obj_id.clone(),
                kind: "extrude".into(),
                support: EffectSupport::PreservedLive,
            });
        }
        Effect::Bevel {
            shadow_color,
            light_color,
            emboss_color,
            ..
        } => {
            record_color(*shadow_color, ctx.profile);
            record_color(*light_color, ctx.profile);
            if let Some(c) = emboss_color {
                record_color(*c, ctx.profile);
            }
            ctx.profile.effects.push(EffectFeature {
                object_id: obj_id.clone(),
                kind: "bevel".into(),
                support: EffectSupport::PreservedLive,
            });
        }
        Effect::BlockShadow { color, .. } => {
            record_color(*color, ctx.profile);
            ctx.profile.effects.push(EffectFeature {
                object_id: obj_id.clone(),
                kind: "block_shadow".into(),
                support: EffectSupport::PreservedLive,
            });
        }
        Effect::Spray { color, .. } => {
            record_color(*color, ctx.profile);
            ctx.profile.effects.push(EffectFeature {
                object_id: obj_id.clone(),
                kind: "spray".into(),
                support: EffectSupport::PreservedLive,
            });
        }
        Effect::Tiles { color, .. } => {
            record_color(*color, ctx.profile);
            ctx.profile.effects.push(EffectFeature {
                object_id: obj_id.clone(),
                kind: "tiles".into(),
                support: EffectSupport::PreservedLive,
            });
        }
        Effect::LivePaint { fills, outline, .. } => {
            for (_, _, c) in fills {
                record_color(*c, ctx.profile);
            }
            if let Some(stroke) = outline {
                collect_stroke_colors(stroke, obj_id, ctx, depth)?;
            }
            ctx.profile.effects.push(EffectFeature {
                object_id: obj_id.clone(),
                kind: "live_paint".into(),
                support: EffectSupport::PreservedLive,
            });
        }
        Effect::Halftone { color, .. } => {
            record_color(*color, ctx.profile);
            ctx.profile.effects.push(EffectFeature {
                object_id: obj_id.clone(),
                kind: "halftone".into(),
                support: EffectSupport::PreservedLive,
            });
        }
        other => {
            let kind = match other {
                Effect::Distort(_) => "distort",
                Effect::Envelope { .. } => "envelope",
                Effect::Perspective { .. } => "perspective",
                Effect::MeshEnvelope { .. } => "mesh_envelope",
                Effect::GaussianBlur { .. } => "gaussian_blur",
                _ => "live_effect",
            };
            ctx.profile.effects.push(EffectFeature {
                object_id: obj_id.clone(),
                kind: kind.into(),
                support: EffectSupport::PreservedLive,
            });
        }
    }
    Ok(())
}

fn collect_fill_colors(
    fill: &Fill,
    obj_id: &Option<String>,
    ctx: &mut WalkCtx<'_>,
    depth: usize,
) -> Result<(), PreviewError> {
    match fill {
        Fill::None => {}
        Fill::Solid(c) => record_color(*c, ctx.profile),
        Fill::Fountain(f) => {
            for stop in &f.stops {
                record_color(stop.color, ctx.profile);
                if stop.opacity < 1.0 - 1e-6 {
                    ctx.profile.transparencies.push(TransparencyFeature {
                        object_id: obj_id.clone(),
                        kind: TransparencyFeatureKind::NonUniformMask,
                    });
                }
            }
        }
        Fill::Pattern(tracedraw_core::Pattern::TwoColor { front, back, .. }) => {
            record_color(*front, ctx.profile);
            record_color(*back, ctx.profile);
        }
        Fill::Pattern(tracedraw_core::Pattern::Bitmap { .. }) => {
            ctx.profile.color_models.insert(ColorModel::Rgb);
        }
        Fill::Pattern(tracedraw_core::Pattern::Vector { shapes, .. }) => {
            for shape in shapes {
                walk_shape(shape, ctx, depth + 1)?;
            }
        }
        Fill::Texture(t) => {
            record_color(t.color_a, ctx.profile);
            record_color(t.color_b, ctx.profile);
        }
        Fill::Mesh(m) => {
            for node in &m.nodes {
                record_color(node.color, ctx.profile);
                if node.alpha < 1.0 - 1e-6 {
                    ctx.profile.transparencies.push(TransparencyFeature {
                        object_id: obj_id.clone(),
                        kind: TransparencyFeatureKind::NonUniformMask,
                    });
                }
            }
        }
        Fill::Procedural(p) => {
            record_color(p.foreground, ctx.profile);
            if let Some(bg) = p.background {
                record_color(bg, ctx.profile);
            }
        }
    }
    Ok(())
}

fn record_color(color: Color, profile: &mut DocumentFidelityProfile) {
    let model = match color {
        Color::Rgb { .. } => ColorModel::Rgb,
        Color::Cmyk { .. } => ColorModel::Cmyk,
        Color::Gray { .. } => ColorModel::Gray,
        Color::Spot { .. } => ColorModel::Spot,
        Color::Lab { .. } => ColorModel::Lab,
        Color::Hsb { .. } => ColorModel::Hsb,
        Color::Hsl { .. } => ColorModel::Hsl,
        Color::Yiq { .. } => ColorModel::Yiq,
        Color::Registration => ColorModel::Registration,
    };
    profile.color_models.insert(model);
}

fn map_icc_color_space(cs: tracedraw_core::icc::ColorSpace) -> IccColorSpace {
    match cs {
        tracedraw_core::icc::ColorSpace::Rgb => IccColorSpace::Rgb,
        tracedraw_core::icc::ColorSpace::Cmyk => IccColorSpace::Cmyk,
        tracedraw_core::icc::ColorSpace::Gray => IccColorSpace::Gray,
        tracedraw_core::icc::ColorSpace::Lab => IccColorSpace::Lab,
        _ => IccColorSpace::Other,
    }
}

fn canonical_merge_name(merge: MergeMode) -> String {
    match merge {
        MergeMode::Normal => "normal",
        MergeMode::Add => "add",
        MergeMode::Subtract => "subtract",
        MergeMode::Difference => "difference",
        MergeMode::Multiply => "multiply",
        MergeMode::Divide => "divide",
        MergeMode::IfLighter => "lighten",
        MergeMode::IfDarker => "darken",
        MergeMode::Texturize => "texturize",
        MergeMode::Hue => "hue",
        MergeMode::Saturation => "saturation",
        MergeMode::Color => "color",
        MergeMode::Lightness => "luminosity",
        MergeMode::Invert => "invert",
        MergeMode::And => "and",
        MergeMode::Or => "or",
        MergeMode::Xor => "xor",
        MergeMode::Red => "red",
        MergeMode::Green => "green",
        MergeMode::Blue => "blue",
        MergeMode::Behind => "behind",
        MergeMode::Screen => "screen",
        MergeMode::Overlay => "overlay",
        MergeMode::SoftLight => "soft-light",
        MergeMode::HardLight => "hard-light",
        MergeMode::ColorDodge => "color-dodge",
        MergeMode::ColorBurn => "color-burn",
        MergeMode::Exclusion => "exclusion",
    }
    .into()
}

fn pdf_supported_blend_modes() -> BTreeSet<String> {
    [
        "normal",
        "multiply",
        "screen",
        "overlay",
        "darken",
        "lighten",
        "color-dodge",
        "color-burn",
        "hard-light",
        "soft-light",
        "difference",
        "exclusion",
        "hue",
        "saturation",
        "color",
        "luminosity",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

fn svg_supported_blend_modes() -> BTreeSet<String> {
    // Note: "invert" is intentionally omitted because SVG drop-shadows map MergeMode::Invert to
    // CSS mix-blend-mode: exclusion rather than backdrop inversion.
    [
        "normal",
        "multiply",
        "screen",
        "overlay",
        "darken",
        "lighten",
        "color-dodge",
        "color-burn",
        "hard-light",
        "soft-light",
        "difference",
        "exclusion",
        "hue",
        "saturation",
        "color",
        "luminosity",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

fn decode_svg_text(bytes: &[u8]) -> Result<String, PreviewError> {
    if bytes.len() > 2 && bytes[0] == 0x1f && bytes[1] == 0x8b {
        let mut decoder = GzDecoder::new(bytes).take(MAX_SVGZ_BYTES + 1);
        let mut raw = Vec::new();
        decoder
            .read_to_end(&mut raw)
            .map_err(|_| PreviewError::InvalidArtifact)?;
        if (raw.len() as u64) > MAX_SVGZ_BYTES {
            return Err(PreviewError::InvalidArtifact);
        }
        String::from_utf8(raw).map_err(|_| PreviewError::InvalidArtifact)
    } else {
        String::from_utf8(bytes.to_vec()).map_err(|_| PreviewError::InvalidArtifact)
    }
}

/// Extracts the ICC stream referenced by `/DestOutputProfile <id> 0 R` inside a PDF
/// `/Type /OutputIntent` object, anchored on object boundaries and immune to `/Info` strings.
fn extract_pdf_dest_output_profile(pdf: &[u8]) -> Option<Vec<u8>> {
    let mut search_from = 0usize;
    let target_obj_id = loop {
        let intent_rel = find_subslice(&pdf[search_from..], b"/Type /OutputIntent")?;
        let intent_pos = search_from + intent_rel;
        let endobj_rel = find_subslice(&pdf[intent_pos..], b"endobj")?;
        let intent_slice = &pdf[intent_pos..intent_pos + endobj_rel];
        if let Some(dest_rel) = find_subslice(intent_slice, b"/DestOutputProfile ") {
            let rest = &intent_slice[dest_rel + b"/DestOutputProfile ".len()..];
            let digits_end = rest.iter().position(|b| !b.is_ascii_digit())?;
            if digits_end > 0 && rest[digits_end..].starts_with(b" 0 R") {
                break std::str::from_utf8(&rest[..digits_end]).ok()?.to_owned();
            }
        }
        search_from = intent_pos + endobj_rel;
    };

    let obj_body = find_pdf_object_body(pdf, &target_obj_id)?;
    let (dict_bytes, after_stream) = split_pdf_stream(obj_body)?;

    let len_pos = find_subslice(dict_bytes, b"/Length ")?;
    let len_rest = &dict_bytes[len_pos + b"/Length ".len()..];
    let len_end = len_rest.iter().position(|b| !b.is_ascii_digit())?;
    if len_end == 0 {
        return None;
    }
    let stream_len: usize = std::str::from_utf8(&len_rest[..len_end])
        .ok()?
        .parse()
        .ok()?;
    let raw_stream = after_stream.get(..stream_len)?;
    let trailer = after_stream.get(stream_len..)?;
    if !(trailer.starts_with(b"\nendstream")
        || trailer.starts_with(b"\r\nendstream")
        || trailer.starts_with(b"endstream"))
    {
        return None;
    }

    if let Some(filter_pos) = find_subslice(dict_bytes, b"/Filter") {
        let filter_slice = &dict_bytes[filter_pos..];
        if find_subslice(filter_slice, b"/FlateDecode").is_some() {
            let mut dec = ZlibDecoder::new(raw_stream).take(16 * 1024 * 1024);
            let mut out = Vec::new();
            dec.read_to_end(&mut out).ok()?;
            return Some(out);
        }
        return None;
    }

    Some(raw_stream.to_vec())
}

fn find_pdf_object_body<'a>(pdf: &'a [u8], obj_id: &str) -> Option<&'a [u8]> {
    let header_lf = format!("{obj_id} 0 obj\n");
    let header_crlf = format!("{obj_id} 0 obj\r\n");
    let mut pos = 0usize;
    while pos < pdf.len() {
        let line_start = pos;
        let remaining = &pdf[line_start..];
        let body_start = if remaining.starts_with(header_lf.as_bytes()) {
            Some(line_start + header_lf.len())
        } else if remaining.starts_with(header_crlf.as_bytes()) {
            Some(line_start + header_crlf.len())
        } else {
            None
        };
        if let Some(start) = body_start {
            let end_rel = find_subslice(&pdf[start..], b"endobj")?;
            return Some(&pdf[start..start + end_rel]);
        }
        match remaining.iter().position(|&b| b == b'\n') {
            Some(nl) => pos = line_start + nl + 1,
            None => break,
        }
    }
    None
}

fn split_pdf_stream(obj_body: &[u8]) -> Option<(&[u8], &[u8])> {
    if let Some(pos) = find_subslice(obj_body, b"stream\r\n") {
        return Some((&obj_body[..pos], &obj_body[pos + b"stream\r\n".len()..]));
    }
    if let Some(pos) = find_subslice(obj_body, b"stream\n") {
        return Some((&obj_body[..pos], &obj_body[pos + b"stream\n".len()..]));
    }
    None
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}
