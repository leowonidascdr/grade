#![forbid(unsafe_code)]
//! VAL-01: render a native piece through an existing TraceDraw session.
//! The returned pixels are for inspection only. They never authorize production.

pub mod batch;
mod coverage;
pub mod fidelity;
pub use coverage::{Adaptation, editor_objects_from_document, verify_adaptation_bounds};

use grade_connector_ipc::{
    CapabilityStatus, ConnectorError, ConnectorSession, DocumentInspection, METHOD_APPLY_PLAN,
    METHOD_INSPECT_WORKING_COPY, METHOD_RENDER_PREVIEW, ObjectTarget, PlanOperation,
    PreviewCalibration, SessionWorkspace, TextMeasurement, TextOverflowPolicy, sha256_hex,
};
use grade_core::{
    approval::{
        AdaptationMode, ApprovalError, PreviewEvidence, RenderedPieceState, TextDecisionEvidence,
    },
    areas::AxisCalibration,
    art::{ArtError, PieceId, SizeKey},
    catalog::Catalog,
    elements::{ElementRule, ObjectKind as SceneKind, OverflowPolicy, SceneObject, VariableRule},
    fidelity::{FidelityReport, evaluate_preview_fidelity},
    geometry::{
        Align, D03_TOLERANCES, Point, PreviewEdgeViolation, PreviewEdgesPx, Rect, Size,
        VectorViolation, validate_preview_containment, validate_preview_edges,
    },
    preflight::TextReview,
    project::{Project, ProjectId},
    records::{ProductionRecord, RecordId},
};
use std::path::Path;

#[derive(Debug)]
pub enum PreviewError {
    Connector(ConnectorError),
    Preparation(ArtError),
    Unavailable(&'static str),
    MasterMismatch,
    MissingMold,
    OutsidePage,
    Element(grade_core::elements::ElementError),
    ElementAlerts(Vec<grade_core::elements::ElementAlert>),
    AreaClipUnsupported { area_id: String, object_id: String },
    UnsupportedTemplate,
    SizeMismatch,
    InvalidResolution,
    MissingFont(String),
    InvalidTarget(String),
    UnsupportedStyle(String),
    GeometricTolerance(Vec<VectorViolation>),
    PreviewEdgeTolerance(Vec<PreviewEdgeViolation>),
    FidelityBlocked(Box<FidelityReport>),
    InvalidArtifact,
    Read(std::io::Error),
}

impl From<ConnectorError> for PreviewError {
    fn from(error: ConnectorError) -> Self {
        Self::Connector(error)
    }
}

/// A snapshot of one measured composition, independent of temporary session files.
#[derive(Debug)]
pub struct PiecePreview {
    pub project_id: ProjectId,
    pub record: ProductionRecord,
    pub piece_id: PieceId,
    pub size: SizeKey,
    pub coverage: Option<grade_core::geometry::Coverage>,
    pub adaptation: Option<Adaptation>,
    pub expected_visible_mm: Option<Rect>,
    pub master_sha256: String,
    pub composition_sha256: String,
    pub png_sha256: String,
    pub calibration: PreviewCalibration,
    pub measurements: Vec<TextMeasurement>,
    pub text_object_uids: Vec<String>,
    pub rendered_state: Option<RenderedPieceState>,
    pub fidelity: FidelityReport,
    pub warnings: Vec<String>,
    pub png: Vec<u8>,
}

impl PiecePreview {
    /// Returns the lower-left origin of the nominal piece target in page millimetres (Y-up).
    /// Returns `None` if `ClipToMold` metadata is missing `expected_visible_mm`.
    pub fn target_origin_mm(&self) -> Option<Point> {
        match self.adaptation {
            Some(Adaptation::Full { origin }) => Some(origin),
            Some(Adaptation::ClipToMold) => self.expected_visible_mm.map(|r| r.origin),
            None => Some(Point::default()),
        }
    }

