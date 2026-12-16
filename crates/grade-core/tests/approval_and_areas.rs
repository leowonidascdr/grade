use grade_core::{
    approval::{
        AdaptationMode, ApprovalBook, ApprovalError, InvalidationReason, PieceApprovalStatus,
        PreviewEvidence, RenderedPieceState, TextDecisionEvidence,
    },
    areas::{
        Anchor, AreaError, AreaSet, ArrowDirection, AxisCalibration, FitMode,
        Placement as AreaPlacement, SmartArea, rect_in_unit,
    },
    art::{ArtError, Layout, Library, Operation, Origin, PieceId, SizeKey},
    bindings::{
        BindingRole, EditorObject, EditorSession, MasterSource, SessionState, SourceObservation,
    },
    catalog::{Catalog, GarmentId},
    elements::{
        ElementAlert, ElementRule, FixedSize, ObjectKind, OverflowPolicy, SceneObject,
        TextFitStatus, VariableField, VariableRule,
    },
    geometry::{Align, Insets, Point, Rect, Size},
    import::SpreadsheetWorkbook,
    preflight::{Blocker, TextReviewState},
    project::{Project, ProjectDraft, ProjectStage},
    records::RecordId,
    sizing::MeasurementUnit,
};

fn connected_session() -> EditorSession {
    EditorSession {
        state: SessionState::Connected,
        inspect: true,
        select: true,
        bounds: true,
        clip_to_mold: true,
    }
}

fn master(reference: &str, fp: &str) -> MasterSource {
    MasterSource {
        reference: reference.into(),
        fingerprint: fp.into(),
    }
}

fn editor_obj(id: &str, w: f64, h: f64) -> EditorObject {
    EditorObject {
        page_id: "1".into(),
        layer_id: "1".into(),
        object_id: id.into(),
        dimensions: Size::new(w, h),
    }
}

fn default_layout() -> Layout {
    Layout {
        bleed: Insets::default(),
        horizontal: Align::Center,
        vertical: Align::Start,
        offset: Point::default(),
    }
}

fn var_rule(field: VariableField, policy: OverflowPolicy, max_width_mm: f64) -> ElementRule {
    ElementRule::Variable(VariableRule {
        field,
        font_family: "Athletic".into(),
        height_mm: 50.0,
        min_height_mm: 30.0,
        tracking_mm: 0.0,
        min_tracking_mm: None,
        max_width_mm,
        align: Align::Start,
        uppercase: true,
        overflow_policy: policy,
        placement: None,
    })
}

fn scene_text(id: &str) -> SceneObject {
    SceneObject {
        id: id.into(),
        parent_id: None,
        kind: ObjectKind::Text,
        bounds: Rect::new(0.0, 0.0, 150.0, 50.0),
    }
}

struct MixedFixture {
    catalog: Catalog,
    project: Project,
    shirt: GarmentId,
    rows: Vec<RecordId>,
    keys: Vec<SizeKey>,
    front: PieceId,
    back: PieceId,
}

fn build_mixed_fixture() -> MixedFixture {
    let mut catalog = Catalog::empty();
    let sec = catalog.create_section(None, "Clube").unwrap();
    let shirt = catalog.create_garment(&sec, "Camisa").unwrap();
    let mut project = ProjectDraft::new("Temporada").confirm().unwrap();
    let csv = SpreadsheetWorkbook::from_csv(
        "lista.csv",
        concat!(
            "Peça;Grupo;Tam;Qtd;Nome;Nº\n",
            "Camisa;Padrão;M;2;João Silva;07\n",
            "Camisa;Padrão;G;1;Ana;19"
        ),
    )
    .unwrap();
    let rows = project
        .apply_import(&catalog, &csv, None)
        .unwrap()
        .imported_records;
    let keys: Vec<SizeKey> = project
        .records()
        .iter()
        .map(|r| SizeKey {
            group: r.group_id.clone().unwrap(),
            size: r.size_id.clone().unwrap(),
        })
        .collect();
    let session = connected_session();

    let art = project.artwork_mut(&shirt).unwrap();
    let front = art
        .add_piece("Frente", Origin::Rectangle, Operation::Adapt)
        .unwrap();
    let back = art
        .add_piece("Costas", Origin::ReadyMold, Operation::Both)
        .unwrap();

    // Configure Frente: Rectangle + Adapt + SmartArea "Brasão" anchored to "peito".
    {
        let p = art.piece_mut(front).unwrap();
        p.bindings
            .set_master(&session, master("frente.tdraw", "fp-front-1"))
            .unwrap();
        p.areas
            .set_anchor(
                "peito",
                Anchor::Relative(
                    Align::End,
                    Align::End,
                    Point {
                        x: -160.0,
                        y: -220.0,
                    },
                ),
            )
            .unwrap();
        let mut crest_area = SmartArea::new("Brasão", Rect::new(0.0, 0.0, 80.0, 80.0));
        crest_area.margin = Insets {
            left: 5.0,
            right: 5.0,
            top: 5.0,
            bottom: 5.0,
        };
        crest_area.placement = AreaPlacement::Anchored {
            anchor_id: "peito".into(),
            offset: Point::default(),
            align_x: Align::Center,
            align_y: Align::Center,
        };
        crest_area.vector_objects.push("crest".into());
        p.areas.add_area(crest_area).unwrap();

        for (key, target) in [
            (&keys[0], Size::new(580.0, 840.0)),
            (&keys[1], Size::new(620.0, 900.0)),
        ] {
            p.set_rectangle(key.clone(), target).unwrap();
            p.layouts.insert(key.clone(), default_layout());
            p.bindings
                .bind(
                    &session,
                    key.clone(),
                    BindingRole::Background,
                    editor_obj("bg-front", 500.0, 700.0),
                )
                .unwrap();
            p.bindings
                .bind(
                    &session,
                    key.clone(),
                    BindingRole::Element,
                    editor_obj("crest", 40.0, 20.0),
                )
                .unwrap();
        }
    }

    // Configure Costas: ReadyMold + Both (adaptation + Name WarnAndReview + Number Block).
    {
        let p = art.piece_mut(back).unwrap();
        p.bindings
            .set_master(&session, master("costas.tdraw", "fp-back-1"))
            .unwrap();
        p.elements
            .set_rule(
                "txt-name",
                var_rule(VariableField::Name, OverflowPolicy::WarnAndReview, 200.0),
            )
            .unwrap();
        p.elements
            .set_rule(
                "txt-num",
                var_rule(VariableField::Number, OverflowPolicy::Block, 200.0),
            )
            .unwrap();

        for (key, target) in [
            (&keys[0], Size::new(580.0, 840.0)),
            (&keys[1], Size::new(620.0, 900.0)),
        ] {
            p.layouts.insert(key.clone(), default_layout());
            p.bindings
                .bind(
                    &session,
                    key.clone(),
                    BindingRole::Mold,
                    editor_obj("mold-back", target.width, target.height),
                )
                .unwrap();
            p.bindings
                .bind(
                    &session,
                    key.clone(),
                    BindingRole::Background,
                    editor_obj("bg-back", 500.0, 700.0),
                )
                .unwrap();
        }
    }

    MixedFixture {
        catalog,
        project,
        shirt,
        rows,
        keys,
        front,
        back,
    }
}

