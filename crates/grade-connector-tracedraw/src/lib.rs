#![forbid(unsafe_code)]
//! VAL-01: render a native, final-size personalization template via an existing session.
//! The returned pixels are for inspection only. They never authorize production.

use grade_connector_ipc::{
    CapabilityStatus, ConnectorError, ConnectorSession, DocumentInspection, METHOD_APPLY_PLAN,
    METHOD_INSPECT_WORKING_COPY, METHOD_RENDER_PREVIEW, ObjectTarget, PlanOperation,
    PreviewCalibration, SessionWorkspace, TextMeasurement, TextOverflowPolicy, sha256_hex,
};
use grade_core::{
    art::{ArtError, Operation, PieceId, SizeKey},
    catalog::Catalog,
    elements::{ElementRule, OverflowPolicy, VariableRule},
    geometry::{Align, Size},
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
    UnsupportedTemplate,
    SizeMismatch,
    InvalidResolution,
    MissingFont(String),
    InvalidTarget(String),
    UnsupportedStyle(String),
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
    pub master_sha256: String,
    pub composition_sha256: String,
    pub png_sha256: String,
    pub calibration: PreviewCalibration,
    pub measurements: Vec<TextMeasurement>,
    pub warnings: Vec<String>,
    pub png: Vec<u8>,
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
    for method in [
        METHOD_INSPECT_WORKING_COPY,
        METHOD_APPLY_PLAN,
        METHOD_RENDER_PREVIEW,
    ] {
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
    if plan.piece.operation != Operation::Personalize {
        return Err(PreviewError::UnsupportedTemplate);
    }
    // Bound a single preview surface to 64 MiB of RGBA. Never silently reduce the DPI.
    let pixels = |mm: f64| (mm * dpi / 25.4).ceil().max(1.);
    if !dpi.is_finite()
        || dpi <= 0.
        || dpi > 1200.
        || pixels(plan.target.width) * pixels(plan.target.height) > 16_777_216.
    {
        return Err(PreviewError::InvalidResolution);
    }
    let record = plan.variables.ok_or(PreviewError::UnsupportedTemplate)?;
    let hash = workspace.master_revision_sha256();
    if plan
        .piece
        .bindings
        .master()
        .is_none_or(|m| m.fingerprint != hash)
    {
        return Err(PreviewError::MasterMismatch);
    }
    let document = session.inspect_working_copy(workspace)?.result.document;
    check_page(&document, plan.target)?;
    let mut operations = Vec::new();
    let mut expected = Vec::new();
    for (uid, rule) in plan.piece.elements.rules() {
        let variable = match rule {
            ElementRule::BaseArt => continue,
            ElementRule::Variable(v) => v,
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
        operations.push(PlanOperation::SetText {
            target: ObjectTarget::PersistentUid {
                persistent_uid: uid.into(),
            },
            new_text: variable.content(record),
            overflow_policy: policy,
        });
    }
    let mut warnings = document.warnings;
    let mut measurements = Vec::new();
    let mut source = workspace.working_copy_path().to_path_buf();
    let mut revision = hash.to_owned();
    if !operations.is_empty() {
        // The worker default is the session's editable state. Keep preview work separate.
        let preview_copy = workspace.staging_path("piece-preview.tdraw")?;
        let applied = session
            .apply_plan(workspace, &source, hash, operations, Some(&preview_copy))?
            .result;
        check_page(&applied.document, plan.target)?;
        if applied.text_measurements.len() != expected.len() {
            return Err(PreviewError::InvalidArtifact);
        }
        for (m, (local_id, variable)) in applied.text_measurements.iter().zip(expected) {
            if m.local_id != local_id || m.content != variable.content(record) || m.missing_font {
                return Err(PreviewError::InvalidArtifact);
            }
            if m.paragraph_overflow || m.bounds_mm.width_mm() > variable.max_width_mm {
                if variable.overflow_policy != OverflowPolicy::WarnAndReview {
                    return Err(PreviewError::UnsupportedStyle(local_id.to_string()));
                }
                warnings.push(format!("Text object {local_id} exceeds its limits"));
            }
        }
        warnings.extend(applied.document.warnings);
        source = applied.working_copy_path.into();
        revision = applied.revision_sha256;
        measurements = applied.text_measurements;
    }
    let path = workspace.staging_path("piece-preview.png")?;
    let result = session
        .render_preview(workspace, &source, &revision, 0, dpi, &path)?
        .result;
    if let Some(font) = result.missing_fonts.first() {
        return Err(PreviewError::MissingFont(font.requested_family.clone()));
    }
    let png = verified_pixels(workspace, &result, &revision, plan.target, dpi)?;
    Ok(PiecePreview {
        project_id: project.id().clone(),
        record: record.clone(),
        piece_id: id,
        size: plan.key,
        master_sha256: hash.into(),
        composition_sha256: revision,
        png_sha256: result.output_sha256,
        calibration: result.calibration,
        measurements,
        warnings,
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
    if result.revision_sha256 != revision
        || result.output_bytes != png.len()
        || sha256_hex(&png) != result.output_sha256
        || !png.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")
        || png.get(16..20) != Some(&result.calibration.width_px.to_be_bytes()[..])
        || png.get(20..24) != Some(&result.calibration.height_px.to_be_bytes()[..])
        || result.calibration.dpi_requested != dpi
        || result.calibration.page_width_mm != target.width
        || result.calibration.page_height_mm != target.height
    {
        return Err(PreviewError::InvalidArtifact);
    }
    Ok(png)
}
