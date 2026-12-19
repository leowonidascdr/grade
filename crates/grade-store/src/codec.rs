//! Lossless JSON codec bridging `grade-core` pure artwork snapshots and SQLite storage.
//!
//! Keeping `serde` inside `grade-store` preserves `grade-core` free of serialization and I/O crates.

use std::collections::{BTreeMap, HashMap};

use grade_core::areas::{Anchor, FitMode, Placement as AreaPlacement, SmartArea};
use grade_core::art::{
    ArtworkSnapshot, Layout, Operation, Origin, PieceId, PieceSnapshot, Revision, SizeKey,
};
use grade_core::bindings::{
    Binding, BindingId, BindingRole, BindingStatus, BindingsSnapshot, EditorObject,
    InvalidatedDeps, MasterSource, MasterStatus,
};
use grade_core::elements::{
    AdaptiveSizing, ElementRule, ElementSetSnapshot, FixedSize, OverflowPolicy, PlacementRule,
    VariableField, VariableRule,
};
use grade_core::geometry::{Align, Insets, Point, Rect, Size};
use grade_core::grading::{PatternSnapshot, SizeMark};
use grade_core::sizing::{SizeGroupId, SizeId};
use serde::{Deserialize, Serialize};

use crate::StoreError;

pub(crate) fn encode_artwork(snapshot: &ArtworkSnapshot) -> Result<String, StoreError> {
    let dto = ArtworkDto::from(snapshot);
    serde_json::to_string(&dto)
        .map_err(|e| StoreError::CorruptedStore(format!("failed to encode artwork JSON: {e}")))
}

pub(crate) fn decode_artwork(raw: &str) -> Result<ArtworkSnapshot, StoreError> {
    let dto: ArtworkDto = serde_json::from_str(raw)
        .map_err(|e| StoreError::CorruptedStore(format!("invalid artwork JSON: {e}")))?;
    dto.try_into()
}

#[derive(Serialize, Deserialize)]
pub(crate) struct PointDto {
    x: f64,
    y: f64,
}