fn front_evidence(f: &MixedFixture, row_idx: usize, master_fp: &str, tag: &str) -> PreviewEvidence {
    PreviewEvidence {
        project_id: f.project.id().clone(),
        record_id: f.rows[row_idx].clone(),
        piece_id: f.front,
        rendered_state: RenderedPieceState::capture(
            &f.project,
            &f.catalog,
            &f.rows[row_idx],
            f.front,
        )
        .unwrap(),
        adaptation: Some(AdaptationMode::Full {
            origin: Point { x: 60.0, y: 50.0 },
        }),
        master_sha256: master_fp.into(),
        composition_sha256: format!("comp-front-{row_idx}-{tag}"),
        preview_sha256: format!("png-front-{row_idx}-{tag}"),
        dpi: 96.0,
        text_decisions: Vec::new(),
    }
}

fn back_evidence(
    f: &MixedFixture,
    row_idx: usize,
    master_fp: &str,
    accept_warnings: bool,
    request_correction: bool,
    tag: &str,
) -> Result<PreviewEvidence, ApprovalError> {
    let plan = f
        .project
        .prepare_piece(&f.catalog, &f.rows[row_idx], f.back)
        .unwrap();
    let rendered_state =
        RenderedPieceState::capture(&f.project, &f.catalog, &f.rows[row_idx], f.back).unwrap();
    let measure = |_: &str, text: &str, h: f64, _: f64| Some(text.chars().count() as f64 * h * 0.5);
    let mut reviews = plan
        .review_text(&[scene_text("txt-name"), scene_text("txt-num")], measure)
        .unwrap()
        .unwrap();
    for review in &mut reviews {
        if review.state() == TextReviewState::Warning {
            if request_correction {
                review.request_correction();
            } else if accept_warnings {
                review.accept_preview().unwrap();
            }
        }
    }
    let text_decisions: Result<Vec<_>, _> = reviews
        .iter()
        .map(TextDecisionEvidence::from_review)
        .collect();
    Ok(PreviewEvidence {
        project_id: f.project.id().clone(),
        record_id: f.rows[row_idx].clone(),
        piece_id: f.back,
        rendered_state,
        adaptation: Some(AdaptationMode::ClipToMold),
        master_sha256: master_fp.into(),
        composition_sha256: format!("comp-back-{row_idx}-{tag}"),
        preview_sha256: format!("png-back-{row_idx}-{tag}"),
        dpi: 96.0,
        text_decisions: text_decisions?,
    })
}

#[test]
fn val01_and_val03_approval_binds_preview_and_text_decisions_and_refuses_unreviewed() {
    let f = build_mixed_fixture();
    let mut book = ApprovalBook::new();

    // Initial evaluation: clean local preflight, zero previews approved, never claims output/license verified.
    let initial = book.evaluate(&f.project, &f.catalog);
    assert!(initial.preflight.blockers.is_empty());
    assert!(!initial.editor_previews_complete);
    assert!(!initial.output_profile_verified);
    assert!(!initial.commercial_authorization_verified);
    assert_eq!(
        book.piece_status(&f.project, &f.catalog, &f.rows[0], f.front),
        PieceApprovalStatus::PendingPreview
    );

    // Reject unreviewed Warning text ("JOÃO SILVA" = 10 chars * 25 = 250 mm > 200 mm).
    assert!(matches!(
        back_evidence(&f, 0, "fp-back-1", false, false, "v1"),
        Err(ApprovalError::UnresolvedTextReview {
            state: TextReviewState::Warning,
            ..
        })
    ));
    // Reject CorrectionRequested text.
    assert!(matches!(
        back_evidence(&f, 0, "fp-back-1", false, true, "v1"),
        Err(ApprovalError::UnresolvedTextReview {
            state: TextReviewState::CorrectionRequested,
            ..
        })
    ));

    // Reject wrong project, bad DPI, empty hash, wrong master, missing text decisions, unexpected text decisions.
    let mut bad_project = front_evidence(&f, 0, "fp-front-1", "v1");
    bad_project.project_id = ProjectDraft::new("Outro").confirm().unwrap().id().clone();
    assert_eq!(
        book.approve_piece(&f.project, &f.catalog, bad_project),
        Err(ApprovalError::ProjectMismatch)
    );

    let mut bad_dpi = front_evidence(&f, 0, "fp-front-1", "v1");
    bad_dpi.dpi = f64::NAN;
    assert_eq!(
        book.approve_piece(&f.project, &f.catalog, bad_dpi),
        Err(ApprovalError::InvalidEvidence)
    );

    let mut bad_master = front_evidence(&f, 0, "wrong-master", "v1");
    bad_master.composition_sha256 = "comp".into();
    assert_eq!(
        book.approve_piece(&f.project, &f.catalog, bad_master),
        Err(ApprovalError::MasterMismatch)
    );

    let missing_texts = PreviewEvidence {
        project_id: f.project.id().clone(),
        record_id: f.rows[0].clone(),
        piece_id: f.back,
        rendered_state: RenderedPieceState::capture(&f.project, &f.catalog, &f.rows[0], f.back)
            .unwrap(),
        adaptation: Some(AdaptationMode::ClipToMold),
        master_sha256: "fp-back-1".into(),
        composition_sha256: "c".into(),
        preview_sha256: "p".into(),
        dpi: 96.0,
        text_decisions: Vec::new(),
    };
    assert!(matches!(
        book.approve_piece(&f.project, &f.catalog, missing_texts),
        Err(ApprovalError::MissingTextDecision { .. })
    ));

    // Approve Frente and Costas (after explicit preview acceptance on warning) for row 0.
    book.approve_piece(
        &f.project,
        &f.catalog,
        front_evidence(&f, 0, "fp-front-1", "v1"),
    )
    .unwrap();
    let back_ok = back_evidence(&f, 0, "fp-back-1", true, false, "v1").unwrap();
    book.approve_piece(&f.project, &f.catalog, back_ok).unwrap();

    let partial = book.evaluate(&f.project, &f.catalog);
    assert!(partial.units[0].all_pieces_approved);
    assert!(!partial.units[1].all_pieces_approved);
    assert!(!partial.editor_previews_complete);

    // Approve row 1 ("ANA" fits without warning -> NoReviewNeeded).
    book.approve_piece(
        &f.project,
        &f.catalog,
        front_evidence(&f, 1, "fp-front-1", "v1"),
    )
    .unwrap();
    let back_r1 = back_evidence(&f, 1, "fp-back-1", false, false, "v1").unwrap();
    book.approve_piece(&f.project, &f.catalog, back_r1).unwrap();

    let full = book.evaluate(&f.project, &f.catalog);
    assert!(full.editor_previews_complete);
    assert!(!full.output_profile_verified);
    assert!(!full.commercial_authorization_verified);
}