    /// Returns the calibrated per-axis mapping between screen preview pixels and piece-local mm (ARE-02, F).
    ///
    /// # Errors
    ///
    /// Returns [`PreviewError::InvalidArtifact`] if calibration metadata or target origin is invalid.
    pub fn calibration_grid(&self) -> Result<AxisCalibration, PreviewError> {
        let origin = self
            .target_origin_mm()
            .ok_or(PreviewError::InvalidArtifact)?;
        AxisCalibration::new(
            self.calibration.page_height_mm,
            origin,
            self.calibration.px_per_mm_x,
            self.calibration.px_per_mm_y,
        )
        .map_err(|_| PreviewError::InvalidArtifact)
    }

    /// Reviews variable text objects against real widths measured by TraceDraw during this preview (ELE-04, VAL-01).
    ///
    /// # Errors
    ///
    /// Rejects stale previews whose rendered project, record, layout, area, rule, or master state
    /// no longer matches live data.
    pub fn review_texts<'a>(
        &self,
        project: &'a Project,
        catalog: &Catalog,
    ) -> Result<Option<Vec<TextReview<'a>>>, PreviewError> {
        if &self.project_id != project.id()
            || self.measurements.len() != self.text_object_uids.len()
        {
            return Err(PreviewError::InvalidArtifact);
        }
        let Some(rendered_state) = &self.rendered_state else {
            return Err(PreviewError::InvalidArtifact);
        };
        if rendered_state.project_id() != &self.project_id
            || rendered_state.record_id() != &self.record.id
            || rendered_state.piece_id() != self.piece_id
            || !rendered_state.is_current(project, catalog)
        {
            return Err(PreviewError::InvalidArtifact);
        }
        let plan = project
            .prepare_piece(catalog, &self.record.id, self.piece_id)
            .map_err(PreviewError::Preparation)?;
        if plan
            .piece
            .bindings
            .master()
            .is_none_or(|m| m.fingerprint != self.master_sha256)
        {
            return Err(PreviewError::MasterMismatch);
        }
        if plan.variables.is_none() {
            if !self.text_object_uids.is_empty() {
                return Err(PreviewError::InvalidArtifact);
            }
            return Ok(None);
        }
        let mut by_uid = std::collections::HashMap::with_capacity(self.measurements.len());
        let mut objects = Vec::with_capacity(self.measurements.len());
        for (uid, meas) in self.text_object_uids.iter().zip(&self.measurements) {
            if by_uid.insert(uid.as_str(), meas).is_some() {
                return Err(PreviewError::InvalidArtifact);
            }
            objects.push(SceneObject {
                id: uid.clone(),
                parent_id: None,
                kind: SceneKind::Text,
                bounds: Rect::new(
                    0.0,
                    0.0,
                    meas.bounds_mm.width_mm().max(1.0),
                    meas.bounds_mm.height_mm().max(1.0),
                ),
            });
        }
        let elements = &plan.piece.elements;
        plan.review_text_by_object(&objects, |uid, font, text, height_mm, tracking_mm| {
            let meas = by_uid.get(uid)?;
            let Some(ElementRule::Variable(rule)) = elements.rule(uid) else {
                return None;
            };
            if meas.missing_font
                || meas.content != text
                || rule.font_family != font
                || (height_mm - rule.height_mm).abs() > 1e-6
                || (tracking_mm - rule.tracking_mm).abs() > 1e-6
            {
                return None;
            }
            let width = meas.bounds_mm.width_mm();
            if meas.paragraph_overflow {
                let over = rule.max_width_mm.next_up();
                over.is_finite().then(|| width.max(over))
            } else {
                Some(width)
            }
        })
        .map_err(PreviewError::Element)
    }

    /// Converts this rendered preview and its explicit text decisions into editor-agnostic approval
    /// evidence for [`grade_core::approval::ApprovalBook::approve_piece`] (VAL-01, VAL-03).
    ///
    /// # Errors
    ///
    /// Fails if rendered-state metadata is missing or if any [`TextReview`] is still blocked,
    /// pending, or awaiting correction.
    pub fn to_approval_evidence(
        &self,
        text_reviews: &[TextReview<'_>],
    ) -> Result<PreviewEvidence, ApprovalError> {
        let rendered_state = self
            .rendered_state
            .clone()
            .ok_or(ApprovalError::InvalidEvidence)?;
        let text_decisions: Result<Vec<_>, _> = text_reviews
            .iter()
            .map(TextDecisionEvidence::from_review)
            .collect();
        Ok(PreviewEvidence {
            project_id: self.project_id.clone(),
            record_id: self.record.id.clone(),
            piece_id: self.piece_id,
            rendered_state,
            adaptation: self.adaptation.map(|mode| match mode {
                Adaptation::Full { origin } => AdaptationMode::Full { origin },
                Adaptation::ClipToMold => AdaptationMode::ClipToMold,
            }),
            master_sha256: self.master_sha256.clone(),
            composition_sha256: self.composition_sha256.clone(),
            preview_sha256: self.png_sha256.clone(),
            dpi: self.calibration.dpi_requested,
            text_decisions: text_decisions?,
        })
    }
}

