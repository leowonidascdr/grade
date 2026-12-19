//! Lossless JSON codec bridging `grade-core` pure approval snapshots and SQLite storage.
//!
//! Reuses geometry, area, element, and binding DTOs from [`crate::codec`] so `grade-core`
//! remains 100% pure and free of serialization or I/O crates.

use std::collections::BTreeMap;
use std::num::NonZeroU64;

use grade_core::approval::{
    AdaptationMode, ApprovedEntrySnapshot, PieceApprovalKey, PreviewEvidenceSnapshot,
    RenderedPieceStateSnapshot, ScopedAdaptiveSizing, ScopedAreaSnapshot, ScopedAreasSnapshot,
    ScopedElementRule, TextDecisionEvidence,
};
use grade_core::art::PieceId;
use grade_core::catalog::GarmentId;
use grade_core::elements::TextFitStatus;
use grade_core::fidelity::{
    AppliedConversion, ColorModel, CrossEditorEquivalence, EquivalenceUnverifiedReason,
    EquivalenceViolation, FidelityContext, FidelityFinding, FidelityFindingCode, FidelityReport,
    FidelitySeverity, FidelityStatus, VisualComparisonMetrics,
};
use grade_core::geometry::CoverageSnapshot;
use grade_core::grading::GradedPattern;
use grade_core::project::ProjectId;
use grade_core::records::{ProductionRecord, RecordId, VariationId};
use grade_core::sizing::{DimensionId, ResolvedMeasurement, SizeGroupId, SizeId};
use serde::{Deserialize, Serialize};

use crate::StoreError;
use crate::codec::{
    AlignDto, AnchorDto, AreaPlacementDto, BindingDto, EditorObjectDto, FitModeDto, FixedSizeDto,
    InsetsDto, LayoutDto, MasterSourceDto, MasterStatusDto, OperationDto, OriginDto,
    PlacementRuleDto, PointDto, RectDto, RevisionDto, SizeDto, SizeKeyDto, VariableRuleDto,
};

pub(crate) fn encode_approved_entry(entry: &ApprovedEntrySnapshot) -> Result<String, StoreError> {
    let dto = ApprovedEntryDto::from(entry);
    serde_json::to_string(&dto)
        .map_err(|e| StoreError::CorruptedStore(format!("failed to encode approval JSON: {e}")))
}

pub(crate) fn decode_approved_entry(raw: &str) -> Result<ApprovedEntrySnapshot, StoreError> {
    let dto: ApprovedEntryDto = serde_json::from_str(raw)
        .map_err(|e| StoreError::CorruptedStore(format!("invalid approval JSON: {e}")))?;
    dto.try_into()
}

#[derive(Serialize, Deserialize)]
enum AdaptationModeDto {
    Full { origin: PointDto },
    ClipToMold,
}

impl From<AdaptationMode> for AdaptationModeDto {
    fn from(m: AdaptationMode) -> Self {
        match m {
            AdaptationMode::Full { origin } => Self::Full {
                origin: origin.into(),
            },
            AdaptationMode::ClipToMold => Self::ClipToMold,
        }
    }
}

impl From<AdaptationModeDto> for AdaptationMode {
    fn from(m: AdaptationModeDto) -> Self {
        match m {
            AdaptationModeDto::Full { origin } => Self::Full {
                origin: origin.into(),
            },
            AdaptationModeDto::ClipToMold => Self::ClipToMold,
        }
    }
}

#[derive(Serialize, Deserialize)]
enum TextFitStatusDto {
    EmptyField,
    Fits,
    AdjustedNeedsPreview,
    OverflowWarning,
    BlockedOverflow,
    MissingFont,
    MissingObject,
    NonEditableObject,
    FlattenedRaster,
}

impl From<TextFitStatus> for TextFitStatusDto {
    fn from(s: TextFitStatus) -> Self {
        match s {
            TextFitStatus::EmptyField => Self::EmptyField,
            TextFitStatus::Fits => Self::Fits,
            TextFitStatus::AdjustedNeedsPreview => Self::AdjustedNeedsPreview,
            TextFitStatus::OverflowWarning => Self::OverflowWarning,
            TextFitStatus::BlockedOverflow => Self::BlockedOverflow,
            TextFitStatus::MissingFont => Self::MissingFont,
            TextFitStatus::MissingObject => Self::MissingObject,
            TextFitStatus::NonEditableObject => Self::NonEditableObject,
            TextFitStatus::FlattenedRaster => Self::FlattenedRaster,
        }
    }
}