#[test]
fn val03_invalidation_is_exact_and_scoped_across_list_catalog_model_rules_and_bindings() {
    let mut f = build_mixed_fixture();
    let mut book = ApprovalBook::new();
    let session = connected_session();

    let approve_all =
        |f: &MixedFixture, book: &mut ApprovalBook, fp_f: &str, fp_b: &str, tag: &str| {
            for i in 0..2 {
                book.approve_piece(&f.project, &f.catalog, front_evidence(f, i, fp_f, tag))
                    .unwrap();
                let ev = back_evidence(f, i, fp_b, true, false, tag).unwrap();
                book.approve_piece(&f.project, &f.catalog, ev).unwrap();
            }
        };
    approve_all(&f, &mut book, "fp-front-1", "fp-back-1", "v1");
    assert!(
        book.evaluate(&f.project, &f.catalog)
            .editor_previews_complete
    );

    // 1. Edit record 0 number -> only record 0 invalidates; record 1 remains Approved.
    f.project
        .set_record_number(&f.rows[0], Some("10".into()))
        .unwrap();
    assert!(matches!(
        book.piece_status(&f.project, &f.catalog, &f.rows[0], f.back),
        PieceApprovalStatus::Invalidated { ref reasons }
            if reasons.contains(&InvalidationReason::RecordChanged)
    ));
    assert!(matches!(
        book.piece_status(&f.project, &f.catalog, &f.rows[1], f.back),
        PieceApprovalStatus::Approved { .. }
    ));
    assert!(matches!(
        book.piece_status(&f.project, &f.catalog, &f.rows[1], f.front),
        PieceApprovalStatus::Approved { .. }
    ));
    // Re-approve record 0.
    book.approve_piece(
        &f.project,
        &f.catalog,
        front_evidence(&f, 0, "fp-front-1", "v2"),
    )
    .unwrap();
    book.approve_piece(
        &f.project,
        &f.catalog,
        back_evidence(&f, 0, "fp-back-1", true, false, "v2").unwrap(),
    )
    .unwrap();

    // 2. Edit Catalog measurement for size M -> only row 0 (M) invalidates; row 1 (G) remains Approved.
    let width_dim = f
        .catalog
        .size_group(&f.shirt, &f.keys[0].group)
        .unwrap()
        .dimensions()[0]
        .id
        .clone();
    f.catalog
        .size_group_mut(&f.shirt, &f.keys[0].group)
        .unwrap()
        .set_physical_measurement(
            &f.keys[0].size,
            &width_dim,
            52.0,
            MeasurementUnit::Centimeters,
        )
        .unwrap();
    assert!(matches!(
        book.piece_status(&f.project, &f.catalog, &f.rows[0], f.front),
        PieceApprovalStatus::Invalidated { ref reasons }
            if reasons.contains(&InvalidationReason::CatalogSizeChanged)
    ));
    assert!(matches!(
        book.piece_status(&f.project, &f.catalog, &f.rows[1], f.front),
        PieceApprovalStatus::Approved { .. }
    ));
    book.approve_piece(
        &f.project,
        &f.catalog,
        front_evidence(&f, 0, "fp-front-1", "v3"),
    )
    .unwrap();
    book.approve_piece(
        &f.project,
        &f.catalog,
        back_evidence(&f, 0, "fp-back-1", true, false, "v3").unwrap(),
    )
    .unwrap();

    // 3. Edit Frente layout for size M only -> only (row 0, Frente) invalidates.
    f.project
        .artwork_mut(&f.shirt)
        .unwrap()
        .piece_mut(f.front)
        .unwrap()
        .layouts
        .get_mut(&f.keys[0])
        .unwrap()
        .bleed
        .left = 6.0;
    assert!(matches!(
        book.piece_status(&f.project, &f.catalog, &f.rows[0], f.front),
        PieceApprovalStatus::Invalidated { ref reasons }
            if reasons.contains(&InvalidationReason::LayoutChanged)
    ));
    assert!(matches!(
        book.piece_status(&f.project, &f.catalog, &f.rows[0], f.back),
        PieceApprovalStatus::Approved { .. }
    ));
    assert!(matches!(
        book.piece_status(&f.project, &f.catalog, &f.rows[1], f.front),
        PieceApprovalStatus::Approved { .. }
    ));
    book.approve_piece(
        &f.project,
        &f.catalog,
        front_evidence(&f, 0, "fp-front-1", "v4"),
    )
    .unwrap();

    // 4. Edit anchor on Frente -> triggers AreaNeedsReview blocker in local_preflight AND invalidates Frente only.
    f.project
        .artwork_mut(&f.shirt)
        .unwrap()
        .piece_mut(f.front)
        .unwrap()
        .areas
        .set_anchor(
            "peito",
            Anchor::Relative(
                Align::End,
                Align::End,
                Point {
                    x: -150.0,
                    y: -210.0,
                },
            ),
        )
        .unwrap();
    let preflight = f.project.local_preflight(&f.catalog);
    assert!(preflight.blockers.iter().any(|b| {
        matches!(b, Blocker::Piece(_, id, ArtError::AreaNeedsReview) if *id == f.front)
            && b.destination() == ProjectStage::SmartAreas
    }));
    assert!(matches!(
        book.piece_status(&f.project, &f.catalog, &f.rows[0], f.front),
        PieceApprovalStatus::Invalidated { ref reasons }
            if reasons.contains(&InvalidationReason::AreasChanged)
                && reasons.contains(&InvalidationReason::PreflightBlocked(ArtError::AreaNeedsReview))
    ));
    assert!(matches!(
        book.piece_status(&f.project, &f.catalog, &f.rows[0], f.back),
        PieceApprovalStatus::Approved { .. }
    ));
    // Marking area reviewed clears the preflight blocker, yet approval stays Invalidated until fresh preview!
    f.project
        .artwork_mut(&f.shirt)
        .unwrap()
        .piece_mut(f.front)
        .unwrap()
        .areas
        .mark_reviewed("Brasão")
        .unwrap();
    assert!(f.project.local_preflight(&f.catalog).blockers.is_empty());
    assert!(matches!(
        book.piece_status(&f.project, &f.catalog, &f.rows[0], f.front),
        PieceApprovalStatus::Invalidated { ref reasons }
            if reasons.contains(&InvalidationReason::AreasChanged)
    ));
    book.approve_piece(
        &f.project,
        &f.catalog,
        front_evidence(&f, 0, "fp-front-1", "v5"),
    )
    .unwrap();
    book.approve_piece(
        &f.project,
        &f.catalog,
        front_evidence(&f, 1, "fp-front-1", "v5"),
    )
    .unwrap();

    // 5. Acceptance M: Crest object removed from Frente master -> Frente invalidates, Costas stays Approved.
    f.project
        .artwork_mut(&f.shirt)
        .unwrap()
        .piece_mut(f.front)
        .unwrap()
        .bindings
        .reconcile(
            &session,
            SourceObservation::Present(
                master("frente.tdraw", "fp-front-2"),
                vec![editor_obj("bg-front", 500.0, 700.0)],
            ),
        )
        .unwrap();
    assert!(matches!(
        book.piece_status(&f.project, &f.catalog, &f.rows[0], f.front),
        PieceApprovalStatus::Invalidated { ref reasons }
            if reasons.contains(&InvalidationReason::MasterSourceChanged)
                && reasons.contains(&InvalidationReason::BindingChanged)
    ));
    assert!(matches!(
        book.piece_status(&f.project, &f.catalog, &f.rows[0], f.back),
        PieceApprovalStatus::Approved { .. }
    ));
    // Re-evaluating offline never restores approval; confirming master & rebinding still requires fresh preview!
    let front_piece = f
        .project
        .artwork_mut(&f.shirt)
        .unwrap()
        .piece_mut(f.front)
        .unwrap();
    front_piece
        .bindings
        .confirm_master_update(&session)
        .unwrap();
    let crest_binding_ids: Vec<_> = front_piece
        .bindings
        .all()
        .iter()
        .filter(|b| b.role == BindingRole::Element)
        .map(|b| b.id)
        .collect();
    for bid in crest_binding_ids {
        front_piece
            .bindings
            .rebind(&session, bid, Some(editor_obj("crest-v2", 40.0, 20.0)))
            .unwrap();
    }
    front_piece.areas.detach_object("Brasão", "crest").unwrap();
    front_piece
        .areas
        .attach_object("Brasão", "crest-v2")
        .unwrap();
    assert!(matches!(
        book.piece_status(&f.project, &f.catalog, &f.rows[0], f.front),
        PieceApprovalStatus::Invalidated { ref reasons }
            if reasons.contains(&InvalidationReason::MasterSourceChanged)
                && reasons.contains(&InvalidationReason::BindingChanged)
    ));
    // Approving with old master hash is rejected!
    assert_eq!(
        book.approve_piece(
            &f.project,
            &f.catalog,
            front_evidence(&f, 0, "fp-front-1", "stale")
        ),
        Err(ApprovalError::MasterMismatch)
    );
    // Approving with new master hash restores Approved.
    book.approve_piece(
        &f.project,
        &f.catalog,
        front_evidence(&f, 0, "fp-front-2", "v6"),
    )
    .unwrap();
    book.approve_piece(
        &f.project,
        &f.catalog,
        front_evidence(&f, 1, "fp-front-2", "v6"),
    )
    .unwrap();
    assert!(
        book.evaluate(&f.project, &f.catalog)
            .editor_previews_complete
    );

    // 6. apply_model invalidates all pieces (ModelRevisionChanged + MasterSourceChanged).
    let mut library = Library::default();
    let rev = library
        .save("Kit Oficial", f.project.artwork(&f.shirt).unwrap())
        .unwrap();
    f.project.apply_model(&f.shirt, &library, &rev).unwrap();
    let affected = book.affected_scope(&f.project, &f.catalog);
    assert_eq!(affected.len(), 4);
    assert!(affected.iter().all(|(_, _, reasons)| {
        reasons.contains(&InvalidationReason::ModelRevisionChanged)
            && reasons.contains(&InvalidationReason::MasterSourceChanged)
    }));
}