fn check_page(document: &DocumentInspection, target: Size) -> Result<(), PreviewError> {
    let [page] = document.pages.as_slice() else {
        return Err(PreviewError::UnsupportedTemplate);
    };
    if document.format != "tdraw" || document.skipped_objects != 0 {
        return Err(PreviewError::UnsupportedTemplate);
    }
    if page.width_mm != target.width || page.height_mm != target.height {
        return Err(PreviewError::SizeMismatch);
    }
    if let Some(font) = document.missing_fonts.first() {
        return Err(PreviewError::MissingFont(font.requested_family.clone()));
    }
    Ok(())
}

fn validate_target(
    page: &grade_connector_ipc::PageInspection,
    uid: &str,
    variable: &VariableRule,
) -> Result<u64, PreviewError> {
    let mut targets = page
        .layers
        .iter()
        .filter(|l| l.visible && !l.locked)
        .flat_map(|l| &l.objects)
        .filter(|o| o.persistent_uid.as_deref() == Some(uid));
    let target = targets
        .next()
        .filter(|o| o.visible && !o.locked)
        .ok_or_else(|| PreviewError::InvalidTarget(uid.into()))?;
    let text = target
        .text
        .as_ref()
        .ok_or_else(|| PreviewError::InvalidTarget(uid.into()))?;
    if targets.next().is_some() {
        return Err(PreviewError::InvalidTarget(uid.into()));
    }
    if text.missing_font
        || text.font_family.as_deref() != Some(&variable.font_family)
        || text
            .size_pt
            .is_none_or(|pt| (pt * 25.4 / 72. - variable.height_mm).abs() > 1e-6)
        || variable.placement.is_some()
        || variable.tracking_mm != 0.
        || variable.align != Align::Start
    {
        return Err(PreviewError::UnsupportedStyle(uid.into()));
    }
    Ok(target.local_id)
}

/// Render from the original session copy on every call, never from a previous row.
/// Variable rule keys must be persistent TraceDraw UIDs on the single template page.
/// The worker owns typography and positioning. No implicit layout or font substitutions.
pub fn render_piece(
    session: &mut ConnectorSession,
    workspace: &SessionWorkspace,
    project: &Project,
    catalog: &Catalog,
    row: &RecordId,
    id: PieceId,
    dpi: f64,
) -> Result<PiecePreview, PreviewError> {
    render_piece_with_options(
        session,
        workspace,
        project,
        catalog,
        row,
        id,
        PreviewOptions {
            dpi,
            adaptation: None,
        },
    )
}

#[derive(Clone, Copy, Debug)]
pub struct PreviewOptions {
    pub dpi: f64,
    pub adaptation: Option<Adaptation>,
}

