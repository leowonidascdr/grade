use grade_core::areas::{
    Anchor, AreaError, AreaSet, FitMode, Placement, PreviewCalibration, ResolutionSource,
    SmartArea, fit_in_rect, usable_rect,
};
use grade_core::art::SizeKey;
use grade_core::geometry::{Align, Insets, Point, Rect, Size};
use grade_core::sizing::{SizeGroupId, SizeId};

fn pt(x: f64, y: f64) -> Point {
    Point { x, y }
}

fn sz(width: f64, height: f64) -> Size {
    Size { width, height }
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
    Rect {
        origin: pt(x, y),
        size: sz(w, h),
    }
}

fn pad(v: f64) -> Insets {
    Insets {
        left: v,
        right: v,
        top: v,
        bottom: v,
    }
}

fn key(size: &str) -> SizeKey {
    SizeKey {
        group: SizeGroupId::new("g"),
        size: SizeId::new(size),
    }
}

fn near(a: Point, b: Point) {
    assert!(
        (a.x - b.x).abs() < 1e-6 && (a.y - b.y).abs() < 1e-6,
        "{a:?} != {b:?}"
    );
}

#[test]
fn are_01_crud_move_resize_and_objects() {
    let mut s = AreaSet::default();
    let mut a = SmartArea::new("crest", rect(100.0, 500.0, 80.0, 80.0));
    a.margin = pad(5.0);
    assert_eq!(
        s.add_area(SmartArea::new(" ", a.rect)),
        Err(AreaError::EmptyId)
    );
    s.add_area(a.clone()).unwrap();
    assert_eq!(
        s.add_area(SmartArea::new("CREST", a.rect)),
        Err(AreaError::DuplicateId)
    );
    assert_eq!(
        s.move_area("crest", 1.0, -10.0),
        Ok(rect(101.0, 490.0, 80.0, 80.0))
    );
    assert_eq!(
        s.move_area("crest", f64::NAN, 0.0),
        Err(AreaError::InvalidGeometry)
    );
    assert_eq!(
        s.resize_area("crest", sz(10.0, 80.0)),
        Err(AreaError::EmptyUsableArea)
    );
    assert_eq!(
        s.resize_area("crest", sz(90.0, 70.0)),
        Ok(rect(101.0, 490.0, 90.0, 70.0))
    );
    s.attach_object("crest", "v1").unwrap();
    assert_eq!(s.attach_object("crest", "v1"), Err(AreaError::DuplicateId));
    assert_eq!(s.area("crest").unwrap().vector_objects, vec!["v1"]);
    s.detach_object("crest", "v1").unwrap();
    a.fit = FitMode::Fill;
    s.update_area(a).unwrap();
    assert_eq!(s.area("crest").unwrap().fit, FitMode::Fill);
    assert_eq!(s.remove_area("crest").unwrap().id, "crest");
    assert_eq!(s.remove_area("crest"), Err(AreaError::NotFound));
    s.add_area(SmartArea::new("big", rect(1e308, 0.0, 10.0, 10.0)))
        .unwrap();
    assert_eq!(
        s.move_area("big", 1e308, 0.0),
        Err(AreaError::NumericOverflow)
    );
}

#[test]
fn are_02_calibrated_screen_zoom_and_rotation() {
    let mut cal = PreviewCalibration {
        calibrated: true,
        physical_origin: pt(0., 0.),
        screen_origin: pt(100., 500.),
        px_per_mm: 2.,
        zoom: 1.,
        rotation_deg: 90.,
    };
    let (p, piv) = (pt(10.0, 20.0), pt(180.0, 320.0));
    cal.calibrated = false;
    assert_eq!(
        cal.physical_to_screen(p),
        Err(AreaError::UncalibratedPreview)
    );
    cal.calibrated = true;
    let sc = cal.physical_to_screen(p).unwrap();
    near(sc, pt(60.0, 480.0));
    near(cal.screen_to_physical(sc).unwrap(), p);
    let z = cal.zoom_at(2.5, piv).unwrap();
    near(
        cal.screen_to_physical(piv).unwrap(),
        z.screen_to_physical(piv).unwrap(),
    );
    near(
        z.screen_to_physical(z.physical_to_screen(p).unwrap())
            .unwrap(),
        p,
    );
    near(
        cal.screen_delta_to_physical(20.0, -40.0).unwrap(),
        pt(20.0, -10.0),
    );
    cal.zoom = f64::NAN;
    assert_eq!(
        cal.physical_to_screen(p),
        Err(AreaError::InvalidCalibration)
    );
    (cal.px_per_mm, cal.zoom) = (1e200, 1e200);
    assert_eq!(cal.physical_to_screen(p), Err(AreaError::NumericOverflow));
}

