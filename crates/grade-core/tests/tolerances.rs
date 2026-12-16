use grade_core::geometry::{
    Align, COVERAGE_NUMERIC_EPS_MM, CoordAxis, D03_TOLERANCES, Edge, ExpectedComposition,
    ExpectedElement, GeometricTolerances, Insets, ObservedComposition, ObservedElement, Placement,
    Point, PreviewEdgeViolation, PreviewEdgesPx, Rect, Size, VectorTarget, VectorViolation,
    validate_preview_containment, validate_preview_edges, validate_vector_composition,
};

fn base_placement(bleed: Insets) -> Placement {
    Placement {
        art: Size::new(500.0, 700.0),
        target: Size::new(580.0, 840.0),
        bleed,
        horizontal: Align::Center,
        vertical: Align::Start,
        offset: Point::default(),
    }
}

fn page_rect(origin: Point, local: Rect) -> Rect {
    Rect::new(
        origin.x + local.origin.x,
        origin.y + local.origin.y,
        local.size.width,
        local.size.height,
    )
}

#[test]
fn d03_constants_match_approved_values() {
    assert_eq!(D03_TOLERANCES.dimension_mm, 0.01);
    assert_eq!(D03_TOLERANCES.position_mm, 0.05);
    assert_eq!(D03_TOLERANCES.preview_edge_px, 1.0);
    assert_eq!(COVERAGE_NUMERIC_EPS_MM, 1e-9);
    let bleed = Insets {
        left: 6.0,
        right: 14.0,
        top: 18.0,
        bottom: 10.0,
    };
    let cov = base_placement(bleed).cover().unwrap();
    assert_eq!(cov.target(), Size::new(580.0, 840.0));
    assert_eq!(cov.bleed(), bleed);
    assert_eq!(cov.required_area(), Rect::new(-6.0, -10.0, 600.0, 868.0));
}

