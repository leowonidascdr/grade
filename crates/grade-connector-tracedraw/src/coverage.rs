//! Convert a physical piece layout to operations on a single native page.
use crate::PreviewError;
use grade_connector_ipc::{
    ObjectInspection, ObjectKind, ObjectTarget, PageInspection, PlanOperation, TransformSpec,
};
use grade_core::{
    art::PiecePlan,
    bindings::{BindingRole, EditorObject},
    elements::{ObjectKind as SceneKind, SceneObject},
    geometry::{Point, Rect},
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Adaptation {
    /// Lower-left corner of the nominal target in page millimetres (Y up).
    Full { origin: Point },
    /// Use the actual bound contour and its lower-left bounding-box corner.
    ClipToMold,
}

fn bounds(object: &ObjectInspection) -> Rect {
    let b = object.raw_engine_bounds_mm;
    Rect::new(b.x0_mm, b.y0_mm, b.x1_mm - b.x0_mm, b.y1_mm - b.y0_mm)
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
) -> Result<(Vec<PlanOperation>, Option<PlanOperation>), PreviewError> {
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
    {
        return Err(PreviewError::UnsupportedTemplate);
    }
    let ctx = plan
        .transform_context()
        .map_err(PreviewError::Preparation)?;
    let transforms = plan
        .piece
        .elements
        .plan_transforms(&objects, &ctx)
        .map_err(PreviewError::Element)?;
    if !transforms.alerts.is_empty() {
        return Err(PreviewError::ElementAlerts(transforms.alerts));
    }
    let mut ops = Vec::new();
    let mut contents = Vec::new();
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
        let t = transforms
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
    Ok((
        ops,
        mask.map(|id| PlanOperation::ClipToMold {
            mold: target(id),
            contents,
        }),
    ))
}