#[test]
fn are01_to_are04_smart_areas_nudge_units_axis_calibration_and_composition_plan() {
    // ARE-01: Arrow nudging (1 mm fine / 10 mm coarse) and unit conversion preserving physical mm.
    let mut set = AreaSet::default();
    let mut crest = SmartArea::new("Brasão", Rect::new(100.0, 500.0, 80.0, 80.0));
    crest.margin = Insets {
        left: 10.0,
        right: 10.0,
        top: 10.0,
        bottom: 10.0,
    };
    set.add_area(crest).unwrap();
    assert_eq!(
        set.nudge_area("Brasão", ArrowDirection::Right, false),
        Ok(Rect::new(101.0, 500.0, 80.0, 80.0))
    );
    assert_eq!(
        set.nudge_area("Brasão", ArrowDirection::Down, true),
        Ok(Rect::new(101.0, 490.0, 80.0, 80.0))
    );
    let cm_rect = set
        .set_area_rect_in_unit("Brasão", 12.5, 48.0, 8.0, 8.0, MeasurementUnit::Centimeters)
        .unwrap();
    assert_eq!(cm_rect, Rect::new(125.0, 480.0, 80.0, 80.0));
    assert_eq!(
        rect_in_unit(cm_rect, MeasurementUnit::Centimeters),
        (12.5, 48.0, 8.0, 8.0)
    );
    assert_eq!(
        rect_in_unit(cm_rect, MeasurementUnit::Millimeters),
        (125.0, 480.0, 80.0, 80.0)
    );
    // Cross-area duplicate object attachment must be rejected.
    set.attach_object("Brasão", "crest-obj").unwrap();
    set.add_area(SmartArea::new(
        "Patrocínio",
        Rect::new(200.0, 400.0, 120.0, 60.0),
    ))
    .unwrap();
    assert_eq!(
        set.attach_object("Patrocínio", "crest-obj"),
        Err(AreaError::DuplicateId)
    );

    // ARE-02: Per-axis calibrated preview grid round-trip and zoom invariance.
    let cal = AxisCalibration::new(940.0, Point { x: 60.0, y: 50.0 }, 3.7833, 3.7875).unwrap();
    let phys = Point { x: 420.0, y: 620.0 };
    let px = cal.piece_mm_to_screen_px(phys).unwrap();
    let back = cal.screen_px_to_piece_mm(px).unwrap();
    assert!((back.x - phys.x).abs() < 1e-9 && (back.y - phys.y).abs() < 1e-9);
    let zoomed = cal.zoom_at(2.5, px).unwrap();
    let back_zoomed = zoomed.screen_px_to_piece_mm(px).unwrap();
    assert!((back_zoomed.x - phys.x).abs() < 1e-9 && (back_zoomed.y - phys.y).abs() < 1e-9);
    assert_eq!(
        AxisCalibration::new(0.0, Point::default(), 1.0, 1.0),
        Err(AreaError::InvalidCalibration)
    );

    // ARE-04: PiecePlan::plan_composition resolves FitMode::Inside, Fill (with clip requirement),
    // Exact (fit and conflict), missing/raster alerts, and base-group splitting.
    let mut f = build_mixed_fixture();
    let objs = [
        SceneObject {
            id: "root-group".into(),
            parent_id: None,
            kind: ObjectKind::Group,
            bounds: Rect::new(0.0, 0.0, 500.0, 700.0),
        },
        SceneObject {
            id: "bg-front".into(),
            parent_id: Some("root-group".into()),
            kind: ObjectKind::Vector,
            bounds: Rect::new(0.0, 0.0, 500.0, 700.0),
        },
        SceneObject {
            id: "crest".into(),
            parent_id: Some("root-group".into()),
            kind: ObjectKind::Vector,
            bounds: Rect::new(10.0, 10.0, 40.0, 20.0),
        },
    ];
    let plan_m = f
        .project
        .prepare_piece(&f.catalog, &f.rows[0], f.front)
        .unwrap();
    let comp_m = plan_m.plan_composition(&objs).unwrap();
    assert!(comp_m.alerts.is_empty());
    assert!(comp_m.area_clips.is_empty());
    // root-group must split because its child "crest" is owned by SmartArea "Brasão"!
    assert!(
        !comp_m
            .transforms
            .iter()
            .any(|t| t.object_id == "root-group")
    );
    let crest_m = comp_m
        .transforms
        .iter()
        .find(|t| t.object_id == "crest")
        .unwrap();
    // Anchor peito on M (580x840) = (420, 620); area = (380, 580, 80, 80); usable = (385, 585, 70, 70).
    // 40x20 Inside 70x70 => 70x35 at (385, 602.5).
    assert!((crest_m.target_bounds.origin.x - 385.0).abs() < 1e-6);
    assert!((crest_m.target_bounds.origin.y - 602.5).abs() < 1e-6);
    assert!((crest_m.target_bounds.size.width - 70.0).abs() < 1e-6);
    assert!((crest_m.target_bounds.size.height - 35.0).abs() < 1e-6);

    // Size G (620x900) => anchor (460, 680); usable (425, 645, 70, 70) => 70x35 at (425, 662.5).
    let plan_g = f
        .project
        .prepare_piece(&f.catalog, &f.rows[1], f.front)
        .unwrap();
    let comp_g = plan_g.plan_composition(&objs).unwrap();
    let crest_g = comp_g
        .transforms
        .iter()
        .find(|t| t.object_id == "crest")
        .unwrap();
    assert!((crest_g.target_bounds.origin.x - 425.0).abs() < 1e-6);
    assert!((crest_g.target_bounds.origin.y - 662.5).abs() < 1e-6);

    // FitMode::Fill records explicit AreaClipRequirement.
    let mut fill_area = f
        .project
        .artwork(&f.shirt)
        .unwrap()
        .piece(f.front)
        .unwrap()
        .areas
        .area("Brasão")
        .unwrap()
        .clone();
    fill_area.fit = FitMode::Fill;
    f.project
        .artwork_mut(&f.shirt)
        .unwrap()
        .piece_mut(f.front)
        .unwrap()
        .areas
        .update_area(fill_area.clone())
        .unwrap();
    let comp_fill = f
        .project
        .prepare_piece(&f.catalog, &f.rows[0], f.front)
        .unwrap()
        .plan_composition(&objs)
        .unwrap();
    assert_eq!(comp_fill.area_clips.len(), 1);
    assert_eq!(comp_fill.area_clips[0].area_id, "Brasão");
    assert_eq!(comp_fill.area_clips[0].object_id, "crest");

    // FitMode::Exact exceeding usable area emits UsableAreaConflict (no transform).
    fill_area.fit = FitMode::Exact;
    f.project
        .artwork_mut(&f.shirt)
        .unwrap()
        .piece_mut(f.front)
        .unwrap()
        .areas
        .update_area(fill_area)
        .unwrap();
    let mut bg_only = objs[1].clone();
    bg_only.parent_id = None;
    let big_objs = [
        bg_only,
        SceneObject {
            id: "crest".into(),
            parent_id: None,
            kind: ObjectKind::Vector,
            bounds: Rect::new(0.0, 0.0, 90.0, 40.0),
        },
    ];
    let comp_exact_fail = f
        .project
        .prepare_piece(&f.catalog, &f.rows[0], f.front)
        .unwrap()
        .plan_composition(&big_objs)
        .unwrap();
    assert!(
        comp_exact_fail
            .alerts
            .contains(&ElementAlert::UsableAreaConflict {
                object_id: "crest".into(),
                anchor_id: "Brasão".into(),
            })
    );
    assert!(
        !comp_exact_fail
            .transforms
            .iter()
            .any(|t| t.object_id == "crest")
    );

    // Conflict when the same object also carries a non-BaseArt ElementRule.
    f.project
        .artwork_mut(&f.shirt)
        .unwrap()
        .piece_mut(f.front)
        .unwrap()
        .elements
        .set_rule(
            "crest",
            ElementRule::Protected {
                size: FixedSize::Original,
                placement: None,
            },
        )
        .unwrap();
    let comp_conflict = f
        .project
        .prepare_piece(&f.catalog, &f.rows[0], f.front)
        .unwrap()
        .plan_composition(&objs)
        .unwrap();
    assert!(
        comp_conflict
            .alerts
            .contains(&ElementAlert::NestedRuleConflict {
                ancestor_id: "Brasão".into(),
                object_id: "crest".into(),
            })
    );
}

