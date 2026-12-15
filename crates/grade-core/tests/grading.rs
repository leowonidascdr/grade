use grade_core::{art::*, bindings::*, geometry::*, grading::*, sizing::*};

fn setup() -> (Piece, SizeGroup, SizeKey) {
    let group = SizeGroup::new_standard(SizeGroupId::new("shirts"), "Unissex");
    let base = SizeKey {
        group: group.id.clone(),
        size: group.find_size_by_label("M").unwrap().id.clone(),
    };
    let mut art = Artwork::default();
    let id = art
        .add_piece("Frente", Origin::BaseGrading, Operation::Both)
        .unwrap();
    let mut p = art.piece(id).unwrap().clone();
    let s = EditorSession {
        state: SessionState::Connected,
        inspect: true,
        select: true,
        bounds: true,
        ..Default::default()
    };
    p.bindings
        .set_master(
            &s,
            MasterSource {
                reference: "file".into(),
                fingerprint: "a".into(),
            },
        )
        .unwrap();
    p.bindings
        .bind(
            &s,
            base.clone(),
            BindingRole::Mold,
            EditorObject {
                page_id: "p".into(),
                layer_id: "l".into(),
                object_id: "M".into(),
                dimensions: Size::new(500., 700.),
            },
        )
        .unwrap();
    p.start_grading(
        &group,
        &base.size,
        SizeMark {
            anchor: Point { x: 10., y: 2. },
            height_mm: 6.,
            suffix: "BL".into(),
        },
    )
    .unwrap();
    (p, group, base)
}
fn key(g: &SizeGroup, label: &str) -> SizeKey {
    SizeKey {
        group: g.id.clone(),
        size: g.find_size_by_label(label).unwrap().id.clone(),
    }
}

#[test]
fn proportional_generation_scales_paths_and_replaces_the_size_mark() {
    let (mut p, g, m) = setup();
    let large = key(&g, "G");
    p.grade_from(&g, &m.size, &large.size, Axis::Width, "Xmm + 2cm")
        .unwrap();
    assert_eq!(p.target(&large).unwrap(), Size::new(520., 728.));
    assert_eq!(p.target(&m).unwrap(), Size::new(500., 700.));
    let shape = p.graded_pattern(&g, &large.size).unwrap();
    assert_eq!(shape.label, "GBL");
    assert_eq!(shape.mark_height_mm, 6.);
    assert_eq!(shape.mark_position, Point { x: 10.4, y: 2.08 });
    assert_eq!(
        shape.transform(Point { x: 250., y: 350. }).unwrap(),
        Point { x: 260., y: 364. }
    );
    assert!(p.target(&key(&g, "GG")).is_err());
    p.bindings
        .reconcile(
            &EditorSession {
                state: SessionState::Connected,
                inspect: true,
                bounds: true,
                ..Default::default()
            },
            SourceObservation::Missing,
        )
        .unwrap();
    assert!(p.target(&large).is_err());
}
#[test]
fn expressions_are_per_size_and_bulk_changes_are_atomic() {
    let (mut p, g, m) = setup();
    let large = key(&g, "G");
    let small = key(&g, "P");
    p.grade_from(&g, &m.size, &large.size, Axis::Width, "+20mm")
        .unwrap();
    p.grade_from(&g, &m.size, &small.size, Axis::Width, "Xmm - 20")
        .unwrap();
    p.adjust_patterns(
        &g,
        Scope::Selected(&[large.size.clone(), m.size.clone()]),
        Axis::Width,
        "Xmm + 20%",
    )
    .unwrap();
    assert_eq!(p.target(&large).unwrap().width, 624.);
    assert_eq!(p.target(&m).unwrap().width, 600.);
    assert_eq!(p.target(&small).unwrap().width, 480.);
    let before = p.clone();
    for bad in ["Ymm / 0", "Ymm - 700mm", "Ymm * -1", "Xmm + 1", "abc"] {
        assert!(
            p.adjust_patterns(&g, Scope::Group, Axis::Height, bad)
                .is_err()
        );
        assert_eq!(p, before);
    }
    p.adjust_patterns(&g, Scope::Group, Axis::Height, "Ymm / 2")
        .unwrap();
    assert_eq!(p.target(&small).unwrap(), Size::new(240., 336.));
    assert_eq!(p.target(&large).unwrap().width, 312.);
}

#[test]
fn existing_molds_are_not_overwritten_and_groups_are_isolated() {
    let (mut p, g, m) = setup();
    let large = key(&g, "G");
    p.grade_from(&g, &m.size, &large.size, Axis::Width, "Xmm + 20mm")
        .unwrap();
    let before = p.clone();
    assert_eq!(
        p.grade_from(&g, &m.size, &large.size, Axis::Width, "+10"),
        Err(ArtError::ExistingPattern)
    );
    let other = SizeGroup::new_standard(SizeGroupId::new("other"), "Outro");
    assert!(
        p.adjust_patterns(&other, Scope::Group, Axis::Width, "+20")
            .is_err()
    );
    assert!(
        p.adjust_patterns(
            &g,
            Scope::Selected(&[m.size.clone(), SizeId::new("missing")]),
            Axis::Width,
            "+20"
        )
        .is_err()
    );
    assert_eq!(p, before);
    p.adjust_patterns(
        &g,
        Scope::Selected(std::slice::from_ref(&large.size)),
        Axis::Height,
        "Ymm + 10%",
    )
    .unwrap();
    assert!((p.target(&large).unwrap().width - 572.).abs() < 1e-8);
    assert_eq!(p.target(&m).unwrap().width, 500.);
}

