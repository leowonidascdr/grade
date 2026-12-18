use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use grade_connector_ipc::{
    ApplyPlanParams, ApplyPlanResult, BoundsMm, BoxAlign, CreatedObjectInfo, ExportFormat,
    ExportUnitParams, ExportUnitResult, FitMode, ObjectTarget, PlanOperation, PreviewCalibration,
    RPC_ERR_CLIP_FAILED, RPC_ERR_EXPORT_FAILED, RPC_ERR_FLATTENED_TARGET, RPC_ERR_INTERNAL,
    RPC_ERR_INVALID_PARAMS, RPC_ERR_RENDER_FAILED, RPC_ERR_SECURITY_VIOLATION,
    RPC_ERR_TARGET_AMBIGUOUS, RPC_ERR_TARGET_NOT_FOUND, RPC_ERR_TEXT_OVERFLOW, RenderPreviewParams,
    RenderPreviewResult, TextMeasurement, TextOverflowPolicy, TransformSpec,
    validate_confined_output_path, write_atomic_confined,
};
use tracedraw_core::document::{
    Shape, ShapeKind, TDRAW_FORMAT_VERSION, TextSpan, Uid, text_outline::TextRequest,
};
use tracedraw_core::id::{LayerId, ShapeId};
use tracedraw_core::{Affine, Command as TdCommand, Document, Engine};
use tracedraw_io::pdf::{PdfOptions, PdfStandard};
use tracedraw_io::svg::{SvgOptions, SvgText};

use crate::engine::{
    WorkerError, collect_missing_fonts, font_available_for_document, inspect_document,
    load_verified_document, prepare_loaded_document, shape_bounds_in_page_space,
};

static UID_SEED_COUNTER: AtomicU64 = AtomicU64::new(1);
const MAX_DPI: f64 = 1200.0;

struct ResolvedTarget {
    shape_id: ShapeId,
    layer_id: LayerId,
    page_height_mm: f64,
}