#[test]
fn vector_dimensions_and_position_boundaries_are_inclusive_and_per_axis() {
    let origin = Point { x: 60.0, y: 50.0 };
    let placement = Placement {
        art: Size::new(500.0, 700.0),
        target: Size::new(580.0, 800.0),
        bleed: Insets::default(),
        horizontal: Align::Center,
        vertical: Align::Center,
        offset: Point::default(),
    };
    let cov = placement.cover().unwrap();
    let exp_art = page_rect(origin, cov.art());
    let exp_mold = Rect::new(origin.x, origin.y, 580.0, 800.0);
    let exp_badge = Rect::new(310.0, 410.0, 80.0, 80.0);

    let expected = ExpectedComposition {
        target_origin: origin,
        coverage: cov,
        horizontal: placement.horizontal,
        vertical: placement.vertical,
        mold: Some(exp_mold),
    };
    let expected_elements = vec![ExpectedElement {
        id: "badge".into(),
        expected_bounds: exp_badge,
    }];

    // Exact inclusive dimension (+0.01 mm, including IEEE 754 representation of 80.0 + 0.01)
    // and independent per-axis position (+0.05 mm X, +0.049 mm Y on mold and protected element;
    // base_art has vertical excess of 6 mm on 580x800 so +0.049 mm Y keeps full coverage).
    let observed_ok = ObservedComposition {
        mold: Some(Rect::new(
            exp_mold.origin.x + 0.05 - 0.005,
            exp_mold.origin.y + 0.049 - 0.005,
            exp_mold.size.width + 0.01,
            exp_mold.size.height + 0.01,
        )),
        base_art: Rect::new(
            exp_art.origin.x - 0.005,
            exp_art.origin.y + 0.049 - 0.005,
            exp_art.size.width + 0.01,
            exp_art.size.height + 0.01,
        ),
        elements: vec![ObservedElement {
            id: "badge".into(),
            observed_bounds: Rect::new(
                exp_badge.origin.x + 0.05 - 0.005,
                exp_badge.origin.y + 0.049 - 0.005,
                exp_badge.size.width + 0.01,
                exp_badge.size.height + 0.01,
            ),
        }],
    };
    assert_eq!(
        validate_vector_composition(&expected, &expected_elements, &observed_ok, D03_TOLERANCES),
        Ok(())
    );

    // On 580x840 (horizontal excess = 10 mm per side), +0.05 mm X on base_art passes,
    // while +0.050001 mm X fails PositionExceeded and AlignmentExceeded.
    let cov_h = base_placement(Insets::default()).cover().unwrap();
    let exp_art_h = page_rect(origin, cov_h.art());
    let expected_h = ExpectedComposition {
        target_origin: origin,
        coverage: cov_h,
        horizontal: Align::Center,
        vertical: Align::Start,
        mold: None,
    };
    let base_ok_x = ObservedComposition {
        mold: None,
        base_art: Rect::new(
            exp_art_h.origin.x + 0.05 - 0.005,
            exp_art_h.origin.y,
            exp_art_h.size.width + 0.01,
            exp_art_h.size.height + 0.01,
        ),
        elements: Vec::new(),
    };
    assert_eq!(
        validate_vector_composition(&expected_h, &[], &base_ok_x, D03_TOLERANCES),
        Ok(())
    );
    let base_bad_x = ObservedComposition {
        mold: None,
        base_art: Rect::new(
            exp_art_h.origin.x + 0.050_001,
            exp_art_h.origin.y,
            exp_art_h.size.width,
            exp_art_h.size.height,
        ),
        elements: Vec::new(),
    };
    let errs =
        validate_vector_composition(&expected_h, &[], &base_bad_x, D03_TOLERANCES).unwrap_err();
    assert!(errs.iter().any(|e| matches!(
        e,
        VectorViolation::PositionExceeded {
            target: VectorTarget::BaseArt,
            axis: CoordAxis::X,
            ..
        }
    )));
    assert!(errs.iter().any(|e| matches!(
        e,
        VectorViolation::AlignmentExceeded {
            axis: CoordAxis::X,
            ..
        }
    )));

    // Mold width exceeds 0.01 mm by 1e-6 mm -> DimensionExceeded on Mold X.
    let mut bad_mold_w = observed_ok.clone();
    bad_mold_w.mold = Some(Rect::new(
        exp_mold.origin.x,
        exp_mold.origin.y,
        exp_mold.size.width + 0.010_001,
        exp_mold.size.height,
    ));
    let errs =
        validate_vector_composition(&expected, &expected_elements, &bad_mold_w, D03_TOLERANCES)
            .unwrap_err();
    assert!(errs.iter().any(|e| matches!(
        e,
        VectorViolation::DimensionExceeded {
            target: VectorTarget::Mold,
            axis: CoordAxis::X,
            ..
        }
    )));

    // Protected badge height exceeds 0.01 mm -> DimensionExceeded on Element("badge") Y.
    let mut bad_badge_h = observed_ok.clone();
    bad_badge_h.elements[0].observed_bounds = Rect::new(
        exp_badge.origin.x,
        exp_badge.origin.y,
        exp_badge.size.width,
        exp_badge.size.height + 0.010_001,
    );
    let errs =
        validate_vector_composition(&expected, &expected_elements, &bad_badge_h, D03_TOLERANCES)
            .unwrap_err();
    assert!(errs.iter().any(|e| matches!(
        e,
        VectorViolation::DimensionExceeded {
            target: VectorTarget::Element(id),
            axis: CoordAxis::Y,
            ..
        } if id == "badge"
    )));

    // Negative-direction inclusive limits (-0.01 mm dimension, -0.05 mm position) pass;
    // -0.010001 mm dimension and -0.050001 mm position fail.
    let neg_ok = ObservedComposition {
        mold: Some(Rect::new(
            exp_mold.origin.x - 0.05 + 0.005,
            exp_mold.origin.y - 0.05 + 0.005,
            exp_mold.size.width - 0.01,
            exp_mold.size.height - 0.01,
        )),
        base_art: exp_art,
        elements: vec![ObservedElement {
            id: "badge".into(),
            observed_bounds: Rect::new(
                exp_badge.origin.x - 0.05 + 0.005,
                exp_badge.origin.y - 0.05 + 0.005,
                exp_badge.size.width - 0.01,
                exp_badge.size.height - 0.01,
            ),
        }],
    };
    assert_eq!(
        validate_vector_composition(&expected, &expected_elements, &neg_ok, D03_TOLERANCES),
        Ok(())
    );
    let mut neg_bad = neg_ok.clone();
    neg_bad.elements[0].observed_bounds = Rect::new(
        exp_badge.origin.x - 0.050_001,
        exp_badge.origin.y,
        exp_badge.size.width - 0.010_001,
        exp_badge.size.height,
    );
    let errs = validate_vector_composition(&expected, &expected_elements, &neg_bad, D03_TOLERANCES)
        .unwrap_err();
    assert!(errs.iter().any(|e| matches!(
        e,
        VectorViolation::DimensionExceeded {
            target: VectorTarget::Element(id),
            axis: CoordAxis::X,
            ..
        } if id == "badge"
    )));
    assert!(errs.iter().any(|e| matches!(
        e,
        VectorViolation::PositionExceeded {
            target: VectorTarget::Element(id),
            axis: CoordAxis::X,
            ..
        } if id == "badge"
    )));

    // Single-axis position shift of 0.050001 mm on X fails independently of Y.
    let mut bad_pos_x = observed_ok.clone();
    bad_pos_x.elements[0].observed_bounds = Rect::new(
        exp_badge.origin.x + 0.050_001,
        exp_badge.origin.y,
        exp_badge.size.width,
        exp_badge.size.height,
    );
    let errs =
        validate_vector_composition(&expected, &expected_elements, &bad_pos_x, D03_TOLERANCES)
            .unwrap_err();
    assert!(errs.iter().any(|e| matches!(
        e,
        VectorViolation::PositionExceeded {
            target: VectorTarget::Element(id),
            axis: CoordAxis::X,
            ..
        } if id == "badge"
    )));
}

