use grade_core::{
    art::*, catalog::Catalog, geometry::*, import::SpreadsheetWorkbook, project::ProjectDraft,
};

#[test]
fn pieces_are_scoped_and_revisions_are_snapshots() {
    let mut catalog = Catalog::empty();
    let section = catalog.create_section(None, "Clube").unwrap();
    let shirt = catalog.create_garment(&section, "Camisa").unwrap();
    let shorts = catalog.create_garment(&section, "Calção").unwrap();
    let mut p = ProjectDraft::new("Uniforme").confirm().unwrap();
    assert!(p.artwork_mut(&shirt).is_err());
    p.add_garment(&catalog, &shirt).unwrap();
    p.add_garment(&catalog, &shorts).unwrap();
    let front = p
        .artwork_mut(&shirt)
        .unwrap()
        .add_piece("Frente", Origin::Rectangle, Operation::Adapt)
        .unwrap();
    assert_eq!(
        p.artwork_mut(&shirt).unwrap().add_piece(
            " FRENTE ",
            Origin::ReadyMold,
            Operation::Personalize
        ),
        Err(ArtError::DuplicatePiece)
    );
    p.artwork_mut(&shorts)
        .unwrap()
        .add_piece("Frente", Origin::ReadyMold, Operation::Personalize)
        .unwrap();
    let mut library = Library::default();
    let v1 = library
        .save("Clássico", p.artwork(&shirt).unwrap())
        .unwrap();
    p.artwork_mut(&shirt)
        .unwrap()
        .piece_mut(front)
        .unwrap()
        .operation = Operation::Both;
    let v2 = library
        .save("Clássico", p.artwork(&shirt).unwrap())
        .unwrap();
    assert_ne!(v1, v2);
    assert_eq!(library.search("class").count(), 2);
    let mut other = ProjectDraft::new("Outro").confirm().unwrap();
    other.add_garment(&catalog, &shirt).unwrap();
    other.apply_model(&shirt, &library, &v1).unwrap();
    assert_eq!(other.artwork(&shirt).unwrap().revision(), Some(&v1));
    assert_eq!(
        other
            .artwork(&shirt)
            .unwrap()
            .piece(front)
            .unwrap()
            .operation,
        Operation::Adapt
    );
    assert_eq!(
        p.artwork(&shirt).unwrap().piece(front).unwrap().operation,
        Operation::Both
    );
    assert_eq!(
        p.artwork(&shorts).unwrap().pieces()[0].origin,
        Origin::ReadyMold
    );
}
#[test]
fn demand_retains_group_and_requires_a_target_for_each_size() {
    let mut catalog = Catalog::empty();
    let section = catalog.create_section(None, "Clube").unwrap();
    let shirt = catalog.create_garment(&section, "Camisa").unwrap();
    let mut p = ProjectDraft::new("Uniforme").confirm().unwrap();
    let csv = SpreadsheetWorkbook::from_csv(
        "f.csv",
        "Peça;Grupo;Tam;Qtd\nCamisa;Padrão;M;2\nCamisa;Padrão;G;1",
    )
    .unwrap();
    p.apply_import(&catalog, &csv, None).unwrap();
    let demand = p.piece_demand(&catalog, &shirt).unwrap();
    assert_eq!(demand.len(), 2);
    let key = SizeKey::from_demand(&demand[0]).unwrap();
    let other = SizeKey::from_demand(&demand[1]).unwrap();
    let art = p.artwork_mut(&shirt).unwrap();
    let id = art
        .add_piece("Frente", Origin::Rectangle, Operation::Adapt)
        .unwrap();
    let piece = art.piece_mut(id).unwrap();
    let layout = Layout {
        bleed: Insets::default(),
        horizontal: Align::Center,
        vertical: Align::Start,
        offset: Point::default(),
    };
    piece
        .set_rectangle(key.clone(), Size::new(580., 840.))
        .unwrap();
    assert_eq!(
        piece
            .coverage(&key, Size::new(500., 700.), layout)
            .unwrap()
            .scale(),
        1.2
    );
    assert_eq!(
        piece.coverage(&other, Size::new(500., 700.), layout),
        Err(ArtError::MissingRectangle)
    );
    piece.origin = Origin::BaseGrading;
    assert_eq!(
        piece.coverage(&key, Size::new(500., 700.), layout),
        Err(ArtError::GradingUnavailable)
    );
    piece.origin = Origin::ReadyMold;
    assert_eq!(
        piece.coverage(&key, Size::new(500., 700.), layout),
        Err(ArtError::MissingMold)
    );
}

#[test]
fn preparation_preserves_personalization_and_respects_the_operation() {
    let mut catalog = Catalog::empty();
    let section = catalog.create_section(None, "Clube").unwrap();
    let shirt = catalog.create_garment(&section, "Camisa").unwrap();
    let mut p = ProjectDraft::new("Uniforme").confirm().unwrap();
    let csv = SpreadsheetWorkbook::from_csv(
        "f.csv",
        "Peça;Grupo;Tam;Qtd;Nome;Nº\nCamisa;Padrão;M;2;João;07\nCamisa;Padrão;XX;1;Pedro;08",
    )
    .unwrap();
    let rows = p
        .apply_import(&catalog, &csv, None)
        .unwrap()
        .imported_records;
    let key = SizeKey::from_demand(&p.piece_demand(&catalog, &shirt).unwrap()[0]).unwrap();
    let art = p.artwork_mut(&shirt).unwrap();
    let front = art
        .add_piece("Frente", Origin::Rectangle, Operation::Personalize)
        .unwrap();
    art.piece_mut(front)
        .unwrap()
        .set_rectangle(key, Size::new(400., 600.))
        .unwrap();
    let plan = p.prepare_piece(&catalog, &rows[0], front).unwrap();
    assert_eq!(plan.quantity.get(), 2);
    assert_eq!(plan.variables.unwrap().number.as_deref(), Some("07"));
    assert_eq!(plan.variables.unwrap().name.as_deref(), Some("João"));
    assert!(plan.coverage.is_none());
    assert_eq!(
        p.prepare_piece(&catalog, &rows[1], front).unwrap_err(),
        ArtError::PendingRecord
    );
    p.artwork_mut(&shirt)
        .unwrap()
        .piece_mut(front)
        .unwrap()
        .operation = Operation::Both;
    assert!(p.prepare_piece(&catalog, &rows[0], front).is_err());
}