/// Applies an atomic plan of operations to a session-confined working copy and writes the
/// updated native `.tdraw` state atomically on success (writing nothing on any error).
///
/// # Errors
///
/// Returns [`WorkerError`] with specific Phase 2 error codes for missing/ambiguous targets,
/// flattened bitmaps, text overflow, clipping failure, confinement breach, or revision mismatch.
pub fn apply_plan(
    session_dir: &Path,
    session_id: &str,
    params: &ApplyPlanParams,
) -> Result<ApplyPlanResult, WorkerError> {
    let loaded = load_verified_document(
        session_dir,
        Path::new(&params.working_copy_path),
        &params.expected_revision_sha256,
    )?;

    let target_output: PathBuf = match &params.output_path {
        Some(path) => validate_confined_output_path(session_dir, Path::new(path))
            .map_err(|e| WorkerError::new(RPC_ERR_SECURITY_VIOLATION, e.to_string()))?,
        None => {
            validate_confined_output_path(session_dir, &session_dir.join("working-state.tdraw"))
                .map_err(|e| WorkerError::new(RPC_ERR_SECURITY_VIOLATION, e.to_string()))?
        }
    };

    let mut engine = Engine::new(loaded.doc);
    let mut aliases: BTreeMap<String, ShapeId> = BTreeMap::new();
    let mut existing_uids = collect_all_uids(engine.document());
    let mut uid_state = fresh_uid_state();
    let mut text_measurements: Vec<TextMeasurement> = Vec::new();
    let mut clipped_mold_uids: Vec<(ShapeId, Uid)> = Vec::new();

    for op in &params.operations {
        match op {
            PlanOperation::CloneObject {
                source,
                alias,
                new_name,
                offset_x_mm,
                offset_y_mm,
            } => {
                if alias.is_empty() || aliases.contains_key(alias) {
                    return Err(WorkerError::new(
                        RPC_ERR_INVALID_PARAMS,
                        "clone alias must be non-empty and unique within the plan",
                    ));
                }
                if !offset_x_mm.is_finite() || !offset_y_mm.is_finite() {
                    return Err(WorkerError::new(
                        RPC_ERR_INVALID_PARAMS,
                        "clone offsets must be finite values",
                    ));
                }

                let resolved = resolve_target(engine.document(), &aliases, source)?;
                let mut cloned = engine
                    .document()
                    .find_shape(resolved.shape_id)
                    .ok_or_else(|| {
                        WorkerError::new(RPC_ERR_TARGET_NOT_FOUND, "source shape disappeared")
                    })?
                    .clone();

                let parent_t = engine
                    .document()
                    .parent_transform(resolved.shape_id)
                    .unwrap_or(Affine::IDENTITY);
                if parent_t != Affine::IDENTITY {
                    cloned.transform = parent_t * cloned.transform;
                }

                // Grade Y-down positive offset_y moves downward => negative delta_y in engine Y-up.
                let delta = Affine::translate((*offset_x_mm, -*offset_y_mm));
                cloned.transform_by(delta);
                cloned.carry_fills(delta, Affine::IDENTITY);

                rekey_shape_tree(&mut cloned, &mut engine, &mut uid_state, &mut existing_uids);
                if let Some(name) = new_name {
                    cloned.name = Some(name.clone());
                }
                let cloned_id = cloned.id;

                engine
                    .run_batch(
                        "grade_clone_object",
                        &[TdCommand::AddShape {
                            layer: resolved.layer_id,
                            shape: cloned,
                        }],
                    )
                    .map_err(|e| {
                        WorkerError::new(RPC_ERR_INTERNAL, format!("clone failed: {e}"))
                    })?;

                aliases.insert(alias.clone(), cloned_id);
            }
            PlanOperation::TransformObject { target, transform } => {
                let resolved = resolve_target(engine.document(), &aliases, target)?;
                let affine = compute_page_affine(
                    engine.document(),
                    resolved.shape_id,
                    resolved.page_height_mm,
                    transform,
                )?;
                engine
                    .run_batch(
                        "grade_transform_object",
                        &[TdCommand::TransformShapes {
                            shapes: vec![resolved.shape_id],
                            transform: affine,
                        }],
                    )
                    .map_err(|e| {
                        WorkerError::new(RPC_ERR_INTERNAL, format!("transform failed: {e}"))
                    })?;
            }
            PlanOperation::ClipToMold { mold, contents } => {
                if contents.is_empty() {
                    return Err(WorkerError::new(
                        RPC_ERR_CLIP_FAILED,
                        "clip_to_mold requires at least one content object",
                    ));
                }
                let resolved_mold = resolve_target(engine.document(), &aliases, mold)?;
                let mold_shape = engine
                    .document()
                    .find_shape(resolved_mold.shape_id)
                    .ok_or_else(|| {
                        WorkerError::new(RPC_ERR_TARGET_NOT_FOUND, "mold shape not found")
                    })?;
                let mold_uid = mold_shape.uid;
                if mold_shape.kind.is_open_curve() {
                    return Err(WorkerError::new(
                        RPC_ERR_CLIP_FAILED,
                        "mold contour must be closed",
                    ));
                }
                match &mold_shape.kind {
                    ShapeKind::Bitmap { .. } => {
                        return Err(WorkerError::new(
                            RPC_ERR_FLATTENED_TARGET,
                            "cannot clip into a flattened bitmap target",
                        ));
                    }
                    ShapeKind::Group { .. } | ShapeKind::Text { .. } => {
                        return Err(WorkerError::new(
                            RPC_ERR_CLIP_FAILED,
                            "mold target must be a vector contour or clip frame",
                        ));
                    }
                    _ => {}
                }

                let mut content_ids = Vec::with_capacity(contents.len());
                for item in contents {
                    let res_item = resolve_target(engine.document(), &aliases, item)?;
                    if res_item.shape_id == resolved_mold.shape_id {
                        return Err(WorkerError::new(
                            RPC_ERR_CLIP_FAILED,
                            "mold cannot be placed inside itself",
                        ));
                    }
                    content_ids.push(res_item.shape_id);
                }

                engine
                    .run_batch(
                        "grade_clip_to_mold",
                        &[TdCommand::PlaceInside {
                            contents: content_ids,
                            frame: resolved_mold.shape_id,
                        }],
                    )
                    .map_err(|e| {
                        WorkerError::new(RPC_ERR_CLIP_FAILED, format!("clip_to_mold failed: {e}"))
                    })?;
                if let Some(uid) = mold_uid {
                    clipped_mold_uids.push((resolved_mold.shape_id, uid));
                }
            }
            PlanOperation::SetText {
                target,
                new_text,
                overflow_policy,
            } => {
                let meas =
                    apply_set_text(&mut engine, &aliases, target, new_text, overflow_policy)?;
                text_measurements.push(meas);
            }
        }
    }

    let mut final_doc = engine.document().clone();
    for (mold_shape_id, uid) in clipped_mold_uids {
        transfer_clipped_mold_uid(&mut final_doc, mold_shape_id, uid);
    }
    let mut warnings = loaded.import_warnings;
    prepare_loaded_document(&mut final_doc, &mut warnings);

    let mut created_objects = BTreeMap::new();
    for (alias, shape_id) in &aliases {
        if let Ok(resolved) = resolve_target(
            &final_doc,
            &aliases,
            &ObjectTarget::LocalId {
                local_id: shape_id.raw(),
            },
        ) && let Some(shape) = final_doc.find_shape(*shape_id)
        {
            let parent_t = final_doc
                .parent_transform(*shape_id)
                .unwrap_or(Affine::IDENTITY);
            let raw_rect = shape_bounds_in_page_space(shape, parent_t);
            let bounds_mm = BoundsMm::from_y_up(
                resolved.page_height_mm,
                raw_rect.x0,
                raw_rect.y0,
                raw_rect.x1,
                raw_rect.y1,
            )
            .map_err(|e| WorkerError::new(RPC_ERR_INTERNAL, e.to_string()))?;
            created_objects.insert(
                alias.clone(),
                CreatedObjectInfo {
                    local_id: shape.id.raw(),
                    persistent_uid: shape.uid.map(|u| u.to_string()),
                    bounds_mm,
                },
            );
        }
    }

    let mut tdraw_bytes = Vec::new();
    final_doc
        .write_tdraw_version(&mut tdraw_bytes, TDRAW_FORMAT_VERSION)
        .map_err(|e| {
            WorkerError::new(
                RPC_ERR_INTERNAL,
                format!("failed to encode working state: {e}"),
            )
        })?;

    let (saved_path, new_revision_sha256) =
        write_atomic_confined(session_dir, &target_output, &tdraw_bytes)
            .map_err(|e| WorkerError::new(RPC_ERR_INTERNAL, e.to_string()))?;

    let document = inspect_document(
        &final_doc,
        "tdraw".to_string(),
        warnings,
        loaded.skipped_objects,
    )?;

    Ok(ApplyPlanResult {
        session_id: session_id.to_string(),
        working_copy_path: saved_path.to_string_lossy().into_owned(),
        revision_sha256: new_revision_sha256,
        created_objects,
        text_measurements,
        document,
    })
}

