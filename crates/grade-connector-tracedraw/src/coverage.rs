//! Convert a physical piece layout to operations on a single native page.
use crate::PreviewError;
use grade_connector_ipc::{
    DocumentInspection, ObjectInspection, ObjectKind, ObjectTarget, PageInspection, PlanOperation,
    TransformSpec,
};
use grade_core::{
    art::{ArtError, PiecePlan},
    bindings::{BindingRole, EditorObject},
    elements::{ElementRule, ObjectKind as SceneKind, SceneObject},
    geometry::{
        D03_TOLERANCES, ExpectedComposition, ExpectedElement, ObservedComposition, ObservedElement,
        Point, Rect, VectorTarget, VectorViolation, validate_vector_composition,
    },
};

pub(crate) struct AdaptationPlan {
    pub ops: Vec<PlanOperation>,
    pub clip: Option<PlanOperation>,
    pub background_uid: String,
    pub mold_uid: Option<String>,
    pub clipped: bool,
    pub expected: ExpectedComposition,
    pub expected_elements: Vec<ExpectedElement>,
    pub expected_visible_mm: Rect,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Adaptation {
    /// Lower-left corner of the nominal target in page millimetres (Y up).
    Full { origin: Point },
    /// Use the actual bound contour and its lower-left bounding-box corner.
    ClipToMold,
}

impl From<grade_core::approval::AdaptationMode> for Adaptation {
    fn from(mode: grade_core::approval::AdaptationMode) -> Self {
        match mode {
            grade_core::approval::AdaptationMode::Full { origin } => Self::Full { origin },
            grade_core::approval::AdaptationMode::ClipToMold => Self::ClipToMold,
        }
    }
}

fn bounds(object: &ObjectInspection) -> Rect {
    let b = object.raw_engine_bounds_mm;
    Rect::new(b.x0_mm, b.y0_mm, b.x1_mm - b.x0_mm, b.y1_mm - b.y0_mm)
}

/// Extracts top-level visible, unlocked objects with non-empty persistent UIDs from a single-page
/// inspection so callers can reconcile bindings against live editor state (MOD-03, MOD-04, M).
pub fn editor_objects_from_document(document: &DocumentInspection) -> Vec<EditorObject> {
    let [page] = document.pages.as_slice() else {
        return Vec::new();
    };
    let page_id = page.local_id.to_string();
    let mut out = Vec::new();
    for layer in page.layers.iter().filter(|l| l.visible && !l.locked) {
        let layer_id = layer.local_id.to_string();
        for object in layer.objects.iter().filter(|o| o.visible && !o.locked) {
            let Some(uid) = object
                .persistent_uid
                .as_deref()
                .filter(|u| !u.trim().is_empty())
            else {
                continue;
            };
            let size = bounds(object).size;
            if size.is_valid() {
                out.push(EditorObject {
                    page_id: page_id.clone(),
                    layer_id: layer_id.clone(),
                    object_id: uid.to_owned(),
                    dimensions: size,
                });
            }
        }
    }
    out
}

fn check_binding<'a>(
    page: &'a PageInspection,
    binding: &EditorObject,
) -> Result<&'a ObjectInspection, PreviewError> {
    let invalid = || PreviewError::InvalidTarget(binding.object_id.clone());
    if page.local_id.to_string() != binding.page_id {
        return Err(invalid());
    }
    let mut found = page
        .layers
        .iter()
        .filter(|l| l.visible && !l.locked && l.local_id.to_string() == binding.layer_id)
        .flat_map(|l| &l.objects)
        .filter(|o| o.persistent_uid.as_deref() == Some(binding.object_id.as_str()));
    let object = found
        .next()
        .filter(|o| o.visible && !o.locked)
        .ok_or_else(invalid)?;
    let size = bounds(object).size;
    if found.next().is_some()
        || !size.is_valid()
        || (size.width - binding.dimensions.width).abs() > 1e-6
        || (size.height - binding.dimensions.height).abs() > 1e-6
    {
        return Err(invalid());
    }
    Ok(object)
}

fn inside(rect: Rect, page: &PageInspection) -> bool {
    rect.is_valid()
        && rect.origin.x >= 0.
        && rect.origin.y >= 0.
        && rect.origin.x + rect.size.width <= page.width_mm
        && rect.origin.y + rect.size.height <= page.height_mm
}

fn target(uid: &str) -> ObjectTarget {
    ObjectTarget::PersistentUid {
        persistent_uid: uid.into(),
    }
}

