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
    pub fn max_x(self) -> f64 {
        self.origin.x + self.size.width
    }
    pub fn max_y(self) -> f64 {
        self.origin.y + self.size.height
    }
    pub fn center(self) -> Point {
        Point {
            x: self.origin.x + self.size.width * 0.5,
            y: self.origin.y + self.size.height * 0.5,
        }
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

/// Pure serializable snapshot of [`Coverage`] (D01).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CoverageSnapshot {
    pub scale: f64,
    pub art: Rect,
    pub target: Size,
    pub bleed: Insets,
    pub excess: Insets,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Coverage {
    scale: f64,
    art: Rect,
    target: Size,
    bleed: Insets,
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
            bleed: b,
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
    pub fn target(self) -> Size {
        self.target
    }
    pub fn bleed(self) -> Insets {
        self.bleed
    }
    pub fn required_area(self) -> Rect {
        Rect::new(
            -self.bleed.left,
            -self.bleed.bottom,
            self.target.width + self.bleed.left + self.bleed.right,
            self.target.height + self.bleed.top + self.bleed.bottom,
        )
    }
    pub fn excess(self) -> Insets {
        self.excess
    }

    pub fn snapshot(self) -> CoverageSnapshot {
        CoverageSnapshot {
            scale: self.scale,
            art: self.art,
            target: self.target,
            bleed: self.bleed,
            excess: self.excess,
        }
    }

    /// Reconstructs [`Coverage`] from a persisted snapshot after verifying geometric consistency (D01).
    pub fn restore(snapshot: CoverageSnapshot) -> Result<Self, GeometryError> {
        use GeometryError::InvalidDimensions;
        if !snapshot.scale.is_finite()
            || snapshot.scale <= 0.
            || !snapshot.art.is_valid()
            || !snapshot.target.is_valid()
            || !snapshot.bleed.is_valid()
            || !snapshot.excess.is_valid()
        {
            return Err(InvalidDimensions);
        }
        let req_w = snapshot.target.width + snapshot.bleed.left + snapshot.bleed.right;
        let req_h = snapshot.target.height + snapshot.bleed.top + snapshot.bleed.bottom;
        let expected_x = -snapshot.bleed.left - snapshot.excess.left;
        let expected_y = -snapshot.bleed.bottom - snapshot.excess.bottom;
        let expected_w = req_w + snapshot.excess.left + snapshot.excess.right;
        let expected_h = req_h + snapshot.excess.bottom + snapshot.excess.top;
        if !req_w.is_finite()
            || !req_h.is_finite()
            || !expected_x.is_finite()
            || !expected_y.is_finite()
            || !expected_w.is_finite()
            || !expected_h.is_finite()
        {
            return Err(InvalidDimensions);
        }
        let tol = 1e-9_f64.max(snapshot.art.size.width.max(snapshot.art.size.height) * 1e-12);
        if (snapshot.art.origin.x - expected_x).abs() > tol
            || (snapshot.art.origin.y - expected_y).abs() > tol
            || (snapshot.art.size.width - expected_w).abs() > tol
            || (snapshot.art.size.height - expected_h).abs() > tol
        {
            return Err(InvalidDimensions);
        }
        // D03: reject any coverage deficit exceeding IEEE-754 ULP tolerance.
        let req_right = snapshot.target.width + snapshot.bleed.right;
        let req_top = snapshot.target.height + snapshot.bleed.top;
        if snapshot.art.origin.x > -snapshot.bleed.left + tol
            || snapshot.art.origin.y > -snapshot.bleed.bottom + tol
            || snapshot.art.max_x() < req_right - tol
            || snapshot.art.max_y() < req_top - tol
        {
            return Err(InvalidDimensions);
        }
        // Verify implied source artwork dimensions remain finite and strictly positive.
        let implied_art = Size::new(
            snapshot.art.size.width / snapshot.scale,
            snapshot.art.size.height / snapshot.scale,
        );
        if !implied_art.is_valid() {
            return Err(InvalidDimensions);
        }
        Ok(Self {
            scale: snapshot.scale,
            art: snapshot.art,
            target: snapshot.target,
            bleed: snapshot.bleed,
            excess: snapshot.excess,
        })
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

/// Approved D03 geometric tolerances for non-rotated targets (2026-12-15).
/// Raster preview tolerance is structurally separate and must never relax vector checks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GeometricTolerances {
    /// Maximum absolute width/height error for molds, base artwork, and protected elements (mm).
    pub dimension_mm: f64,
    /// Maximum absolute error per axis for positioning, alignment, and bleed reference (mm).
    pub position_mm: f64,
    /// Maximum absolute edge deviation in rasterized previews (px per edge).
    pub preview_edge_px: f64,
}

impl GeometricTolerances {
    pub fn is_valid(self) -> bool {
        [self.dimension_mm, self.position_mm, self.preview_edge_px]
            .iter()
            .all(|v| v.is_finite() && *v >= 0.0)
    }
}

/// Official D03 tolerances approved on 2026-12-15.
pub const D03_TOLERANCES: GeometricTolerances = GeometricTolerances {
    dimension_mm: 0.01,
    position_mm: 0.05,
    preview_edge_px: 1.0,
};

/// Numerical floor strictly for IEEE 754 floating-point roundoff in affine coverage checks (1 nm).
/// This is NOT a geometric tolerance; real coverage deficits always fail.
pub const COVERAGE_NUMERIC_EPS_MM: f64 = 1e-9;

const BOUND_NUMERIC_EPS: f64 = 1e-12;

fn numeric_eps(scale: f64, floor: f64) -> f64 {
    let mag = scale.abs().max(1.0);
    (64.0 * (mag.next_up() - mag)).max(floor)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoordAxis {
    X,
    Y,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Left,
    Right,
    Bottom,
    Top,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VectorTarget {
    Mold,
    BaseArt,
    Element(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum VectorViolation {
    InvalidGeometry {
        target: VectorTarget,
    },
    MissingObject {
        target: VectorTarget,
    },
    DuplicateObject {
        target: VectorTarget,
    },
    DimensionExceeded {
        target: VectorTarget,
        axis: CoordAxis,
        expected_mm: f64,
        observed_mm: f64,
        error_mm: f64,
        limit_mm: f64,
    },
    PositionExceeded {
        target: VectorTarget,
        axis: CoordAxis,
        expected_mm: f64,
        observed_mm: f64,
        error_mm: f64,
        limit_mm: f64,
    },
    AlignmentExceeded {
        axis: CoordAxis,
        expected_mm: f64,
        observed_mm: f64,
        error_mm: f64,
        limit_mm: f64,
    },
    BleedReferenceExceeded {
        axis: CoordAxis,
        expected_mm: f64,
        observed_mm: f64,
        error_mm: f64,
        limit_mm: f64,
    },
    CoverageDeficit {
        edge: Edge,
        deficit_mm: f64,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExpectedElement {
    pub id: String,
    pub expected_bounds: Rect,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ObservedElement {
    pub id: String,
    pub observed_bounds: Rect,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExpectedComposition {
    /// Lower-left origin of the nominal target in page coordinates (mm, Y-up).
    pub target_origin: Point,
    pub coverage: Coverage,
    pub horizontal: Align,
    pub vertical: Align,
    /// Expected mold box in page coordinates when a vector mold is bound.
    pub mold: Option<Rect>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ObservedComposition {
    pub mold: Option<Rect>,
    pub base_art: Rect,
    pub elements: Vec<ObservedElement>,
}

/// Validates post-mutation vector geometry against D03 tolerances (COB-01–04, ELE-01–02, D03).
/// Raster preview tolerances are intentionally ignored here.
///
/// # Errors
///
/// Returns every geometric violation detected across mold, base artwork, coverage, and elements.
pub fn validate_vector_composition(
    expected: &ExpectedComposition,
    expected_elements: &[ExpectedElement],
    observed: &ObservedComposition,
    tolerances: GeometricTolerances,
) -> Result<(), Vec<VectorViolation>> {
    let mut violations = Vec::new();
    if !tolerances.is_valid()
        || !expected.target_origin.is_valid()
        || !expected.coverage.art().is_valid()
        || !expected.coverage.bleed().is_valid()
        || !expected.coverage.required_area().is_valid()
    {
        return Err(vec![VectorViolation::InvalidGeometry {
            target: VectorTarget::BaseArt,
        }]);
    }
    let exp_art = shift_rect(expected.coverage.art(), expected.target_origin);
    let req_area = shift_rect(expected.coverage.required_area(), expected.target_origin);
    if !exp_art.is_valid() || !req_area.is_valid() {
        return Err(vec![VectorViolation::InvalidGeometry {
            target: VectorTarget::BaseArt,
        }]);
    }

    if let Some(exp_mold) = expected.mold {
        match observed.mold {
            Some(obs_mold) => {
                check_rect_tolerances(
                    &VectorTarget::Mold,
                    exp_mold,
                    obs_mold,
                    tolerances,
                    &mut violations,
                );
            }
            None => violations.push(VectorViolation::MissingObject {
                target: VectorTarget::Mold,
            }),
        }
    }

    check_rect_tolerances(
        &VectorTarget::BaseArt,
        exp_art,
        observed.base_art,
        tolerances,
        &mut violations,
    );

    if observed.base_art.is_valid() {
        let bleed = expected.coverage.bleed();
        check_aligned_reference(
            CoordAxis::X,
            aligned_x(exp_art, expected.horizontal),
            aligned_x(observed.base_art, expected.horizontal),
            bleed.left > 0.0 || bleed.right > 0.0,
            tolerances.position_mm,
            &mut violations,
        );
        check_aligned_reference(
            CoordAxis::Y,
            aligned_y(exp_art, expected.vertical),
            aligned_y(observed.base_art, expected.vertical),
            bleed.bottom > 0.0 || bleed.top > 0.0,
            tolerances.position_mm,
            &mut violations,
        );

        let cov_scale = [
            req_area.origin.x,
            req_area.origin.y,
            req_area.max_x(),
            req_area.max_y(),
            observed.base_art.origin.x,
            observed.base_art.origin.y,
            observed.base_art.max_x(),
            observed.base_art.max_y(),
        ]
        .into_iter()
        .map(f64::abs)
        .fold(1.0_f64, f64::max);
        let cov_eps = numeric_eps(cov_scale, COVERAGE_NUMERIC_EPS_MM);

        for (edge, deficit) in [
            (Edge::Left, observed.base_art.origin.x - req_area.origin.x),
            (Edge::Right, req_area.max_x() - observed.base_art.max_x()),
            (Edge::Bottom, observed.base_art.origin.y - req_area.origin.y),
            (Edge::Top, req_area.max_y() - observed.base_art.max_y()),
        ] {
            if !deficit.is_finite() || deficit > cov_eps {
                violations.push(VectorViolation::CoverageDeficit {
                    edge,
                    deficit_mm: deficit,
                });
            }
        }
    }

    for exp_el in expected_elements {
        let target = VectorTarget::Element(exp_el.id.clone());
        let mut matches = observed.elements.iter().filter(|obs| obs.id == exp_el.id);
        match (matches.next(), matches.next()) {
            (None, _) => violations.push(VectorViolation::MissingObject { target }),
            (Some(_), Some(_)) => violations.push(VectorViolation::DuplicateObject { target }),
            (Some(obs_el), None) => check_rect_tolerances(
                &target,
                exp_el.expected_bounds,
                obs_el.observed_bounds,
                tolerances,
                &mut violations,
            ),
        }
    }

    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}

fn shift_rect(rect: Rect, origin: Point) -> Rect {
    Rect::new(
        origin.x + rect.origin.x,
        origin.y + rect.origin.y,
        rect.size.width,
        rect.size.height,
    )
}

fn aligned_x(rect: Rect, align: Align) -> f64 {
    match align {
        Align::Start => rect.origin.x,
        Align::Center => rect.center().x,
        Align::End => rect.max_x(),
    }
}

fn aligned_y(rect: Rect, align: Align) -> f64 {
    match align {
        Align::Start => rect.origin.y,
        Align::Center => rect.center().y,
        Align::End => rect.max_y(),
    }
}

fn check_rect_tolerances(
    target: &VectorTarget,
    exp: Rect,
    obs: Rect,
    tolerances: GeometricTolerances,
    out: &mut Vec<VectorViolation>,
) {
    if !exp.is_valid() || !obs.is_valid() {
        out.push(VectorViolation::InvalidGeometry {
            target: target.clone(),
        });
        return;
    }
    for (axis, exp_dim, obs_dim) in [
        (CoordAxis::X, exp.size.width, obs.size.width),
        (CoordAxis::Y, exp.size.height, obs.size.height),
    ] {
        let err = (obs_dim - exp_dim).abs();
        let eps = numeric_eps(exp_dim.max(obs_dim), BOUND_NUMERIC_EPS);
        if !err.is_finite() || err > tolerances.dimension_mm + eps {
            out.push(VectorViolation::DimensionExceeded {
                target: target.clone(),
                axis,
                expected_mm: exp_dim,
                observed_mm: obs_dim,
                error_mm: err,
                limit_mm: tolerances.dimension_mm,
            });
        }
    }
    let exp_c = exp.center();
    let obs_c = obs.center();
    for (axis, exp_pos, obs_pos, span) in [
        (
            CoordAxis::X,
            exp_c.x,
            obs_c.x,
            exp.max_x().abs().max(obs.max_x().abs()),
        ),
        (
            CoordAxis::Y,
            exp_c.y,
            obs_c.y,
            exp.max_y().abs().max(obs.max_y().abs()),
        ),
    ] {
        let err = (obs_pos - exp_pos).abs();
        let eps = numeric_eps(
            exp_pos.abs().max(obs_pos.abs()).max(span),
            BOUND_NUMERIC_EPS,
        );
        if !err.is_finite() || err > tolerances.position_mm + eps {
            out.push(VectorViolation::PositionExceeded {
                target: target.clone(),
                axis,
                expected_mm: exp_pos,
                observed_mm: obs_pos,
                error_mm: err,
                limit_mm: tolerances.position_mm,
            });
        }
    }
}

fn check_aligned_reference(
    axis: CoordAxis,
    expected_mm: f64,
    observed_mm: f64,
    has_bleed: bool,
    limit_mm: f64,
    out: &mut Vec<VectorViolation>,
) {
    let error_mm = (observed_mm - expected_mm).abs();
    let eps = numeric_eps(expected_mm.abs().max(observed_mm.abs()), BOUND_NUMERIC_EPS);
    if !error_mm.is_finite() || error_mm > limit_mm + eps {
        if has_bleed {
            out.push(VectorViolation::BleedReferenceExceeded {
                axis,
                expected_mm,
                observed_mm,
                error_mm,
                limit_mm,
            });
        } else {
            out.push(VectorViolation::AlignmentExceeded {
                axis,
                expected_mm,
                observed_mm,
                error_mm,
                limit_mm,
            });
        }
    }
}

/// Axis-aligned visible bounding box in top-down raster preview pixels (ARE-02, D03).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PreviewEdgesPx {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

impl PreviewEdgesPx {
    pub fn is_valid(self) -> bool {
        [self.left, self.top, self.right, self.bottom]
            .iter()
            .all(|v| v.is_finite())
            && self.left <= self.right
            && self.top <= self.bottom
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PreviewEdgeViolation {
    InvalidBounds,
    EdgeExceeded {
        edge: Edge,
        expected_px: f64,
        observed_px: f64,
        error_px: f64,
        limit_px: f64,
    },
}

/// Validates all four visible edges of a rasterized preview against its calibrated projection.
///
/// # Errors
///
/// Returns [`PreviewEdgeViolation`] for invalid bounds or any edge exceeding `preview_edge_px`.
pub fn validate_preview_edges(
    expected: PreviewEdgesPx,
    observed: PreviewEdgesPx,
    tolerances: GeometricTolerances,
) -> Result<(), Vec<PreviewEdgeViolation>> {
    if !tolerances.is_valid() || !expected.is_valid() || !observed.is_valid() {
        return Err(vec![PreviewEdgeViolation::InvalidBounds]);
    }
    let mut violations = Vec::new();
    for (edge, exp, obs) in [
        (Edge::Left, expected.left, observed.left),
        (Edge::Top, expected.top, observed.top),
        (Edge::Right, expected.right, observed.right),
        (Edge::Bottom, expected.bottom, observed.bottom),
    ] {
        let error_px = (obs - exp).abs();
        let eps = numeric_eps(exp.abs().max(obs.abs()), BOUND_NUMERIC_EPS);
        if !error_px.is_finite() || error_px > tolerances.preview_edge_px + eps {
            violations.push(PreviewEdgeViolation::EdgeExceeded {
                edge,
                expected_px: exp,
                observed_px: obs,
                error_px,
                limit_px: tolerances.preview_edge_px,
            });
        }
    }
    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}

/// Validates that visible preview pixels do not leak outside the calibrated projection by more
/// than `preview_edge_px` per edge (safe for light/white artwork on a white preview background).
///
/// # Errors
///
/// Returns [`PreviewEdgeViolation`] for invalid bounds or any outward leak exceeding `preview_edge_px`.
pub fn validate_preview_containment(
    expected: PreviewEdgesPx,
    observed: PreviewEdgesPx,
    tolerances: GeometricTolerances,
) -> Result<(), Vec<PreviewEdgeViolation>> {
    if !tolerances.is_valid() || !expected.is_valid() || !observed.is_valid() {
        return Err(vec![PreviewEdgeViolation::InvalidBounds]);
    }
    let mut violations = Vec::new();
    for (edge, exp, obs, overflow) in [
        (
            Edge::Left,
            expected.left,
            observed.left,
            expected.left - observed.left,
        ),
        (
            Edge::Top,
            expected.top,
            observed.top,
            expected.top - observed.top,
        ),
        (
            Edge::Right,
            expected.right,
            observed.right,
            observed.right - expected.right,
        ),
        (
            Edge::Bottom,
            expected.bottom,
            observed.bottom,
            observed.bottom - expected.bottom,
        ),
    ] {
        let eps = numeric_eps(exp.abs().max(obs.abs()), BOUND_NUMERIC_EPS);
        if !overflow.is_finite() || overflow > tolerances.preview_edge_px + eps {
            violations.push(PreviewEdgeViolation::EdgeExceeded {
                edge,
                expected_px: exp,
                observed_px: obs,
                error_px: overflow,
                limit_px: tolerances.preview_edge_px,
            });
        }
    }
    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}