/// Renders a calibrated whole-page PNG preview into a session-confined staging file.
///
/// # Errors
///
/// Returns [`WorkerError`] on confinement breach, invalid DPI/page index, or rasterization failure.
pub fn render_preview(
    session_dir: &Path,
    session_id: &str,
    params: &RenderPreviewParams,
) -> Result<RenderPreviewResult, WorkerError> {
    if !params.dpi.is_finite() || params.dpi <= 0.0 || params.dpi > MAX_DPI {
        return Err(WorkerError::new(
            RPC_ERR_INVALID_PARAMS,
            "preview DPI must be finite and within (0, 1200]",
        ));
    }

    let loaded = load_verified_document(
        session_dir,
        Path::new(&params.working_copy_path),
        &params.expected_revision_sha256,
    )?;

    let out_target = validate_confined_output_path(session_dir, Path::new(&params.output_path))
        .map_err(|e| WorkerError::new(RPC_ERR_SECURITY_VIOLATION, e.to_string()))?;

    let page = loaded.doc.pages.get(params.page_index).ok_or_else(|| {
        WorkerError::new(
            RPC_ERR_INVALID_PARAMS,
            format!("page_index {} out of range", params.page_index),
        )
    })?;

    let pixmap = tracedraw_render::render_page_export_image(&loaded.doc, page.id, params.dpi)
        .ok_or_else(|| {
            WorkerError::new(
                RPC_ERR_RENDER_FAILED,
                "engine failed to render page preview",
            )
        })?;

    let calibration = PreviewCalibration::from_page_render(
        page.size.width,
        page.size.height,
        pixmap.width(),
        pixmap.height(),
        params.dpi,
    )
    .map_err(|e| WorkerError::new(RPC_ERR_RENDER_FAILED, e.to_string()))?;

    let png_bytes = pixmap
        .encode_png()
        .map_err(|e| WorkerError::new(RPC_ERR_RENDER_FAILED, format!("PNG encode failed: {e}")))?;

    let (saved_path, output_sha256) =
        write_atomic_confined(session_dir, &out_target, &png_bytes)
            .map_err(|e| WorkerError::new(RPC_ERR_RENDER_FAILED, e.to_string()))?;

    let missing_fonts = collect_missing_fonts(tracedraw_text::fonts(), &loaded.doc);

    Ok(RenderPreviewResult {
        session_id: session_id.to_string(),
        revision_sha256: loaded.revision_sha256,
        output_path: saved_path.to_string_lossy().into_owned(),
        output_sha256,
        output_bytes: png_bytes.len(),
        calibration,
        missing_fonts,
    })
}