#[test]
fn coverage_deficit_blocks_even_when_position_is_within_tolerance() {
    let origin = Point { x: 60.0, y: 50.0 };
    let placement = base_placement(Insets::default());
    let cov = placement.cover().unwrap();
    let exp_art = page_rect(origin, cov.art());
    let expected = ExpectedComposition {
        target_origin: origin,
        coverage: cov,
        horizontal: placement.horizontal,
        vertical: placement.vertical,
        mold: Some(Rect::new(origin.x, origin.y, 580.0, 840.0)),
    };

    // Shifting +0.02 mm up is within the 0.05 mm position tolerance,
    // yet leaves 0.02 mm uncovered at the bottom edge -> MUST FAIL.
    let shifted_up = ObservedComposition {
        mold: expected.mold,
        base_art: Rect::new(
            exp_art.origin.x,
            exp_art.origin.y + 0.02,
            exp_art.size.width,
            exp_art.size.height,
        ),
        elements: Vec::new(),
    };
    let errs =
        validate_vector_composition(&expected, &[], &shifted_up, D03_TOLERANCES).unwrap_err();
    assert!(errs.iter().any(|e| matches!(
        e,
        VectorViolation::CoverageDeficit {
            edge: Edge::Bottom,
            deficit_mm,
        } if (*deficit_mm - 0.02).abs() < 1e-9
    )));
    assert!(
        !errs
            .iter()
            .any(|e| matches!(e, VectorViolation::PositionExceeded { .. }))
    );

    // Real 0.001 mm deficit on top edge -> MUST FAIL.
    let top_deficit = ObservedComposition {
        mold: expected.mold,
        base_art: Rect::new(
            exp_art.origin.x,
            exp_art.origin.y - 0.001,
            exp_art.size.width,
            exp_art.size.height,
        ),
        elements: Vec::new(),
    };
    let errs =
        validate_vector_composition(&expected, &[], &top_deficit, D03_TOLERANCES).unwrap_err();
    assert!(errs.iter().any(|e| matches!(
        e,
        VectorViolation::CoverageDeficit {
            edge: Edge::Top,
            deficit_mm,
        } if (*deficit_mm - 0.001).abs() < 1e-9
    )));

    // IEEE 754 affine roundoff noise (~2.42e-13 mm measured on real molds) -> MUST PASS.
    let ieee_noise = ObservedComposition {
        mold: expected.mold,
        base_art: Rect::new(
            exp_art.origin.x,
            exp_art.origin.y + 2.42e-13,
            exp_art.size.width,
            exp_art.size.height,
        ),
        elements: Vec::new(),
    };
    assert_eq!(
        validate_vector_composition(&expected, &[], &ieee_noise, D03_TOLERANCES),
        Ok(())
    );

    // Large table coordinates (5000 mm): proportional roundoff passes, 0.001 mm deficit fails.
    let far = Point {
        x: 5000.0,
        y: 5000.0,
    };
    let exp_far = ExpectedComposition {
        target_origin: far,
        mold: Some(Rect::new(far.x, far.y, 580.0, 840.0)),
        ..expected
    };
    let far_art = page_rect(far, cov.art());
    let far_ok = ObservedComposition {
        mold: exp_far.mold,
        base_art: Rect::new(
            far_art.origin.x,
            far_art.origin.y + 5e-12,
            far_art.size.width,
            far_art.size.height,
        ),
        elements: Vec::new(),
    };
    assert_eq!(
        validate_vector_composition(&exp_far, &[], &far_ok, D03_TOLERANCES),
        Ok(())
    );
    let far_bad = ObservedComposition {
        mold: exp_far.mold,
        base_art: Rect::new(
            far_art.origin.x,
            far_art.origin.y + 0.001,
            far_art.size.width,
            far_art.size.height,
        ),
        elements: Vec::new(),
    };
    assert!(validate_vector_composition(&exp_far, &[], &far_bad, D03_TOLERANCES).is_err());
}