pub(crate) struct ComposedPiece {
    pub record: ProductionRecord,
    pub size: SizeKey,
    pub page_size: Size,
    pub coverage: Option<grade_core::geometry::Coverage>,
    pub expected_visible_mm: Option<Rect>,
    pub master_sha256: String,
    pub working_copy_path: std::path::PathBuf,
    pub composition_sha256: String,
    pub measurements: Vec<TextMeasurement>,
    pub text_object_uids: Vec<String>,
    pub rendered_state: RenderedPieceState,
    pub warnings: Vec<String>,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn compose_piece_with_inspection(
    session: &mut ConnectorSession,
    workspace: &SessionWorkspace,
    project: &Project,
    catalog: &Catalog,
    row: &RecordId,
    id: PieceId,
    adaptation: Option<Adaptation>,
    pre_inspected: Option<&DocumentInspection>,
    validate_preview_dpi: Option<f64>,
    staged_filename: &str,
    allow_warn_and_review_overflow: bool,
) -> Result<ComposedPiece, PreviewError> {
    for method in [METHOD_INSPECT_WORKING_COPY, METHOD_APPLY_PLAN]
        .into_iter()
        .chain((adaptation == Some(Adaptation::ClipToMold)).then_some("clip_to_mold"))
    {
        if !session
            .diagnosis()
            .capabilities
            .iter()
            .any(|c| c.name == method && c.status == CapabilityStatus::Verified)
        {
            return Err(PreviewError::Unavailable(method));
        }
    }
    let plan = project
        .prepare_piece(catalog, row, id)
        .map_err(PreviewError::Preparation)?;
    let rendered_state = RenderedPieceState::capture(project, catalog, row, id)
        .map_err(PreviewError::Preparation)?;
    if plan.coverage.is_some() != adaptation.is_some()
        || (adaptation.is_some() && plan.graded.is_some())
        || (adaptation.is_none()
            && plan
                .piece
                .areas
                .areas()
                .values()
                .any(|a| !a.vector_objects.is_empty()))
    {
        return Err(PreviewError::UnsupportedTemplate);
    }
    let record = project
        .record(row)
        .ok_or(PreviewError::Preparation(ArtError::UnknownRecord))?;
    let hash = workspace.master_revision_sha256();
    if plan
        .piece
        .bindings
        .master()
        .is_none_or(|m| m.fingerprint != hash)
    {
        return Err(PreviewError::MasterMismatch);
    }
    let owned_doc;
    let document = match pre_inspected {
        Some(doc) => doc,
        None => {
            owned_doc = session.inspect_working_copy(workspace)?.result.document;
            &owned_doc
        }
    };
    let [page] = document.pages.as_slice() else {
        return Err(PreviewError::UnsupportedTemplate);
    };
    let page_size = Size::new(page.width_mm, page.height_mm);
    check_page(
        document,
        if adaptation.is_some() {
            page_size
        } else {
            plan.target
        },
    )?;
    if let Some(dpi) = validate_preview_dpi {
        // Bound a single preview surface to 64 MiB of RGBA. Never silently reduce the DPI.
        let pixels = |mm: f64| (mm * dpi / 25.4).ceil().max(1.);
        if !dpi.is_finite()
            || dpi <= 0.
            || dpi > 1200.
            || pixels(page_size.width) * pixels(page_size.height) > 16_777_216.
        {
            return Err(PreviewError::InvalidResolution);
        }
    }
    let adaptation_plan = match adaptation {
        Some(mode) => Some(coverage::adaptation_ops(page, &plan, mode)?),
        None => None,
    };
    let expected_visible_mm = adaptation_plan.as_ref().map(|p| p.expected_visible_mm);
    let (mut operations, clip) = match &adaptation_plan {
        Some(p) => (p.ops.clone(), p.clip.clone()),
        None => (Vec::new(), None),
    };
    let mut expected = Vec::new();
    let mut text_object_uids = Vec::new();
    for (uid, rule) in plan.piece.elements.rules() {
        let variable = match rule {
            ElementRule::BaseArt => continue,
            ElementRule::Variable(v) if plan.variables.is_some() => v,
            ElementRule::Protected { .. } | ElementRule::Adaptive { .. }
                if adaptation.is_some() =>
            {
                continue;
            }
            _ => return Err(PreviewError::UnsupportedTemplate),
        };
        let local_id = validate_target(&document.pages[0], uid, variable)?;
        let policy = match variable.overflow_policy {
            OverflowPolicy::Block => TextOverflowPolicy::BlockIfExceeds {
                max_width_mm: Some(variable.max_width_mm),
                max_height_mm: None,
            },
            OverflowPolicy::WarnAndReview | OverflowPolicy::FitWithinLimits => {
                TextOverflowPolicy::ReportOnly
            }
        };
        expected.push((local_id, variable));
        text_object_uids.push(uid.to_owned());
        operations.push(PlanOperation::SetText {
            target: ObjectTarget::PersistentUid {
                persistent_uid: uid.into(),
            },
            new_text: variable.content(record),
            overflow_policy: policy,
        });
    }
    operations.extend(clip);
    let mut warnings = document.warnings.clone();
    let mut measurements = Vec::new();
    let mut source = workspace.working_copy_path().to_path_buf();
    let mut revision = hash.to_owned();
    if !operations.is_empty() {
        // The worker default is the session's editable state. Keep composition work separate.
        let staged_copy = workspace.staging_path(staged_filename)?;
        let applied = session
            .apply_plan(workspace, &source, hash, operations, Some(&staged_copy))?
            .result;
        let validate_applied = || -> Result<(), PreviewError> {
            check_page(&applied.document, page_size)?;
            if let Some(check) = &adaptation_plan {
                coverage::verify_adaptation_document(&applied.document, check)?;
            }
            if applied.text_measurements.len() != expected.len() {
                return Err(PreviewError::InvalidArtifact);
            }
            for (m, (local_id, variable)) in applied.text_measurements.iter().zip(expected) {
                if m.local_id != local_id || m.content != variable.content(record) || m.missing_font
                {
                    return Err(PreviewError::InvalidArtifact);
                }
                if m.paragraph_overflow || m.bounds_mm.width_mm() > variable.max_width_mm + 1e-6 {
                    if variable.overflow_policy != OverflowPolicy::WarnAndReview
                        || !allow_warn_and_review_overflow
                    {
                        return Err(PreviewError::UnsupportedStyle(local_id.to_string()));
                    }
                    warnings.push(format!("Text object {local_id} exceeds its limits"));
                }
            }
            Ok(())
        };
        if let Err(err) = validate_applied() {
            let _ = std::fs::remove_file(&staged_copy);
            return Err(err);
        }
        warnings.extend(applied.document.warnings);
        source = applied.working_copy_path.into();
        revision = applied.revision_sha256;
        measurements = applied.text_measurements;
    }
    Ok(ComposedPiece {
        record: record.clone(),
        size: plan.key,
        page_size,
        coverage: plan.coverage,
        expected_visible_mm,
        master_sha256: hash.into(),
        working_copy_path: source,
        composition_sha256: revision,
        measurements,
        text_object_uids,
        rendered_state,
        warnings,
    })
}

/// Adaptation requires an explicit choice of integral artwork or a bound clip.
pub fn render_piece_with_options(
    session: &mut ConnectorSession,
    workspace: &SessionWorkspace,
    project: &Project,
    catalog: &Catalog,
    row: &RecordId,
    id: PieceId,
    options: PreviewOptions,
) -> Result<PiecePreview, PreviewError> {
    let PreviewOptions { dpi, adaptation } = options;
    if !session
        .diagnosis()
        .capabilities
        .iter()
        .any(|c| c.name == METHOD_RENDER_PREVIEW && c.status == CapabilityStatus::Verified)
    {
        return Err(PreviewError::Unavailable(METHOD_RENDER_PREVIEW));
    }
    let composed = compose_piece_with_inspection(
        session,
        workspace,
        project,
        catalog,
        row,
        id,
        adaptation,
        None,
        Some(dpi),
        "piece-preview.tdraw",
        true,
    )?;
    let fidelity_profile = fidelity::inspect_working_copy_fidelity(
        workspace,
        &composed.working_copy_path,
        &composed.composition_sha256,
    )?;
    let fidelity = evaluate_preview_fidelity(&fidelity_profile);
    if fidelity.is_blocked() {
        return Err(PreviewError::FidelityBlocked(Box::new(fidelity)));
    }
    let path = workspace.staging_path("piece-preview.png")?;
    let result = session
        .render_preview(
            workspace,
            &composed.working_copy_path,
            &composed.composition_sha256,
            0,
            dpi,
            &path,
        )?
        .result;
    if let Some(font) = result.missing_fonts.first() {
        return Err(PreviewError::MissingFont(font.requested_family.clone()));
    }
    let png = verified_pixels(
        workspace,
        &result,
        &composed.composition_sha256,
        composed.page_size,
        dpi,
    )?;
    Ok(PiecePreview {
        project_id: project.id().clone(),
        record: composed.record,
        piece_id: id,
        size: composed.size,
        coverage: composed.coverage,
        adaptation,
        expected_visible_mm: composed.expected_visible_mm,
        master_sha256: composed.master_sha256,
        composition_sha256: composed.composition_sha256,
        png_sha256: result.output_sha256,
        calibration: result.calibration,
        measurements: composed.measurements,
        text_object_uids: composed.text_object_uids,
        rendered_state: Some(composed.rendered_state),
        fidelity,
        warnings: composed.warnings,
        png,
    })
}

fn verified_pixels(
    workspace: &SessionWorkspace,
    result: &grade_connector_ipc::RenderPreviewResult,
    revision: &str,
    target: Size,
    dpi: f64,
) -> Result<Vec<u8>, PreviewError> {
    let png = std::fs::read(workspace.validate_worker_path(Path::new(&result.output_path))?)
        .map_err(PreviewError::Read)?;
    let ideal_w_px = (target.width * dpi / 25.4).max(1.0);
    let ideal_h_px = (target.height * dpi / 25.4).max(1.0);
    let expected_sx = f64::from(result.calibration.width_px) / target.width;
    let expected_sy = f64::from(result.calibration.height_px) / target.height;
    if result.revision_sha256 != revision
        || result.output_bytes != png.len()
        || sha256_hex(&png) != result.output_sha256
        || !png.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")
        || result.calibration.width_px == 0
        || result.calibration.height_px == 0
        || (f64::from(result.calibration.width_px) - ideal_w_px).abs() > 1.0 + 1e-9
        || (f64::from(result.calibration.height_px) - ideal_h_px).abs() > 1.0 + 1e-9
        || png.get(16..20) != Some(&result.calibration.width_px.to_be_bytes()[..])
        || png.get(20..24) != Some(&result.calibration.height_px.to_be_bytes()[..])
        || result.calibration.dpi_requested != dpi
        || result.calibration.page_width_mm != target.width
        || result.calibration.page_height_mm != target.height
        || !result.calibration.px_per_mm_x.is_finite()
        || !result.calibration.px_per_mm_y.is_finite()
        || (result.calibration.px_per_mm_x - expected_sx).abs() > 1e-9
        || (result.calibration.px_per_mm_y - expected_sy).abs() > 1e-9
    {
        return Err(PreviewError::InvalidArtifact);
    }
    Ok(png)
}

/// Projects a physical page rectangle (mm, Y-up) into top-down preview pixel bounds (ARE-02, D03).
///
/// # Errors
///
/// Returns [`PreviewError::InvalidArtifact`] if the rectangle or calibration metadata is invalid.
pub fn project_rect_to_preview_px(
    calibration: &PreviewCalibration,
    rect_mm: Rect,
) -> Result<PreviewEdgesPx, PreviewError> {
    if !rect_mm.is_valid()
        || !calibration.page_height_mm.is_finite()
        || calibration.page_height_mm <= 0.0
        || !calibration.px_per_mm_x.is_finite()
        || calibration.px_per_mm_x <= 0.0
        || !calibration.px_per_mm_y.is_finite()
        || calibration.px_per_mm_y <= 0.0
    {
        return Err(PreviewError::InvalidArtifact);
    }
    let edges = PreviewEdgesPx {
        left: rect_mm.origin.x * calibration.px_per_mm_x,
        top: (calibration.page_height_mm - rect_mm.max_y()) * calibration.px_per_mm_y,
        right: rect_mm.max_x() * calibration.px_per_mm_x,
        bottom: (calibration.page_height_mm - rect_mm.origin.y) * calibration.px_per_mm_y,
    };
    if !edges.is_valid() {
        return Err(PreviewError::InvalidArtifact);
    }
    Ok(edges)
}

/// Measures the outer pixel bounding box (`[min_x, min_y, max_x + 1, max_y + 1]`) of pixels that
/// differ from a solid opaque background color.
///
/// # Errors
///
/// Returns [`PreviewError::InvalidArtifact`] if dimensions or buffer length are invalid.
pub fn measure_rgba_edges_px(
    width: u32,
    height: u32,
    rgba: &[u8],
    background_rgb: [u8; 3],
) -> Result<Option<PreviewEdgesPx>, PreviewError> {
    measure_rgba_matching_px(width, height, rgba, |px| {
        px[3] > 0 && [px[0], px[1], px[2]] != background_rgb
    })
}

/// Measures the outer pixel bounding box (`[min_x, min_y, max_x + 1, max_y + 1]`) of pixels whose
/// alpha meets or exceeds `min_alpha`, avoiding white-on-white luminance blind spots.
///
/// # Errors
///
/// Returns [`PreviewError::InvalidArtifact`] if `min_alpha` is zero or buffer dimensions are invalid.
pub fn measure_rgba_alpha_edges_px(
    width: u32,
    height: u32,
    rgba: &[u8],
    min_alpha: u8,
) -> Result<Option<PreviewEdgesPx>, PreviewError> {
    if min_alpha == 0 {
        return Err(PreviewError::InvalidArtifact);
    }
    measure_rgba_matching_px(width, height, rgba, |px| px[3] >= min_alpha)
}

fn measure_rgba_matching_px(
    width: u32,
    height: u32,
    rgba: &[u8],
    predicate: impl Fn(&[u8; 4]) -> bool,
) -> Result<Option<PreviewEdgesPx>, PreviewError> {
    let expected_len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or(PreviewError::InvalidArtifact)?;
    if width == 0 || height == 0 || rgba.len() != expected_len {
        return Err(PreviewError::InvalidArtifact);
    }
    let mut min_x = u32::MAX;
    let mut min_y = u32::MAX;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    let mut found = false;
    let (pixels, _) = rgba.as_chunks::<4>();
    for y in 0..height {
        let row_start = (y as usize) * (width as usize);
        for x in 0..width {
            if predicate(&pixels[row_start + (x as usize)]) {
                found = true;
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }
    Ok(found.then_some(PreviewEdgesPx {
        left: f64::from(min_x),
        top: f64::from(min_y),
        right: f64::from(max_x) + 1.0,
        bottom: f64::from(max_y) + 1.0,
    }))
}

/// Validates all four visible preview edges against the calibrated physical box (`<= 1 px` per edge).
///
/// # Errors
///
/// Returns [`PreviewError::PreviewEdgeTolerance`] if any edge deviates by more than 1 pixel.
pub fn verify_preview_raster_edges(
    preview: &PiecePreview,
    expected_mm: Rect,
    observed_px: PreviewEdgesPx,
) -> Result<(), PreviewError> {
    let expected_px = project_rect_to_preview_px(&preview.calibration, expected_mm)?;
    validate_preview_edges(expected_px, observed_px, D03_TOLERANCES)
        .map_err(PreviewError::PreviewEdgeTolerance)
}

/// Validates that visible preview pixels do not leak outside the calibrated physical box by more
/// than 1 pixel per edge (safe for white/light artwork rendered over white page background).
///
/// # Errors
///
/// Returns [`PreviewError::PreviewEdgeTolerance`] if any outward leak exceeds 1 pixel.
pub fn verify_preview_raster_containment(
    preview: &PiecePreview,
    expected_mm: Rect,
    observed_px: PreviewEdgesPx,
) -> Result<(), PreviewError> {
    let expected_px = project_rect_to_preview_px(&preview.calibration, expected_mm)?;
    validate_preview_containment(expected_px, observed_px, D03_TOLERANCES)
        .map_err(PreviewError::PreviewEdgeTolerance)
}
