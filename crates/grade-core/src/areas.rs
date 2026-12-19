use std::collections::{BTreeMap, HashMap, HashSet};

use crate::art::SizeKey;
use crate::geometry::{Align, Insets, Point, Rect, Size};
use crate::sizing::MeasurementUnit;

/// Default fine arrow-key step in millimetres (0.1 cm, ARE-01).
pub const ARROW_STEP_MM: f64 = 1.0;
/// Default coarse Shift+arrow-key step in millimetres (1.0 cm, ARE-01).
pub const SHIFT_ARROW_STEP_MM: f64 = 10.0;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ArrowDirection {
    Left,
    Right,
    Up,
    Down,
}

/// Converts a canonical millimetre rectangle into `(x, y, width, height)` in `unit` (ARE-02, F).
pub fn rect_in_unit(rect: Rect, unit: MeasurementUnit) -> (f64, f64, f64, f64) {
    (
        unit.from_mm(rect.origin.x),
        unit.from_mm(rect.origin.y),
        unit.from_mm(rect.size.width),
        unit.from_mm(rect.size.height),
    )
}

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

/// Per-axis calibrated mapping between piece-local millimetres (Y-up) and screen pixels (Y-down)
/// matching rasterized preview pixel grids (`px_per_mm_x`, `px_per_mm_y`) without rotation (ARE-02, D03).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AxisCalibration {
    pub page_height_mm: f64,
    pub target_origin_mm: Point,
    pub px_per_mm_x: f64,
    pub px_per_mm_y: f64,
    pub zoom: f64,
    pub screen_origin_px: Point,
}

impl AxisCalibration {
    /// Creates a calibrated per-axis mapping at `zoom = 1.0` and viewport origin `(0, 0)`.
    ///
    /// # Errors
    ///
    /// Returns [`AreaError::InvalidCalibration`] if any parameter is non-finite or non-positive.
    pub fn new(
        page_height_mm: f64,
        target_origin_mm: Point,
        px_per_mm_x: f64,
        px_per_mm_y: f64,
    ) -> Result<Self, AreaError> {
        let cal = Self {
            page_height_mm,
            target_origin_mm,
            px_per_mm_x,
            px_per_mm_y,
            zoom: 1.0,
            screen_origin_px: Point::default(),
        };
        cal.validate()?;
        Ok(cal)
    }

    fn validate(self) -> Result<(f64, f64), AreaError> {
        check_pt(self.target_origin_mm, AreaError::InvalidCalibration)?;
        check_pt(self.screen_origin_px, AreaError::InvalidCalibration)?;
        let ok = self.page_height_mm.is_finite()
            && self.page_height_mm > 0.0
            && self.px_per_mm_x.is_finite()
            && self.px_per_mm_x > 0.0
            && self.px_per_mm_y.is_finite()
            && self.px_per_mm_y > 0.0
            && self.zoom.is_finite()
            && self.zoom > 0.0;
        if !ok {
            return Err(AreaError::InvalidCalibration);
        }
        let (sx, sy) = (self.px_per_mm_x * self.zoom, self.px_per_mm_y * self.zoom);
        if !sx.is_finite() || sx <= 0.0 || !sy.is_finite() || sy <= 0.0 {
            return Err(AreaError::NumericOverflow);
        }
        Ok((sx, sy))
    }

    pub fn piece_mm_to_screen_px(self, piece_pt: Point) -> Result<Point, AreaError> {
        let (sx, sy) = self.validate()?;
        let p = check_pt(piece_pt, AreaError::InvalidGeometry)?;
        let page_x = self.target_origin_mm.x + p.x;
        let page_y = self.target_origin_mm.y + p.y;
        let out = pt(
            self.screen_origin_px.x + page_x * sx,
            self.screen_origin_px.y + (self.page_height_mm - page_y) * sy,
        );
        check_pt(out, AreaError::NumericOverflow)
    }

    pub fn screen_px_to_piece_mm(self, screen_pt: Point) -> Result<Point, AreaError> {
        let (sx, sy) = self.validate()?;
        let p = check_pt(screen_pt, AreaError::InvalidGeometry)?;
        let page_x = (p.x - self.screen_origin_px.x) / sx;
        let page_y = self.page_height_mm - (p.y - self.screen_origin_px.y) / sy;
        check_pt(
            pt(
                page_x - self.target_origin_mm.x,
                page_y - self.target_origin_mm.y,
            ),
            AreaError::NumericOverflow,
        )
    }

    pub fn screen_delta_to_piece_mm(self, dx_px: f64, dy_px: f64) -> Result<Point, AreaError> {
        let (sx, sy) = self.validate()?;
        if !dx_px.is_finite() || !dy_px.is_finite() {
            return Err(AreaError::InvalidGeometry);
        }
        check_pt(pt(dx_px / sx, -dy_px / sy), AreaError::NumericOverflow)
    }