impl From<TextFitStatusDto> for TextFitStatus {
    fn from(s: TextFitStatusDto) -> Self {
        match s {
            TextFitStatusDto::EmptyField => Self::EmptyField,
            TextFitStatusDto::Fits => Self::Fits,
            TextFitStatusDto::AdjustedNeedsPreview => Self::AdjustedNeedsPreview,
            TextFitStatusDto::OverflowWarning => Self::OverflowWarning,
            TextFitStatusDto::BlockedOverflow => Self::BlockedOverflow,
            TextFitStatusDto::MissingFont => Self::MissingFont,
            TextFitStatusDto::MissingObject => Self::MissingObject,
            TextFitStatusDto::NonEditableObject => Self::NonEditableObject,
            TextFitStatusDto::FlattenedRaster => Self::FlattenedRaster,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct TextDecisionDto {
    object_id: String,
    record_id: String,
    piece_id: usize,
    content: String,
    status: TextFitStatusDto,
    preview_approved: bool,
    applied_height_mm: f64,
    applied_tracking_mm: f64,
    measured_width_mm: Option<f64>,
}

impl From<&TextDecisionEvidence> for TextDecisionDto {
    fn from(d: &TextDecisionEvidence) -> Self {
        Self {
            object_id: d.object_id.clone(),
            record_id: d.record_id.as_str().to_owned(),
            piece_id: d.piece_id.raw(),
            content: d.content.clone(),
            status: d.status.into(),
            preview_approved: d.preview_approved,
            applied_height_mm: d.applied_height_mm,
            applied_tracking_mm: d.applied_tracking_mm,
            measured_width_mm: d.measured_width_mm,
        }
    }
}

impl TryFrom<TextDecisionDto> for TextDecisionEvidence {
    type Error = StoreError;

    fn try_from(d: TextDecisionDto) -> Result<Self, Self::Error> {
        let piece_id = PieceId::from_raw(d.piece_id).ok_or_else(|| {
            StoreError::CorruptedStore(format!("invalid text decision piece_id {}", d.piece_id))
        })?;
        Ok(Self {
            object_id: d.object_id,
            record_id: RecordId::new(d.record_id),
            piece_id,
            content: d.content,
            status: d.status.into(),
            preview_approved: d.preview_approved,
            applied_height_mm: d.applied_height_mm,
            applied_tracking_mm: d.applied_tracking_mm,
            measured_width_mm: d.measured_width_mm,
        })
    }
}

#[derive(Serialize, Deserialize)]
struct PieceApprovalKeyDto {
    project_id: String,
    record_id: String,
    piece_id: usize,
}

impl From<&PieceApprovalKey> for PieceApprovalKeyDto {
    fn from(k: &PieceApprovalKey) -> Self {
        Self {
            project_id: k.project_id.as_str().to_owned(),
            record_id: k.record_id.as_str().to_owned(),
            piece_id: k.piece_id.raw(),
        }
    }
}

impl TryFrom<PieceApprovalKeyDto> for PieceApprovalKey {
    type Error = StoreError;

    fn try_from(k: PieceApprovalKeyDto) -> Result<Self, Self::Error> {
        let piece_id = PieceId::from_raw(k.piece_id).ok_or_else(|| {
            StoreError::CorruptedStore(format!("invalid approval key piece_id {}", k.piece_id))
        })?;
        Ok(Self {
            project_id: ProjectId::new(k.project_id),
            record_id: RecordId::new(k.record_id),
            piece_id,
        })
    }
}

#[derive(Serialize, Deserialize)]
struct ProductionRecordDto {
    id: String,
    garment_id: Option<String>,
    source_garment: Option<String>,
    group_id: Option<String>,
    source_group: Option<String>,
    size_id: Option<String>,
    source_size: Option<String>,
    variation_id: Option<String>,
    source_variation: Option<String>,
    name: Option<String>,
    number: Option<String>,
    quantity: Option<u64>,
    source_quantity: Option<String>,
}

impl From<&ProductionRecord> for ProductionRecordDto {
    fn from(r: &ProductionRecord) -> Self {
        Self {
            id: r.id.as_str().to_owned(),
            garment_id: r.garment_id.as_ref().map(|v| v.as_str().to_owned()),
            source_garment: r.source_garment.clone(),
            group_id: r.group_id.as_ref().map(|v| v.as_str().to_owned()),
            source_group: r.source_group.clone(),
            size_id: r.size_id.as_ref().map(|v| v.as_str().to_owned()),
            source_size: r.source_size.clone(),
            variation_id: r.variation_id.as_ref().map(|v| v.as_str().to_owned()),
            source_variation: r.source_variation.clone(),
            name: r.name.clone(),
            number: r.number.clone(),
            quantity: r.quantity.map(NonZeroU64::get),
            source_quantity: r.source_quantity.clone(),
        }
    }
}

impl TryFrom<ProductionRecordDto> for ProductionRecord {
    type Error = StoreError;

    fn try_from(r: ProductionRecordDto) -> Result<Self, Self::Error> {
        let quantity = match r.quantity {
            Some(q) => Some(NonZeroU64::new(q).ok_or_else(|| {
                StoreError::CorruptedStore("zero quantity in persisted approval record".to_string())
            })?),
            None => None,
        };
        Ok(Self {
            id: RecordId::new(r.id),
            garment_id: r.garment_id.map(GarmentId::new),
            source_garment: r.source_garment,
            group_id: r.group_id.map(SizeGroupId::new),
            source_group: r.source_group,
            size_id: r.size_id.map(SizeId::new),
            source_size: r.source_size,
            variation_id: r.variation_id.map(VariationId::new),
            source_variation: r.source_variation,
            name: r.name,
            number: r.number,
            quantity,
            source_quantity: r.source_quantity,
        })
    }
}

#[derive(Serialize, Deserialize)]
enum ResolvedMeasurementDto {
    Unset,
    Physical {
        mm: f64,
    },
    Calculated {
        mm: f64,
        percent: f64,
        reference_mm: f64,
    },
    AwaitingReference {
        percent: f64,
    },
}

impl From<ResolvedMeasurement> for ResolvedMeasurementDto {
    fn from(m: ResolvedMeasurement) -> Self {
        match m {
            ResolvedMeasurement::Unset => Self::Unset,
            ResolvedMeasurement::Physical { mm } => Self::Physical { mm },
            ResolvedMeasurement::Calculated {
                mm,
                percent,
                reference_mm,
            } => Self::Calculated {
                mm,
                percent,
                reference_mm,
            },
            ResolvedMeasurement::AwaitingReference { percent } => {
                Self::AwaitingReference { percent }
            }
        }
    }
}

impl From<ResolvedMeasurementDto> for ResolvedMeasurement {
    fn from(m: ResolvedMeasurementDto) -> Self {
        match m {
            ResolvedMeasurementDto::Unset => Self::Unset,
            ResolvedMeasurementDto::Physical { mm } => Self::Physical { mm },
            ResolvedMeasurementDto::Calculated {
                mm,
                percent,
                reference_mm,
            } => Self::Calculated {
                mm,
                percent,
                reference_mm,
            },
            ResolvedMeasurementDto::AwaitingReference { percent } => {
                Self::AwaitingReference { percent }
            }
        }
    }
}

#[derive(Serialize, Deserialize)]
struct GradedPatternDto {
    source: EditorObjectDto,
    scale: f64,
    label: String,
    mark_position: PointDto,
    mark_height_mm: f64,
}

impl From<&GradedPattern> for GradedPatternDto {
    fn from(g: &GradedPattern) -> Self {
        Self {
            source: (&g.source).into(),
            scale: g.scale,
            label: g.label.clone(),
            mark_position: g.mark_position.into(),
            mark_height_mm: g.mark_height_mm,
        }
    }
}

impl From<GradedPatternDto> for GradedPattern {
    fn from(g: GradedPatternDto) -> Self {
        Self {
            source: g.source.into(),
            scale: g.scale,
            label: g.label,
            mark_position: g.mark_position.into(),
            mark_height_mm: g.mark_height_mm,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct CoverageDto {
    scale: f64,
    art: RectDto,
    target: SizeDto,
    bleed: InsetsDto,
    excess: InsetsDto,
}

impl From<CoverageSnapshot> for CoverageDto {
    fn from(c: CoverageSnapshot) -> Self {
        Self {
            scale: c.scale,
            art: c.art.into(),
            target: c.target.into(),
            bleed: c.bleed.into(),
            excess: c.excess.into(),
        }
    }
}

impl From<CoverageDto> for CoverageSnapshot {
    fn from(c: CoverageDto) -> Self {
        Self {
            scale: c.scale,
            art: c.art.into(),
            target: c.target.into(),
            bleed: c.bleed.into(),
            excess: c.excess.into(),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct ScopedAreaDto {
    id: String,
    rect: RectDto,
    margin: InsetsDto,
    align_x: AlignDto,
    align_y: AlignDto,
    fit: FitModeDto,
    vector_objects: Vec<String>,
    placement: AreaPlacementDto,
    size_override: Option<RectDto>,
    needs_review: bool,
}

impl From<&ScopedAreaSnapshot> for ScopedAreaDto {
    fn from(a: &ScopedAreaSnapshot) -> Self {
        Self {
            id: a.id.clone(),
            rect: a.rect.into(),
            margin: a.margin.into(),
            align_x: a.align_x.into(),
            align_y: a.align_y.into(),
            fit: a.fit.into(),
            vector_objects: a.vector_objects.clone(),
            placement: (&a.placement).into(),
            size_override: a.size_override.map(Into::into),
            needs_review: a.needs_review,
        }
    }
}

impl From<ScopedAreaDto> for ScopedAreaSnapshot {
    fn from(a: ScopedAreaDto) -> Self {
        Self {
            id: a.id,
            rect: a.rect.into(),
            margin: a.margin.into(),
            align_x: a.align_x.into(),
            align_y: a.align_y.into(),
            fit: a.fit.into(),
            vector_objects: a.vector_objects,
            placement: a.placement.into(),
            size_override: a.size_override.map(Into::into),
            needs_review: a.needs_review,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct ScopedAreasDto {
    anchors: BTreeMap<String, AnchorDto>,
    areas: BTreeMap<String, ScopedAreaDto>,
}

impl From<&ScopedAreasSnapshot> for ScopedAreasDto {
    fn from(s: &ScopedAreasSnapshot) -> Self {
        Self {
            anchors: s
                .anchors
                .iter()
                .map(|(k, v)| (k.clone(), (*v).into()))
                .collect(),
            areas: s.areas.iter().map(|(k, v)| (k.clone(), v.into())).collect(),
        }
    }
}

impl From<ScopedAreasDto> for ScopedAreasSnapshot {
    fn from(s: ScopedAreasDto) -> Self {
        Self {
            anchors: s.anchors.into_iter().map(|(k, v)| (k, v.into())).collect(),
            areas: s.areas.into_iter().map(|(k, v)| (k, v.into())).collect(),
        }
    }
}

#[derive(Serialize, Deserialize)]
enum ScopedAdaptiveSizingDto {
    Proportional {
        reference_id: String,
        by_height: bool,
        ratio: f64,
        min_mm: Option<f64>,
        max_mm: Option<f64>,
    },
    SizeTableEntry(Option<FixedSizeDto>),
}

impl From<&ScopedAdaptiveSizing> for ScopedAdaptiveSizingDto {
    fn from(s: &ScopedAdaptiveSizing) -> Self {
        match s {
            ScopedAdaptiveSizing::Proportional {
                reference_id,
                by_height,
                ratio,
                min_mm,
                max_mm,
            } => Self::Proportional {
                reference_id: reference_id.clone(),
                by_height: *by_height,
                ratio: *ratio,
                min_mm: *min_mm,
                max_mm: *max_mm,
            },
            ScopedAdaptiveSizing::SizeTableEntry(entry) => {
                Self::SizeTableEntry(entry.map(Into::into))
            }
        }
    }
}

impl From<ScopedAdaptiveSizingDto> for ScopedAdaptiveSizing {
    fn from(s: ScopedAdaptiveSizingDto) -> Self {
        match s {
            ScopedAdaptiveSizingDto::Proportional {
                reference_id,
                by_height,
                ratio,
                min_mm,
                max_mm,
            } => Self::Proportional {
                reference_id,
                by_height,
                ratio,
                min_mm,
                max_mm,
            },
            ScopedAdaptiveSizingDto::SizeTableEntry(entry) => {
                Self::SizeTableEntry(entry.map(Into::into))
            }
        }
    }
}

#[derive(Serialize, Deserialize)]
enum ScopedElementRuleDto {
    BaseArt,
    Protected {
        size: FixedSizeDto,
        placement: Option<PlacementRuleDto>,
    },
    Adaptive {
        sizing: ScopedAdaptiveSizingDto,
        placement: Option<PlacementRuleDto>,
    },
    Variable(VariableRuleDto),
}

impl From<&ScopedElementRule> for ScopedElementRuleDto {
    fn from(r: &ScopedElementRule) -> Self {
        match r {
            ScopedElementRule::BaseArt => Self::BaseArt,
            ScopedElementRule::Protected { size, placement } => Self::Protected {
                size: (*size).into(),
                placement: placement.as_ref().map(Into::into),
            },
            ScopedElementRule::Adaptive { sizing, placement } => Self::Adaptive {
                sizing: sizing.into(),
                placement: placement.as_ref().map(Into::into),
            },
            ScopedElementRule::Variable(var) => Self::Variable(var.into()),
        }
    }
}

impl From<ScopedElementRuleDto> for ScopedElementRule {
    fn from(r: ScopedElementRuleDto) -> Self {
        match r {
            ScopedElementRuleDto::BaseArt => Self::BaseArt,
            ScopedElementRuleDto::Protected { size, placement } => Self::Protected {
                size: size.into(),
                placement: placement.map(Into::into),
            },
            ScopedElementRuleDto::Adaptive { sizing, placement } => Self::Adaptive {
                sizing: sizing.into(),
                placement: placement.map(Into::into),
            },
            ScopedElementRuleDto::Variable(var) => Self::Variable(var.into()),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct RenderedPieceStateDto {
    key: PieceApprovalKeyDto,
    record: ProductionRecordDto,
    size_key: SizeKeyDto,
    catalog_print_label: String,
    catalog_measurements: Vec<(String, ResolvedMeasurementDto)>,
    artwork_revision: Option<RevisionDto>,
    piece_name: String,
    origin: OriginDto,
    operation: OperationDto,
    target: SizeDto,
    graded: Option<GradedPatternDto>,
    coverage: Option<CoverageDto>,
    layout: Option<LayoutDto>,
    areas: ScopedAreasDto,
    elements: BTreeMap<String, ScopedElementRuleDto>,
    master: Option<MasterSourceDto>,
    master_status: MasterStatusDto,
    size_bindings: Vec<BindingDto>,
}

impl From<&RenderedPieceStateSnapshot> for RenderedPieceStateDto {
    fn from(s: &RenderedPieceStateSnapshot) -> Self {
        Self {
            key: (&s.key).into(),
            record: (&s.record).into(),
            size_key: (&s.size_key).into(),
            catalog_print_label: s.catalog_print_label.clone(),
            catalog_measurements: s
                .catalog_measurements
                .iter()
                .map(|(d, m)| (d.as_str().to_owned(), (*m).into()))
                .collect(),
            artwork_revision: s.artwork_revision.as_ref().map(Into::into),
            piece_name: s.piece_name.clone(),
            origin: s.origin.into(),
            operation: s.operation.into(),
            target: s.target.into(),
            graded: s.graded.as_ref().map(Into::into),
            coverage: s.coverage.map(Into::into),
            layout: s.layout.map(Into::into),
            areas: (&s.areas).into(),
            elements: s
                .elements
                .iter()
                .map(|(k, v)| (k.clone(), v.into()))
                .collect(),
            master: s.master.as_ref().map(Into::into),
            master_status: (&s.master_status).into(),
            size_bindings: s.size_bindings.iter().map(Into::into).collect(),
        }
    }
}

impl TryFrom<RenderedPieceStateDto> for RenderedPieceStateSnapshot {
    type Error = StoreError;

    fn try_from(s: RenderedPieceStateDto) -> Result<Self, Self::Error> {
        Ok(Self {
            key: s.key.try_into()?,
            record: s.record.try_into()?,
            size_key: s.size_key.into(),
            catalog_print_label: s.catalog_print_label,
            catalog_measurements: s
                .catalog_measurements
                .into_iter()
                .map(|(d, m)| (DimensionId::new(d), m.into()))
                .collect(),
            artwork_revision: s.artwork_revision.map(Into::into),
            piece_name: s.piece_name,
            origin: s.origin.into(),
            operation: s.operation.into(),
            target: s.target.into(),
            graded: s.graded.map(Into::into),
            coverage: s.coverage.map(Into::into),
            layout: s.layout.map(Into::into),
            areas: s.areas.into(),
            elements: s.elements.into_iter().map(|(k, v)| (k, v.into())).collect(),
            master: s.master.map(Into::into),
            master_status: s.master_status.into(),
            size_bindings: s.size_bindings.into_iter().map(Into::into).collect(),
        })
    }
}

#[derive(Serialize, Deserialize)]
struct PreviewEvidenceDto {
    project_id: String,
    record_id: String,
    piece_id: usize,
    rendered_state: RenderedPieceStateDto,
    adaptation: Option<AdaptationModeDto>,
    master_sha256: String,
    composition_sha256: String,
    preview_sha256: String,
    dpi: f64,
    text_decisions: Vec<TextDecisionDto>,
}

impl From<&PreviewEvidenceSnapshot> for PreviewEvidenceDto {
    fn from(e: &PreviewEvidenceSnapshot) -> Self {
        Self {
            project_id: e.project_id.as_str().to_owned(),
            record_id: e.record_id.as_str().to_owned(),
            piece_id: e.piece_id.raw(),
            rendered_state: (&e.rendered_state).into(),
            adaptation: e.adaptation.map(Into::into),
            master_sha256: e.master_sha256.clone(),
            composition_sha256: e.composition_sha256.clone(),
            preview_sha256: e.preview_sha256.clone(),
            dpi: e.dpi,
            text_decisions: e.text_decisions.iter().map(Into::into).collect(),
        }
    }
}

impl TryFrom<PreviewEvidenceDto> for PreviewEvidenceSnapshot {
    type Error = StoreError;

    fn try_from(e: PreviewEvidenceDto) -> Result<Self, Self::Error> {
        let piece_id = PieceId::from_raw(e.piece_id).ok_or_else(|| {
            StoreError::CorruptedStore(format!("invalid preview evidence piece_id {}", e.piece_id))
        })?;
        let text_decisions = e
            .text_decisions
            .into_iter()
            .map(TryInto::try_into)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            project_id: ProjectId::new(e.project_id),
            record_id: RecordId::new(e.record_id),
            piece_id,
            rendered_state: e.rendered_state.try_into()?,
            adaptation: e.adaptation.map(Into::into),
            master_sha256: e.master_sha256,
            composition_sha256: e.composition_sha256,
            preview_sha256: e.preview_sha256,
            dpi: e.dpi,
            text_decisions,
        })
    }
}

#[derive(Serialize, Deserialize)]
enum ColorModelDto {
    Rgb,
    Cmyk,
    Gray,
    Spot,
    Lab,
    Hsb,
    Hsl,
    Yiq,
    Registration,
    Other,
}

impl From<ColorModel> for ColorModelDto {
    fn from(c: ColorModel) -> Self {
        match c {
            ColorModel::Rgb => Self::Rgb,
            ColorModel::Cmyk => Self::Cmyk,
            ColorModel::Gray => Self::Gray,
            ColorModel::Spot => Self::Spot,
            ColorModel::Lab => Self::Lab,
            ColorModel::Hsb => Self::Hsb,
            ColorModel::Hsl => Self::Hsl,
            ColorModel::Yiq => Self::Yiq,
            ColorModel::Registration => Self::Registration,
            ColorModel::Other => Self::Other,
        }
    }
}

impl From<ColorModelDto> for ColorModel {
    fn from(c: ColorModelDto) -> Self {
        match c {
            ColorModelDto::Rgb => Self::Rgb,
            ColorModelDto::Cmyk => Self::Cmyk,
            ColorModelDto::Gray => Self::Gray,
            ColorModelDto::Spot => Self::Spot,
            ColorModelDto::Lab => Self::Lab,
            ColorModelDto::Hsb => Self::Hsb,
            ColorModelDto::Hsl => Self::Hsl,
            ColorModelDto::Yiq => Self::Yiq,
            ColorModelDto::Registration => Self::Registration,
            ColorModelDto::Other => Self::Other,
        }
    }
}

#[derive(Serialize, Deserialize)]
enum FidelityContextDto {
    Preview,
    Output { format: String },
}

impl From<&FidelityContext> for FidelityContextDto {
    fn from(c: &FidelityContext) -> Self {
        match c {
            FidelityContext::Preview => Self::Preview,
            FidelityContext::Output { format } => Self::Output {
                format: format.clone(),
            },
        }
    }
}

impl From<FidelityContextDto> for FidelityContext {
    fn from(c: FidelityContextDto) -> Self {
        match c {
            FidelityContextDto::Preview => Self::Preview,
            FidelityContextDto::Output { format } => Self::Output { format },
        }
    }
}

#[derive(Serialize, Deserialize)]
enum FidelityStatusDto {
    Preserved,
    ConvertedExplicitly,
    Blocked,
}

impl From<FidelityStatus> for FidelityStatusDto {
    fn from(s: FidelityStatus) -> Self {
        match s {
            FidelityStatus::Preserved => Self::Preserved,
            FidelityStatus::ConvertedExplicitly => Self::ConvertedExplicitly,
            FidelityStatus::Blocked => Self::Blocked,
        }
    }
}

impl From<FidelityStatusDto> for FidelityStatus {
    fn from(s: FidelityStatusDto) -> Self {
        match s {
            FidelityStatusDto::Preserved => Self::Preserved,
            FidelityStatusDto::ConvertedExplicitly => Self::ConvertedExplicitly,
            FidelityStatusDto::Blocked => Self::Blocked,
        }
    }
}

#[derive(Serialize, Deserialize)]
enum FidelitySeverityDto {
    Info,
    Warning,
    Blocking,
}

impl From<FidelitySeverity> for FidelitySeverityDto {
    fn from(s: FidelitySeverity) -> Self {
        match s {
            FidelitySeverity::Info => Self::Info,
            FidelitySeverity::Warning => Self::Warning,
            FidelitySeverity::Blocking => Self::Blocking,
        }
    }
}

impl From<FidelitySeverityDto> for FidelitySeverity {
    fn from(s: FidelitySeverityDto) -> Self {
        match s {
            FidelitySeverityDto::Info => Self::Info,
            FidelitySeverityDto::Warning => Self::Warning,
            FidelitySeverityDto::Blocking => Self::Blocking,
        }
    }
}

#[derive(Serialize, Deserialize)]
enum FidelityFindingCodeDto {
    InvalidIccProfile,
    UnpreparedOrStaleEffect,
    ImplicitColorConversion,
    IccProfileDropped,
    SpotInkDropped,
    TransparencyFlatteningBlocked,
    IncompatibleEffect,
    IncompatibleBlendMode,
    IncompatibleTransparency,
    InvalidConversionRequest,
    PreviewScreenRgbApproximation,
    ActiveTransparencyOrEffectNotice,
}

impl From<FidelityFindingCode> for FidelityFindingCodeDto {
    fn from(c: FidelityFindingCode) -> Self {
        match c {
            FidelityFindingCode::InvalidIccProfile => Self::InvalidIccProfile,
            FidelityFindingCode::UnpreparedOrStaleEffect => Self::UnpreparedOrStaleEffect,
            FidelityFindingCode::ImplicitColorConversion => Self::ImplicitColorConversion,
            FidelityFindingCode::IccProfileDropped => Self::IccProfileDropped,
            FidelityFindingCode::SpotInkDropped => Self::SpotInkDropped,
            FidelityFindingCode::TransparencyFlatteningBlocked => {
                Self::TransparencyFlatteningBlocked
            }
            FidelityFindingCode::IncompatibleEffect => Self::IncompatibleEffect,
            FidelityFindingCode::IncompatibleBlendMode => Self::IncompatibleBlendMode,
            FidelityFindingCode::IncompatibleTransparency => Self::IncompatibleTransparency,
            FidelityFindingCode::InvalidConversionRequest => Self::InvalidConversionRequest,
            FidelityFindingCode::PreviewScreenRgbApproximation => {
                Self::PreviewScreenRgbApproximation
            }
            FidelityFindingCode::ActiveTransparencyOrEffectNotice => {
                Self::ActiveTransparencyOrEffectNotice
            }
        }
    }
}

impl From<FidelityFindingCodeDto> for FidelityFindingCode {
    fn from(c: FidelityFindingCodeDto) -> Self {
        match c {
            FidelityFindingCodeDto::InvalidIccProfile => Self::InvalidIccProfile,
            FidelityFindingCodeDto::UnpreparedOrStaleEffect => Self::UnpreparedOrStaleEffect,
            FidelityFindingCodeDto::ImplicitColorConversion => Self::ImplicitColorConversion,
            FidelityFindingCodeDto::IccProfileDropped => Self::IccProfileDropped,
            FidelityFindingCodeDto::SpotInkDropped => Self::SpotInkDropped,
            FidelityFindingCodeDto::TransparencyFlatteningBlocked => {
                Self::TransparencyFlatteningBlocked
            }
            FidelityFindingCodeDto::IncompatibleEffect => Self::IncompatibleEffect,
            FidelityFindingCodeDto::IncompatibleBlendMode => Self::IncompatibleBlendMode,
            FidelityFindingCodeDto::IncompatibleTransparency => Self::IncompatibleTransparency,
            FidelityFindingCodeDto::InvalidConversionRequest => Self::InvalidConversionRequest,
            FidelityFindingCodeDto::PreviewScreenRgbApproximation => {
                Self::PreviewScreenRgbApproximation
            }
            FidelityFindingCodeDto::ActiveTransparencyOrEffectNotice => {
                Self::ActiveTransparencyOrEffectNotice
            }
        }
    }
}

#[derive(Serialize, Deserialize)]
struct FidelityFindingDto {
    severity: FidelitySeverityDto,
    code: FidelityFindingCodeDto,
    object_id: Option<String>,
    detail: String,
}

impl From<&FidelityFinding> for FidelityFindingDto {
    fn from(f: &FidelityFinding) -> Self {
        Self {
            severity: f.severity.into(),
            code: f.code.into(),
            object_id: f.object_id.clone(),
            detail: f.detail.clone(),
        }
    }
}

impl From<FidelityFindingDto> for FidelityFinding {
    fn from(f: FidelityFindingDto) -> Self {
        Self {
            severity: f.severity.into(),
            code: f.code.into(),
            object_id: f.object_id,
            detail: f.detail,
        }
    }
}

#[derive(Serialize, Deserialize)]
enum AppliedConversionDto {
    ColorSpaceConverted { to: ColorModelDto },
    IccProfileDropped,
    SpotInkFallbackToProcess,
    TransparencyFlattened,
    OverprintDropped,
}

impl From<&AppliedConversion> for AppliedConversionDto {
    fn from(c: &AppliedConversion) -> Self {
        match c {
            AppliedConversion::ColorSpaceConverted { to } => {
                Self::ColorSpaceConverted { to: (*to).into() }
            }
            AppliedConversion::IccProfileDropped => Self::IccProfileDropped,
            AppliedConversion::SpotInkFallbackToProcess => Self::SpotInkFallbackToProcess,
            AppliedConversion::TransparencyFlattened => Self::TransparencyFlattened,
            AppliedConversion::OverprintDropped => Self::OverprintDropped,
        }
    }
}

impl From<AppliedConversionDto> for AppliedConversion {
    fn from(c: AppliedConversionDto) -> Self {
        match c {
            AppliedConversionDto::ColorSpaceConverted { to } => {
                Self::ColorSpaceConverted { to: to.into() }
            }
            AppliedConversionDto::IccProfileDropped => Self::IccProfileDropped,
            AppliedConversionDto::SpotInkFallbackToProcess => Self::SpotInkFallbackToProcess,
            AppliedConversionDto::TransparencyFlattened => Self::TransparencyFlattened,
            AppliedConversionDto::OverprintDropped => Self::OverprintDropped,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct VisualComparisonMetricsDto {
    compared_pixels: u64,
    differing_pixels: u64,
    mean_delta_e00: f64,
    max_delta_e00: f64,
    max_rgb_channel_diff: u8,
    max_alpha_diff: u8,
}

impl From<VisualComparisonMetrics> for VisualComparisonMetricsDto {
    fn from(m: VisualComparisonMetrics) -> Self {
        Self {
            compared_pixels: m.compared_pixels,
            differing_pixels: m.differing_pixels,
            mean_delta_e00: m.mean_delta_e00,
            max_delta_e00: m.max_delta_e00,
            max_rgb_channel_diff: m.max_rgb_channel_diff,
            max_alpha_diff: m.max_alpha_diff,
        }
    }
}

impl From<VisualComparisonMetricsDto> for VisualComparisonMetrics {
    fn from(m: VisualComparisonMetricsDto) -> Self {
        Self {
            compared_pixels: m.compared_pixels,
            differing_pixels: m.differing_pixels,
            mean_delta_e00: m.mean_delta_e00,
            max_delta_e00: m.max_delta_e00,
            max_rgb_channel_diff: m.max_rgb_channel_diff,
            max_alpha_diff: m.max_alpha_diff,
        }
    }
}

#[derive(Serialize, Deserialize)]
enum EquivalenceUnverifiedReasonDto {
    SingleEditorOnly,
    SameEditorOnly,
    OperationMismatch,
    TolerancesNotApproved {
        measured: Option<VisualComparisonMetricsDto>,
    },
    MissingOrInvalidMetrics,
}

impl From<&EquivalenceUnverifiedReason> for EquivalenceUnverifiedReasonDto {
    fn from(r: &EquivalenceUnverifiedReason) -> Self {
        match r {
            EquivalenceUnverifiedReason::SingleEditorOnly => Self::SingleEditorOnly,
            EquivalenceUnverifiedReason::SameEditorOnly => Self::SameEditorOnly,
            EquivalenceUnverifiedReason::OperationMismatch => Self::OperationMismatch,
            EquivalenceUnverifiedReason::TolerancesNotApproved { measured } => {
                Self::TolerancesNotApproved {
                    measured: measured.map(Into::into),
                }
            }
            EquivalenceUnverifiedReason::MissingOrInvalidMetrics => Self::MissingOrInvalidMetrics,
        }
    }
}

impl From<EquivalenceUnverifiedReasonDto> for EquivalenceUnverifiedReason {
    fn from(r: EquivalenceUnverifiedReasonDto) -> Self {
        match r {
            EquivalenceUnverifiedReasonDto::SingleEditorOnly => Self::SingleEditorOnly,
            EquivalenceUnverifiedReasonDto::SameEditorOnly => Self::SameEditorOnly,
            EquivalenceUnverifiedReasonDto::OperationMismatch => Self::OperationMismatch,
            EquivalenceUnverifiedReasonDto::TolerancesNotApproved { measured } => {
                Self::TolerancesNotApproved {
                    measured: measured.map(Into::into),
                }
            }
            EquivalenceUnverifiedReasonDto::MissingOrInvalidMetrics => {
                Self::MissingOrInvalidMetrics
            }
        }
    }
}

#[derive(Serialize, Deserialize)]
enum EquivalenceViolationDto {
    FidelityBlocked { editor: String },
    IccPreservationMismatch,
    PhysicalDimensionsMismatch,
    PixelDimensionsMismatch,
    MaxDeltaE00Exceeded { observed: f64, allowed: f64 },
    MeanDeltaE00Exceeded { observed: f64, allowed: f64 },
    MaxRgbChannelDiffExceeded { observed: u8, allowed: u8 },
    MaxAlphaDiffExceeded { observed: u8, allowed: u8 },
}

impl From<&EquivalenceViolation> for EquivalenceViolationDto {
    fn from(v: &EquivalenceViolation) -> Self {
        match v {
            EquivalenceViolation::FidelityBlocked { editor } => Self::FidelityBlocked {
                editor: editor.clone(),
            },
            EquivalenceViolation::IccPreservationMismatch => Self::IccPreservationMismatch,
            EquivalenceViolation::PhysicalDimensionsMismatch => Self::PhysicalDimensionsMismatch,
            EquivalenceViolation::PixelDimensionsMismatch => Self::PixelDimensionsMismatch,
            EquivalenceViolation::MaxDeltaE00Exceeded { observed, allowed } => {
                Self::MaxDeltaE00Exceeded {
                    observed: *observed,
                    allowed: *allowed,
                }
            }
            EquivalenceViolation::MeanDeltaE00Exceeded { observed, allowed } => {
                Self::MeanDeltaE00Exceeded {
                    observed: *observed,
                    allowed: *allowed,
                }
            }
            EquivalenceViolation::MaxRgbChannelDiffExceeded { observed, allowed } => {
                Self::MaxRgbChannelDiffExceeded {
                    observed: *observed,
                    allowed: *allowed,
                }
            }
            EquivalenceViolation::MaxAlphaDiffExceeded { observed, allowed } => {
                Self::MaxAlphaDiffExceeded {
                    observed: *observed,
                    allowed: *allowed,
                }
            }
        }
    }
}

impl From<EquivalenceViolationDto> for EquivalenceViolation {
    fn from(v: EquivalenceViolationDto) -> Self {
        match v {
            EquivalenceViolationDto::FidelityBlocked { editor } => Self::FidelityBlocked { editor },
            EquivalenceViolationDto::IccPreservationMismatch => Self::IccPreservationMismatch,
            EquivalenceViolationDto::PhysicalDimensionsMismatch => Self::PhysicalDimensionsMismatch,
            EquivalenceViolationDto::PixelDimensionsMismatch => Self::PixelDimensionsMismatch,
            EquivalenceViolationDto::MaxDeltaE00Exceeded { observed, allowed } => {
                Self::MaxDeltaE00Exceeded { observed, allowed }
            }
            EquivalenceViolationDto::MeanDeltaE00Exceeded { observed, allowed } => {
                Self::MeanDeltaE00Exceeded { observed, allowed }
            }
            EquivalenceViolationDto::MaxRgbChannelDiffExceeded { observed, allowed } => {
                Self::MaxRgbChannelDiffExceeded { observed, allowed }
            }
            EquivalenceViolationDto::MaxAlphaDiffExceeded { observed, allowed } => {
                Self::MaxAlphaDiffExceeded { observed, allowed }
            }
        }
    }
}

#[derive(Serialize, Deserialize)]
enum CrossEditorEquivalenceDto {
    CapabilityUnavailable {
        editor: String,
        operation: String,
        reason: String,
    },
    Unverified(EquivalenceUnverifiedReasonDto),
    Equivalent {
        reference_editor: String,
        candidate_editor: String,
        tolerance_ref: String,
        metrics: VisualComparisonMetricsDto,
    },
    Divergent {
        reference_editor: String,
        candidate_editor: String,
        tolerance_ref: String,
        violations: Vec<EquivalenceViolationDto>,
    },
}

impl From<&CrossEditorEquivalence> for CrossEditorEquivalenceDto {
    fn from(e: &CrossEditorEquivalence) -> Self {
        match e {
            CrossEditorEquivalence::CapabilityUnavailable {
                editor,
                operation,
                reason,
            } => Self::CapabilityUnavailable {
                editor: editor.clone(),
                operation: operation.clone(),
                reason: reason.clone(),
            },
            CrossEditorEquivalence::Unverified(r) => Self::Unverified(r.into()),
            CrossEditorEquivalence::Equivalent {
                reference_editor,
                candidate_editor,
                tolerance_ref,
                metrics,
            } => Self::Equivalent {
                reference_editor: reference_editor.clone(),
                candidate_editor: candidate_editor.clone(),
                tolerance_ref: tolerance_ref.clone(),
                metrics: (*metrics).into(),
            },
            CrossEditorEquivalence::Divergent {
                reference_editor,
                candidate_editor,
                tolerance_ref,
                violations,
            } => Self::Divergent {
                reference_editor: reference_editor.clone(),
                candidate_editor: candidate_editor.clone(),
                tolerance_ref: tolerance_ref.clone(),
                violations: violations.iter().map(Into::into).collect(),
            },
        }
    }
}

impl From<CrossEditorEquivalenceDto> for CrossEditorEquivalence {
    fn from(e: CrossEditorEquivalenceDto) -> Self {
        match e {
            CrossEditorEquivalenceDto::CapabilityUnavailable {
                editor,
                operation,
                reason,
            } => Self::CapabilityUnavailable {
                editor,
                operation,
                reason,
            },
            CrossEditorEquivalenceDto::Unverified(r) => Self::Unverified(r.into()),
            CrossEditorEquivalenceDto::Equivalent {
                reference_editor,
                candidate_editor,
                tolerance_ref,
                metrics,
            } => Self::Equivalent {
                reference_editor,
                candidate_editor,
                tolerance_ref,
                metrics: metrics.into(),
            },
            CrossEditorEquivalenceDto::Divergent {
                reference_editor,
                candidate_editor,
                tolerance_ref,
                violations,
            } => Self::Divergent {
                reference_editor,
                candidate_editor,
                tolerance_ref,
                violations: violations.into_iter().map(Into::into).collect(),
            },
        }
    }
}

#[derive(Serialize, Deserialize)]
struct FidelityReportDto {
    context: FidelityContextDto,
    status: FidelityStatusDto,
    icc_preserved: bool,
    applied_conversions: Vec<AppliedConversionDto>,
    findings: Vec<FidelityFindingDto>,
    equivalence: CrossEditorEquivalenceDto,
}

impl From<&FidelityReport> for FidelityReportDto {
    fn from(r: &FidelityReport) -> Self {
        Self {
            context: (&r.context).into(),
            status: r.status.into(),
            icc_preserved: r.icc_preserved,
            applied_conversions: r.applied_conversions.iter().map(Into::into).collect(),
            findings: r.findings.iter().map(Into::into).collect(),
            equivalence: (&r.equivalence).into(),
        }
    }
}

impl From<FidelityReportDto> for FidelityReport {
    fn from(r: FidelityReportDto) -> Self {
        Self {
            context: r.context.into(),
            status: r.status.into(),
            icc_preserved: r.icc_preserved,
            applied_conversions: r.applied_conversions.into_iter().map(Into::into).collect(),
            findings: r.findings.into_iter().map(Into::into).collect(),
            equivalence: r.equivalence.into(),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct ApprovedEntryDto {
    evidence: PreviewEvidenceDto,
    fidelity: Option<FidelityReportDto>,
}

impl From<&ApprovedEntrySnapshot> for ApprovedEntryDto {
    fn from(e: &ApprovedEntrySnapshot) -> Self {
        Self {
            evidence: (&e.evidence).into(),
            fidelity: e.fidelity.as_ref().map(Into::into),
        }
    }
}

impl TryFrom<ApprovedEntryDto> for ApprovedEntrySnapshot {
    type Error = StoreError;

    fn try_from(e: ApprovedEntryDto) -> Result<Self, Self::Error> {
        Ok(Self {
            evidence: e.evidence.try_into()?,
            fidelity: e.fidelity.map(Into::into),
        })
    }
}
