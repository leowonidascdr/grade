use std::collections::{BTreeMap, HashMap, HashSet};

use crate::art::SizeKey;
use crate::geometry::{Align, Insets, Point, Rect, Size};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AreaError {
    EmptyId,
    DuplicateId,
    NotFound,
    UnknownAnchor,
    AnchorInUse,
    InvalidGeometry,
    InvalidMargin,
    EmptyUsableArea,
    InvalidCalibration,
    UncalibratedPreview,
    MissingReference,
    NumericOverflow,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum FitMode {
    #[default]
    Inside,
    Fill,
    Exact,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Anchor {
    Fixed(Point),
    Relative(Align, Align, Point),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Placement {
    #[default]
    Manual,
    Anchored {
        anchor_id: String,
        offset: Point,
        align_x: Align,
        align_y: Align,
    },
    Proportional {
        reference_bounds: Rect,
        scale_size: bool,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct SmartArea {
    pub id: String,
    pub rect: Rect,
    pub margin: Insets,
    pub align_x: Align,
    pub align_y: Align,
    pub fit: FitMode,
    pub vector_objects: Vec<String>,
    pub placement: Placement,
    pub overrides: HashMap<SizeKey, Rect>,
    pub needs_review: bool,
}

impl SmartArea {
    pub fn new(id: impl Into<String>, rect: Rect) -> Self {
        Self {
            id: id.into(),
            rect,
            margin: Insets {
                left: 0.0,
                right: 0.0,
                top: 0.0,
                bottom: 0.0,
            },
            align_x: Align::Center,
            align_y: Align::Center,
            fit: FitMode::Inside,
            vector_objects: Vec::new(),
            placement: Placement::Manual,
            overrides: HashMap::new(),
            needs_review: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ResolutionSource {
    Manual,
    Anchored,
    Proportional,
    Override,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResolvedArea {
    pub source: ResolutionSource,
    pub rect: Rect,
    pub usable_rect: Rect,
    pub needs_review: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FitResult {
    pub rect: Rect,
    pub scale: f64,
    pub clipped: bool,
    pub exceeds_usable: bool,
}

/// Calibrated mapping between physical space (mm, Y-up) and screen space (px, Y-down) (ARE-02).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PreviewCalibration {
    pub calibrated: bool,
    pub physical_origin: Point,
    pub screen_origin: Point,
    pub px_per_mm: f64,
    pub zoom: f64,
    pub rotation_deg: f64,
}

impl PreviewCalibration {
    fn params(self) -> Result<(f64, f64, f64), AreaError> {
        if !self.calibrated {
            return Err(AreaError::UncalibratedPreview);
        }
        check_pt(self.physical_origin, AreaError::InvalidCalibration)?;
        check_pt(self.screen_origin, AreaError::InvalidCalibration)?;
        let ok = self.px_per_mm.is_finite()
            && self.px_per_mm > 0.0
            && self.zoom.is_finite()
            && self.zoom > 0.0
            && self.rotation_deg.is_finite();
        if !ok {
            return Err(AreaError::InvalidCalibration);
        }
        let s = self.px_per_mm * self.zoom;
        if !s.is_finite() || s <= 0.0 {
            return Err(AreaError::NumericOverflow);
        }
        let (sin, cos) = self.rotation_deg.to_radians().sin_cos();
        Ok((s, sin, cos))
    }

    pub fn physical_to_screen(self, point: Point) -> Result<Point, AreaError> {
        let (s, sin, cos) = self.params()?;
        let p = check_pt(point, AreaError::InvalidGeometry)?;
        let (dx, dy) = (p.x - self.physical_origin.x, p.y - self.physical_origin.y);
        let (rx, ry) = (dx * cos - dy * sin, dx * sin + dy * cos);
        let out = pt(self.screen_origin.x + rx * s, self.screen_origin.y - ry * s);
        check_pt(out, AreaError::NumericOverflow)
    }

    pub fn screen_to_physical(self, point: Point) -> Result<Point, AreaError> {
        let (s, sin, cos) = self.params()?;
        let p = check_pt(point, AreaError::InvalidGeometry)?;
        let (rx, ry) = (
            (p.x - self.screen_origin.x) / s,
            (self.screen_origin.y - p.y) / s,
        );
        let x = self.physical_origin.x + rx * cos + ry * sin;
        let y = self.physical_origin.y - rx * sin + ry * cos;
        check_pt(pt(x, y), AreaError::NumericOverflow)
    }

    pub fn screen_delta_to_physical(self, dx: f64, dy: f64) -> Result<Point, AreaError> {
        Self {
            physical_origin: Point::default(),
            screen_origin: Point::default(),
            ..self
        }
        .screen_to_physical(pt(dx, dy))
    }

    pub fn zoom_at(self, new_zoom: f64, pivot: Point) -> Result<Self, AreaError> {
        let p = self.screen_to_physical(pivot)?;
        let mut next = Self {
            zoom: new_zoom,
            ..self
        };
        let m = next.physical_to_screen(p)?;
        let x = next.screen_origin.x + (pivot.x - m.x);
        let y = next.screen_origin.y + (pivot.y - m.y);
        next.screen_origin = check_pt(pt(x, y), AreaError::NumericOverflow)?;
        Ok(next)
    }
}

/// Piece-scoped collection of smart areas and anchors (ARE-01–04).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AreaSet {
    anchors: BTreeMap<String, Anchor>,
    areas: BTreeMap<String, SmartArea>,
}

impl Anchor {
    pub fn resolve(self, bounds: Option<Rect>) -> Result<Point, AreaError> {
        Ok(match self {
            Anchor::Fixed(p) => check_pt(p, AreaError::InvalidGeometry)?,
            Anchor::Relative(ax, ay, off) => {
                let b = check_rect(
                    bounds.ok_or(AreaError::MissingReference)?,
                    AreaError::InvalidGeometry,
                )?;
                let x = align(b.origin.x, b.size.width, 0.0, ax) + off.x;
                let y = align(b.origin.y, b.size.height, 0.0, ay) + off.y;
                check_pt(pt(x, y), AreaError::NumericOverflow)?
            }
        })
    }
}

impl AreaSet {
    pub fn anchors(&self) -> &BTreeMap<String, Anchor> {
        &self.anchors
    }
    pub fn set_anchor(&mut self, id: &str, anchor: Anchor) -> Result<Vec<String>, AreaError> {
        let k = key(&clean_id(id)?);
        let (Anchor::Fixed(p) | Anchor::Relative(_, _, p)) = anchor;
        check_pt(p, AreaError::InvalidGeometry)?;
        if self
            .anchors
            .insert(k.clone(), anchor)
            .is_none_or(|old| old == anchor)
        {
            return Ok(Vec::new());
        }
        let mut affected = Vec::new();
        for a in self.areas.values_mut() {
            if let Placement::Anchored { anchor_id, .. } = &a.placement
                && key(anchor_id) == k
            {
                a.needs_review = true;
                affected.push(a.id.clone());
            }
        }
        Ok(affected)
    }

    pub fn anchor(&self, id: &str) -> Option<Anchor> {
        self.anchors.get(&key(id)).copied()
    }

    pub fn remove_anchor(&mut self, id: &str) -> Result<Anchor, AreaError> {
        let k = key(id);
        let used = self.areas.values().any(|a| {
            matches!(&a.placement, Placement::Anchored { anchor_id, .. } if key(anchor_id) == k)
        });
        if used {
            return Err(AreaError::AnchorInUse);
        }
        self.anchors.remove(&k).ok_or(AreaError::UnknownAnchor)
    }

    pub fn add_area(&mut self, area: SmartArea) -> Result<(), AreaError> {
        self.put_area(area, false)
    }

    pub fn area(&self, id: &str) -> Option<&SmartArea> {
        self.areas.get(&key(id))
    }

    pub fn areas(&self) -> &BTreeMap<String, SmartArea> {
        &self.areas
    }

    pub fn update_area(&mut self, area: SmartArea) -> Result<(), AreaError> {
        self.put_area(area, true)
    }

    pub fn remove_area(&mut self, id: &str) -> Result<SmartArea, AreaError> {
        self.areas.remove(&key(id)).ok_or(AreaError::NotFound)
    }

    pub fn move_area(&mut self, id: &str, dx: f64, dy: f64) -> Result<Rect, AreaError> {
        if !dx.is_finite() || !dy.is_finite() {
            return Err(AreaError::InvalidGeometry);
        }
        let a = self.areas.get_mut(&key(id)).ok_or(AreaError::NotFound)?;
        let origin = pt(a.rect.origin.x + dx, a.rect.origin.y + dy);
        let next = check_rect(
            Rect {
                origin,
                size: a.rect.size,
            },
            AreaError::NumericOverflow,
        )?;
        if let Placement::Anchored { offset, .. } = &mut a.placement {
            *offset = check_pt(pt(offset.x + dx, offset.y + dy), AreaError::NumericOverflow)?;
        }
        a.rect = next;
        Ok(a.rect)
    }

    pub fn resize_area(&mut self, id: &str, size: Size) -> Result<Rect, AreaError> {
        let a = self.areas.get_mut(&key(id)).ok_or(AreaError::NotFound)?;
        let rect = Rect { size, ..a.rect };
        usable_rect(rect, a.margin)?;
        a.rect = rect;
        Ok(rect)
    }
    pub fn attach_object(&mut self, id: &str, object: &str) -> Result<(), AreaError> {
        let a = self.areas.get_mut(&key(id)).ok_or(AreaError::NotFound)?;
        let object = clean_id(object)?;
        if a.vector_objects.contains(&object) {
            return Err(AreaError::DuplicateId);
        }
        a.vector_objects.push(object);
        Ok(())
    }
    pub fn detach_object(&mut self, id: &str, object: &str) -> Result<(), AreaError> {
        let a = self.areas.get_mut(&key(id)).ok_or(AreaError::NotFound)?;
        let i = a
            .vector_objects
            .iter()
            .position(|v| v == object.trim())
            .ok_or(AreaError::NotFound)?;
        a.vector_objects.remove(i);
        Ok(())
    }
    pub fn set_override(&mut self, id: &str, size: SizeKey, rect: Rect) -> Result<(), AreaError> {
        let a = self.areas.get_mut(&key(id)).ok_or(AreaError::NotFound)?;
        usable_rect(rect, a.margin)?;
        a.overrides.insert(size, rect);
        Ok(())
    }

    pub fn mark_reviewed(&mut self, id: &str) -> Result<(), AreaError> {
        self.areas
            .get_mut(&key(id))
            .ok_or(AreaError::NotFound)?
            .needs_review = false;
        Ok(())
    }

    pub fn areas_needing_review(&self) -> Vec<&str> {
        self.areas
            .values()
            .filter(|a| a.needs_review)
            .map(|a| a.id.as_str())
            .collect()
    }

    pub fn resolve_area(
        &self,
        id: &str,
        size: &SizeKey,
        bounds: Option<Rect>,
    ) -> Result<ResolvedArea, AreaError> {
        let a = self.area(id).ok_or(AreaError::NotFound)?;
        let finish = |rect, source| {
            Ok(ResolvedArea {
                source,
                rect,
                usable_rect: usable_rect(rect, a.margin)?,
                needs_review: a.needs_review,
            })
        };
        if let Some(&ov) = a.overrides.get(size) {
            return finish(ov, ResolutionSource::Override);
        }
        let (r0, sz0) = (a.rect, a.rect.size);
        let rect = match &a.placement {
            Placement::Manual => r0,
            Placement::Anchored {
                anchor_id,
                offset,
                align_x,
                align_y,
            } => {
                let base = self
                    .anchor(anchor_id)
                    .ok_or(AreaError::UnknownAnchor)?
                    .resolve(bounds)?;
                let x = align(base.x + offset.x, 0.0, sz0.width, *align_x);
                let y = align(base.y + offset.y, 0.0, sz0.height, *align_y);
                check_rect(
                    Rect {
                        origin: pt(x, y),
                        size: sz0,
                    },
                    AreaError::NumericOverflow,
                )?
            }
            Placement::Proportional {
                reference_bounds: r,
                scale_size,
            } => {
                let t = check_rect(
                    bounds.ok_or(AreaError::MissingReference)?,
                    AreaError::InvalidGeometry,
                )?;
                let (sx, sy) = (t.size.width / r.size.width, t.size.height / r.size.height);
                if !sx.is_finite() || !sy.is_finite() || sx <= 0.0 || sy <= 0.0 {
                    return Err(AreaError::NumericOverflow);
                }
                let size = if *scale_size {
                    Size {
                        width: sz0.width * sx,
                        height: sz0.height * sy,
                    }
                } else {
                    sz0
                };
                let (cx, cy) = (
                    r0.origin.x + sz0.width * 0.5,
                    r0.origin.y + sz0.height * 0.5,
                );
                let x = t.origin.x + (cx - r.origin.x) * sx - size.width * 0.5;
                let y = t.origin.y + (cy - r.origin.y) * sy - size.height * 0.5;
                check_rect(
                    Rect {
                        origin: pt(x, y),
                        size,
                    },
                    AreaError::NumericOverflow,
                )?
            }
        };
        finish(
            rect,
            match a.placement {
                Placement::Manual => ResolutionSource::Manual,
                Placement::Anchored { .. } => ResolutionSource::Anchored,
                Placement::Proportional { .. } => ResolutionSource::Proportional,
            },
        )
    }

    pub fn resolve_fit(
        &self,
        id: &str,
        size: &SizeKey,
        bounds: Option<Rect>,
        obj: Size,
    ) -> Result<FitResult, AreaError> {
        let a = self.area(id).ok_or(AreaError::NotFound)?;
        let res = self.resolve_area(id, size, bounds)?;
        fit_in_rect(res.usable_rect, obj, a.align_x, a.align_y, a.fit)
    }

    fn put_area(&mut self, mut area: SmartArea, must_exist: bool) -> Result<(), AreaError> {
        area.id = clean_id(&area.id)?;
        let k = key(&area.id);
        if self.areas.contains_key(&k) != must_exist {
            return Err(if must_exist {
                AreaError::NotFound
            } else {
                AreaError::DuplicateId
            });
        }
        usable_rect(area.rect, area.margin)?;
        let mut seen = HashSet::new();
        for o in &mut area.vector_objects {
            *o = clean_id(o)?;
            if !seen.insert(o.clone()) {
                return Err(AreaError::DuplicateId);
            }
        }
        match &area.placement {
            Placement::Manual => {}
            Placement::Anchored {
                anchor_id, offset, ..
            } => {
                self.anchor(anchor_id).ok_or(AreaError::UnknownAnchor)?;
                check_pt(*offset, AreaError::InvalidGeometry)?;
            }
            Placement::Proportional {
                reference_bounds, ..
            } => {
                check_rect(*reference_bounds, AreaError::InvalidGeometry)?;
            }
        }
        for &ov in area.overrides.values() {
            usable_rect(ov, area.margin)?;
        }
        self.areas.insert(k, area);
        Ok(())
    }
}

pub fn usable_rect(rect: Rect, m: Insets) -> Result<Rect, AreaError> {
    let r = check_rect(rect, AreaError::InvalidGeometry)?;
    if [m.left, m.right, m.top, m.bottom]
        .iter()
        .any(|v| !v.is_finite() || *v < 0.0)
    {
        return Err(AreaError::InvalidMargin);
    }
    let (hm, vm) = (m.left + m.right, m.top + m.bottom);
    if !hm.is_finite() || !vm.is_finite() {
        return Err(AreaError::NumericOverflow);
    }
    if !m.is_valid() {
        return Err(AreaError::InvalidMargin);
    }
    let (width, height) = (r.size.width - hm, r.size.height - vm);
    if width <= 0.0 || height <= 0.0 {
        return Err(AreaError::EmptyUsableArea);
    }
    let origin = pt(r.origin.x + m.left, r.origin.y + m.bottom);
    check_rect(
        Rect {
            origin,
            size: Size { width, height },
        },
        AreaError::NumericOverflow,
    )
}

pub fn fit_in_rect(
    usable: Rect,
    obj: Size,
    ax: Align,
    ay: Align,
    mode: FitMode,
) -> Result<FitResult, AreaError> {
    let u = check_rect(usable, AreaError::InvalidGeometry)?;
    let o = check_size(obj, AreaError::InvalidGeometry)?;
    let (ew, eh) = (1e-9 * u.size.width.max(1.0), 1e-9 * u.size.height.max(1.0));
    let (scale, size, clipped, exceeds_usable) = match mode {
        FitMode::Exact => {
            let over = o.width > u.size.width + ew || o.height > u.size.height + eh;
            (1.0, o, false, over)
        }
        FitMode::Inside | FitMode::Fill => {
            let (sx, sy) = (u.size.width / o.width, u.size.height / o.height);
            if !sx.is_finite() || !sy.is_finite() || sx <= 0.0 || sy <= 0.0 {
                return Err(AreaError::NumericOverflow);
            }
            let scale = if mode == FitMode::Inside {
                sx.min(sy)
            } else {
                sx.max(sy)
            };
            let size = Size {
                width: o.width * scale,
                height: o.height * scale,
            };
            let clip = mode == FitMode::Fill
                && (size.width > u.size.width + ew || size.height > u.size.height + eh);
            (scale, size, clip, false)
        }
    };
    let x = align(u.origin.x, u.size.width, size.width, ax);
    let y = align(u.origin.y, u.size.height, size.height, ay);
    let rect = check_rect(
        Rect {
            origin: pt(x, y),
            size,
        },
        AreaError::NumericOverflow,
    )?;
    Ok(FitResult {
        rect,
        scale,
        clipped,
        exceeds_usable,
    })
}

fn pt(x: f64, y: f64) -> Point {
    Point { x, y }
}

fn clean_id(raw: &str) -> Result<String, AreaError> {
    let t = raw.trim();
    (!t.is_empty())
        .then(|| t.to_owned())
        .ok_or(AreaError::EmptyId)
}

fn key(raw: &str) -> String {
    raw.trim().to_lowercase()
}

fn align(start: f64, span: f64, item: f64, mode: Align) -> f64 {
    match mode {
        Align::Start => start,
        Align::Center => start + (span - item) * 0.5,
        Align::End => start + (span - item),
    }
}

fn check_pt(p: Point, err: AreaError) -> Result<Point, AreaError> {
    p.is_valid().then_some(p).ok_or(err)
}
fn check_size(s: Size, err: AreaError) -> Result<Size, AreaError> {
    s.is_valid().then_some(s).ok_or(err)
}
fn check_rect(r: Rect, err: AreaError) -> Result<Rect, AreaError> {
    check_pt(r.origin, err)?;
    check_size(r.size, err)?;
    r.is_valid().then_some(r).ok_or(AreaError::NumericOverflow)
}