#[test]
fn asymmetric_bleed_reference_and_alignment_detect_side_swaps() {
    let origin = Point { x: 60.0, y: 50.0 };
    let bleed = Insets {
        left: 6.0,
        right: 14.0,
        top: 18.0,
        bottom: 10.0,
    };
    let placement = base_placement(bleed);
    let cov = placement.cover().unwrap();
    let exp_art = page_rect(origin, cov.art());
    let expected = ExpectedComposition {
        target_origin: origin,
        coverage: cov,
        horizontal: placement.horizontal,
        vertical: placement.vertical,
        mold: Some(Rect::new(origin.x, origin.y, 580.0, 840.0)),
    };

    // Exact asymmetric bleed composition passes.
    let exact = ObservedComposition {
        mold: expected.mold,
        base_art: exp_art,
        elements: Vec::new(),
    };
    assert_eq!(
        validate_vector_composition(&expected, &[], &exact, D03_TOLERANCES),
        Ok(())
    );

    // Swapping left/right bleed shifts horizontal center by -8 mm -> BleedReferenceExceeded X.
    let swapped_lr = ObservedComposition {
        mold: expected.mold,
        base_art: Rect::new(
            exp_art.origin.x - 8.0,
            exp_art.origin.y,
            exp_art.size.width,
            exp_art.size.height,
        ),
        elements: Vec::new(),
    };
    let errs =
        validate_vector_composition(&expected, &[], &swapped_lr, D03_TOLERANCES).unwrap_err();
    assert!(errs.iter().any(|e| matches!(
        e,
        VectorViolation::BleedReferenceExceeded {
            axis: CoordAxis::X,
            ..
        }
    )));

    // Shifting only 0.06 mm horizontally (still within 10 mm excess on both sides) triggers
    // BleedReferenceExceeded on X without CoverageDeficit.
    let drift_x = ObservedComposition {
        mold: expected.mold,
        base_art: Rect::new(
            exp_art.origin.x + 0.06,
            exp_art.origin.y,
            exp_art.size.width,
            exp_art.size.height,
        ),
        elements: Vec::new(),
    };
    let errs = validate_vector_composition(&expected, &[], &drift_x, D03_TOLERANCES).unwrap_err();
    assert!(errs.iter().any(|e| matches!(
        e,
        VectorViolation::BleedReferenceExceeded {
            axis: CoordAxis::X,
            ..
        }
    )));
    assert!(
        !errs
            .iter()
            .any(|e| matches!(e, VectorViolation::CoverageDeficit { .. }))
    );

    // Without bleed on an axis, alignment error > 0.05 mm reports AlignmentExceeded.
    let no_bleed = base_placement(Insets::default());
    let cov0 = no_bleed.cover().unwrap();
    let exp_art0 = page_rect(origin, cov0.art());
    let expected0 = ExpectedComposition {
        target_origin: origin,
        coverage: cov0,
        horizontal: Align::Center,
        vertical: Align::Start,
        mold: None,
    };
    let drift_align = ObservedComposition {
        mold: None,
        base_art: Rect::new(
            exp_art0.origin.x + 0.06,
            exp_art0.origin.y,
            exp_art0.size.width,
            exp_art0.size.height,
        ),
        elements: Vec::new(),
    };
    let errs =
        validate_vector_composition(&expected0, &[], &drift_align, D03_TOLERANCES).unwrap_err();
    assert!(errs.iter().any(|e| matches!(
        e,
        VectorViolation::AlignmentExceeded {
            axis: CoordAxis::X,
            ..
        }
    )));
}

