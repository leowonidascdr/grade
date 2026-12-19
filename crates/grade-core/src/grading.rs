//! Explicit uniform grading in millimetres. Original editor geometry stays untouched.
use crate::art::{ArtError, Piece, SizeKey};
use crate::bindings::{BindingRole, EditorObject, MasterSource};
use crate::dimension_expr;
use crate::geometry::{Point, Size};
use crate::sizing::{SizeGroup, SizeId};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    Width,
    Height,
}
pub enum Scope<'a> {
    Selected(&'a [SizeId]),
    Group,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SizeMark {
    /// Physical lower-left anchor relative to the current mold's lower-left bounds.
    pub anchor: Point,
    pub height_mm: f64,
    pub suffix: String,
}
/// Pure serializable snapshot of one graded pattern entry (D01).
#[derive(Clone, Debug, PartialEq)]
pub struct PatternSnapshot {
    pub base: SizeKey,
    pub original: EditorObject,
    pub master: MasterSource,
    pub scale: f64,
    pub mark: SizeMark,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Pattern {
    base: SizeKey,
    original: EditorObject,
    master: MasterSource,
    scale: f64,
    mark: SizeMark,
}

impl Pattern {
    pub(crate) fn snapshot(&self) -> PatternSnapshot {
        PatternSnapshot {
            base: self.base.clone(),
            original: self.original.clone(),
            master: self.master.clone(),
            scale: self.scale,
            mark: self.mark.clone(),
        }
    }

    pub(crate) fn restore(snapshot: PatternSnapshot) -> Result<Self, ArtError> {
        if snapshot.base.group.as_str().trim().is_empty()
            || snapshot.base.group.as_str().trim() != snapshot.base.group.as_str()
            || snapshot.base.size.as_str().trim().is_empty()
            || snapshot.base.size.as_str().trim() != snapshot.base.size.as_str()
            || snapshot.original.page_id.trim().is_empty()
            || snapshot.original.layer_id.trim().is_empty()
            || snapshot.original.object_id.trim().is_empty()
            || !snapshot.original.dimensions.is_valid()
            || snapshot.master.reference.trim().is_empty()
            || snapshot.master.fingerprint.trim().is_empty()
            || !snapshot.scale.is_finite()
            || snapshot.scale <= 0.0
        {
            return Err(ArtError::InvalidGrade);
        }
        let pattern = Self {
            base: snapshot.base,
            original: snapshot.original,
            master: snapshot.master,
            scale: snapshot.scale,
            mark: snapshot.mark,
        };
        pattern.dimensions()?;
        Ok(pattern)
    }

    pub(crate) fn update_master_reference(
        &mut self,
        new_reference: &str,
        expected_fingerprint: &str,
    ) {
        if self.master.fingerprint == expected_fingerprint {
            self.master.reference = new_reference.to_owned();
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct GradedPattern {
    pub source: EditorObject,
    pub scale: f64,
    pub label: String,
    pub mark_position: Point,
    pub mark_height_mm: f64,
}
impl GradedPattern {
    /// Check the final label using its measured print width, including any suffix.
    /// Require clearance from the cut line, including inward notches.
    pub fn mark_fits(&self, mask: &crate::geometry::ClipMask, width_mm: f64) -> bool {
        let a = self.mark_position;
        let b = Point {
            x: a.x + width_mm,
            y: a.y,
        };
        let c = Point {
            x: b.x,
            y: a.y + self.mark_height_mm,
        };
        let d = Point { x: a.x, y: c.y };
        if !Size::new(width_mm, self.mark_height_mm).is_valid()
            || ![a, b, c, d].iter().all(|&p| mask.contains(p))
        {
            return false;
        }
        let path = mask.vertices();
        path.iter()
            .zip(path.iter().cycle().skip(1))
            .all(|(&u, &v)| {
                [(a, b), (b, c), (c, d), (d, a)]
                    .iter()
                    .all(|&(i, j)| !crate::geometry::intersect(i, j, u, v))
            })
    }

    /// Apply to contour vertices and curve control points, excluding old size lettering.
    pub fn transform(&self, p: Point) -> Result<Point, ArtError> {
        scaled(p, self.scale)
    }
}
fn scaled(p: Point, scale: f64) -> Result<Point, ArtError> {
    let out = Point {
        x: p.x * scale,
        y: p.y * scale,
    };
    out.is_valid().then_some(out).ok_or(ArtError::InvalidGrade)
}
fn key(group: &SizeGroup, id: &SizeId) -> Result<SizeKey, ArtError> {
    group.size(id).ok_or(ArtError::UnknownSize)?;
    Ok(SizeKey {
        group: group.id.clone(),
        size: id.clone(),
    })
}
impl Pattern {
    fn dimensions(&self) -> Result<Size, ArtError> {
        let base = self.original.dimensions;
        let size = Size::new(base.width * self.scale, base.height * self.scale);
        let point = self.mark.anchor;
        if !point.is_valid()
            || !self.mark.height_mm.is_finite()
            || self.mark.height_mm <= 0.
            || self.mark.suffix.chars().any(char::is_control)
            || !size.is_valid()
            || point.x < 0.
            || point.y < 0.
            || point.x >= size.width
            || point.y + self.mark.height_mm > size.height
        {
            return Err(ArtError::InvalidGrade);
        }
        Ok(size)
    }
    fn adjusted(&self, axis: Axis, input: &str) -> Result<Self, ArtError> {
        let (var, wrong, base) = match axis {
            Axis::Width => ("X", "Y", self.original.dimensions.width),
            Axis::Height => ("Y", "X", self.original.dimensions.height),
        };
        let expr = input.trim().to_ascii_uppercase();
        if expr.contains(wrong) {
            return Err(ArtError::InvalidGrade);
        }
        let full = if expr.starts_with(['+', '-', '*', '/']) {
            format!("{var} {input}")
        } else {
            input.to_owned()
        };
        let result = dimension_expr::evaluate(&full, base * self.scale)
            .map_err(|_| ArtError::InvalidGrade)?;
        let mut next = self.clone();
        next.scale = result / base;
        next.mark.anchor = scaled(self.mark.anchor, next.scale / self.scale)?;
        next.dimensions()?;
        Ok(next)
    }
}

impl Piece {
    /// Register one actual mold. Multiple originals in a group can have different proportions.
    pub fn start_grading(
        &mut self,
        group: &SizeGroup,
        id: &SizeId,
        mark: SizeMark,
    ) -> Result<(), ArtError> {
        let base = key(group, id)?;
        if self.patterns.contains_key(&base) {
            return Err(ArtError::ExistingPattern);
        }
        let original = self
            .bindings
            .valid_binding(&base, BindingRole::Mold)
            .map_err(|_| ArtError::MissingMold)?
            .object
            .clone();
        let master = self
            .bindings
            .master()
            .ok_or(ArtError::UnresolvedSource)?
            .clone();
        let pattern = Pattern {
            base: base.clone(),
            original,
            master,
            scale: 1.,
            mark,
        };
        pattern.dimensions()?;
        self.patterns.insert(base, pattern);
        Ok(())
    }
    fn pattern(&self, key: &SizeKey) -> Result<&Pattern, ArtError> {
        let pattern = self.patterns.get(key).ok_or(ArtError::GradingUnavailable)?;
        let binding = self
            .bindings
            .valid_binding(&pattern.base, BindingRole::Mold)
            .map_err(|_| ArtError::UnresolvedSource)?;
        if binding.object != pattern.original || self.bindings.master() != Some(&pattern.master) {
            return Err(ArtError::UnresolvedSource);
        }
        Ok(pattern)
    }
    pub(crate) fn graded_size(&self, key: &SizeKey) -> Result<Size, ArtError> {
        self.pattern(key)?.dimensions()
    }

    /// Create one independent destination. No implicit steps between adjacent sizes.
    pub fn grade_from(
        &mut self,
        group: &SizeGroup,
        from: &SizeId,
        to: &SizeId,
        axis: Axis,
        input: &str,
    ) -> Result<(), ArtError> {
        let destination = key(group, to)?;
        if self.patterns.contains_key(&destination)
            || self
                .bindings
                .all()
                .iter()
                .any(|b| b.size == destination && b.role == BindingRole::Mold)
        {
            return Err(ArtError::ExistingPattern);
        }
        let next = self.pattern(&key(group, from)?)?.adjusted(axis, input)?;
        self.patterns.insert(destination, next);
        Ok(())
    }
    /// Evaluate the expression against each selected mold's own current dimensions.
    pub fn adjust_patterns(
        &mut self,
        group: &SizeGroup,
        scope: Scope<'_>,
        axis: Axis,
        input: &str,
    ) -> Result<(), ArtError> {
        let ids = match scope {
            Scope::Selected(ids) => ids.to_vec(),
            Scope::Group => group
                .sizes()
                .iter()
                .filter(|s| {
                    self.patterns.contains_key(&SizeKey {
                        group: group.id.clone(),
                        size: s.id.clone(),
                    })
                })
                .map(|s| s.id.clone())
                .collect(),
        };
        if ids.is_empty() {
            return Err(ArtError::UnknownSize);
        }
        let mut staged = std::collections::HashMap::new();
        for id in ids {
            let k = key(group, &id)?;
            let next = self.pattern(&k)?.adjusted(axis, input)?;
            staged.insert(k, next);
        }
        self.patterns.extend(staged);
        Ok(())
    }
    /// Reposition one label in destination mm, independent of the source size.
    pub fn set_size_mark(
        &mut self,
        group: &SizeGroup,
        id: &SizeId,
        mark: SizeMark,
    ) -> Result<(), ArtError> {
        let target = key(group, id)?;
        let mut next = self.pattern(&target)?.clone();
        next.mark = mark;
        next.dimensions()?;
        self.patterns.insert(target, next);
        Ok(())
    }

    /// Discard one derived setting without modifying the bound editor object.
    pub fn remove_grading(&mut self, key: &SizeKey) -> bool {
        self.patterns.remove(key).is_some()
    }

    pub fn graded_pattern(
        &self,
        group: &SizeGroup,
        id: &SizeId,
    ) -> Result<GradedPattern, ArtError> {
        let p = self.pattern(&key(group, id)?)?;
        let label = if group.has_identification() {
            group.print_label(id).map_err(|_| ArtError::UnknownSize)?
        } else {
            // Preserve marks from projects created before group affixes.
            format!(
                "{}{}",
                group.size(id).ok_or(ArtError::UnknownSize)?.label,
                p.mark.suffix
            )
        };
        Ok(GradedPattern {
            source: p.original.clone(),
            scale: p.scale,
            label,
            mark_position: p.mark.anchor,
            mark_height_mm: p.mark.height_mm,
        })
    }
}