/// Exports a session-confined working copy to `.tdraw`, `.svg`, `.pdf`, `.png`, or `.cdr`
/// inside the session staging directory.
///
/// # Errors
///
/// Returns [`WorkerError`] on confinement breach, invalid parameters, or export encoding failure.
pub fn export_unit(
    session_dir: &Path,
    session_id: &str,
    params: &ExportUnitParams,
) -> Result<ExportUnitResult, WorkerError> {
    let loaded = load_verified_document(
        session_dir,
        Path::new(&params.working_copy_path),
        &params.expected_revision_sha256,
    )?;

    let out_target = validate_confined_output_path(session_dir, Path::new(&params.output_path))
        .map_err(|e| WorkerError::new(RPC_ERR_SECURITY_VIOLATION, e.to_string()))?;

    let mut warnings = loaded.warnings;
    let mut embedded_fonts = Vec::new();
    let mut restricted_fonts_to_curves = Vec::new();
    let missing_fonts = collect_missing_fonts(tracedraw_text::fonts(), &loaded.doc);

    let bytes: Vec<u8> = match params.format {
        ExportFormat::Tdraw => {
            let mut buf = Vec::new();
            loaded
                .doc
                .write_tdraw_version(&mut buf, TDRAW_FORMAT_VERSION)
                .map_err(|e| {
                    WorkerError::new(RPC_ERR_EXPORT_FAILED, format!("TDRAW export failed: {e}"))
                })?;
            buf
        }
        ExportFormat::Svg => {
            if params.page_index >= loaded.doc.pages.len() {
                return Err(WorkerError::new(
                    RPC_ERR_INVALID_PARAMS,
                    format!("page_index {} out of range", params.page_index),
                ));
            }
            let opts = SvgOptions {
                text: if params.text_as_curves {
                    SvgText::Curves
                } else {
                    SvgText::Text
                },
            };
            tracedraw_io::svg::page_to_svg_with(&loaded.doc, params.page_index, &opts).into_bytes()
        }
        ExportFormat::Pdf => {
            let mut opts = PdfOptions::default();
            opts.text.as_curves = params.text_as_curves;
            if let Some(profile_data) = &loaded.doc.cmyk_profile
                && let Ok(profile) = tracedraw_core::icc::Profile::parse(&profile_data.data)
                && profile.color_space() == tracedraw_core::icc::ColorSpace::Cmyk
            {
                // Preserve original CMYK ICC profile in OutputIntents without forcing RGB->CMYK
                // conversion or flattening live transparencies (PLG-02, D05).
                opts.standard = PdfStandard::X4;
            }
            let (pdf_bytes, report) = tracedraw_io::pdf::document_to_pdf_report(&loaded.doc, &opts);
            embedded_fonts = report.embedded;
            restricted_fonts_to_curves = report.restricted;
            pdf_bytes
        }
        ExportFormat::Png => {
            let page = loaded.doc.pages.get(params.page_index).ok_or_else(|| {
                WorkerError::new(
                    RPC_ERR_INVALID_PARAMS,
                    format!("page_index {} out of range", params.page_index),
                )
            })?;
            let dpi = params.dpi.unwrap_or(150.0);
            if !dpi.is_finite() || dpi <= 0.0 || dpi > MAX_DPI {
                return Err(WorkerError::new(
                    RPC_ERR_INVALID_PARAMS,
                    "export PNG DPI must be finite and within (0, 1200]",
                ));
            }
            let pm = tracedraw_render::render_page_export_image(&loaded.doc, page.id, dpi)
                .ok_or_else(|| {
                    WorkerError::new(RPC_ERR_EXPORT_FAILED, "PNG rasterization returned no image")
                })?;
            pm.encode_png().map_err(|e| {
                WorkerError::new(RPC_ERR_EXPORT_FAILED, format!("PNG encode failed: {e}"))
            })?
        }
        ExportFormat::Cdr => {
            let version = params.cdr_version.unwrap_or(27);
            if !(7..=27).contains(&version) {
                return Err(WorkerError::new(
                    RPC_ERR_INVALID_PARAMS,
                    format!("unsupported CDR version {version}; expected 7..=27"),
                ));
            }
            let cdr_bytes = tracedraw_cdr::write::document_to_cdr_version(&loaded.doc, version);
            if let Ok(findings) = tracedraw_cdr::check::check_bytes(&cdr_bytes) {
                for finding in findings {
                    warnings.push(format!("cdr-check: {finding:?}"));
                }
            }
            cdr_bytes
        }
    };

    let (saved_path, output_sha256) = write_atomic_confined(session_dir, &out_target, &bytes)
        .map_err(|e| WorkerError::new(RPC_ERR_EXPORT_FAILED, e.to_string()))?;

    Ok(ExportUnitResult {
        session_id: session_id.to_string(),
        revision_sha256: loaded.revision_sha256,
        format: params.format,
        output_path: saved_path.to_string_lossy().into_owned(),
        output_sha256,
        output_bytes: bytes.len(),
        warnings,
        embedded_fonts,
        restricted_fonts_to_curves,
        missing_fonts,
    })
}