impl From<Point> for PointDto {
    fn from(p: Point) -> Self {
        Self { x: p.x, y: p.y }
    }
}
impl From<PointDto> for Point {
    fn from(p: PointDto) -> Self {
        Self { x: p.x, y: p.y }
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct SizeDto {
    width: f64,
    height: f64,
}

impl From<Size> for SizeDto {
    fn from(s: Size) -> Self {
        Self {
            width: s.width,
            height: s.height,
        }
    }
}
impl From<SizeDto> for Size {
    fn from(s: SizeDto) -> Self {
        Self {
            width: s.width,
            height: s.height,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct RectDto {
    origin: PointDto,
    size: SizeDto,
}

impl From<Rect> for RectDto {
    fn from(r: Rect) -> Self {
        Self {
            origin: r.origin.into(),
            size: r.size.into(),
        }
    }
}
impl From<RectDto> for Rect {
    fn from(r: RectDto) -> Self {
        Self {
            origin: r.origin.into(),
            size: r.size.into(),
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct InsetsDto {
    left: f64,
    right: f64,
    top: f64,
    bottom: f64,
}

impl From<Insets> for InsetsDto {
    fn from(i: Insets) -> Self {
        Self {
            left: i.left,
            right: i.right,
            top: i.top,
            bottom: i.bottom,
        }
    }
}
impl From<InsetsDto> for Insets {
    fn from(i: InsetsDto) -> Self {
        Self {
            left: i.left,
            right: i.right,
            top: i.top,
            bottom: i.bottom,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) enum AlignDto {
    Start,
    Center,
    End,
}

impl From<Align> for AlignDto {
    fn from(a: Align) -> Self {
        match a {
            Align::Start => Self::Start,
            Align::Center => Self::Center,
            Align::End => Self::End,
        }
    }
}
impl From<AlignDto> for Align {
    fn from(a: AlignDto) -> Self {
        match a {
            AlignDto::Start => Self::Start,
            AlignDto::Center => Self::Center,
            AlignDto::End => Self::End,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct SizeKeyDto {
    group: String,
    size: String,
}

impl From<&SizeKey> for SizeKeyDto {
    fn from(k: &SizeKey) -> Self {
        Self {
            group: k.group.as_str().to_owned(),
            size: k.size.as_str().to_owned(),
        }
    }
}
impl From<SizeKeyDto> for SizeKey {
    fn from(k: SizeKeyDto) -> Self {
        Self {
            group: SizeGroupId::new(k.group),
            size: SizeId::new(k.size),
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct RevisionDto {
    name: String,
    version: usize,
}

impl From<&Revision> for RevisionDto {
    fn from(r: &Revision) -> Self {
        Self {
            name: r.name.clone(),
            version: r.version,
        }
    }
}
impl From<RevisionDto> for Revision {
    fn from(r: RevisionDto) -> Self {
        Self {
            name: r.name,
            version: r.version,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) enum OriginDto {
    ReadyMold,
    Rectangle,
    BaseGrading,
}

impl From<Origin> for OriginDto {
    fn from(o: Origin) -> Self {
        match o {
            Origin::ReadyMold => Self::ReadyMold,
            Origin::Rectangle => Self::Rectangle,
            Origin::BaseGrading => Self::BaseGrading,
        }
    }
}
impl From<OriginDto> for Origin {
    fn from(o: OriginDto) -> Self {
        match o {
            OriginDto::ReadyMold => Self::ReadyMold,
            OriginDto::Rectangle => Self::Rectangle,
            OriginDto::BaseGrading => Self::BaseGrading,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) enum OperationDto {
    Personalize,
    Adapt,
    Both,
}

impl From<Operation> for OperationDto {
    fn from(o: Operation) -> Self {
        match o {
            Operation::Personalize => Self::Personalize,
            Operation::Adapt => Self::Adapt,
            Operation::Both => Self::Both,
        }
    }
}
impl From<OperationDto> for Operation {
    fn from(o: OperationDto) -> Self {
        match o {
            OperationDto::Personalize => Self::Personalize,
            OperationDto::Adapt => Self::Adapt,
            OperationDto::Both => Self::Both,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct MasterSourceDto {
    reference: String,
    fingerprint: String,
}

impl From<&MasterSource> for MasterSourceDto {
    fn from(m: &MasterSource) -> Self {
        Self {
            reference: m.reference.clone(),
            fingerprint: m.fingerprint.clone(),
        }
    }
}
impl From<MasterSourceDto> for MasterSource {
    fn from(m: MasterSourceDto) -> Self {
        Self {
            reference: m.reference,
            fingerprint: m.fingerprint,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) enum MasterStatusDto {
    Unset,
    Unverified,
    Valid,
    Missing,
    Changed(MasterSourceDto),
}

impl From<&MasterStatus> for MasterStatusDto {
    fn from(s: &MasterStatus) -> Self {
        match s {
            MasterStatus::Unset => Self::Unset,
            MasterStatus::Unverified => Self::Unverified,
            MasterStatus::Valid => Self::Valid,
            MasterStatus::Missing => Self::Missing,
            MasterStatus::Changed(src) => Self::Changed(src.into()),
        }
    }
}
impl From<MasterStatusDto> for MasterStatus {
    fn from(s: MasterStatusDto) -> Self {
        match s {
            MasterStatusDto::Unset => Self::Unset,
            MasterStatusDto::Unverified => Self::Unverified,
            MasterStatusDto::Valid => Self::Valid,
            MasterStatusDto::Missing => Self::Missing,
            MasterStatusDto::Changed(src) => Self::Changed(src.into()),
        }
    }
}

#[derive(Serialize, Deserialize)]
enum BindingRoleDto {
    Mold,
    Background,
    Element,
}

impl From<BindingRole> for BindingRoleDto {
    fn from(r: BindingRole) -> Self {
        match r {
            BindingRole::Mold => Self::Mold,
            BindingRole::Background => Self::Background,
            BindingRole::Element => Self::Element,
        }
    }
}
impl From<BindingRoleDto> for BindingRole {
    fn from(r: BindingRoleDto) -> Self {
        match r {
            BindingRoleDto::Mold => Self::Mold,
            BindingRoleDto::Background => Self::Background,
            BindingRoleDto::Element => Self::Element,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct EditorObjectDto {
    page_id: String,
    layer_id: String,
    object_id: String,
    dimensions: SizeDto,
}

impl From<&EditorObject> for EditorObjectDto {
    fn from(o: &EditorObject) -> Self {
        Self {
            page_id: o.page_id.clone(),
            layer_id: o.layer_id.clone(),
            object_id: o.object_id.clone(),
            dimensions: o.dimensions.into(),
        }
    }
}
impl From<EditorObjectDto> for EditorObject {
    fn from(o: EditorObjectDto) -> Self {
        Self {
            page_id: o.page_id,
            layer_id: o.layer_id,
            object_id: o.object_id,
            dimensions: o.dimensions.into(),
        }
    }
}

#[derive(Serialize, Deserialize)]
enum BindingStatusDto {
    Valid,
    Missing,
    Changed(EditorObjectDto),
    Ambiguous(usize),
    SourceMissing,
    SourceChanged,
}

impl From<&BindingStatus> for BindingStatusDto {
    fn from(s: &BindingStatus) -> Self {
        match s {
            BindingStatus::Valid => Self::Valid,
            BindingStatus::Missing => Self::Missing,
            BindingStatus::Changed(o) => Self::Changed(o.into()),
            BindingStatus::Ambiguous(n) => Self::Ambiguous(*n),
            BindingStatus::SourceMissing => Self::SourceMissing,
            BindingStatus::SourceChanged => Self::SourceChanged,
        }
    }
}
impl From<BindingStatusDto> for BindingStatus {
    fn from(s: BindingStatusDto) -> Self {
        match s {
            BindingStatusDto::Valid => Self::Valid,
            BindingStatusDto::Missing => Self::Missing,
            BindingStatusDto::Changed(o) => Self::Changed(o.into()),
            BindingStatusDto::Ambiguous(n) => Self::Ambiguous(n),
            BindingStatusDto::SourceMissing => Self::SourceMissing,
            BindingStatusDto::SourceChanged => Self::SourceChanged,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct BindingDto {
    id: u64,
    size: SizeKeyDto,
    role: BindingRoleDto,
    object: EditorObjectDto,
    status: BindingStatusDto,
}

impl From<&Binding> for BindingDto {
    fn from(b: &Binding) -> Self {
        Self {
            id: b.id.0,
            size: (&b.size).into(),
            role: b.role.into(),
            object: (&b.object).into(),
            status: (&b.status).into(),
        }
    }
}
impl From<BindingDto> for Binding {
    fn from(b: BindingDto) -> Self {
        Self {
            id: BindingId(b.id),
            size: b.size.into(),
            role: b.role.into(),
            object: b.object.into(),
            status: b.status.into(),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct InvalidatedDepsDto {
    areas: bool,
    preview: bool,
    preflight: bool,
    revision: u64,
}

impl From<InvalidatedDeps> for InvalidatedDepsDto {
    fn from(d: InvalidatedDeps) -> Self {
        Self {
            areas: d.areas,
            preview: d.preview,
            preflight: d.preflight,
            revision: d.revision,
        }
    }
}
impl From<InvalidatedDepsDto> for InvalidatedDeps {
    fn from(d: InvalidatedDepsDto) -> Self {
        Self {
            areas: d.areas,
            preview: d.preview,
            preflight: d.preflight,
            revision: d.revision,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct BindingsDto {
    master: Option<MasterSourceDto>,
    master_status: MasterStatusDto,
    items: Vec<BindingDto>,
    invalidated: InvalidatedDepsDto,
    next_id: u64,
}

impl From<&BindingsSnapshot> for BindingsDto {
    fn from(b: &BindingsSnapshot) -> Self {
        Self {
            master: b.master.as_ref().map(Into::into),
            master_status: (&b.master_status).into(),
            items: b.items.iter().map(Into::into).collect(),
            invalidated: b.invalidated.into(),
            next_id: b.next_id.0,
        }
    }
}
impl From<BindingsDto> for BindingsSnapshot {
    fn from(b: BindingsDto) -> Self {
        Self {
            master: b.master.map(Into::into),
            master_status: b.master_status.into(),
            items: b.items.into_iter().map(Into::into).collect(),
            invalidated: b.invalidated.into(),
            next_id: BindingId(b.next_id),
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) enum FitModeDto {
    Inside,
    Fill,
    Exact,
}

impl From<FitMode> for FitModeDto {
    fn from(f: FitMode) -> Self {
        match f {
            FitMode::Inside => Self::Inside,
            FitMode::Fill => Self::Fill,
            FitMode::Exact => Self::Exact,
        }
    }
}
impl From<FitModeDto> for FitMode {
    fn from(f: FitModeDto) -> Self {
        match f {
            FitModeDto::Inside => Self::Inside,
            FitModeDto::Fill => Self::Fill,
            FitModeDto::Exact => Self::Exact,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) enum AnchorDto {
    Fixed(PointDto),
    Relative(AlignDto, AlignDto, PointDto),
}

impl From<Anchor> for AnchorDto {
    fn from(a: Anchor) -> Self {
        match a {
            Anchor::Fixed(p) => Self::Fixed(p.into()),
            Anchor::Relative(ax, ay, p) => Self::Relative(ax.into(), ay.into(), p.into()),
        }
    }
}
impl From<AnchorDto> for Anchor {
    fn from(a: AnchorDto) -> Self {
        match a {
            AnchorDto::Fixed(p) => Self::Fixed(p.into()),
            AnchorDto::Relative(ax, ay, p) => Self::Relative(ax.into(), ay.into(), p.into()),
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) enum AreaPlacementDto {
    Manual,
    Anchored {
        anchor_id: String,
        offset: PointDto,
        align_x: AlignDto,
        align_y: AlignDto,
    },
    Proportional {
        reference_bounds: RectDto,
        scale_size: bool,
    },
}

impl From<&AreaPlacement> for AreaPlacementDto {
    fn from(p: &AreaPlacement) -> Self {
        match p {
            AreaPlacement::Manual => Self::Manual,
            AreaPlacement::Anchored {
                anchor_id,
                offset,
                align_x,
                align_y,
            } => Self::Anchored {
                anchor_id: anchor_id.clone(),
                offset: (*offset).into(),
                align_x: (*align_x).into(),
                align_y: (*align_y).into(),
            },
            AreaPlacement::Proportional {
                reference_bounds,
                scale_size,
            } => Self::Proportional {
                reference_bounds: (*reference_bounds).into(),
                scale_size: *scale_size,
            },
        }
    }
}
impl From<AreaPlacementDto> for AreaPlacement {
    fn from(p: AreaPlacementDto) -> Self {
        match p {
            AreaPlacementDto::Manual => Self::Manual,
            AreaPlacementDto::Anchored {
                anchor_id,
                offset,
                align_x,
                align_y,
            } => Self::Anchored {
                anchor_id,
                offset: offset.into(),
                align_x: align_x.into(),
                align_y: align_y.into(),
            },
            AreaPlacementDto::Proportional {
                reference_bounds,
                scale_size,
            } => Self::Proportional {
                reference_bounds: reference_bounds.into(),
                scale_size,
            },
        }
    }
}

#[derive(Serialize, Deserialize)]
struct SmartAreaDto {
    id: String,
    rect: RectDto,
    margin: InsetsDto,
    align_x: AlignDto,
    align_y: AlignDto,
    fit: FitModeDto,
    vector_objects: Vec<String>,
    placement: AreaPlacementDto,
    overrides: Vec<(SizeKeyDto, RectDto)>,
    needs_review: bool,
}

impl From<&SmartArea> for SmartAreaDto {
    fn from(a: &SmartArea) -> Self {
        let mut overrides: Vec<_> = a.overrides.iter().collect();
        overrides.sort_by(|(k1, _), (k2, _)| {
            k1.group
                .as_str()
                .cmp(k2.group.as_str())
                .then_with(|| k1.size.as_str().cmp(k2.size.as_str()))
        });
        Self {
            id: a.id.clone(),
            rect: a.rect.into(),
            margin: a.margin.into(),
            align_x: a.align_x.into(),
            align_y: a.align_y.into(),
            fit: a.fit.into(),
            vector_objects: a.vector_objects.clone(),
            placement: (&a.placement).into(),
            overrides: overrides
                .into_iter()
                .map(|(k, r)| (k.into(), (*r).into()))
                .collect(),
            needs_review: a.needs_review,
        }
    }
}
impl TryFrom<SmartAreaDto> for SmartArea {
    type Error = StoreError;

    fn try_from(a: SmartAreaDto) -> Result<Self, Self::Error> {
        let mut overrides = HashMap::with_capacity(a.overrides.len());
        for (k, r) in a.overrides {
            if overrides.insert(k.into(), r.into()).is_some() {
                return Err(StoreError::CorruptedStore(
                    "duplicate size override key in smart area".to_string(),
                ));
            }
        }
        Ok(Self {
            id: a.id,
            rect: a.rect.into(),
            margin: a.margin.into(),
            align_x: a.align_x.into(),
            align_y: a.align_y.into(),
            fit: a.fit.into(),
            vector_objects: a.vector_objects,
            placement: a.placement.into(),
            overrides,
            needs_review: a.needs_review,
        })
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) enum FixedSizeDto {
    Original,
    WidthMm(f64),
    HeightMm(f64),
    FitWithin(SizeDto),
}

impl From<FixedSize> for FixedSizeDto {
    fn from(s: FixedSize) -> Self {
        match s {
            FixedSize::Original => Self::Original,
            FixedSize::WidthMm(v) => Self::WidthMm(v),
            FixedSize::HeightMm(v) => Self::HeightMm(v),
            FixedSize::FitWithin(sz) => Self::FitWithin(sz.into()),
        }
    }
}
impl From<FixedSizeDto> for FixedSize {
    fn from(s: FixedSizeDto) -> Self {
        match s {
            FixedSizeDto::Original => Self::Original,
            FixedSizeDto::WidthMm(v) => Self::WidthMm(v),
            FixedSizeDto::HeightMm(v) => Self::HeightMm(v),
            FixedSizeDto::FitWithin(sz) => Self::FitWithin(sz.into()),
        }
    }
}

#[derive(Serialize, Deserialize)]
enum AdaptiveSizingDto {
    Proportional {
        reference_id: String,
        by_height: bool,
        ratio: f64,
        min_mm: Option<f64>,
        max_mm: Option<f64>,
    },
    SizeTable(Vec<(SizeKeyDto, FixedSizeDto)>),
}

impl From<&AdaptiveSizing> for AdaptiveSizingDto {
    fn from(a: &AdaptiveSizing) -> Self {
        match a {
            AdaptiveSizing::Proportional {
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
            AdaptiveSizing::SizeTable(map) => {
                let mut rows: Vec<_> = map.iter().collect();
                rows.sort_by(|(k1, _), (k2, _)| {
                    k1.group
                        .as_str()
                        .cmp(k2.group.as_str())
                        .then_with(|| k1.size.as_str().cmp(k2.size.as_str()))
                });
                Self::SizeTable(
                    rows.into_iter()
                        .map(|(k, v)| (k.into(), (*v).into()))
                        .collect(),
                )
            }
        }
    }
}
impl TryFrom<AdaptiveSizingDto> for AdaptiveSizing {
    type Error = StoreError;

    fn try_from(a: AdaptiveSizingDto) -> Result<Self, Self::Error> {
        match a {
            AdaptiveSizingDto::Proportional {
                reference_id,
                by_height,
                ratio,
                min_mm,
                max_mm,
            } => Ok(Self::Proportional {
                reference_id,
                by_height,
                ratio,
                min_mm,
                max_mm,
            }),
            AdaptiveSizingDto::SizeTable(rows) => {
                let mut map = HashMap::with_capacity(rows.len());
                for (k, v) in rows {
                    if map.insert(k.into(), v.into()).is_some() {
                        return Err(StoreError::CorruptedStore(
                            "duplicate size key in adaptive sizing table".to_string(),
                        ));
                    }
                }
                Ok(Self::SizeTable(map))
            }
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct PlacementRuleDto {
    anchor_id: String,
    align_x: AlignDto,
    align_y: AlignDto,
    offset: PointDto,
    insets: InsetsDto,
}

impl From<&PlacementRule> for PlacementRuleDto {
    fn from(p: &PlacementRule) -> Self {
        Self {
            anchor_id: p.anchor_id.clone(),
            align_x: p.align_x.into(),
            align_y: p.align_y.into(),
            offset: p.offset.into(),
            insets: p.insets.into(),
        }
    }
}
impl From<PlacementRuleDto> for PlacementRule {
    fn from(p: PlacementRuleDto) -> Self {
        Self {
            anchor_id: p.anchor_id,
            align_x: p.align_x.into(),
            align_y: p.align_y.into(),
            offset: p.offset.into(),
            insets: p.insets.into(),
        }
    }
}

#[derive(Serialize, Deserialize)]
enum VariableFieldDto {
    Name,
    Number,
}

impl From<VariableField> for VariableFieldDto {
    fn from(f: VariableField) -> Self {
        match f {
            VariableField::Name => Self::Name,
            VariableField::Number => Self::Number,
        }
    }
}
impl From<VariableFieldDto> for VariableField {
    fn from(f: VariableFieldDto) -> Self {
        match f {
            VariableFieldDto::Name => Self::Name,
            VariableFieldDto::Number => Self::Number,
        }
    }
}

#[derive(Serialize, Deserialize)]
enum OverflowPolicyDto {
    WarnAndReview,
    FitWithinLimits,
    Block,
}

impl From<OverflowPolicy> for OverflowPolicyDto {
    fn from(p: OverflowPolicy) -> Self {
        match p {
            OverflowPolicy::WarnAndReview => Self::WarnAndReview,
            OverflowPolicy::FitWithinLimits => Self::FitWithinLimits,
            OverflowPolicy::Block => Self::Block,
        }
    }
}
impl From<OverflowPolicyDto> for OverflowPolicy {
    fn from(p: OverflowPolicyDto) -> Self {
        match p {
            OverflowPolicyDto::WarnAndReview => Self::WarnAndReview,
            OverflowPolicyDto::FitWithinLimits => Self::FitWithinLimits,
            OverflowPolicyDto::Block => Self::Block,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct VariableRuleDto {
    field: VariableFieldDto,
    font_family: String,
    height_mm: f64,
    min_height_mm: f64,
    tracking_mm: f64,
    min_tracking_mm: Option<f64>,
    max_width_mm: f64,
    align: AlignDto,
    uppercase: bool,
    overflow_policy: OverflowPolicyDto,
    placement: Option<PlacementRuleDto>,
}

impl From<&VariableRule> for VariableRuleDto {
    fn from(v: &VariableRule) -> Self {
        Self {
            field: v.field.into(),
            font_family: v.font_family.clone(),
            height_mm: v.height_mm,
            min_height_mm: v.min_height_mm,
            tracking_mm: v.tracking_mm,
            min_tracking_mm: v.min_tracking_mm,
            max_width_mm: v.max_width_mm,
            align: v.align.into(),
            uppercase: v.uppercase,
            overflow_policy: v.overflow_policy.into(),
            placement: v.placement.as_ref().map(Into::into),
        }
    }
}
impl From<VariableRuleDto> for VariableRule {
    fn from(v: VariableRuleDto) -> Self {
        Self {
            field: v.field.into(),
            font_family: v.font_family,
            height_mm: v.height_mm,
            min_height_mm: v.min_height_mm,
            tracking_mm: v.tracking_mm,
            min_tracking_mm: v.min_tracking_mm,
            max_width_mm: v.max_width_mm,
            align: v.align.into(),
            uppercase: v.uppercase,
            overflow_policy: v.overflow_policy.into(),
            placement: v.placement.map(Into::into),
        }
    }
}

#[derive(Serialize, Deserialize)]
enum ElementRuleDto {
    BaseArt,
    Protected {
        size: FixedSizeDto,
        placement: Option<PlacementRuleDto>,
    },
    Adaptive {
        sizing: AdaptiveSizingDto,
        placement: Option<PlacementRuleDto>,
    },
    Variable(VariableRuleDto),
}

impl From<&ElementRule> for ElementRuleDto {
    fn from(r: &ElementRule) -> Self {
        match r {
            ElementRule::BaseArt => Self::BaseArt,
            ElementRule::Protected { size, placement } => Self::Protected {
                size: (*size).into(),
                placement: placement.as_ref().map(Into::into),
            },
            ElementRule::Adaptive { sizing, placement } => Self::Adaptive {
                sizing: sizing.into(),
                placement: placement.as_ref().map(Into::into),
            },
            ElementRule::Variable(v) => Self::Variable(v.into()),
        }
    }
}
impl TryFrom<ElementRuleDto> for ElementRule {
    type Error = StoreError;

    fn try_from(r: ElementRuleDto) -> Result<Self, Self::Error> {
        match r {
            ElementRuleDto::BaseArt => Ok(Self::BaseArt),
            ElementRuleDto::Protected { size, placement } => Ok(Self::Protected {
                size: size.into(),
                placement: placement.map(Into::into),
            }),
            ElementRuleDto::Adaptive { sizing, placement } => Ok(Self::Adaptive {
                sizing: sizing.try_into()?,
                placement: placement.map(Into::into),
            }),
            ElementRuleDto::Variable(v) => Ok(Self::Variable(v.into())),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct SizeMarkDto {
    anchor: PointDto,
    height_mm: f64,
    suffix: String,
}

impl From<&SizeMark> for SizeMarkDto {
    fn from(m: &SizeMark) -> Self {
        Self {
            anchor: m.anchor.into(),
            height_mm: m.height_mm,
            suffix: m.suffix.clone(),
        }
    }
}
impl From<SizeMarkDto> for SizeMark {
    fn from(m: SizeMarkDto) -> Self {
        Self {
            anchor: m.anchor.into(),
            height_mm: m.height_mm,
            suffix: m.suffix,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct PatternDto {
    base: SizeKeyDto,
    original: EditorObjectDto,
    master: MasterSourceDto,
    scale: f64,
    mark: SizeMarkDto,
}

impl From<&PatternSnapshot> for PatternDto {
    fn from(p: &PatternSnapshot) -> Self {
        Self {
            base: (&p.base).into(),
            original: (&p.original).into(),
            master: (&p.master).into(),
            scale: p.scale,
            mark: (&p.mark).into(),
        }
    }
}
impl From<PatternDto> for PatternSnapshot {
    fn from(p: PatternDto) -> Self {
        Self {
            base: p.base.into(),
            original: p.original.into(),
            master: p.master.into(),
            scale: p.scale,
            mark: p.mark.into(),
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct LayoutDto {
    bleed: InsetsDto,
    horizontal: AlignDto,
    vertical: AlignDto,
    offset: PointDto,
}

impl From<Layout> for LayoutDto {
    fn from(l: Layout) -> Self {
        Self {
            bleed: l.bleed.into(),
            horizontal: l.horizontal.into(),
            vertical: l.vertical.into(),
            offset: l.offset.into(),
        }
    }
}
impl From<LayoutDto> for Layout {
    fn from(l: LayoutDto) -> Self {
        Self {
            bleed: l.bleed.into(),
            horizontal: l.horizontal.into(),
            vertical: l.vertical.into(),
            offset: l.offset.into(),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct PieceDto {
    id: usize,
    name: String,
    origin: OriginDto,
    operation: OperationDto,
    bindings: BindingsDto,
    anchors: BTreeMap<String, AnchorDto>,
    areas: BTreeMap<String, SmartAreaDto>,
    elements: BTreeMap<String, ElementRuleDto>,
    patterns: Vec<(SizeKeyDto, PatternDto)>,
    rectangles: Vec<(SizeKeyDto, SizeDto)>,
    layouts: Vec<(SizeKeyDto, LayoutDto)>,
}

impl From<&PieceSnapshot> for PieceDto {
    fn from(p: &PieceSnapshot) -> Self {
        Self {
            id: p.id.raw(),
            name: p.name.clone(),
            origin: p.origin.into(),
            operation: p.operation.into(),
            bindings: (&p.bindings).into(),
            anchors: p
                .anchors
                .iter()
                .map(|(k, v)| (k.clone(), (*v).into()))
                .collect(),
            areas: p.areas.iter().map(|(k, v)| (k.clone(), v.into())).collect(),
            elements: p
                .elements
                .rules
                .iter()
                .map(|(k, v)| (k.clone(), v.into()))
                .collect(),
            patterns: p
                .patterns
                .iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
            rectangles: p
                .rectangles
                .iter()
                .map(|(k, v)| (k.into(), (*v).into()))
                .collect(),
            layouts: p
                .layouts
                .iter()
                .map(|(k, v)| (k.into(), (*v).into()))
                .collect(),
        }
    }
}

impl TryFrom<PieceDto> for PieceSnapshot {
    type Error = StoreError;

    fn try_from(p: PieceDto) -> Result<Self, Self::Error> {
        let id = PieceId::from_raw(p.id).ok_or_else(|| {
            StoreError::CorruptedStore(format!("invalid piece id {} in stored artwork", p.id))
        })?;
        let mut areas = BTreeMap::new();
        for (k, v) in p.areas {
            areas.insert(k, v.try_into()?);
        }
        let mut rules = BTreeMap::new();
        for (k, v) in p.elements {
            rules.insert(k, v.try_into()?);
        }
        Ok(Self {
            id,
            name: p.name,
            origin: p.origin.into(),
            operation: p.operation.into(),
            bindings: p.bindings.into(),
            anchors: p.anchors.into_iter().map(|(k, v)| (k, v.into())).collect(),
            areas,
            elements: ElementSetSnapshot { rules },
            patterns: p
                .patterns
                .into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
            rectangles: p
                .rectangles
                .into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
            layouts: p
                .layouts
                .into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
        })
    }
}

#[derive(Serialize, Deserialize)]
struct ArtworkDto {
    revision: Option<RevisionDto>,
    pieces: Vec<PieceDto>,
}

impl From<&ArtworkSnapshot> for ArtworkDto {
    fn from(a: &ArtworkSnapshot) -> Self {
        Self {
            revision: a.revision.as_ref().map(Into::into),
            pieces: a.pieces.iter().map(Into::into).collect(),
        }
    }
}

impl TryFrom<ArtworkDto> for ArtworkSnapshot {
    type Error = StoreError;

    fn try_from(a: ArtworkDto) -> Result<Self, Self::Error> {
        let mut pieces = Vec::with_capacity(a.pieces.len());
        for p in a.pieces {
            pieces.push(p.try_into()?);
        }
        Ok(Self {
            revision: a.revision.map(Into::into),
            pieces,
        })
    }
}