pub(crate) fn adaptation_ops(
    page: &PageInspection,
    plan: &PiecePlan<'_>,
    mode: Adaptation,
) -> Result<AdaptationPlan, PreviewError> {
    let coverage = plan.coverage.ok_or(PreviewError::UnsupportedTemplate)?;
    let layout = plan
        .piece
        .layouts
        .get(&plan.key)
        .ok_or(PreviewError::Preparation(ArtError::MissingLayout))?;
    let bindings = &plan.piece.bindings;
    let background = bindings
        .valid_binding(&plan.key, BindingRole::Background)
        .map_err(|_| PreviewError::UnsupportedTemplate)?;
    let base = bounds(check_binding(page, &background.object)?);
    let molds = bindings.valid_bindings(&plan.key, BindingRole::Mold);
    let guide = match molds.as_slice() {
        [] => None,
        [mold] => Some((&mold.object, check_binding(page, &mold.object)?)),
        _ => return Err(PreviewError::MissingMold),
    };
    let (origin, mask) = match mode {
        Adaptation::Full { origin } => (origin, None),
        Adaptation::ClipToMold => {
            let (mold, frame) = guide.ok_or(PreviewError::MissingMold)?;
            if mold.dimensions != plan.target
                || !matches!(
                    frame.kind,
                    ObjectKind::Rectangle
                        | ObjectKind::Ellipse
                        | ObjectKind::Polygon
                        | ObjectKind::Curve
                )
            {
                return Err(PreviewError::MissingMold);
            }
            (bounds(frame).origin, Some(mold.object_id.as_str()))
        }
    };
    if !inside(
        Rect {
            origin,
            size: plan.target,
        },
        page,
    ) {
        return Err(PreviewError::OutsidePage);
    }
    let mut objects = Vec::new();
    for b in
        std::iter::once(background).chain(bindings.valid_bindings(&plan.key, BindingRole::Element))
    {
        let object = check_binding(page, &b.object)?;
        if guide.is_some_and(|(_, frame)| frame.local_id == object.local_id) {
            return Err(PreviewError::MissingMold);
        }
        let mut rect = bounds(object);
        rect.origin.x -= base.origin.x;
        rect.origin.y -= base.origin.y;
        let kind = match object.kind {
            ObjectKind::Text => SceneKind::Text,
            ObjectKind::Group | ObjectKind::ClipGroup => SceneKind::Group,
            ObjectKind::Bitmap => SceneKind::FlattenedRaster,
            _ => SceneKind::Vector,
        };
        objects.push(SceneObject {
            id: b.object.object_id.clone(),
            parent_id: None,
            kind,
            bounds: rect,
        });
    }
    if !plan
        .piece
        .elements
        .is_base_art(&background.object.object_id)
        || plan
            .piece
            .areas
            .areas()
            .values()
            .any(|area| area.vector_objects.contains(&background.object.object_id))
    {
        return Err(PreviewError::UnsupportedTemplate);
    }
    let composition = plan.plan_composition(&objects).map_err(|err| match err {
        ArtError::Element(e) => PreviewError::Element(e),
        other => PreviewError::Preparation(other),
    })?;
    if !composition.alerts.is_empty() {
        return Err(PreviewError::ElementAlerts(composition.alerts));
    }
    if let Some(clip_req) = composition.area_clips.into_iter().next() {
        return Err(PreviewError::AreaClipUnsupported {
            area_id: clip_req.area_id,
            object_id: clip_req.object_id,
        });
    }
    let mut ops = Vec::new();
    let mut contents = Vec::new();
    let mut expected_elements = Vec::new();
    // Traverse the native stack, never the order in which the user created bindings.
    for object in page
        .layers
        .iter()
        .filter(|l| l.visible)
        .flat_map(|l| &l.objects)
        .filter(|o| o.visible)
    {
        if guide.is_some_and(|(_, frame)| frame.local_id == object.local_id) {
            continue;
        }
        let uid = object
            .persistent_uid
            .as_deref()
            .ok_or(PreviewError::UnsupportedTemplate)?;
        let t = composition
            .transforms
            .iter()
            .find(|t| t.object_id == uid)
            .ok_or(PreviewError::UnsupportedTemplate)?;
        let before = bounds(object);
        let mut after = t.target_bounds;
        after.origin.x += origin.x;
        after.origin.y += origin.y;
        if mask.is_none() && !inside(after, page) {
            return Err(PreviewError::OutsidePage);
        }
        if uid != background.object.object_id
            && !matches!(
                plan.piece.elements.rule(uid),
                Some(ElementRule::Variable(_))
            )
        {
            expected_elements.push(ExpectedElement {
                id: uid.to_owned(),
                expected_bounds: after,
            });
        }
        let delta = |a: f64, b: f64, w: f64, v: f64| b - a + (v - w) * 0.5;
        let transform = TransformSpec::AffineDelta {
            translate_x_mm: delta(
                before.origin.x,
                after.origin.x,
                before.size.width,
                after.size.width,
            ),
            translate_y_mm: -delta(
                before.origin.y,
                after.origin.y,
                before.size.height,
                after.size.height,
            ),
            scale_x: t.uniform_scale,
            scale_y: t.uniform_scale,
            rotation_deg: 0.,
        };
        ops.push(PlanOperation::TransformObject {
            target: target(uid),
            transform,
        });
        contents.push(target(uid));
    }
    if ops.len() != objects.len() {
        return Err(PreviewError::UnsupportedTemplate);
    }
    let expected_art_mm = Rect::new(
        origin.x + coverage.art().origin.x,
        origin.y + coverage.art().origin.y,
        coverage.art().size.width,
        coverage.art().size.height,
    );
    let expected_visible_mm = if mask.is_some() {
        Rect {
            origin,
            size: plan.target,
        }
    } else {
        expected_art_mm
    };
    let expected = ExpectedComposition {
        target_origin: origin,
        coverage,
        horizontal: layout.horizontal,
        vertical: layout.vertical,
        mold: guide.map(|(_, frame)| bounds(frame)),
    };
    Ok(AdaptationPlan {
        ops,
        clip: mask.map(|id| PlanOperation::ClipToMold {
            mold: target(id),
            contents,
        }),
        background_uid: background.object.object_id.clone(),
        mold_uid: guide.map(|(mold, _)| mold.object_id.clone()),
        clipped: mask.is_some(),
        expected,
        expected_elements,
        expected_visible_mm,
    })
}

