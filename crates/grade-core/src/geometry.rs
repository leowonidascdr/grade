//! Physical coordinates in mm, measured right and up from the target's lower left.

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}
impl Point {
    pub fn is_valid(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }
    fn delta(self, b: Self) -> Self {
        Self {
            x: self.x - b.x,
            y: self.y - b.y,
        }
    }
    fn cross(self, b: Self) -> f64 {
        self.x * b.y - self.y * b.x
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Size {
    pub width: f64,
    pub height: f64,
}
impl Size {
    pub fn new(width: f64, height: f64) -> Self {
        Self { width, height }
    }
    pub fn is_valid(self) -> bool {
        [self.width, self.height]
            .iter()
            .all(|v| v.is_finite() && *v > 0.)
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub origin: Point,
    pub size: Size,
}
impl Rect {
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            origin: Point { x, y },
            size: Size::new(width, height),
        }
    }
    pub fn is_valid(self) -> bool {
        self.origin.is_valid()
            && self.size.is_valid()
            && (self.origin.x + self.size.width).is_finite()
            && (self.origin.y + self.size.height).is_finite()
    }
}
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Insets {
    pub left: f64,
    pub right: f64,
    pub top: f64,
    pub bottom: f64,
}
impl Insets {
    pub fn is_valid(self) -> bool {
        [self.left, self.right, self.bottom, self.top]
            .iter()
            .all(|v| v.is_finite() && *v >= 0.)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Start,
    Center,
    End,
}
impl Align {
    fn share(self) -> f64 {
        match self {
            Self::Start => 0.,
            Self::Center => 0.5,
            Self::End => 1.,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub art: Size,
    pub target: Size,
    pub bleed: Insets,
    pub horizontal: Align,
    pub vertical: Align,
    pub offset: Point,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GeometryError {
    InvalidDimensions,
    Uncovered,
    InvalidContour,
    InvalidSegment,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Coverage {
    scale: f64,
    art: Rect,
    target: Size,
    excess: Insets,
}

impl Placement {
    /// Uniform cover. Excess is measured beyond the required bleed.
    pub fn cover(self) -> Result<Coverage, GeometryError> {
        use GeometryError::InvalidDimensions;
        if !self.art.is_valid()
            || !self.target.is_valid()
            || !self.bleed.is_valid()
            || !self.offset.is_valid()
        {
            return Err(InvalidDimensions);
        }
        let b = self.bleed;
        let w = self.target.width + b.left + b.right;
        let h = self.target.height + b.top + b.bottom;
        let mut scale = (w / self.art.width).max(h / self.art.height);
        // Round outward if multiplying the quotient back loses a fraction of a unit.
        if self.art.width * scale < w || self.art.height * scale < h {
            scale = scale.next_up();
        }
        let width = self.art.width * scale;
        let height = self.art.height * scale;
        if !scale.is_finite() || scale <= 0. || !Size::new(width, height).is_valid() {
            return Err(InvalidDimensions);
        }
        let dx = (width - w).max(0.);
        let dy = (height - h).max(0.);
        let left = dx * self.horizontal.share() - self.offset.x;
        let bottom = dy * self.vertical.share() - self.offset.y;
        let excess = Insets {
            left,
            right: dx - left,
            bottom,
            top: dy - bottom,
        };
        if !excess.is_valid() {
            return Err(GeometryError::Uncovered);
        }
        let art = Rect::new(-b.left - left, -b.bottom - bottom, width, height);
        if !art.is_valid() {
            return Err(InvalidDimensions);
        }
        Ok(Coverage {
            scale,
            art,
            target: self.target,
            excess,
        })
    }
}

impl Coverage {
    pub fn scale(self) -> f64 {
        self.scale
    }
    pub fn art(self) -> Rect {
        self.art
    }
    pub fn excess(self) -> Insets {
        self.excess
    }
    /// Validates a single simple polygon in target coordinates. Closure is implicit.
    pub fn clip(&self, vertices: &[Point]) -> Result<ClipMask, GeometryError> {
        let mut points = vertices;
        if points.len() > 1 && points.first() == points.last() {
            points = &points[..points.len() - 1];
        }
        if !(3..=4096).contains(&points.len())
            || points.iter().any(|p| {
                !computable(*p)
                    || p.x < 0.
                    || p.y < 0.
                    || p.x > self.target.width
                    || p.y > self.target.height
            })
        {
            return Err(GeometryError::InvalidContour);
        }
        let mask = ClipMask(points.to_vec());
        let mut area = 0.;
        for (i, (a, b)) in mask.edges().enumerate() {
            let c = points[(i + 2) % points.len()];
            if a == b || on_edge(a, b, c) || on_edge(b, c, a) {
                return Err(GeometryError::InvalidContour);
            }
            area += a.cross(b);
            for (j, (u, v)) in mask.edges().enumerate().skip(i + 2) {
                if i == 0 && j == points.len() - 1 {
                    continue;
                }
                if intersect(a, b, u, v) {
                    return Err(GeometryError::InvalidContour);
                }
            }
        }
        if area == 0. || !area.is_finite() {
            return Err(GeometryError::InvalidContour);
        }
        Ok(mask)
    }
}

// Bound cross products well below f64 overflow, even for malformed inputs.
fn computable(p: Point) -> bool {
    p.x.abs() <= 1e140 && p.y.abs() <= 1e140
}
fn side(a: Point, b: Point, p: Point) -> f64 {
    b.delta(a).cross(p.delta(a))
}
fn on_edge(a: Point, b: Point, p: Point) -> bool {
    side(a, b, p) == 0.
        && (a.x.min(b.x)..=a.x.max(b.x)).contains(&p.x)
        && (a.y.min(b.y)..=a.y.max(b.y)).contains(&p.y)
}
pub(crate) fn intersect(a: Point, b: Point, u: Point, v: Point) -> bool {
    on_edge(a, b, u)
        || on_edge(a, b, v)
        || on_edge(u, v, a)
        || on_edge(u, v, b)
        || ((side(a, b, u) > 0.) != (side(a, b, v) > 0.)
            && (side(u, v, a) > 0.) != (side(u, v, b) > 0.))
}

#[derive(Clone, Debug, PartialEq)]
pub struct ClipMask(Vec<Point>);
impl ClipMask {
    pub fn vertices(&self) -> &[Point] {
        &self.0
    }
    fn edges(&self) -> impl Iterator<Item = (Point, Point)> + '_ {
        self.0
            .iter()
            .copied()
            .zip(self.0.iter().copied().cycle().skip(1))
    }
    pub fn contains(&self, p: Point) -> bool {
        if !computable(p) {
            return false;
        }
        let mut inside = false;
        for (a, b) in self.edges() {
            if on_edge(a, b, p) {
                return true;
            }
            if (a.y > p.y) != (b.y > p.y) && (side(a, b, p) > 0.) == (b.y > a.y) {
                inside = !inside;
            }
        }
        inside
    }
    /// Split at all crossings, retaining the inside intervals of a vector stroke.
    pub fn clip_segment(&self, a: Point, b: Point) -> Result<Vec<(Point, Point)>, GeometryError> {
        if !computable(a) || !computable(b) || a == b {
            return Err(GeometryError::InvalidSegment);
        }
        let d = b.delta(a);
        let mut cuts = vec![0., 1.];
        for (u, v) in self.edges() {
            let e = v.delta(u);
            let det = d.cross(e);
            if det == 0. {
                for p in [u, v] {
                    if on_edge(a, b, p) {
                        cuts.push(if d.x.abs() > d.y.abs() {
                            (p.x - a.x) / d.x
                        } else {
                            (p.y - a.y) / d.y
                        });
                    }
                }
            } else {
                let t = u.delta(a).cross(e) / det;
                let s = u.delta(a).cross(d) / det;
                if (0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&s) {
                    cuts.push(t);
                }
            }
        }
        cuts.sort_by(f64::total_cmp);
        cuts.dedup();
        let at = |t: f64| Point {
            x: a.x + t * d.x,
            y: a.y + t * d.y,
        };
        Ok(cuts
            .windows(2)
            .filter(|w| self.contains(at((w[0] + w[1]) / 2.)))
            .map(|w| (at(w[0]), at(w[1])))
            .collect())
    }
}