#[test]
fn are_03_anchors_inheritance_overrides_and_review() {
    use ResolutionSource::{Anchored, Override, Proportional};
    let mut s = AreaSet::default();
    let collar = Anchor::Relative(Align::Center, Align::End, pt(0.0, -20.0));
    s.set_anchor("collar", collar).unwrap();
    let mut crest = SmartArea::new("crest", rect(0.0, 0.0, 80.0, 80.0));
    crest.placement = Placement::Anchored {
        anchor_id: "collar".into(),
        offset: pt(-100., -50.),
        align_x: Align::Center,
        align_y: Align::End,
    };
    s.add_area(crest).unwrap();
    let (m, g) = (key("M"), key("G"));
    let (bm, bg) = (rect(0.0, 0.0, 500.0, 700.0), rect(0.0, 0.0, 550.0, 770.0));
    assert_eq!(
        s.resolve_area("crest", &m, None),
        Err(AreaError::MissingReference)
    );
    let rm = s.resolve_area("crest", &m, Some(bm)).unwrap();
    assert_eq!(
        (rm.source, rm.rect),
        (Anchored, rect(110.0, 550.0, 80.0, 80.0))
    );
    let rg = s.resolve_area("crest", &g, Some(bg)).unwrap();
    assert_eq!(rg.rect, rect(135.0, 620.0, 80.0, 80.0));
    s.set_override("crest", g.clone(), rect(140.0, 610.0, 80.0, 80.0))
        .unwrap();
    let ov = s.resolve_area("crest", &g, None).unwrap();
    assert_eq!(
        (ov.source, ov.rect),
        (Override, rect(140.0, 610.0, 80.0, 80.0))
    );
    assert_eq!(s.remove_anchor("collar"), Err(AreaError::AnchorInUse));
    let collar = Anchor::Fixed(pt(250.0, 670.0));
    assert_eq!(s.set_anchor("collar", collar).unwrap(), vec!["crest"]);
    assert!(s.resolve_area("crest", &m, Some(bm)).unwrap().needs_review);
    s.mark_reviewed("crest").unwrap();
    assert!(s.areas_needing_review().is_empty());
    let mut sp = SmartArea::new("sponsor", rect(100.0, 200.0, 200.0, 100.0));
    sp.placement = Placement::Proportional {
        reference_bounds: bm,
        scale_size: true,
    };
    s.add_area(sp).unwrap();
    let rp = s.resolve_area("sponsor", &g, Some(bg)).unwrap();
    assert_eq!(rp.source, Proportional);
    near(rp.rect.origin, pt(110.0, 220.0));
    near(
        pt(rp.rect.size.width, rp.rect.size.height),
        pt(220.0, 110.0),
    );
}

#[test]
fn are_04_fit_modes_and_numeric_errors() {
    let u = usable_rect(rect(10.0, 20.0, 80.0, 80.0), pad(10.0)).unwrap();
    assert_eq!(u, rect(20.0, 30.0, 60.0, 60.0));
    let fit = |r, o, mode| fit_in_rect(r, o, Align::Center, Align::Center, mode);
    let r_in = fit(u, sz(80.0, 40.0), FitMode::Inside).unwrap();
    let r_fill = fit(u, sz(80.0, 40.0), FitMode::Fill).unwrap();
    let r_ex = fit(u, sz(80.0, 40.0), FitMode::Exact).unwrap();
    assert_eq!(
        (r_in.rect, r_in.clipped),
        (rect(20.0, 45.0, 60.0, 30.0), false)
    );
    assert_eq!(
        (r_fill.rect, r_fill.clipped),
        (rect(-10.0, 30.0, 120.0, 60.0), true)
    );
    assert_eq!(
        (r_ex.rect, r_ex.exceeds_usable),
        (rect(10.0, 40.0, 80.0, 40.0), true)
    );
    assert!(
        !fit(u, sz(40.0, 30.0), FitMode::Exact)
            .unwrap()
            .exceeds_usable
    );
    assert_eq!(
        fit(u, sz(f64::NAN, 1.0), FitMode::Inside),
        Err(AreaError::InvalidGeometry)
    );
    let huge = rect(0.0, 0.0, f64::MAX, 10.0);
    assert_eq!(
        fit(huge, sz(1e-300, 10.0), FitMode::Fill),
        Err(AreaError::NumericOverflow)
    );
}