fn apply_set_text(
    engine: &mut Engine,
    aliases: &BTreeMap<String, ShapeId>,
    target: &ObjectTarget,
    new_text: &str,
    overflow_policy: &TextOverflowPolicy,
) -> Result<TextMeasurement, WorkerError> {
    let resolved = resolve_target(engine.document(), aliases, target)?;
    let target_shape = engine
        .document()
        .find_shape(resolved.shape_id)
        .ok_or_else(|| WorkerError::new(RPC_ERR_TARGET_NOT_FOUND, "text target not found"))?;

    let (new_kind, span_font_family) = match &target_shape.kind {
        ShapeKind::Bitmap { .. } => {
            return Err(WorkerError::new(
                RPC_ERR_FLATTENED_TARGET,
                "target is a flattened bitmap, not editable text",
            ));
        }
        ShapeKind::Text {
            spans,
            origin,
            frame,
            align,
            para,
            on_path,
        } => {
            let mut template = spans
                .first()
                .cloned()
                .unwrap_or_else(|| TextSpan::new("", "Arial", 12.0));
            let font_family = template.font_family.clone();
            template.text = new_text.to_string();
            (
                ShapeKind::Text {
                    spans: vec![template],
                    origin: *origin,
                    frame: *frame,
                    align: *align,
                    para: para.clone(),
                    on_path: on_path.clone(),
                },
                font_family,
            )
        }
        _ => {
            return Err(WorkerError::new(
                RPC_ERR_INVALID_PARAMS,
                "target object is not a text shape",
            ));
        }
    };

    engine
        .run_batch(
            "grade_set_text",
            &[TdCommand::SetShapeKind {
                shape: resolved.shape_id,
                kind: new_kind,
            }],
        )
        .map_err(|e| WorkerError::new(RPC_ERR_INTERNAL, format!("set_text failed: {e}")))?;

    let fonts = tracedraw_text::fonts();
    let missing_font = !span_font_family.is_empty()
        && !font_available_for_document(fonts, engine.document(), &span_font_family);
    let missing_font_substitute = if missing_font {
        fonts.substitute(&span_font_family)
    } else {
        None
    };

    let (mut bounds_mm, paragraph_overflow, raw_rect) = measure_text_shape(
        engine.document(),
        resolved.shape_id,
        resolved.page_height_mm,
    )?;
    let mut horizontal_scale_applied = 1.0;

    match overflow_policy {
        TextOverflowPolicy::ReportOnly => {}
        TextOverflowPolicy::BlockIfExceeds {
            max_width_mm,
            max_height_mm,
        } => {
            if paragraph_overflow {
                return Err(WorkerError::new(
                    RPC_ERR_TEXT_OVERFLOW,
                    "paragraph text overflows its frame",
                ));
            }
            if let Some(max_w) = max_width_mm {
                if !max_w.is_finite() || *max_w <= 0.0 {
                    return Err(WorkerError::new(
                        RPC_ERR_INVALID_PARAMS,
                        "max_width_mm must be finite and positive",
                    ));
                }
                if bounds_mm.width_mm() > *max_w + 1e-6 {
                    return Err(WorkerError::new(
                        RPC_ERR_TEXT_OVERFLOW,
                        format!(
                            "text width {:.3} mm exceeds allowed {:.3} mm",
                            bounds_mm.width_mm(),
                            max_w
                        ),
                    ));
                }
            }
            if let Some(max_h) = max_height_mm {
                if !max_h.is_finite() || *max_h <= 0.0 {
                    return Err(WorkerError::new(
                        RPC_ERR_INVALID_PARAMS,
                        "max_height_mm must be finite and positive",
                    ));
                }
                if bounds_mm.height_mm() > *max_h + 1e-6 {
                    return Err(WorkerError::new(
                        RPC_ERR_TEXT_OVERFLOW,
                        format!(
                            "text height {:.3} mm exceeds allowed {:.3} mm",
                            bounds_mm.height_mm(),
                            max_h
                        ),
                    ));
                }
            }
        }
        TextOverflowPolicy::FitWidth {
            max_width_mm,
            min_horizontal_scale,
        } => {
            if !max_width_mm.is_finite()
                || *max_width_mm <= 0.0
                || !min_horizontal_scale.is_finite()
                || *min_horizontal_scale <= 0.0
                || *min_horizontal_scale > 1.0
            {
                return Err(WorkerError::new(
                    RPC_ERR_INVALID_PARAMS,
                    "invalid FitWidth parameters",
                ));
            }
            if paragraph_overflow {
                return Err(WorkerError::new(
                    RPC_ERR_TEXT_OVERFLOW,
                    "paragraph text overflows its frame",
                ));
            }
            let current_w = bounds_mm.width_mm();
            if current_w > *max_width_mm + 1e-6 {
                let scale_x = *max_width_mm / current_w;
                if scale_x < *min_horizontal_scale {
                    return Err(WorkerError::new(
                        RPC_ERR_TEXT_OVERFLOW,
                        format!(
                            "required horizontal scale {scale_x:.3} is below minimum {min_horizontal_scale:.3}"
                        ),
                    ));
                }
                let cx = (raw_rect.x0 + raw_rect.x1) * 0.5;
                let cy = (raw_rect.y0 + raw_rect.y1) * 0.5;
                let fit_affine = Affine::translate((cx, cy))
                    * Affine::scale_non_uniform(scale_x, 1.0)
                    * Affine::translate((-cx, -cy));
                engine
                    .run_batch(
                        "grade_fit_text_width",
                        &[TdCommand::TransformShapes {
                            shapes: vec![resolved.shape_id],
                            transform: fit_affine,
                        }],
                    )
                    .map_err(|e| {
                        WorkerError::new(RPC_ERR_INTERNAL, format!("fit text failed: {e}"))
                    })?;
                horizontal_scale_applied = scale_x;
                let (new_bounds, _, _) = measure_text_shape(
                    engine.document(),
                    resolved.shape_id,
                    resolved.page_height_mm,
                )?;
                bounds_mm = new_bounds;
            }
        }
    }

    Ok(TextMeasurement {
        local_id: resolved.shape_id.raw(),
        content: new_text.to_string(),
        bounds_mm,
        paragraph_overflow,
        horizontal_scale_applied,
        missing_font,
        missing_font_substitute,
    })
}