#[test]
fn acceptance_o_mixed_front_rectangle_and_back_ready_mold_tracked_under_same_unit() {
    let f = build_mixed_fixture();
    let mut book = ApprovalBook::new();
    let preflight = f.project.local_preflight(&f.catalog);
    // Row 0 qty 2 + Row 1 qty 1 = 3 units, 2 pieces each = 6 physical pieces.
    assert_eq!(preflight.records, 2);
    assert_eq!(preflight.units, Ok(3));
    assert_eq!(preflight.physical_pieces, Ok(6));
    assert!(preflight.blockers.is_empty());

    // Approve Frente (Rectangle/Adapt/Full) for row 0; unit is still incomplete until Costas (ReadyMold/Both/ClipToMold) is approved.
    book.approve_piece(
        &f.project,
        &f.catalog,
        front_evidence(&f, 0, "fp-front-1", "o1"),
    )
    .unwrap();
    let u0 = book
        .unit_status(&f.project, &f.catalog, &f.rows[0])
        .unwrap();
    assert_eq!(u0.quantity, Some(2));
    assert_eq!(u0.pieces.len(), 2);
    assert_eq!(u0.pieces[0].origin, Origin::Rectangle);
    assert_eq!(u0.pieces[0].operation, Operation::Adapt);
    assert_eq!(u0.pieces[1].origin, Origin::ReadyMold);
    assert_eq!(u0.pieces[1].operation, Operation::Both);
    assert!(!u0.all_pieces_approved);

    // Cannot approve Adapt-only Frente with None adaptation or ReadyMold ClipToMold without mold.
    let mut wrong_adapt = front_evidence(&f, 0, "fp-front-1", "bad");
    wrong_adapt.adaptation = None;
    assert_eq!(
        book.approve_piece(&f.project, &f.catalog, wrong_adapt),
        Err(ApprovalError::AdaptationMismatch)
    );

    book.approve_piece(
        &f.project,
        &f.catalog,
        back_evidence(&f, 0, "fp-back-1", true, false, "o1").unwrap(),
    )
    .unwrap();
    let u0 = book
        .unit_status(&f.project, &f.catalog, &f.rows[0])
        .unwrap();
    assert!(u0.all_pieces_approved);
    assert!(!u0.has_invalidated_pieces);
    assert!(!u0.has_blockers);
}

