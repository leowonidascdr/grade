use std::collections::{BTreeMap, HashMap, HashSet};

use crate::art::SizeKey;
use crate::geometry::{Align, Insets, Point, Rect, Size};
use crate::records::{ProductionRecord, RecordId};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ElementError {
    EmptyId,
    DuplicateObjectId,
    UnknownParent,
    HierarchyCycle,
    InvalidGeometry,
    InvalidRule,
    InvalidFontMetric,
    NumericOverflow,
    CannotApproveBlocked,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ObjectKind {
    Vector,
    Group,
    Text,
    FlattenedRaster,
}
#[derive(Clone, Debug, PartialEq)]
pub struct SceneObject {
    pub id: String,
    pub parent_id: Option<String>,
    pub kind: ObjectKind,
    pub bounds: Rect,
}
/// Aspect-preserving physical sizing in mm (ELE-02, E).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FixedSize {
    Original,
    WidthMm(f64),
    HeightMm(f64),
    FitWithin(Size),
}
/// Adaptive sizing: proportional/hybrid clamped to `[min_mm, max_mm]` or per-size table (ELE-02).
#[derive(Clone, Debug, PartialEq)]
pub enum AdaptiveSizing {
    Proportional {
        reference_id: String,
        by_height: bool,
        ratio: f64,
        min_mm: Option<f64>,
        max_mm: Option<f64>,
    },
    SizeTable(HashMap<SizeKey, FixedSize>),
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AnchorTarget {
    Point(Point),
    Area(Rect),
}
/// Independent placement relative to a destination anchor in mm (ELE-02).
#[derive(Clone, Debug, PartialEq)]
pub struct PlacementRule {
    pub anchor_id: String,
    pub align_x: Align,
    pub align_y: Align,
    pub offset: Point,
    pub insets: Insets,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VariableField {
    Name,
    Number,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OverflowPolicy {
    WarnAndReview,
    FitWithinLimits,
    Block,
}
/// Personalization and long-name overflow rule (ELE-03, ELE-04).
#[derive(Clone, Debug, PartialEq)]
pub struct VariableRule {
    pub field: VariableField,
    pub font_family: String,
    pub height_mm: f64,
    pub min_height_mm: f64,
    pub tracking_mm: f64,
    pub min_tracking_mm: Option<f64>,
    pub max_width_mm: f64,
    pub align: Align,
    pub uppercase: bool,
    pub overflow_policy: OverflowPolicy,
    pub placement: Option<PlacementRule>,
}
impl VariableRule {
    /// Preserve leading zeros and apply the configured case to the selected record.
    pub fn content(&self, record: &ProductionRecord) -> String {
        let value = match self.field {
            VariableField::Name => record.name.as_deref(),
            VariableField::Number => record.number.as_deref(),
        }
        .unwrap_or_default();
        if self.uppercase {
            value.to_uppercase()
        } else {
            value.to_owned()
        }
    }
}

/// Per-object classification rule stored in [`ElementSet`] (ELE-01–04).
#[derive(Clone, Debug, PartialEq)]
pub enum ElementRule {
    BaseArt,
    Protected {
        size: FixedSize,
        placement: Option<PlacementRule>,
    },
    Adaptive {
        sizing: AdaptiveSizing,
        placement: Option<PlacementRule>,
    },
    Variable(VariableRule),
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlobalTransform {
    pub scale: f64,
    pub translation: Point,
}
#[derive(Clone, Debug, PartialEq)]
pub struct TransformContext {
    pub target_size: SizeKey,
    pub global: GlobalTransform,
    pub anchors: HashMap<String, AnchorTarget>,
    pub references_mm: HashMap<String, f64>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct PlannedTransform {
    pub object_id: String,
    pub target_bounds: Rect,
    pub uniform_scale: f64,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ElementAlert {
    MissingObject {
        object_id: String,
    },
    FlattenedRasterNotSeparable {
        object_id: String,
    },
    NestedRuleConflict {
        ancestor_id: String,
        object_id: String,
    },
    MissingAnchor {
        object_id: String,
        anchor_id: String,
    },
    MissingReference {
        object_id: String,
        reference_id: String,
    },
    MissingSizeTableEntry {
        object_id: String,
        size: SizeKey,
    },
    UsableAreaConflict {
        object_id: String,
        anchor_id: String,
    },
    NonEditableTextObject {
        object_id: String,
    },
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TransformPlan {
    pub transforms: Vec<PlannedTransform>,
    pub alerts: Vec<ElementAlert>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TextFitStatus {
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
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedText {
    pub object_id: String,
    pub record_id: RecordId,
    pub text: Option<String>,
    pub align: Align,
    pub applied_height_mm: f64,
    pub applied_tracking_mm: f64,
    pub measured_width_mm: Option<f64>,
    pub status: TextFitStatus,
    pub preview_approved: bool,
}
impl ResolvedText {
    pub fn is_blocked(&self) -> bool {
        !matches!(
            self.status,
            TextFitStatus::EmptyField
                | TextFitStatus::Fits
                | TextFitStatus::AdjustedNeedsPreview
                | TextFitStatus::OverflowWarning
        )
    }
    pub fn is_ready_for_approval(&self) -> bool {
        matches!(self.status, TextFitStatus::EmptyField | TextFitStatus::Fits)
            || (matches!(
                self.status,
                TextFitStatus::AdjustedNeedsPreview | TextFitStatus::OverflowWarning
            ) && self.preview_approved)
    }
    pub fn approve_preview(&mut self) -> Result<(), ElementError> {
        if self.is_blocked() {
            return Err(ElementError::CannotApproveBlocked);
        }
        self.preview_approved = true;
        Ok(())
    }
}

/// Pure serializable snapshot of [`ElementSet`] (D01).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ElementSetSnapshot {
    pub rules: BTreeMap<String, ElementRule>,
}

/// Per-piece element classification rules keyed by editor object ID (ELE-01–04).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ElementSet {
    rules: BTreeMap<String, ElementRule>,
}

impl ElementSet {
    /// Captures all element classification rules for persistence (D01).
    pub fn snapshot(&self) -> ElementSetSnapshot {
        ElementSetSnapshot {
            rules: self.rules.clone(),
        }
    }

    /// Reconstructs an [`ElementSet`] after validating every object identifier and rule (D01).
    pub fn restore(snapshot: ElementSetSnapshot) -> Result<Self, ElementError> {
        let mut restored = Self::default();
        for (id, rule) in snapshot.rules {
            if id.trim() != id {
                return Err(ElementError::EmptyId);
            }
            if let ElementRule::Adaptive {
                sizing: AdaptiveSizing::SizeTable(table),
                ..
            } = &rule
            {
                for k in table.keys() {
                    if k.group.as_str().trim().is_empty()
                        || k.group.as_str().trim() != k.group.as_str()
                        || k.size.as_str().trim().is_empty()
                        || k.size.as_str().trim() != k.size.as_str()
                    {
                        return Err(ElementError::EmptyId);
                    }
                }
            }
            restored.set_rule(id, rule)?;
        }
        Ok(restored)
    }
    pub fn set_rule(
        &mut self,
        id: impl Into<String>,
        rule: ElementRule,
    ) -> Result<(), ElementError> {
        self.set_rule_many([id], rule)
    }
    pub fn set_rule_many<I: IntoIterator<Item = S>, S: Into<String>>(
        &mut self,
        ids: I,
        rule: ElementRule,
    ) -> Result<(), ElementError> {
        validate_rule(&rule)?;
        let ids: Vec<String> = ids.into_iter().map(Into::into).collect();
        if ids.iter().any(|id| id.trim().is_empty()) {
            return Err(ElementError::EmptyId);
        }
        for id in ids {
            self.rules.insert(id, rule.clone());
        }
        Ok(())
    }
    pub fn remove_rule(&mut self, id: &str) -> Option<ElementRule> {
        self.rules.remove(id)
    }
    pub fn rule(&self, id: &str) -> Option<&ElementRule> {
        self.rules.get(id)
    }
    pub fn rules(&self) -> impl Iterator<Item = (&str, &ElementRule)> {
        self.rules.iter().map(|(id, rule)| (id.as_str(), rule))
    }
    pub fn is_base_art(&self, id: &str) -> bool {
        matches!(self.rules.get(id), None | Some(ElementRule::BaseArt))
    }

    /// Plans piece transforms preventing group/child double transforms and fake raster separation (COB-03, ELE-01–02, N).
    pub fn plan_transforms(
        &self,
        objects: &[SceneObject],
        ctx: &TransformContext,
    ) -> Result<TransformPlan, ElementError> {
        self.plan_transforms_with_external(objects, ctx, &HashSet::new())
    }

    pub(crate) fn plan_transforms_with_external(
        &self,
        objects: &[SceneObject],
        ctx: &TransformContext,
        external_owned: &HashSet<&str>,
    ) -> Result<TransformPlan, ElementError> {
        validate_ctx(ctx)?;
        let by_id = index_objects(objects)?;
        let is_non_base = |id: &str| !self.is_base_art(id) || external_owned.contains(id);
        let mut non_base_anc: HashSet<&str> = HashSet::new();
        // A base group with a protected or area-owned descendant must be split. Walk each
        // chain without retaining every ancestor list for the entire scene.
        for o in objects {
            let mut cur = o.parent_id.as_deref();
            let mut steps = 0;
            while let Some(pid) = cur {
                if steps >= objects.len() {
                    return Err(ElementError::HierarchyCycle);
                }
                let parent = by_id.get(pid).ok_or(ElementError::UnknownParent)?;
                if is_non_base(&o.id) {
                    non_base_anc.insert(pid);
                }
                cur = parent.parent_id.as_deref();
                steps += 1;
            }
        }
        let mut plan = TransformPlan::default();
        for id in self.rules.keys() {
            if !by_id.contains_key(id.as_str())
                && !self.is_base_art(id)
                && !external_owned.contains(id.as_str())
            {
                plan.alerts.push(ElementAlert::MissingObject {
                    object_id: id.clone(),
                });
            }
        }
        let pass = |id: &str| !is_non_base(id) && non_base_anc.contains(id);
        let mut ancs = Vec::new();
        for o in objects {
            ancs.clear();
            let mut cur = o.parent_id.as_deref();
            while let Some(pid) = cur {
                let parent = by_id[pid];
                ancs.push(parent);
                cur = parent.parent_id.as_deref();
            }
            ancs.reverse();
            if let Some(owner) = ancs.iter().find(|a| !pass(&a.id)) {
                let owned_child =
                    self.rules.contains_key(&o.id) || external_owned.contains(o.id.as_str());
                if owned_child && !(!is_non_base(&owner.id) && !is_non_base(&o.id)) {
                    plan.alerts.push(ElementAlert::NestedRuleConflict {
                        ancestor_id: owner.id.clone(),
                        object_id: o.id.clone(),
                    });
                }
                continue;
            }
            if pass(&o.id) {
                continue;
            }
            if external_owned.contains(o.id.as_str()) {
                for a in ancs.iter().filter(|a| self.rules.contains_key(&a.id)) {
                    plan.alerts.push(ElementAlert::NestedRuleConflict {
                        ancestor_id: a.id.clone(),
                        object_id: o.id.clone(),
                    });
                }
                continue;
            }
            if !self.is_base_art(&o.id) {
                for a in ancs.iter().filter(|a| self.rules.contains_key(&a.id)) {
                    plan.alerts.push(ElementAlert::NestedRuleConflict {
                        ancestor_id: a.id.clone(),
                        object_id: o.id.clone(),
                    });
                }
            }
            if let Some(tr) = self.resolve_obj(o, ctx, &mut plan.alerts)? {
                plan.transforms.push(tr);
            }
        }
        Ok(plan)
    }

    /// Resolves name/number personalization and long-name limits using caller physical font metrics (ELE-03–04, H).
    pub fn resolve_personalization<F: Fn(&str, &str, f64, f64) -> Option<f64>>(
        &self,
        objects: &[SceneObject],
        record: &ProductionRecord,
        measure_width_mm: F,
    ) -> Result<Vec<ResolvedText>, ElementError> {
        self.resolve_personalization_by_object(objects, record, |_, font, text, h, t| {
            measure_width_mm(font, text, h, t)
        })
    }

    /// Resolves personalization with per-object width measurements so distinct objects sharing font
    /// and size never collide (ELE-03–04, H).
    pub fn resolve_personalization_by_object<F: Fn(&str, &str, &str, f64, f64) -> Option<f64>>(
        &self,
        objects: &[SceneObject],
        record: &ProductionRecord,
        measure_width_mm: F,
    ) -> Result<Vec<ResolvedText>, ElementError> {
        let by_id = index_objects(objects)?;
        let mut out = Vec::new();
        for (id, rule) in &self.rules {
            let ElementRule::Variable(v) = rule else {
                continue;
            };
            let mut res = ResolvedText {
                object_id: id.clone(),
                record_id: record.id.clone(),
                text: None,
                align: v.align,
                applied_height_mm: v.height_mm,
                applied_tracking_mm: v.tracking_mm,
                measured_width_mm: None,
                status: TextFitStatus::EmptyField,
                preview_approved: false,
            };
            match by_id.get(id.as_str()).map(|o| o.kind) {
                None => res.status = TextFitStatus::MissingObject,
                Some(ObjectKind::FlattenedRaster) => res.status = TextFitStatus::FlattenedRaster,
                Some(ObjectKind::Vector | ObjectKind::Group) => {
                    res.status = TextFitStatus::NonEditableObject
                }
                Some(ObjectKind::Text) => {
                    let txt = v.content(record);
                    if !txt.is_empty() {
                        let obj_measure = |font: &str, text: &str, h: f64, t: f64| {
                            measure_width_mm(id.as_str(), font, text, h, t)
                        };
                        fit_text(&mut res, v, &txt, &obj_measure)?;
                        res.text = Some(txt);
                    }
                }
            }
            out.push(res);
        }
        Ok(out)
    }

    fn resolve_obj(
        &self,
        o: &SceneObject,
        ctx: &TransformContext,
        alerts: &mut Vec<ElementAlert>,
    ) -> Result<Option<PlannedTransform>, ElementError> {
        if o.kind == ObjectKind::FlattenedRaster && !self.is_base_art(&o.id) {
            alerts.push(ElementAlert::FlattenedRasterNotSeparable {
                object_id: o.id.clone(),
            });
            return Ok(None);
        }
        let (sz, scale, place) = match self.rule(&o.id) {
            None | Some(ElementRule::BaseArt) => {
                let g = ctx.global;
                let b = Rect {
                    origin: Point {
                        x: o.bounds.origin.x * g.scale + g.translation.x,
                        y: o.bounds.origin.y * g.scale + g.translation.y,
                    },
                    size: Size {
                        width: o.bounds.size.width * g.scale,
                        height: o.bounds.size.height * g.scale,
                    },
                };
                return b
                    .is_valid()
                    .then(|| {
                        Some(PlannedTransform {
                            object_id: o.id.clone(),
                            target_bounds: b,
                            uniform_scale: g.scale,
                        })
                    })
                    .ok_or(ElementError::NumericOverflow);
            }
            Some(ElementRule::Protected { size, placement }) => {
                let (s, k) = resolve_fixed(o.bounds.size, *size)?;
                (s, k, placement.as_ref())
            }
            Some(ElementRule::Adaptive { sizing, placement }) => {
                let fixed = match sizing {
                    AdaptiveSizing::Proportional {
                        reference_id,
                        by_height,
                        ratio,
                        min_mm,
                        max_mm,
                    } => {
                        let Some(&r) = ctx.references_mm.get(reference_id) else {
                            alerts.push(ElementAlert::MissingReference {
                                object_id: o.id.clone(),
                                reference_id: reference_id.clone(),
                            });
                            return Ok(None);
                        };
                        let raw = r * ratio;
                        if !pos(raw) {
                            return Err(ElementError::NumericOverflow);
                        }
                        let mm = match (*min_mm, *max_mm) {
                            (Some(lo), Some(hi)) => raw.clamp(lo, hi),
                            (Some(lo), None) => raw.max(lo),
                            (None, Some(hi)) => raw.min(hi),
                            _ => raw,
                        };
                        if *by_height {
                            FixedSize::HeightMm(mm)
                        } else {
                            FixedSize::WidthMm(mm)
                        }
                    }
                    AdaptiveSizing::SizeTable(t) => {
                        let Some(f) = t.get(&ctx.target_size).copied() else {
                            alerts.push(ElementAlert::MissingSizeTableEntry {
                                object_id: o.id.clone(),
                                size: ctx.target_size.clone(),
                            });
                            return Ok(None);
                        };
                        f
                    }
                };
                let (s, k) = resolve_fixed(o.bounds.size, fixed)?;
                (s, k, placement.as_ref())
            }
            Some(ElementRule::Variable(v)) if o.kind == ObjectKind::Text => {
                (o.bounds.size, 1.0, v.placement.as_ref())
            }
            Some(ElementRule::Variable(_)) => {
                alerts.push(ElementAlert::NonEditableTextObject {
                    object_id: o.id.clone(),
                });
                return Ok(None);
            }
        };
        let Some(b) = place_rect(&o.id, o.bounds, sz, place, ctx, alerts)? else {
            return Ok(None);
        };
        Ok(Some(PlannedTransform {
            object_id: o.id.clone(),
            target_bounds: b,
            uniform_scale: scale,
        }))
    }
}

fn pos(v: f64) -> bool {
    v.is_finite() && v > 0.0
}
fn non_neg(v: f64) -> bool {
    v.is_finite() && v >= 0.0
}
fn valid_fixed(s: FixedSize) -> Result<(), ElementError> {
    match s {
        FixedSize::Original => true,
        FixedSize::WidthMm(w) => pos(w),
        FixedSize::HeightMm(h) => pos(h),
        FixedSize::FitWithin(b) => b.is_valid(),
    }
    .then_some(())
    .ok_or(ElementError::InvalidGeometry)
}
fn valid_place(p: Option<&PlacementRule>) -> Result<(), ElementError> {
    let Some(p) = p else { return Ok(()) };
    if p.anchor_id.trim().is_empty() {
        return Err(ElementError::EmptyId);
    }
    (p.offset.is_valid() && p.insets.is_valid())
        .then_some(())
        .ok_or(ElementError::InvalidGeometry)
}
fn validate_rule(rule: &ElementRule) -> Result<(), ElementError> {
    match rule {
        ElementRule::BaseArt => Ok(()),
        ElementRule::Protected { size, placement } => {
            valid_fixed(*size)?;
            valid_place(placement.as_ref())
        }
        ElementRule::Adaptive { sizing, placement } => {
            match sizing {
                AdaptiveSizing::Proportional {
                    reference_id,
                    ratio,
                    min_mm,
                    max_mm,
                    ..
                } => {
                    if reference_id.trim().is_empty() {
                        return Err(ElementError::EmptyId);
                    }
                    let ok = pos(*ratio)
                        && min_mm.is_none_or(pos)
                        && max_mm.is_none_or(pos)
                        && match (*min_mm, *max_mm) {
                            (Some(a), Some(b)) => a <= b,
                            _ => true,
                        };
                    if !ok {
                        return Err(ElementError::InvalidRule);
                    }
                }
                AdaptiveSizing::SizeTable(t) => {
                    for &s in t.values() {
                        valid_fixed(s)?;
                    }
                }
            }
            valid_place(placement.as_ref())
        }
        ElementRule::Variable(v) => {
            if v.font_family.trim().is_empty() {
                return Err(ElementError::EmptyId);
            }
            let ok = pos(v.height_mm)
                && pos(v.min_height_mm)
                && v.min_height_mm <= v.height_mm
                && pos(v.max_width_mm)
                && v.tracking_mm.is_finite()
                && v.min_tracking_mm
                    .is_none_or(|m| m.is_finite() && m <= v.tracking_mm);
            if !ok {
                return Err(ElementError::InvalidRule);
            }
            valid_place(v.placement.as_ref())
        }
    }
}
fn validate_ctx(ctx: &TransformContext) -> Result<(), ElementError> {
    let anchors_ok = ctx.anchors.values().all(|a| match *a {
        AnchorTarget::Point(p) => p.is_valid(),
        AnchorTarget::Area(r) => r.is_valid(),
    });
    (pos(ctx.global.scale)
        && ctx.global.translation.is_valid()
        && anchors_ok
        && ctx.references_mm.values().copied().all(pos))
    .then_some(())
    .ok_or(ElementError::InvalidGeometry)
}
fn index_objects(objects: &[SceneObject]) -> Result<HashMap<&str, &SceneObject>, ElementError> {
    let mut map = HashMap::with_capacity(objects.len());
    for o in objects {
        if o.id.trim().is_empty() {
            return Err(ElementError::EmptyId);
        }
        if !o.bounds.is_valid() {
            return Err(ElementError::InvalidGeometry);
        }
        if map.insert(o.id.as_str(), o).is_some() {
            return Err(ElementError::DuplicateObjectId);
        }
    }
    Ok(map)
}
fn resolve_fixed(orig: Size, fixed: FixedSize) -> Result<(Size, f64), ElementError> {
    let (sz, k) = match fixed {
        FixedSize::Original => (orig, 1.0),
        FixedSize::WidthMm(w) => {
            let k = w / orig.width;
            (
                Size {
                    width: w,
                    height: orig.height * k,
                },
                k,
            )
        }
        FixedSize::HeightMm(h) => {
            let k = h / orig.height;
            (
                Size {
                    width: orig.width * k,
                    height: h,
                },
                k,
            )
        }
        FixedSize::FitWithin(b) => {
            let (kx, ky) = (b.width / orig.width, b.height / orig.height);
            if !pos(kx) || !pos(ky) {
                return Err(ElementError::NumericOverflow);
            }
            let k = kx.min(ky);
            (
                Size {
                    width: orig.width * k,
                    height: orig.height * k,
                },
                k,
            )
        }
    };
    (pos(k) && sz.is_valid())
        .then_some((sz, k))
        .ok_or(ElementError::NumericOverflow)
}
fn place_rect(
    id: &str,
    orig: Rect,
    sz: Size,
    place: Option<&PlacementRule>,
    ctx: &TransformContext,
    alerts: &mut Vec<ElementAlert>,
) -> Result<Option<Rect>, ElementError> {
    let origin = match place {
        None => {
            let (cx, cy) = (
                orig.origin.x + orig.size.width * 0.5,
                orig.origin.y + orig.size.height * 0.5,
            );
            Point {
                x: cx * ctx.global.scale + ctx.global.translation.x - sz.width * 0.5,
                y: cy * ctx.global.scale + ctx.global.translation.y - sz.height * 0.5,
            }
        }
        Some(p) => {
            let Some(&anchor) = ctx
                .anchors
                .get(&p.anchor_id)
                .or_else(|| ctx.anchors.get(&p.anchor_id.trim().to_lowercase()))
            else {
                alerts.push(ElementAlert::MissingAnchor {
                    object_id: id.into(),
                    anchor_id: p.anchor_id.clone(),
                });
                return Ok(None);
            };
            let (ux, uy, uw, uh) = match anchor {
                AnchorTarget::Point(pt) => (pt.x, pt.y, 0.0, 0.0),
                AnchorTarget::Area(a) => {
                    let (hw, vh) = (
                        p.insets.left + p.insets.right,
                        p.insets.bottom + p.insets.top,
                    );
                    let (uw, uh, ux, uy) = (
                        a.size.width - hw,
                        a.size.height - vh,
                        a.origin.x + p.insets.left,
                        a.origin.y + p.insets.bottom,
                    );
                    if ![hw, vh, uw, uh, ux, uy].into_iter().all(f64::is_finite) {
                        return Err(ElementError::NumericOverflow);
                    }
                    if uw <= 0.0 || uh <= 0.0 {
                        alerts.push(ElementAlert::UsableAreaConflict {
                            object_id: id.into(),
                            anchor_id: p.anchor_id.clone(),
                        });
                        return Ok(None);
                    }
                    (ux, uy, uw, uh)
                }
            };
            let align = |s: f64, span: f64, ext: f64, a: Align| match a {
                Align::Start => s,
                Align::Center => s + (span - ext) * 0.5,
                Align::End => s + (span - ext),
            };
            let result = Point {
                x: align(ux, uw, sz.width, p.align_x) + p.offset.x,
                y: align(uy, uh, sz.height, p.align_y) + p.offset.y,
            };
            if matches!(anchor, AnchorTarget::Area(_))
                && (result.x < ux
                    || result.y < uy
                    || result.x + sz.width > ux + uw
                    || result.y + sz.height > uy + uh)
            {
                alerts.push(ElementAlert::UsableAreaConflict {
                    object_id: id.into(),
                    anchor_id: p.anchor_id.clone(),
                });
            }
            result
        }
    };
    let out = Rect { origin, size: sz };
    out.is_valid()
        .then_some(Some(out))
        .ok_or(ElementError::NumericOverflow)
}

enum FitStep {
    MissingFont,
    Fitted(f64, f64),
    StillTooWide(f64),
}
fn try_fit(
    lo: f64,
    hi: f64,
    max_w: f64,
    f: impl Fn(f64) -> Result<Option<f64>, ElementError>,
) -> Result<FitStep, ElementError> {
    let Some(w_lo) = f(lo)? else {
        return Ok(FitStep::MissingFont);
    };
    if w_lo > max_w {
        return Ok(FitStep::StillTooWide(w_lo));
    }
    let (mut a, mut b, mut best_w) = (lo, hi, w_lo);
    for _ in 0..40 {
        let mid = if (b - a).is_finite() {
            a + (b - a) * 0.5
        } else {
            a * 0.5 + b * 0.5
        };
        let Some(w) = f(mid)? else {
            return Ok(FitStep::MissingFont);
        };
        if w <= max_w {
            a = mid;
            best_w = w;
        } else {
            b = mid;
        }
    }
    Ok(FitStep::Fitted(a, best_w))
}
fn fit_text<F: Fn(&str, &str, f64, f64) -> Option<f64>>(
    res: &mut ResolvedText,
    v: &VariableRule,
    txt: &str,
    m: &F,
) -> Result<(), ElementError> {
    let meas = |h, t| {
        m(&v.font_family, txt, h, t)
            .map(|w| {
                non_neg(w)
                    .then_some(w)
                    .ok_or(ElementError::InvalidFontMetric)
            })
            .transpose()
    };
    let Some(w0) = meas(v.height_mm, v.tracking_mm)? else {
        res.status = TextFitStatus::MissingFont;
        return Ok(());
    };
    if w0 <= v.max_width_mm || v.overflow_policy != OverflowPolicy::FitWithinLimits {
        res.measured_width_mm = Some(w0);
        res.status = if w0 <= v.max_width_mm {
            TextFitStatus::Fits
        } else if v.overflow_policy == OverflowPolicy::WarnAndReview {
            TextFitStatus::OverflowWarning
        } else {
            TextFitStatus::BlockedOverflow
        };
        return Ok(());
    }
    let (mut t, mut w) = (v.tracking_mm, w0);
    if let Some(min_t) = v.min_tracking_mm
        && min_t < v.tracking_mm
    {
        match try_fit(min_t, v.tracking_mm, v.max_width_mm, |x| {
            meas(v.height_mm, x)
        })? {
            FitStep::MissingFont => {
                res.status = TextFitStatus::MissingFont;
                return Ok(());
            }
            FitStep::Fitted(bt, bw) => {
                res.applied_tracking_mm = bt;
                res.measured_width_mm = Some(bw);
                res.status = TextFitStatus::AdjustedNeedsPreview;
                return Ok(());
            }
            FitStep::StillTooWide(wt) => {
                t = min_t;
                w = wt;
            }
        }
    }
    if v.min_height_mm < v.height_mm {
        match try_fit(v.min_height_mm, v.height_mm, v.max_width_mm, |h| meas(h, t))? {
            FitStep::MissingFont => {
                res.status = TextFitStatus::MissingFont;
                return Ok(());
            }
            FitStep::Fitted(bh, bw) => {
                res.applied_height_mm = bh;
                res.applied_tracking_mm = t;
                res.measured_width_mm = Some(bw);
                res.status = TextFitStatus::AdjustedNeedsPreview;
                return Ok(());
            }
            FitStep::StillTooWide(wh) => {
                res.applied_height_mm = v.min_height_mm;
                w = wh;
            }
        }
    }
    res.applied_tracking_mm = t;
    res.measured_width_mm = Some(w);
    res.status = TextFitStatus::BlockedOverflow;
    Ok(())
}