#[test]
fn protected_element_outside_mold_passes_and_missing_or_duplicate_objects_fail() {
    let origin = Point { x: 200.0, y: 50.0 };
    let placement = Placement {
        art: Size::new(500.0, 700.0),
        target: Size::new(220.0, 310.0),
        bleed: Insets::default(),
        horizontal: Align::Center,
        vertical: Align::Start,
        offset: Point::default(),
    };
    let cov = placement.cover().unwrap();
    let exp_art = page_rect(origin, cov.art());
    let expected = ExpectedComposition {
        target_origin: origin,
        coverage: cov,
        horizontal: Align::Center,
        vertical: Align::Start,
        mold: Some(Rect::new(origin.x, origin.y, 220.0, 310.0)),
    };

    // Sleeve scenario: 80x80 protected crest placed outside the narrow mold contour is valid.
    let crest_outside = Rect::new(100.0, 420.0, 80.0, 80.0);
    let expected_elements = vec![ExpectedElement {
        id: "crest".into(),
        expected_bounds: crest_outside,
    }];
    let observed = ObservedComposition {
        mold: expected.mold,
        base_art: exp_art,
        elements: vec![ObservedElement {
            id: "crest".into(),
            observed_bounds: crest_outside,
        }],
    };
    assert_eq!(
        validate_vector_composition(&expected, &expected_elements, &observed, D03_TOLERANCES),
        Ok(())
    );

    // Missing expected element -> MissingObject.
    let missing_el = ObservedComposition {
        elements: Vec::new(),
        ..observed.clone()
    };
    let errs =
        validate_vector_composition(&expected, &expected_elements, &missing_el, D03_TOLERANCES)
            .unwrap_err();
    assert!(errs.iter().any(|e| matches!(
        e,
        VectorViolation::MissingObject {
            target: VectorTarget::Element(id),
        } if id == "crest"
    )));

    // Duplicate observed element -> DuplicateObject.
    let dup_el = ObservedComposition {
        elements: vec![
            ObservedElement {
                id: "crest".into(),
                observed_bounds: crest_outside,
            },
            ObservedElement {
                id: "crest".into(),
                observed_bounds: crest_outside,
            },
        ],
        ..observed.clone()
    };
    let errs = validate_vector_composition(&expected, &expected_elements, &dup_el, D03_TOLERANCES)
        .unwrap_err();
    assert!(errs.iter().any(|e| matches!(
        e,
        VectorViolation::DuplicateObject {
            target: VectorTarget::Element(id),
        } if id == "crest"
    )));

    // Missing expected mold -> MissingObject { Mold }.
    let missing_mold = ObservedComposition {
        mold: None,
        ..observed
    };
    let errs =
        validate_vector_composition(&expected, &expected_elements, &missing_mold, D03_TOLERANCES)
            .unwrap_err();
    assert!(errs.iter().any(|e| matches!(
        e,
        VectorViolation::MissingObject {
            target: VectorTarget::Mold,
        }
    )));
}