#[test]
fn review_text_by_object_distinguishes_duplicate_style_text_objects() {
    let mut catalog = Catalog::empty();
    let sec = catalog.create_section(None, "Clube").unwrap();
    let shirt = catalog.create_garment(&sec, "Camisa").unwrap();
    let mut project = ProjectDraft::new("Teste").confirm().unwrap();
    let csv = SpreadsheetWorkbook::from_csv(
        "lista.csv",
        "Peça;Grupo;Tam;Qtd;Nome\nCamisa;Padrão;M;1;João",
    )
    .unwrap();
    let row = project
        .apply_import(&catalog, &csv, None)
        .unwrap()
        .imported_records
        .remove(0);
    let rec = project.record(&row).unwrap();
    let key = SizeKey {
        group: rec.group_id.clone().unwrap(),
        size: rec.size_id.clone().unwrap(),
    };
    let art = project.artwork_mut(&shirt).unwrap();
    let pid = art
        .add_piece("Costas", Origin::Rectangle, Operation::Personalize)
        .unwrap();
    let piece = art.piece_mut(pid).unwrap();
    piece.set_rectangle(key, Size::new(500.0, 700.0)).unwrap();
    let rule = var_rule(VariableField::Name, OverflowPolicy::WarnAndReview, 150.0);
    piece.elements.set_rule("chest_name", rule.clone()).unwrap();
    piece.elements.set_rule("sleeve_name", rule).unwrap();

    let plan = project.prepare_piece(&catalog, &row, pid).unwrap();
    let reviews = plan
        .review_text_by_object(
            &[scene_text("chest_name"), scene_text("sleeve_name")],
            |obj_id, _, _, _, _| match obj_id {
                "chest_name" => Some(120.0),
                "sleeve_name" => Some(180.0),
                _ => None,
            },
        )
        .unwrap()
        .unwrap();
    let chest = reviews
        .iter()
        .find(|r| r.text().object_id == "chest_name")
        .unwrap();
    let sleeve = reviews
        .iter()
        .find(|r| r.text().object_id == "sleeve_name")
        .unwrap();
    assert_eq!(chest.state(), TextReviewState::NoReviewNeeded);
    assert_eq!(sleeve.state(), TextReviewState::Warning);
}