fn measure_text_shape(
    doc: &Document,
    shape_id: ShapeId,
    page_height_mm: f64,
) -> Result<(BoundsMm, bool, tracedraw_core::Rect), WorkerError> {
    let shape = doc
        .find_shape(shape_id)
        .ok_or_else(|| WorkerError::new(RPC_ERR_TARGET_NOT_FOUND, "text shape missing"))?;
    let parent_t = doc.parent_transform(shape_id).unwrap_or(Affine::IDENTITY);
    let raw_rect = shape_bounds_in_page_space(shape, parent_t);
    let bounds_mm = BoundsMm::from_y_up(
        page_height_mm,
        raw_rect.x0,
        raw_rect.y0,
        raw_rect.x1,
        raw_rect.y1,
    )
    .map_err(|e| WorkerError::new(RPC_ERR_INTERNAL, e.to_string()))?;

    let paragraph_overflow = if let ShapeKind::Text {
        spans,
        frame: Some(frame),
        align,
        para,
        on_path,
        ..
    } = &shape.kind
    {
        let req = TextRequest {
            spans,
            frame: Some(*frame),
            align: *align,
            para,
            on_path: on_path.as_ref(),
        };
        tracedraw_text::fonts().overflow_cached(&req)
    } else {
        false
    };

    Ok((bounds_mm, paragraph_overflow, raw_rect))
}