#[test]
fn preview_raster_edges_enforce_one_pixel_without_relaxing_vector_rules() {
    let expected_px = PreviewEdgesPx {
        left: 295.0,
        top: 100.0,
        right: 805.0,
        bottom: 910.0,
    };
    // Exact 1.0 px on every edge passes.
    let boundary_ok = PreviewEdgesPx {
        left: 294.0,
        top: 101.0,
        right: 806.0,
        bottom: 909.0,
    };
    assert_eq!(
        validate_preview_edges(expected_px, boundary_ok, D03_TOLERANCES),
        Ok(())
    );

    // 1.000001 px and 1.2 px fail on the exact offending edge.
    let bad_left = PreviewEdgesPx {
        left: 293.999_999,
        ..expected_px
    };
    let errs = validate_preview_edges(expected_px, bad_left, D03_TOLERANCES).unwrap_err();
    assert!(errs.iter().any(|e| matches!(
        e,
        PreviewEdgeViolation::EdgeExceeded {
            edge: Edge::Left,
            ..
        }
    )));

    let bad_bottom = PreviewEdgesPx {
        bottom: 911.2,
        ..expected_px
    };
    let errs = validate_preview_edges(expected_px, bad_bottom, D03_TOLERANCES).unwrap_err();
    assert!(errs.iter().any(|e| matches!(
        e,
        PreviewEdgeViolation::EdgeExceeded {
            edge: Edge::Bottom,
            ..
        }
    )));

    // White-on-white containment: inner visible box passes; leaking 1.2 px outside fails.
    let inner_logo = PreviewEdgesPx {
        left: 420.0,
        top: 300.0,
        right: 520.0,
        bottom: 400.0,
    };
    assert_eq!(
        validate_preview_containment(expected_px, inner_logo, D03_TOLERANCES),
        Ok(())
    );
    let leak_right = PreviewEdgesPx {
        right: 806.2,
        ..expected_px
    };
    let errs = validate_preview_containment(expected_px, leak_right, D03_TOLERANCES).unwrap_err();
    assert!(errs.iter().any(|e| matches!(
        e,
        PreviewEdgeViolation::EdgeExceeded {
            edge: Edge::Right,
            ..
        }
    )));

    // Raster tolerance (1 px ≈ 1 mm at 25.4 DPI) NEVER relaxes vector tolerance (0.01 mm).
    let origin = Point { x: 60.0, y: 50.0 };
    let placement = base_placement(Insets::default());
    let cov = placement.cover().unwrap();
    let exp_art = page_rect(origin, cov.art());
    let expected_vec = ExpectedComposition {
        target_origin: origin,
        coverage: cov,
        horizontal: Align::Center,
        vertical: Align::Start,
        mold: Some(Rect::new(origin.x, origin.y, 580.0, 840.0)),
    };
    let drifted_vector = ObservedComposition {
        mold: Some(Rect::new(origin.x, origin.y, 580.02, 840.0)),
        base_art: exp_art,
        elements: Vec::new(),
    };
    // Preview edge is only 0.02 px off at 25.4 DPI (passes preview check)...
    assert_eq!(
        validate_preview_edges(
            expected_px,
            PreviewEdgesPx {
                right: expected_px.right + 0.02,
                ..expected_px
            },
            D03_TOLERANCES,
        ),
        Ok(())
    );
    // ...yet vector validation MUST still fail!
    assert!(
        validate_vector_composition(&expected_vec, &[], &drifted_vector, D03_TOLERANCES).is_err()
    );
}

#[test]
fn rejects_nan_infinity_inverted_and_invalid_tolerances() {
    let origin = Point { x: 60.0, y: 50.0 };
    let cov = base_placement(Insets::default()).cover().unwrap();
    let exp_art = page_rect(origin, cov.art());
    let expected = ExpectedComposition {
        target_origin: origin,
        coverage: cov,
        horizontal: Align::Center,
        vertical: Align::Start,
        mold: None,
    };

    let nan_art = ObservedComposition {
        mold: None,
        base_art: Rect::new(
            f64::NAN,
            exp_art.origin.y,
            exp_art.size.width,
            exp_art.size.height,
        ),
        elements: Vec::new(),
    };
    assert!(validate_vector_composition(&expected, &[], &nan_art, D03_TOLERANCES).is_err());

    let neg_size = ObservedComposition {
        mold: None,
        base_art: Rect::new(
            exp_art.origin.x,
            exp_art.origin.y,
            -10.0,
            exp_art.size.height,
        ),
        elements: Vec::new(),
    };
    assert!(validate_vector_composition(&expected, &[], &neg_size, D03_TOLERANCES).is_err());

    let bad_tol = GeometricTolerances {
        dimension_mm: -0.01,
        ..D03_TOLERANCES
    };
    let valid_obs = ObservedComposition {
        mold: None,
        base_art: exp_art,
        elements: Vec::new(),
    };
    assert!(validate_vector_composition(&expected, &[], &valid_obs, bad_tol).is_err());

    let nan_tol = GeometricTolerances {
        preview_edge_px: f64::NAN,
        ..D03_TOLERANCES
    };
    let valid_px = PreviewEdgesPx {
        left: 10.0,
        top: 20.0,
        right: 110.0,
        bottom: 220.0,
    };
    assert_eq!(
        validate_preview_edges(valid_px, valid_px, nan_tol),
        Err(vec![PreviewEdgeViolation::InvalidBounds])
    );

    let inverted_px = PreviewEdgesPx {
        left: 120.0,
        top: 20.0,
        right: 110.0,
        bottom: 220.0,
    };
    assert_eq!(
        validate_preview_edges(valid_px, inverted_px, D03_TOLERANCES),
        Err(vec![PreviewEdgeViolation::InvalidBounds])
    );

    let inf_px = PreviewEdgesPx {
        top: f64::INFINITY,
        ..valid_px
    };
    assert_eq!(
        validate_preview_edges(valid_px, inf_px, D03_TOLERANCES),
        Err(vec![PreviewEdgeViolation::InvalidBounds])
    );
}