#[test]
fn stale_preview_cross_project_isolation_blockers_and_size_override_scoping() {
    let mut f = build_mixed_fixture();
    let mut book = ApprovalBook::new();
    let session = connected_session();

    // 1. Evidence captured before a layout edit can never be approved afterwards.
    let ev_before_edit = front_evidence(&f, 0, "fp-front-1", "stale-check");
    f.project
        .artwork_mut(&f.shirt)
        .unwrap()
        .piece_mut(f.front)
        .unwrap()
        .layouts
        .get_mut(&f.keys[0])
        .unwrap()
        .bleed
        .top = 12.0;
    assert!(matches!(
        book.approve_piece(&f.project, &f.catalog, ev_before_edit),
        Err(ApprovalError::StalePreview { ref reasons })
            if reasons.contains(&InvalidationReason::LayoutChanged)
    ));

    book.approve_piece(
        &f.project,
        &f.catalog,
        front_evidence(&f, 0, "fp-front-1", "ok"),
    )
    .unwrap();
    book.approve_piece(
        &f.project,
        &f.catalog,
        back_evidence(&f, 0, "fp-back-1", true, false, "ok").unwrap(),
    )
    .unwrap();

    // 2. A size-G override must not invalidate the approved size M.
    f.project
        .artwork_mut(&f.shirt)
        .unwrap()
        .piece_mut(f.front)
        .unwrap()
        .areas
        .set_override(
            "Brasão",
            f.keys[1].clone(),
            Rect::new(400.0, 620.0, 80.0, 80.0),
        )
        .unwrap();
    assert!(matches!(
        book.piece_status(&f.project, &f.catalog, &f.rows[0], f.front),
        PieceApprovalStatus::Approved { .. }
    ));

    // 3. Another project reusing the same model and record ids never inherits approvals,
    //    and pruning it never deletes the first project's approvals.
    let mut library = Library::default();
    let rev = library
        .save("Shared", f.project.artwork(&f.shirt).unwrap())
        .unwrap();
    let mut project_b = ProjectDraft::new("Outro Clube").confirm().unwrap();
    let csv_b = SpreadsheetWorkbook::from_csv(
        "b.csv",
        "Peça;Grupo;Tam;Qtd;Nome;Nº\nCamisa;Padrão;M;2;João Silva;07",
    )
    .unwrap();
    let row_b = project_b
        .apply_import(&f.catalog, &csv_b, None)
        .unwrap()
        .imported_records
        .remove(0);
    project_b.apply_model(&f.shirt, &library, &rev).unwrap();
    project_b
        .artwork_mut(&f.shirt)
        .unwrap()
        .piece_mut(f.front)
        .unwrap()
        .bindings
        .reconcile(
            &session,
            SourceObservation::Present(
                master("frente.tdraw", "fp-front-1"),
                vec![
                    editor_obj("bg-front", 500.0, 700.0),
                    editor_obj("crest", 40.0, 20.0),
                ],
            ),
        )
        .unwrap();
    assert_eq!(
        book.piece_status(&project_b, &f.catalog, &row_b, f.front),
        PieceApprovalStatus::PendingPreview
    );
    assert!(
        !book
            .evaluate(&project_b, &f.catalog)
            .editor_previews_complete
    );
    assert_eq!(book.prune_invalidated(&project_b, &f.catalog), 0);
    assert!(matches!(
        book.piece_status(&f.project, &f.catalog, &f.rows[0], f.front),
        PieceApprovalStatus::Approved { .. }
    ));

    // 4. An approved piece that becomes preflight-blocked also blocks its unit.
    f.project
        .artwork_mut(&f.shirt)
        .unwrap()
        .piece_mut(f.front)
        .unwrap()
        .areas
        .set_anchor(
            "peito",
            Anchor::Relative(
                Align::End,
                Align::End,
                Point {
                    x: -140.0,
                    y: -200.0,
                },
            ),
        )
        .unwrap();
    let u0 = book
        .unit_status(&f.project, &f.catalog, &f.rows[0])
        .unwrap();
    assert!(u0.has_invalidated_pieces);
    assert!(u0.has_blockers);
    assert!(!u0.all_pieces_approved);
}