fn compute_page_affine(
    doc: &Document,
    target_id: ShapeId,
    page_height_mm: f64,
    spec: &TransformSpec,
) -> Result<Affine, WorkerError> {
    let shape = doc
        .find_shape(target_id)
        .ok_or_else(|| WorkerError::new(RPC_ERR_TARGET_NOT_FOUND, "target shape not found"))?;
    let parent_t = doc.parent_transform(target_id).unwrap_or(Affine::IDENTITY);
    let src_rect = shape_bounds_in_page_space(shape, parent_t);
    let src_w = src_rect.width();
    let src_h = src_rect.height();
    let src_cx = (src_rect.x0 + src_rect.x1) * 0.5;
    let src_cy = (src_rect.y0 + src_rect.y1) * 0.5;

    match spec {
        TransformSpec::FitToBox {
            target_box_mm,
            bleed_mm,
            mode,
            align,
            rotation_deg,
        } => {
            if !rotation_deg.is_finite() {
                return Err(WorkerError::new(
                    RPC_ERR_INVALID_PARAMS,
                    "rotation_deg must be finite",
                ));
            }
            if src_w <= 1e-9 || src_h <= 1e-9 {
                return Err(WorkerError::new(
                    RPC_ERR_INVALID_PARAMS,
                    "cannot FitToBox an object with zero width or height",
                ));
            }
            let effective = target_box_mm
                .expand_bleed(*bleed_mm)
                .map_err(|e| WorkerError::new(RPC_ERR_INVALID_PARAMS, e.to_string()))?;

            let dst_x0 = effective.x_min_mm;
            let dst_x1 = effective.x_max_mm;
            let dst_y0 = page_height_mm - effective.y_bottom_mm;
            let dst_y1 = page_height_mm - effective.y_top_mm;
            let dst_w = dst_x1 - dst_x0;
            let dst_h = dst_y1 - dst_y0;
            if dst_w <= 1e-9 || dst_h <= 1e-9 {
                return Err(WorkerError::new(
                    RPC_ERR_INVALID_PARAMS,
                    "target box must have positive width and height",
                ));
            }

            let (sx, sy) = match mode {
                FitMode::Stretch => (dst_w / src_w, dst_h / src_h),
                FitMode::Contain => {
                    let s = (dst_w / src_w).min(dst_h / src_h);
                    (s, s)
                }
                FitMode::Cover => {
                    let s = (dst_w / src_w).max(dst_h / src_h);
                    (s, s)
                }
            };
            let new_w = src_w * sx;
            let new_h = src_h * sy;

            let (dst_cx, dst_cy) = match align {
                BoxAlign::Center => (dst_x0 + dst_w * 0.5, dst_y0 + dst_h * 0.5),
                BoxAlign::TopLeft => (dst_x0 + new_w * 0.5, dst_y1 - new_h * 0.5),
                BoxAlign::TopCenter => (dst_x0 + dst_w * 0.5, dst_y1 - new_h * 0.5),
                BoxAlign::TopRight => (dst_x1 - new_w * 0.5, dst_y1 - new_h * 0.5),
                BoxAlign::BottomCenter => (dst_x0 + dst_w * 0.5, dst_y0 + new_h * 0.5),
            };

            Ok(Affine::translate((dst_cx, dst_cy))
                * Affine::rotate(-rotation_deg.to_radians())
                * Affine::scale_non_uniform(sx, sy)
                * Affine::translate((-src_cx, -src_cy)))
        }
        TransformSpec::AffineDelta {
            translate_x_mm,
            translate_y_mm,
            scale_x,
            scale_y,
            rotation_deg,
        } => {
            if ![
                *translate_x_mm,
                *translate_y_mm,
                *scale_x,
                *scale_y,
                *rotation_deg,
            ]
            .iter()
            .all(|v| v.is_finite())
                || *scale_x <= 0.0
                || *scale_y <= 0.0
            {
                return Err(WorkerError::new(
                    RPC_ERR_INVALID_PARAMS,
                    "AffineDelta values must be finite with positive scale",
                ));
            }
            Ok(
                Affine::translate((src_cx + *translate_x_mm, src_cy - *translate_y_mm))
                    * Affine::rotate(-rotation_deg.to_radians())
                    * Affine::scale_non_uniform(*scale_x, *scale_y)
                    * Affine::translate((-src_cx, -src_cy)),
            )
        }
    }
}

fn resolve_target(
    doc: &Document,
    aliases: &BTreeMap<String, ShapeId>,
    target: &ObjectTarget,
) -> Result<ResolvedTarget, WorkerError> {
    let mut matches: Vec<ResolvedTarget> = Vec::new();

    match target {
        ObjectTarget::CreatedAlias { alias } => {
            let Some(&id) = aliases.get(alias) else {
                return Err(WorkerError::new(
                    RPC_ERR_TARGET_NOT_FOUND,
                    format!("created alias \"{alias}\" not found"),
                ));
            };
            find_matching_shapes(doc, &|s| s.id == id, &mut matches);
        }
        ObjectTarget::LocalId { local_id } => {
            let id = ShapeId(*local_id);
            find_matching_shapes(doc, &|s| s.id == id, &mut matches);
        }
        ObjectTarget::PersistentUid { persistent_uid } => {
            find_matching_shapes(
                doc,
                &|s| s.uid.is_some_and(|u| u.to_string() == *persistent_uid),
                &mut matches,
            );
        }
        ObjectTarget::Name { name } => {
            find_matching_shapes(
                doc,
                &|s| s.name.as_deref() == Some(name.as_str()),
                &mut matches,
            );
        }
    }

    match matches.len() {
        0 => Err(WorkerError::new(
            RPC_ERR_TARGET_NOT_FOUND,
            "requested target object was not found",
        )),
        1 => Ok(matches.remove(0)),
        n => Err(WorkerError::new(
            RPC_ERR_TARGET_AMBIGUOUS,
            format!("requested target matched {n} objects; disambiguation required"),
        )),
    }
}

