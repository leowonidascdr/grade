use grade_core::geometry::*;

fn plan(bleed: Insets) -> Placement {
    Placement {
        art: Size::new(500., 700.),
        target: Size::new(580., 840.),
        bleed,
        horizontal: Align::Center,
        vertical: Align::Start,
        offset: Point::default(),
    }
}

#[test]
fn coverage_and_alignment_include_all_four_bleeds() {
    let mut p = plan(Insets::default());
    let c = p.cover().unwrap();
    assert_eq!(c.scale(), 1.2);
    assert_eq!(c.art(), Rect::new(-10., 0., 600., 840.));
    assert_eq!(
        c.excess(),
        Insets {
            left: 10.,
            right: 10.,
            ..Default::default()
        }
    );
    p.bleed = Insets {
        left: 15.,
        right: 5.,
        bottom: 20.,
        top: 50.,
    };
    let c = p.cover().unwrap();
    assert_eq!(c.art(), Rect::new(-40., -20., 650., 910.));
    assert_eq!(c.excess().left, 25.);
    p.offset.x = 26.;
    assert_eq!(p.cover(), Err(GeometryError::Uncovered));
    p.offset.x = 0.;
    p.bleed.top = -1.;
    assert!(p.cover().is_err());
    p.bleed.top = 0.;
    p.art.width = f64::NAN;
    assert!(p.cover().is_err());
}

#[test]
fn concave_contour_removes_excess_and_splits_line_at_notch() {
    let c = plan(Insets::default()).cover().unwrap();
    let pts = [
        (0., 0.),
        (580., 0.),
        (580., 840.),
        (400., 840.),
        (400., 500.),
        (180., 500.),
        (180., 840.),
        (0., 840.),
    ]
    .map(|(x, y)| Point { x, y });
    let mask = c.clip(&pts).unwrap();
    assert_eq!(
        mask.clip_segment(Point { x: -10., y: 600. }, Point { x: 590., y: 600. })
            .unwrap(),
        vec![
            (Point { x: 0., y: 600. }, Point { x: 180., y: 600. }),
            (Point { x: 400., y: 600. }, Point { x: 580., y: 600. })
        ]
    );
    assert!(mask.contains(Point { x: 0., y: 0. }));
    assert!(!mask.contains(Point { x: 290., y: 800. }));
    assert!(c.clip(&[pts[0], pts[2], pts[1], pts[7]]).is_err());
    assert!(
        c.clip(&[pts[0], pts[1], Point { x: 581., y: 300. }])
            .is_err()
    );
}

#[test]
fn horizontal_bleed_can_drive_scale_and_vertical_alignment() {
    let mut p = plan(Insets {
        left: 100.,
        right: 20.,
        bottom: 5.,
        top: 15.,
    });
    p.vertical = Align::End;
    let c = p.cover().unwrap();
    assert_eq!(c.scale(), 1.4);
    assert!((c.excess().bottom - 120.).abs() < 1e-10);
    assert_eq!(c.excess().top, 0.);
    assert_eq!(c.art().origin.x, -100.);
    assert!((c.art().origin.y + 125.).abs() < 1e-10);
    assert!((c.art().size.height - 980.).abs() < 1e-10);
    p.offset.y = 60.;
    assert_eq!(p.cover().unwrap().excess().top, 60.);
    p.offset.y = -1.;
    assert_eq!(p.cover(), Err(GeometryError::Uncovered));
}

#[test]
fn coverage_rejects_nonrepresentable_dimensions_and_closed_contours_work() {
    let mut p = plan(Insets::default());
    let c = p.cover().unwrap();
    let pts =
        [(0., 0.), (0., 840.), (580., 840.), (580., 0.), (0., 0.)].map(|(x, y)| Point { x, y });
    let mask = c.clip(&pts).unwrap();
    assert_eq!(
        mask.clip_segment(Point { x: -10., y: 0. }, Point { x: 590., y: 0. })
            .unwrap(),
        [(pts[0], pts[3])]
    );
    assert!(
        mask.clip_segment(Point { x: -10., y: 850. }, Point { x: 590., y: 850. })
            .unwrap()
            .is_empty()
    );
    p.art.width = f64::MIN_POSITIVE;
    assert!(p.cover().is_err());
    p.art = Size::new(0., 10.);
    assert!(p.cover().is_err());
}