    pub fn zoom_at(self, new_zoom: f64, pivot_px: Point) -> Result<Self, AreaError> {
        let phys = self.screen_px_to_piece_mm(pivot_px)?;
        let mut next = Self {
            zoom: new_zoom,
            ..self
        };
        let mapped = next.piece_mm_to_screen_px(phys)?;
        next.screen_origin_px = check_pt(
            pt(
                next.screen_origin_px.x + (pivot_px.x - mapped.x),
                next.screen_origin_px.y + (pivot_px.y - mapped.y),
            ),
            AreaError::NumericOverflow,
        )?;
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

    /// Captures anchors and areas for persistence (D01).
    pub fn snapshot(&self) -> (BTreeMap<String, Anchor>, BTreeMap<String, SmartArea>) {
        (self.anchors.clone(), self.areas.clone())
    }

    /// Reconstructs an [`AreaSet`] from persisted anchors and areas verifying every invariant (D01).
    pub fn restore(
        anchors: BTreeMap<String, Anchor>,
        areas: BTreeMap<String, SmartArea>,
    ) -> Result<Self, AreaError> {
        let mut restored = Self::default();
        for (anchor_id, anchor) in anchors {
            let cleaned = clean_id(&anchor_id)?;
            if key(&cleaned) != anchor_id {
                return Err(AreaError::InvalidGeometry);
            }
            restored.set_anchor(&cleaned, anchor)?;
        }
        for (area_key, area) in areas {
            let cleaned = clean_id(&area.id)?;
            if cleaned != area.id || key(&cleaned) != area_key {
                return Err(AreaError::InvalidGeometry);
            }
            for obj in &area.vector_objects {
                if obj.trim().is_empty() || obj.trim() != obj {
                    return Err(AreaError::EmptyId);
                }
            }
            for ov_key in area.overrides.keys() {
                if ov_key.group.as_str().trim().is_empty()
                    || ov_key.group.as_str().trim() != ov_key.group.as_str()
                    || ov_key.size.as_str().trim().is_empty()
                    || ov_key.size.as_str().trim() != ov_key.size.as_str()
                {
                    return Err(AreaError::EmptyId);
                }
            }
            let needs_review = area.needs_review;
            restored.add_area(area)?;
            if let Some(inserted) = restored.areas.get_mut(&area_key) {
                inserted.needs_review = needs_review;
            }
        }
        Ok(restored)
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

    /// Moves an area by one fine (`0.1 cm`) or coarse (`1 cm`) arrow step in millimetres (ARE-01, F).
    pub fn nudge_area(
        &mut self,
        id: &str,
        direction: ArrowDirection,
        coarse: bool,
    ) -> Result<Rect, AreaError> {
        let step = if coarse {
            SHIFT_ARROW_STEP_MM
        } else {
            ARROW_STEP_MM
        };
        let (dx, dy) = match direction {
            ArrowDirection::Left => (-step, 0.0),
            ArrowDirection::Right => (step, 0.0),
            ArrowDirection::Up => (0.0, step),
            ArrowDirection::Down => (0.0, -step),
        };
        self.move_area(id, dx, dy)
    }

    /// Updates an area rectangle from physical coordinates in `unit`, storing canonical millimetres (ARE-01, ARE-02, F).
    ///
    /// For anchored or proportional areas, editing the size while preserving the current origin is
    /// allowed, whereas changing absolute `(origin_x, origin_y)` requires a manual placement or
    /// per-size override so anchor offsets are never silently discarded.
    pub fn set_area_rect_in_unit(
        &mut self,
        id: &str,
        origin_x: f64,
        origin_y: f64,
        width: f64,
        height: f64,
        unit: MeasurementUnit,
    ) -> Result<Rect, AreaError> {
        if !origin_x.is_finite()
            || !origin_y.is_finite()
            || !width.is_finite()
            || !height.is_finite()
            || width <= 0.0
            || height <= 0.0
        {
            return Err(AreaError::InvalidGeometry);
        }
        let factor = match unit {
            MeasurementUnit::Centimeters => 10.0,
            MeasurementUnit::Millimeters => 1.0,
        };
        let (x, y, w, h) = (
            origin_x * factor,
            origin_y * factor,
            width * factor,
            height * factor,
        );
        if ![x, y, w, h].into_iter().all(f64::is_finite) {
            return Err(AreaError::NumericOverflow);
        }
        let rect = check_rect(Rect::new(x, y, w, h), AreaError::NumericOverflow)?;
        let a = self.areas.get_mut(&key(id)).ok_or(AreaError::NotFound)?;
        let origin_changed =
            (a.rect.origin.x - x).abs() > 1e-9 || (a.rect.origin.y - y).abs() > 1e-9;
        if a.placement != Placement::Manual && origin_changed {
            return Err(AreaError::MissingReference);
        }
        usable_rect(rect, a.margin)?;
        a.rect = rect;
        Ok(rect)
    }

    pub fn attach_object(&mut self, id: &str, object: &str) -> Result<(), AreaError> {
        let k = key(id);
        if !self.areas.contains_key(&k) {
            return Err(AreaError::NotFound);
        }
        let object = clean_id(object)?;
        if self
            .areas
            .values()
            .any(|area| area.vector_objects.contains(&object))
        {
            return Err(AreaError::DuplicateId);
        }
        let a = self.areas.get_mut(&k).ok_or(AreaError::NotFound)?;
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
            if self
                .areas
                .iter()
                .any(|(other_k, other)| other_k != &k && other.vector_objects.contains(o))
            {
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