#[test]
fn text_decisions_enforce_exact_per_status_invariants() {
    let mut catalog = Catalog::empty();
    let sec = catalog.create_section(None, "Clube").unwrap();
    let shirt = catalog.create_garment(&sec, "Camisa").unwrap();
    let mut project = ProjectDraft::new("Texto").confirm().unwrap();
    let csv = SpreadsheetWorkbook::from_csv(
        "t.csv",
        "Peça;Grupo;Tam;Qtd;Nome;Nº\nCamisa;Padrão;M;1;João Silva;",
    )
    .unwrap();
    let row = project
        .apply_import(&catalog, &csv, None)
        .unwrap()
        .imported_records
        .remove(0);
    let key = SizeKey {
        group: project.record(&row).unwrap().group_id.clone().unwrap(),
        size: project.record(&row).unwrap().size_id.clone().unwrap(),
    };
    let session = connected_session();
    let art = project.artwork_mut(&shirt).unwrap();
    let pid = art
        .add_piece("Costas", Origin::Rectangle, Operation::Personalize)
        .unwrap();
    let piece = art.piece_mut(pid).unwrap();
    piece
        .bindings
        .set_master(&session, master("costas.tdraw", "fp-text"))
        .unwrap();
    piece.set_rectangle(key, Size::new(500.0, 700.0)).unwrap();
    piece
        .elements
        .set_rule(
            "name",
            var_rule(VariableField::Name, OverflowPolicy::FitWithinLimits, 200.0),
        )
        .unwrap();
    piece
        .elements
        .set_rule(
            "num",
            var_rule(VariableField::Number, OverflowPolicy::Block, 200.0),
        )
        .unwrap();

    let plan = project.prepare_piece(&catalog, &row, pid).unwrap();
    let measure = |_: &str, text: &str, h: f64, _: f64| Some(text.chars().count() as f64 * h * 0.5);
    let mut reviews = plan
        .review_text(&[scene_text("name"), scene_text("num")], measure)
        .unwrap()
        .unwrap();
    let find = |reviews: &Vec<_>, id: &str| -> usize {
        reviews
            .iter()
            .position(|r: &grade_core::preflight::TextReview<'_>| r.text().object_id == id)
            .unwrap()
    };
    let (name_i, num_i) = (find(&reviews, "name"), find(&reviews, "num"));
    assert_eq!(reviews[name_i].state(), TextReviewState::PreviewRequired);
    assert_eq!(reviews[num_i].text().status, TextFitStatus::EmptyField);

    let rendered_state = RenderedPieceState::capture(&project, &catalog, &row, pid).unwrap();
    let evidence = |decisions: Vec<TextDecisionEvidence>| PreviewEvidence {
        project_id: project.id().clone(),
        record_id: row.clone(),
        piece_id: pid,
        rendered_state: rendered_state.clone(),
        adaptation: None,
        master_sha256: "fp-text".into(),
        composition_sha256: "c1".into(),
        preview_sha256: "p1".into(),
        dpi: 96.0,
        text_decisions: decisions,
    };
    let forged = |status, approved, width| TextDecisionEvidence {
        object_id: "name".into(),
        record_id: row.clone(),
        piece_id: pid,
        content: "JOÃO SILVA".into(),
        status,
        preview_approved: approved,
        applied_height_mm: 50.0,
        applied_tracking_mm: 0.0,
        measured_width_mm: Some(width),
    };
    let num_decision = TextDecisionEvidence::from_review(&reviews[num_i]).unwrap();
    let mut book = ApprovalBook::new();

    // `Fits` claiming a width above the limit is forged.
    assert_eq!(
        book.approve_piece(
            &project,
            &catalog,
            evidence(vec![
                forged(TextFitStatus::Fits, false, 250.0),
                num_decision.clone()
            ])
        ),
        Err(ApprovalError::StaleTextDecision {
            object_id: "name".into()
        })
    );
    // `OverflowWarning` under a policy that never warns is forged.
    assert_eq!(
        book.approve_piece(
            &project,
            &catalog,
            evidence(vec![
                forged(TextFitStatus::OverflowWarning, true, 250.0),
                num_decision.clone()
            ])
        ),
        Err(ApprovalError::StaleTextDecision {
            object_id: "name".into()
        })
    );

    // The adjusted text and the empty optional field are approved only after explicit acceptance.
    reviews[name_i].accept_preview().unwrap();
    let valid: Vec<_> = reviews
        .iter()
        .map(|r| TextDecisionEvidence::from_review(r).unwrap())
        .collect();
    book.approve_piece(&project, &catalog, evidence(valid))
        .unwrap();
    assert!(matches!(
        book.piece_status(&project, &catalog, &row, pid),
        PieceApprovalStatus::Approved { .. }
    ));
}

#[test]
fn area_edit_guards_and_composition_never_double_transform_or_shrink_background() {
    let mut f = build_mixed_fixture();
    let front = f.front;
    let objs = [
        SceneObject {
            id: "root-group".into(),
            parent_id: None,
            kind: ObjectKind::Group,
            bounds: Rect::new(0.0, 0.0, 500.0, 700.0),
        },
        SceneObject {
            id: "bg-front".into(),
            parent_id: Some("root-group".into()),
            kind: ObjectKind::Vector,
            bounds: Rect::new(0.0, 0.0, 500.0, 700.0),
        },
        SceneObject {
            id: "crest".into(),
            parent_id: Some("root-group".into()),
            kind: ObjectKind::Vector,
            bounds: Rect::new(10.0, 10.0, 40.0, 20.0),
        },
    ];

    // Unit overflow is explicit; anchored areas reject absolute origin edits but accept size edits.
    {
        let areas = &mut f
            .project
            .artwork_mut(&f.shirt)
            .unwrap()
            .piece_mut(front)
            .unwrap()
            .areas;
        assert_eq!(
            areas.set_area_rect_in_unit(
                "Brasão",
                0.0,
                0.0,
                f64::MAX,
                10.0,
                MeasurementUnit::Centimeters
            ),
            Err(AreaError::NumericOverflow)
        );
        assert_eq!(
            areas.set_area_rect_in_unit(
                "Brasão",
                20.0,
                50.0,
                8.0,
                8.0,
                MeasurementUnit::Centimeters
            ),
            Err(AreaError::MissingReference)
        );
        assert_eq!(
            areas.set_area_rect_in_unit("Brasão", 0.0, 0.0, 9.0, 9.0, MeasurementUnit::Centimeters),
            Ok(Rect::new(0.0, 0.0, 90.0, 90.0))
        );
    }

    // A SmartArea-owned child inside a protected group is a conflict, never a second transform.
    f.project
        .artwork_mut(&f.shirt)
        .unwrap()
        .piece_mut(front)
        .unwrap()
        .elements
        .set_rule(
            "root-group",
            ElementRule::Protected {
                size: FixedSize::Original,
                placement: None,
            },
        )
        .unwrap();
    let nested = f
        .project
        .prepare_piece(&f.catalog, &f.rows[0], front)
        .unwrap()
        .plan_composition(&objs)
        .unwrap();
    assert!(nested.alerts.contains(&ElementAlert::NestedRuleConflict {
        ancestor_id: "root-group".into(),
        object_id: "crest".into(),
    }));
    assert!(
        nested
            .transforms
            .iter()
            .any(|t| t.object_id == "root-group")
    );
    assert!(!nested.transforms.iter().any(|t| t.object_id == "crest"));

    // Attaching the background to a SmartArea is a conflict, never a silent shrink.
    {
        let piece = f
            .project
            .artwork_mut(&f.shirt)
            .unwrap()
            .piece_mut(front)
            .unwrap();
        piece.elements.remove_rule("root-group");
        piece.areas.attach_object("Brasão", "bg-front").unwrap();
    }
    let bg = f
        .project
        .prepare_piece(&f.catalog, &f.rows[0], front)
        .unwrap()
        .plan_composition(&objs)
        .unwrap();
    assert!(bg.alerts.contains(&ElementAlert::NestedRuleConflict {
        ancestor_id: "Brasão".into(),
        object_id: "bg-front".into(),
    }));
}