#[test]
fn bound_ready_mold_requires_fresh_source_and_clip_capability() {
    use grade_core::bindings::*;
    let mut catalog = Catalog::empty();
    let section = catalog.create_section(None, "Clube").unwrap();
    let shirt = catalog.create_garment(&section, "Camisa").unwrap();
    let mut p = ProjectDraft::new("Uniforme").confirm().unwrap();
    let csv = SpreadsheetWorkbook::from_csv("f.csv", "Peça;Grupo;Tam\nCamisa;Padrão;M").unwrap();
    let rows = p
        .apply_import(&catalog, &csv, None)
        .unwrap()
        .imported_records;
    let key = SizeKey::from_demand(&p.piece_demand(&catalog, &shirt).unwrap()[0]).unwrap();
    let art = p.artwork_mut(&shirt).unwrap();
    let id = art
        .add_piece("Costas", Origin::ReadyMold, Operation::Adapt)
        .unwrap();
    let piece = art.piece_mut(id).unwrap();
    let session = EditorSession {
        state: SessionState::Connected,
        inspect: true,
        select: true,
        bounds: true,
        clip_to_mold: true,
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
    let obj = |id: &str, dimensions| EditorObject {
        page_id: "p".into(),
        layer_id: "l".into(),
        object_id: id.into(),
        dimensions,
    };
    let mold = obj("m", Size::new(580., 840.));
    let bg = obj("bg", Size::new(500., 700.));
    for (role, object) in [
        (BindingRole::Mold, mold.clone()),
        (BindingRole::Background, bg.clone()),
    ] {
        piece
            .bindings
            .bind(&session, key.clone(), role, object)
            .unwrap();
    }
    piece.layouts.insert(
        key.clone(),
        Layout {
            bleed: Insets::default(),
            horizontal: Align::Center,
            vertical: Align::Start,
            offset: Point::default(),
        },
    );
    use grade_core::{
        areas::{Anchor, Placement as AreaPlacement, SmartArea},
        elements::*,
    };
    piece
        .areas
        .set_anchor(
            "collar",
            Anchor::Relative(Align::Center, Align::End, Point { x: 0., y: -20. }),
        )
        .unwrap();
    let mut area = SmartArea::new("crest", Rect::new(0., 0., 100., 100.));
    area.placement = AreaPlacement::Anchored {
        anchor_id: "collar".into(),
        offset: Point { x: -100., y: -50. },
        align_x: Align::Center,
        align_y: Align::End,
    };
    piece.areas.add_area(area).unwrap();
    piece
        .elements
        .set_rule(
            "logo",
            ElementRule::Protected {
                size: FixedSize::WidthMm(80.),
                placement: Some(PlacementRule {
                    anchor_id: "crest".into(),
                    align_x: Align::Center,
                    align_y: Align::Center,
                    offset: Point::default(),
                    insets: Insets::default(),
                }),
            },
        )
        .unwrap();
    let logo = SceneObject {
        id: "logo".into(),
        kind: ObjectKind::Vector,
        parent_id: None,
        bounds: Rect::new(10., 10., 40., 20.),
    };
    let plan = p.prepare_piece(&catalog, &rows[0], id).unwrap();
    let ctx = plan.transform_context().unwrap();
    let transforms = plan.piece.elements.plan_transforms(&[logo], &ctx).unwrap();
    assert_eq!(
        transforms.transforms[0].target_bounds,
        Rect::new(150., 700., 80., 40.)
    );
    assert_eq!(ctx.global.scale, 1.2);
    assert!(plan.variables.is_none());
    assert!(
        plan.review_text(&[], |_, _, _, _| panic!("unexpected measurement"))
            .unwrap()
            .is_none()
    );
    assert_eq!(plan.coverage.unwrap().scale(), 1.2);
    let path = [
        Point::default(),
        Point { x: 580., y: 0. },
        Point { x: 290., y: 840. },
    ];
    assert!(plan.clip(&EditorSession::default(), &mold, &path).is_err());
    assert!(plan.clip(&session, &bg, &path).is_err());
    assert!(plan.clip(&session, &mold, &path).is_ok());
    let mut library = Library::default();
    let rev = library.save("Kit", p.artwork(&shirt).unwrap()).unwrap();
    p.apply_model(&shirt, &library, &rev).unwrap();
    assert!(p.prepare_piece(&catalog, &rows[0], id).is_err());
    let observation = SourceObservation::Present(
        MasterSource {
            reference: "file".into(),
            fingerprint: "a".into(),
        },
        vec![mold, bg],
    );
    p.artwork_mut(&shirt)
        .unwrap()
        .piece_mut(id)
        .unwrap()
        .bindings
        .reconcile(&session, observation)
        .unwrap();
    assert!(p.prepare_piece(&catalog, &rows[0], id).is_ok());
}