pub(crate) fn verify_adaptation_document(
    document: &DocumentInspection,
    plan: &AdaptationPlan,
) -> Result<(), PreviewError> {
    verify_adaptation_bounds(
        document,
        &plan.expected,
        &plan.expected_elements,
        &plan.background_uid,
        plan.mold_uid.as_deref(),
        plan.clipped,
    )
}

/// Verifies post-mutation vector bounds from an editor document against D03 tolerances.
pub fn verify_adaptation_bounds(
    document: &DocumentInspection,
    expected: &ExpectedComposition,
    expected_elements: &[ExpectedElement],
    background_uid: &str,
    mold_uid: Option<&str>,
    clipped: bool,
) -> Result<(), PreviewError> {
    let [page] = document.pages.as_slice() else {
        return Err(PreviewError::UnsupportedTemplate);
    };
    let visible_top = || {
        page.layers
            .iter()
            .filter(|l| l.visible)
            .flat_map(|l| &l.objects)
            .filter(|o| o.visible)
    };
    let (mold, content_pool): (Option<Rect>, Vec<&ObjectInspection>) = if clipped {
        let Some(mold_id) = mold_uid else {
            return Err(PreviewError::MissingMold);
        };
        let mut clips = visible_top().filter(|o| {
            o.kind == ObjectKind::ClipGroup && o.persistent_uid.as_deref() == Some(mold_id)
        });
        let clip_group = match (clips.next(), clips.next()) {
            (None, _) => {
                return Err(PreviewError::GeometricTolerance(vec![
                    VectorViolation::MissingObject {
                        target: VectorTarget::Mold,
                    },
                ]));
            }
            (Some(_), Some(_)) => {
                return Err(PreviewError::GeometricTolerance(vec![
                    VectorViolation::DuplicateObject {
                        target: VectorTarget::Mold,
                    },
                ]));
            }
            (Some(group), None) => group,
        };
        let children = clip_group.children.iter().filter(|o| o.visible).collect();
        (Some(bounds(clip_group)), children)
    } else {
        let mold = if let Some(mold_id) = mold_uid {
            let mut found = visible_top().filter(|o| o.persistent_uid.as_deref() == Some(mold_id));
            match (found.next(), found.next()) {
                (None, _) => None,
                (Some(m), None) => Some(bounds(m)),
                (Some(_), Some(_)) => {
                    return Err(PreviewError::GeometricTolerance(vec![
                        VectorViolation::DuplicateObject {
                            target: VectorTarget::Mold,
                        },
                    ]));
                }
            }
        } else {
            None
        };
        let pool = visible_top()
            .filter(|o| mold_uid.is_none_or(|mid| o.persistent_uid.as_deref() != Some(mid)))
            .collect();
        (mold, pool)
    };

    let mut bg_matches = content_pool
        .iter()
        .copied()
        .filter(|o| o.persistent_uid.as_deref() == Some(background_uid));
    let base_art = match (bg_matches.next(), bg_matches.next()) {
        (None, _) => {
            return Err(PreviewError::GeometricTolerance(vec![
                VectorViolation::MissingObject {
                    target: VectorTarget::BaseArt,
                },
            ]));
        }
        (Some(_), Some(_)) => {
            return Err(PreviewError::GeometricTolerance(vec![
                VectorViolation::DuplicateObject {
                    target: VectorTarget::BaseArt,
                },
            ]));
        }
        (Some(bg), None) => bounds(bg),
    };

    let elements = content_pool
        .into_iter()
        .filter_map(|o| {
            let uid = o.persistent_uid.as_deref()?;
            if uid == background_uid {
                return None;
            }
            Some(ObservedElement {
                id: uid.to_owned(),
                observed_bounds: bounds(o),
            })
        })
        .collect();

    let observed = ObservedComposition {
        mold,
        base_art,
        elements,
    };
    validate_vector_composition(expected, expected_elements, &observed, D03_TOLERANCES)
        .map_err(PreviewError::GeometricTolerance)
}