#[test]
fn project_uses_the_generated_contour_and_print_label() {
    use grade_core::{catalog::Catalog, import::SpreadsheetWorkbook, project::ProjectDraft};
    let mut c = Catalog::empty();
    let section = c.create_section(None, "Uniformes").unwrap();
    let garment = c.create_garment(&section, "Camisa").unwrap();
    let g = &c.garment(&garment).unwrap().size_groups[0];
    let (m, large) = (key(g, "M"), key(g, "G"));
    let mut project = ProjectDraft::new("Teste").confirm().unwrap();
    let csv = SpreadsheetWorkbook::from_csv("1.csv", "Peça;Grupo;Tam\nCamisa;Padrão;G").unwrap();
    let rows = project
        .apply_import(&c, &csv, None)
        .unwrap()
        .imported_records;
    let art = project.artwork_mut(&garment).unwrap();
    let id = art
        .add_piece("Frente", Origin::BaseGrading, Operation::Adapt)
        .unwrap();
    let piece = art.piece_mut(id).unwrap();
    let session = EditorSession {
        state: SessionState::Connected,
        inspect: true,
        select: true,
        bounds: true,
        clip_to_mold: true,
    };
    let mold = EditorObject {
        page_id: "p".into(),
        layer_id: "l".into(),
        object_id: "M".into(),
        dimensions: Size::new(500., 700.),
    };
    piece
        .bindings
        .set_master(
            &session,
            MasterSource {
                reference: "file".into(),
                fingerprint: "a".into(),
            },
        )
        .unwrap();
    piece
        .bindings
        .bind(&session, m.clone(), BindingRole::Mold, mold.clone())
        .unwrap();
    piece
        .bindings
        .bind(
            &session,
            large.clone(),
            BindingRole::Background,
            EditorObject {
                object_id: "bg".into(),
                ..mold.clone()
            },
        )
        .unwrap();
    piece
        .start_grading(
            g,
            &m.size,
            SizeMark {
                anchor: Point { x: 3., y: 2. },
                height_mm: 6.,
                suffix: String::new(),
            },
        )
        .unwrap();
    piece
        .grade_from(g, &m.size, &large.size, Axis::Width, "+2cm")
        .unwrap();
    piece.layouts.insert(
        large,
        Layout {
            horizontal: Align::Center,
            vertical: Align::Start,
            offset: Point::default(),
            bleed: Insets::default(),
        },
    );
    let plan = project.prepare_piece(&c, &rows[0], id).unwrap();
    let clip = plan
        .clip(
            &session,
            &mold,
            &[
                Point::default(),
                Point { x: 500., y: 0. },
                Point { x: 500., y: 700. },
                Point { x: 0., y: 700. },
            ],
        )
        .unwrap();
    assert_eq!(clip.vertices()[2], Point { x: 520., y: 728. });
    let grade = plan.graded.unwrap();
    assert_eq!(grade.label, "G");
    assert!(clip.contains(grade.mark_position));
}

#[test]
fn label_needs_space_inside_the_mold_not_just_its_bounding_box() {
    let (p, g, m) = setup();
    let pattern = p.graded_pattern(&g, &m.size).unwrap();
    let bounds = Size::new(500., 700.);
    let mask = Placement {
        art: bounds,
        target: bounds,
        offset: Point::default(),
        bleed: Insets::default(),
        horizontal: Align::Center,
        vertical: Align::Center,
    }
    .cover()
    .unwrap()
    .clip(
        &[
            (0., 0.),
            (20., 0.),
            (20., 20.),
            (30., 20.),
            (30., 0.),
            (500., 0.),
            (500., 700.),
            (0., 700.),
        ]
        .map(|(x, y)| Point { x, y }),
    )
    .unwrap();
    assert!(pattern.mark_fits(&mask, 8.));
    assert!(!pattern.mark_fits(&mask, 40.));
    assert!(!pattern.mark_fits(&mask, f64::NAN));
}

#[test]
fn the_print_mark_can_be_corrected_without_changing_other_sizes() {
    let (mut p, g, m) = setup();
    let large = key(&g, "G");
    p.grade_from(&g, &m.size, &large.size, Axis::Width, "+2cm")
        .unwrap();
    let mut mark = SizeMark {
        anchor: Point { x: 12., y: 4. },
        height_mm: 5.,
        suffix: "".into(),
    };
    p.set_size_mark(&g, &large.size, mark.clone()).unwrap();
    mark.anchor.x = 900.;
    assert!(p.set_size_mark(&g, &large.size, mark).is_err());
    let corrected = p.graded_pattern(&g, &large.size).unwrap();
    assert_eq!(corrected.label, "G");
    assert_eq!(corrected.mark_position, Point { x: 12., y: 4. });
    assert_eq!(p.graded_pattern(&g, &m.size).unwrap().label, "MBL");
}