fn find_matching_shapes<F>(doc: &Document, pred: &F, out: &mut Vec<ResolvedTarget>)
where
    F: Fn(&Shape) -> bool,
{
    fn walk<F>(
        shape: &Shape,
        layer_id: LayerId,
        page_height_mm: f64,
        pred: &F,
        out: &mut Vec<ResolvedTarget>,
    ) where
        F: Fn(&Shape) -> bool,
    {
        if pred(shape) {
            out.push(ResolvedTarget {
                shape_id: shape.id,
                layer_id,
                page_height_mm,
            });
        }
        match &shape.kind {
            ShapeKind::Group { children } => {
                for child in children {
                    walk(child, layer_id, page_height_mm, pred, out);
                }
            }
            ShapeKind::ClipFrame { contents, .. } => {
                for child in contents {
                    walk(child, layer_id, page_height_mm, pred, out);
                }
            }
            _ => {}
        }
    }

    for page in &doc.pages {
        for layer in &page.layers {
            for shape in &layer.shapes {
                walk(shape, layer.id, page.size.height, pred, out);
            }
        }
    }
}

fn collect_all_uids(doc: &Document) -> HashSet<Uid> {
    fn walk(shape: &Shape, out: &mut HashSet<Uid>) {
        if let Some(u) = shape.uid {
            out.insert(u);
        }
        match &shape.kind {
            ShapeKind::Group { children } => {
                for child in children {
                    walk(child, out);
                }
            }
            ShapeKind::ClipFrame { frame, contents } => {
                walk(frame, out);
                for child in contents {
                    walk(child, out);
                }
            }
            _ => {}
        }
    }

    let mut out = HashSet::new();
    for page in &doc.pages {
        for layer in &page.layers {
            for shape in &layer.shapes {
                walk(shape, &mut out);
            }
        }
    }
    for layer in &doc.master {
        for shape in &layer.shapes {
            walk(shape, &mut out);
        }
    }
    out
}

fn fresh_uid_state() -> u64 {
    let seq = UID_SEED_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    nanos ^ (u64::from(std::process::id()) << 32) ^ seq.wrapping_mul(0x9e37_79b9_7f4a_7c15)
}

fn rekey_shape_tree(
    shape: &mut Shape,
    engine: &mut Engine,
    uid_state: &mut u64,
    existing_uids: &mut HashSet<Uid>,
) {
    shape.id = engine.new_shape_id();
    let mut next_uid = Uid::next(uid_state);
    while !existing_uids.insert(next_uid) {
        next_uid = Uid::next(uid_state);
    }
    shape.uid = Some(next_uid);

    match &mut shape.kind {
        ShapeKind::Group { children } => {
            for child in children {
                rekey_shape_tree(child, engine, uid_state, existing_uids);
            }
        }
        ShapeKind::ClipFrame { frame, contents } => {
            rekey_shape_tree(frame, engine, uid_state, existing_uids);
            for child in contents {
                rekey_shape_tree(child, engine, uid_state, existing_uids);
            }
        }
        _ => {}
    }
}

/// Transfers the original mold UID onto the `ClipFrame` wrapper created by `PlaceInside`,
/// preserving D02 mold traceability without duplicating UIDs or altering pre-existing clip groups.
fn transfer_clipped_mold_uid(doc: &mut Document, mold_shape_id: ShapeId, uid: Uid) {
    fn walk(shape: &mut Shape, mold_shape_id: ShapeId, uid: Uid) -> bool {
        match &mut shape.kind {
            ShapeKind::ClipFrame { frame, contents } => {
                if frame.uid == Some(uid) || frame.id == mold_shape_id || shape.id == mold_shape_id
                {
                    shape.uid = Some(uid);
                    frame.uid = None;
                    return true;
                }
                contents
                    .iter_mut()
                    .any(|child| walk(child, mold_shape_id, uid))
            }
            ShapeKind::Group { children } => children
                .iter_mut()
                .any(|child| walk(child, mold_shape_id, uid)),
            _ => false,
        }
    }
    for page in &mut doc.pages {
        for layer in &mut page.layers {
            for shape in &mut layer.shapes {
                if walk(shape, mold_shape_id, uid) {
                    return;
                }
            }
        }
    }
}
