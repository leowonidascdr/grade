use std::collections::BTreeSet;

use grade_core::{
    approval::{
        AdaptationMode, ApprovalBook, ApprovalBookSnapshot, ApprovalError, InvalidationReason,
        PieceApprovalStatus, PreviewEvidence, RenderedPieceState, TextDecisionEvidence,
    },
    areas::{Anchor, FitMode, Placement as AreaPlacement, SmartArea},
    art::{ArtError, Layout, Library, Operation, Origin, PieceId, Revision, SizeKey},
    bindings::{
        BindingError, BindingRole, BindingStatus, EditorObject, EditorSession, MasterRelinkOutcome,
        MasterSource, MasterStatus, SessionState, SourceObservation,
    },
    catalog::{Catalog, GarmentId},
    elements::{
        ElementRule, ObjectKind, OverflowPolicy, SceneObject, TextFitStatus, VariableField,
        VariableRule,
    },
    fidelity::{
        ColorModel, DocumentFidelityProfile, FidelityContext, FidelityReport, FidelityStatus,
        IccColorSpace, IccProfileInfo, evaluate_preview_fidelity,
    },
    geometry::{Align, Coverage, CoverageSnapshot, GeometryError, Insets, Point, Rect, Size},
    grading::{Axis, SizeMark},
    import::SpreadsheetWorkbook,
    preflight::TextReviewState,
    project::{EditorPreference, Project, ProjectDraft, ProjectError, ProjectId},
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
        bleed: Insets {
            left: 5.0,
            right: 5.0,
            top: 5.0,
            bottom: 5.0,
        },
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

struct PersistenceFixture {
    catalog: Catalog,
    project: Project,
    shirt: GarmentId,
    shorts: GarmentId,
    rows: Vec<RecordId>,
    keys: Vec<SizeKey>,
    front: PieceId,
    back: PieceId,
    graded_sleeve: PieceId,
    applied_revision: Revision,
}

fn build_fixture() -> PersistenceFixture {
    let mut catalog = Catalog::empty();
    let sec = catalog.create_section(None, "Esportiva").unwrap();
    let shirt = catalog.create_garment(&sec, "Camisa").unwrap();
    let shorts = catalog.create_garment(&sec, "Calção").unwrap();

    // Ensure shirt default group has width + height measurements for BaseGrading too.
    let shirt_group_id = catalog.garment(&shirt).unwrap().size_groups[0].id.clone();
    {
        let grp = catalog.size_group_mut(&shirt, &shirt_group_id).unwrap();
        let w_dim = grp.dimensions()[0].id.clone();
        let h_dim = grp.dimensions()[1].id.clone();
        let m_id = grp.find_size_by_label("M").unwrap().id.clone();
        let g_id = grp.find_size_by_label("G").unwrap().id.clone();
        grp.set_physical_measurement(&m_id, &w_dim, 58.0, MeasurementUnit::Centimeters)
            .unwrap();
        grp.set_physical_measurement(&m_id, &h_dim, 84.0, MeasurementUnit::Centimeters)
            .unwrap();
        grp.set_physical_measurement(&g_id, &w_dim, 62.0, MeasurementUnit::Centimeters)
            .unwrap();
        grp.set_physical_measurement(&g_id, &h_dim, 90.0, MeasurementUnit::Centimeters)
            .unwrap();
    }

    let mut draft = ProjectDraft::new("Clube Atlético 2026");
    draft.set_client_reference(Some("PED-2026-042"));
    draft.set_description(Some("Uniforme principal e goleiro"));
    draft.set_editor_preference(Some(EditorPreference::TraceDraw));
    draft.toggle_garment(&catalog, &shirt).unwrap();
    draft.toggle_garment(&catalog, &shorts).unwrap();
    let mut project = draft.confirm().unwrap();

    let titular = project.add_variation(&shirt, "Titular").unwrap();
    let _goleiro = project.add_variation(&shirt, "Goleiro").unwrap();

    let csv = SpreadsheetWorkbook::from_csv(
        "lista.csv",
        concat!(
            "Peça;Grupo;Tam;Qtd;Nome;Nº\n",
            "Camisa;Padrão;M;2;João Silva;07\n",
            "Camisa;Padrão;G;1;Ana;001"
        ),
    )
    .unwrap();
    let rows = project
        .apply_import(&catalog, &csv, None)
        .unwrap()
        .imported_records;
    project
        .set_record_variation(&rows[0], Some(&titular))
        .unwrap();

    let keys: Vec<SizeKey> = project
        .records()
        .iter()
        .map(|r| SizeKey {
            group: r.group_id.clone().unwrap(),
            size: r.size_id.clone().unwrap(),
        })
        .collect();
    let session = connected_session();

    let (front, back, graded_sleeve) = {
        let art = project.artwork_mut(&shirt).unwrap();
        let front = art
            .add_piece("Frente", Origin::Rectangle, Operation::Adapt)
            .unwrap();
        let back = art
            .add_piece("Costas", Origin::ReadyMold, Operation::Both)
            .unwrap();
        let graded_sleeve = art
            .add_piece("Manga", Origin::BaseGrading, Operation::Adapt)
            .unwrap();

        {
            let p = art.piece_mut(front).unwrap();
            p.bindings
                .set_master(&session, master("/artes/clube/frente.tdraw", "sha-front-1"))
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
            let mut crest = SmartArea::new("Brasão", Rect::new(0.0, 0.0, 80.0, 80.0));
            crest.fit = FitMode::Inside;
            crest.placement = AreaPlacement::Anchored {
                anchor_id: "peito".into(),
                offset: Point::default(),
                align_x: Align::Center,
                align_y: Align::Center,
            };
            crest.vector_objects.push("crest".into());
            p.areas.add_area(crest).unwrap();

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

        {
            let p = art.piece_mut(back).unwrap();
            p.bindings
                .set_master(&session, master("/artes/clube/costas.tdraw", "sha-back-1"))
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

        {
            let p = art.piece_mut(graded_sleeve).unwrap();
            p.bindings
                .set_master(&session, master("/artes/clube/manga.tdraw", "sha-sleeve-1"))
                .unwrap();
            p.bindings
                .bind(
                    &session,
                    keys[0].clone(),
                    BindingRole::Mold,
                    editor_obj("mold-sleeve-m", 580.0, 840.0),
                )
                .unwrap();
            for key in &keys {
                p.layouts.insert(key.clone(), default_layout());
                p.bindings
                    .bind(
                        &session,
                        key.clone(),
                        BindingRole::Background,
                        editor_obj("bg-sleeve", 500.0, 700.0),
                    )
                    .unwrap();
            }
        }

        (front, back, graded_sleeve)
    };

    // Grade sleeve from M to G using catalog group dimensions.
    {
        let group = catalog.size_group(&shirt, &shirt_group_id).unwrap();
        let sleeve = project
            .artwork_mut(&shirt)
            .unwrap()
            .piece_mut(graded_sleeve)
            .unwrap();
        sleeve
            .start_grading(
                group,
                &keys[0].size,
                SizeMark {
                    anchor: Point { x: 20.0, y: 20.0 },
                    height_mm: 12.0,
                    suffix: String::new(),
                },
            )
            .unwrap();
        sleeve
            .grade_from(group, &keys[0].size, &keys[1].size, Axis::Width, "+40")
            .unwrap();
    }

    // Save a library revision and apply it, then reconcile all pieces back to Valid.
    let mut library = Library::default();
    let applied_revision = library
        .save("Kit Oficial", project.artwork(&shirt).unwrap())
        .unwrap();
    project
        .apply_model(&shirt, &library, &applied_revision)
        .unwrap();
    {
        let art = project.artwork_mut(&shirt).unwrap();
        art.piece_mut(front)
            .unwrap()
            .bindings
            .reconcile(
                &session,
                SourceObservation::Present(
                    master("/artes/clube/frente.tdraw", "sha-front-1"),
                    vec![
                        editor_obj("bg-front", 500.0, 700.0),
                        editor_obj("crest", 40.0, 20.0),
                    ],
                ),
            )
            .unwrap();
        art.piece_mut(back)
            .unwrap()
            .bindings
            .reconcile(
                &session,
                SourceObservation::Present(
                    master("/artes/clube/costas.tdraw", "sha-back-1"),
                    vec![
                        editor_obj("mold-back", 580.0, 840.0),
                        editor_obj("bg-back", 500.0, 700.0),
                    ],
                ),
            )
            .unwrap();
        // Rebind row 1 mold back to 620x900 since both sizes shared object_id "mold-back".
        let g_mold_id = art
            .piece(back)
            .unwrap()
            .bindings
            .all()
            .iter()
            .find(|b| b.size == keys[1] && b.role == BindingRole::Mold)
            .unwrap()
            .id;
        art.piece_mut(back)
            .unwrap()
            .bindings
            .rebind(
                &session,
                g_mold_id,
                Some(editor_obj("mold-back", 620.0, 900.0)),
            )
            .unwrap();
        art.piece_mut(graded_sleeve)
            .unwrap()
            .bindings
            .reconcile(
                &session,
                SourceObservation::Present(
                    master("/artes/clube/manga.tdraw", "sha-sleeve-1"),
                    vec![
                        editor_obj("mold-sleeve-m", 580.0, 840.0),
                        editor_obj("bg-sleeve", 500.0, 700.0),
                    ],
                ),
            )
            .unwrap();
    }

    PersistenceFixture {
        catalog,
        project,
        shirt,
        shorts,
        rows,
        keys,
        front,
        back,
        graded_sleeve,
        applied_revision,
    }
}

fn front_evidence(f: &PersistenceFixture, row_idx: usize, fp: &str) -> PreviewEvidence {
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
            origin: Point { x: 10.0, y: 15.0 },
        }),
        master_sha256: fp.into(),
        composition_sha256: format!("comp-front-{row_idx}"),
        preview_sha256: format!("prev-front-{row_idx}"),
        dpi: 96.0,
        text_decisions: Vec::new(),
    }
}

fn sleeve_evidence(f: &PersistenceFixture, row_idx: usize, fp: &str) -> PreviewEvidence {
    PreviewEvidence {
        project_id: f.project.id().clone(),
        record_id: f.rows[row_idx].clone(),
        piece_id: f.graded_sleeve,
        rendered_state: RenderedPieceState::capture(
            &f.project,
            &f.catalog,
            &f.rows[row_idx],
            f.graded_sleeve,
        )
        .unwrap(),
        adaptation: Some(AdaptationMode::ClipToMold),
        master_sha256: fp.into(),
        composition_sha256: format!("comp-sleeve-{row_idx}"),
        preview_sha256: format!("prev-sleeve-{row_idx}"),
        dpi: 96.0,
        text_decisions: Vec::new(),
    }
}

fn back_evidence(f: &PersistenceFixture, row_idx: usize, fp: &str) -> PreviewEvidence {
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
            review.accept_preview().unwrap();
        }
    }
    let text_decisions = reviews
        .iter()
        .map(|r| TextDecisionEvidence::from_review(r).unwrap())
        .collect();
    PreviewEvidence {
        project_id: f.project.id().clone(),
        record_id: f.rows[row_idx].clone(),
        piece_id: f.back,
        rendered_state,
        adaptation: Some(AdaptationMode::ClipToMold),
        master_sha256: fp.into(),
        composition_sha256: format!("comp-back-{row_idx}"),
        preview_sha256: format!("prev-back-{row_idx}"),
        dpi: 96.0,
        text_decisions,
    }
}

fn sample_preview_fidelity() -> FidelityReport {
    let mut colors = BTreeSet::new();
    colors.insert(ColorModel::Cmyk);
    evaluate_preview_fidelity(&DocumentFidelityProfile {
        color_models: colors,
        icc_profiles: vec![IccProfileInfo {
            name: "ISO Coated v2".into(),
            color_space: IccColorSpace::Cmyk,
            sha256: "icc-sha-01".into(),
            valid: true,
        }],
        ..Default::default()
    })
}

#[test]
fn project_snapshot_restore_preserves_complete_state_verbatim_numbers_and_sequences() {
    let mut f = build_fixture();
    // Append a pending imported record with raw invalid quantity and unresolved garment.
    let pending_csv = SpreadsheetWorkbook::from_csv(
        "pendentes.csv",
        "Peça;Grupo;Tam;Qtd;Nome;Nº\nMeião;Padrão;U;abc;Carlos;009",
    )
    .unwrap();
    let pending_ids = f
        .project
        .apply_import(
            &f.catalog,
            &pending_csv,
            Some(grade_core::import::ImportConflictPolicy::Append),
        )
        .unwrap()
        .imported_records;
    assert_eq!(pending_ids.len(), 1);

    let snap = f.project.snapshot();
    let mut restored = Project::restore(snap.clone()).unwrap();
    assert_eq!(restored.snapshot(), snap);

    // Metadata, verbatim numbers ("07", "001", "009"), and pending raw fields survive intact.
    assert_eq!(restored.id(), f.project.id());
    assert_eq!(restored.name(), "Clube Atlético 2026");
    assert_eq!(restored.client_reference(), Some("PED-2026-042"));
    assert_eq!(restored.description(), Some("Uniforme principal e goleiro"));
    assert_eq!(
        restored.editor_preference(),
        Some(EditorPreference::TraceDraw)
    );
    assert_eq!(restored.garments(), &[f.shirt.clone(), f.shorts.clone()]);
    assert_eq!(
        restored.record(&f.rows[0]).unwrap().number.as_deref(),
        Some("07")
    );
    assert_eq!(
        restored.record(&f.rows[1]).unwrap().number.as_deref(),
        Some("001")
    );
    let pending = restored.record(&pending_ids[0]).unwrap();
    assert_eq!(pending.quantity, None);
    assert_eq!(pending.source_quantity.as_deref(), Some("abc"));
    assert_eq!(pending.source_garment.as_deref(), Some("Meião"));
    assert_eq!(pending.number.as_deref(), Some("009"));

    // Model revision usage is reported deterministically.
    assert_eq!(
        restored.referenced_model_revisions(),
        vec![f.applied_revision.clone()]
    );

    // Sequence counters continue strictly monotonically without colliding.
    let next_rec = restored.add_record(&f.catalog, &f.shirt).unwrap();
    assert!(!f.project.records().iter().any(|r| r.id == next_rec));
    let next_var = restored.add_variation(&f.shirt, "Reserva").unwrap();
    assert!(
        !f.project
            .variations_for(&f.shirt)
            .iter()
            .any(|v| v.id == next_var)
    );

    // Renaming preserves stable project_id, records, artwork, and model references.
    let original_id = restored.id().clone();
    restored.rename("Clube Atlético — Lote Final").unwrap();
    assert_eq!(restored.id(), &original_id);
    assert_eq!(restored.name(), "Clube Atlético — Lote Final");
    assert_eq!(
        restored.referenced_model_revisions(),
        vec![f.applied_revision]
    );

    // Restoring a high project-N advances NEXT_PROJECT_SEQ so fresh drafts never collide.
    let mut high_snap = restored.snapshot();
    high_snap.id = ProjectId::new("project-90000");
    let _high = Project::restore(high_snap).unwrap();
    let fresh = ProjectDraft::new("Novo Projeto").confirm().unwrap();
    let fresh_num: u64 = fresh
        .id()
        .as_str()
        .strip_prefix("project-")
        .unwrap()
        .parse()
        .unwrap();
    assert!(fresh_num > 90000);
}

#[test]
fn project_restore_rejects_corrupted_snapshots_without_mutating_allocators() {
    let f = build_fixture();
    let valid = f.project.snapshot();

    // Blank / untrimmed project ID or name.
    let mut bad_id = valid.clone();
    bad_id.id = ProjectId::new(" project-1 ");
    assert_eq!(
        Project::restore(bad_id).unwrap_err(),
        ProjectError::InvalidSnapshot
    );

    let mut bad_name = valid.clone();
    bad_name.name = "  ".into();
    assert_eq!(
        Project::restore(bad_name).unwrap_err(),
        ProjectError::InvalidSnapshot
    );

    // Duplicate garment.
    let mut dup_garment = valid.clone();
    dup_garment.garments.push(f.shirt.clone());
    assert_eq!(
        Project::restore(dup_garment).unwrap_err(),
        ProjectError::InvalidSnapshot
    );

    // Variation attached to garment outside project.
    let mut orphan_var = valid.clone();
    orphan_var.variations.push((
        GarmentId::new("garment-999"),
        vec![grade_core::records::Variation {
            id: grade_core::records::VariationId::new("variation-999"),
            name: "Extra".into(),
        }],
    ));
    assert_eq!(
        Project::restore(orphan_var).unwrap_err(),
        ProjectError::InvalidSnapshot
    );

    // Duplicate record ID.
    let mut dup_rec = valid.clone();
    dup_rec.records.push(valid.records[0].clone());
    assert_eq!(
        Project::restore(dup_rec).unwrap_err(),
        ProjectError::InvalidSnapshot
    );

    // Zero or regressed next_record_seq.
    let mut zero_seq = valid.clone();
    zero_seq.next_record_seq = 0;
    assert_eq!(
        Project::restore(zero_seq).unwrap_err(),
        ProjectError::InvalidSnapshot
    );

    let mut regressed_seq = valid.clone();
    regressed_seq.next_record_seq = 1;
    assert_eq!(
        Project::restore(regressed_seq).unwrap_err(),
        ProjectError::InvalidSnapshot
    );

    // Artwork attached to garment outside project.
    let mut orphan_art = valid.clone();
    orphan_art
        .artwork
        .push((GarmentId::new("garment-999"), valid.artwork[0].1.clone()));
    assert_eq!(
        Project::restore(orphan_art).unwrap_err(),
        ProjectError::InvalidSnapshot
    );

    // Overflowing project-u64::MAX must be rejected cleanly.
    let mut overflow_id = valid.clone();
    overflow_id.id = ProjectId::new(format!("project-{}", u64::MAX));
    assert_eq!(
        Project::restore(overflow_id).unwrap_err(),
        ProjectError::InvalidSnapshot
    );

    // Failed restore MUST NOT advance NEXT_PROJECT_SEQ.
    let before = ProjectDraft::new("Antes").confirm().unwrap();
    let before_num: u64 = before
        .id()
        .as_str()
        .strip_prefix("project-")
        .unwrap()
        .parse()
        .unwrap();
    let mut poison = valid;
    poison.id = ProjectId::new(format!("project-{}", before_num + 50_000));
    poison.next_variation_seq = 0; // force failure
    assert_eq!(
        Project::restore(poison).unwrap_err(),
        ProjectError::InvalidSnapshot
    );
    let after = ProjectDraft::new("Depois").confirm().unwrap();
    let after_num: u64 = after
        .id()
        .as_str()
        .strip_prefix("project-")
        .unwrap()
        .parse()
        .unwrap();
    assert!(after_num < before_num + 50_000);
}

#[test]
fn approval_book_snapshot_restore_preserves_fidelity_and_detects_cross_session_catalog_changes() {
    let mut f = build_fixture();
    let mut book = ApprovalBook::new();
    let fidelity = sample_preview_fidelity();

    // Approve all 3 pieces (Frente with fidelity report, Costas with text decisions, Manga graded)
    // across both rows (M and G).
    book.approve_piece_with_fidelity(
        &f.project,
        &f.catalog,
        front_evidence(&f, 0, "sha-front-1"),
        fidelity.clone(),
    )
    .unwrap();
    book.approve_piece(&f.project, &f.catalog, front_evidence(&f, 1, "sha-front-1"))
        .unwrap();
    book.approve_piece(&f.project, &f.catalog, back_evidence(&f, 0, "sha-back-1"))
        .unwrap();
    book.approve_piece(&f.project, &f.catalog, back_evidence(&f, 1, "sha-back-1"))
        .unwrap();
    book.approve_piece(
        &f.project,
        &f.catalog,
        sleeve_evidence(&f, 0, "sha-sleeve-1"),
    )
    .unwrap();
    book.approve_piece(
        &f.project,
        &f.catalog,
        sleeve_evidence(&f, 1, "sha-sleeve-1"),
    )
    .unwrap();

    assert!(
        book.evaluate(&f.project, &f.catalog)
            .editor_previews_complete
    );

    // Roundtrip BOTH Project and ApprovalBook through pure snapshots.
    let project_restored = Project::restore(f.project.snapshot()).unwrap();
    let book_snap = book.snapshot();
    let book_restored = ApprovalBook::restore(book_snap.clone()).unwrap();
    assert_eq!(book_restored.snapshot(), book_snap);

    assert!(
        book_restored
            .evaluate(&project_restored, &f.catalog)
            .editor_previews_complete
    );
    assert_eq!(
        book_restored.approved_fidelity(&project_restored, &f.catalog, &f.rows[0], f.front),
        Some(&fidelity)
    );

    // Simulate editing the shared Catalog BETWEEN sessions (change size M width).
    let group_id = f.keys[0].group.clone();
    let w_dim = f
        .catalog
        .size_group(&f.shirt, &group_id)
        .unwrap()
        .dimensions()[0]
        .id
        .clone();
    f.catalog
        .size_group_mut(&f.shirt, &group_id)
        .unwrap()
        .set_physical_measurement(&f.keys[0].size, &w_dim, 60.0, MeasurementUnit::Centimeters)
        .unwrap();

    // Row 0 (size M) is immediately invalidated with CatalogSizeChanged; row 1 (size G) stays Approved!
    assert!(matches!(
        book_restored.piece_status(&project_restored, &f.catalog, &f.rows[0], f.front),
        PieceApprovalStatus::Invalidated { ref reasons }
            if reasons.contains(&InvalidationReason::CatalogSizeChanged)
    ));
    assert_eq!(
        book_restored.approved_fidelity(&project_restored, &f.catalog, &f.rows[0], f.front),
        None
    );
    assert!(matches!(
        book_restored.piece_status(&project_restored, &f.catalog, &f.rows[1], f.front),
        PieceApprovalStatus::Approved { .. }
    ));
}

#[test]
fn approval_book_restore_and_coverage_restore_reject_tampered_snapshots() {
    let f = build_fixture();
    let mut book = ApprovalBook::new();
    book.approve_piece_with_fidelity(
        &f.project,
        &f.catalog,
        front_evidence(&f, 0, "sha-front-1"),
        sample_preview_fidelity(),
    )
    .unwrap();
    book.approve_piece(&f.project, &f.catalog, back_evidence(&f, 0, "sha-back-1"))
        .unwrap();
    let valid = book.snapshot();

    // Duplicate entry key.
    let mut dup = valid.clone();
    dup.entries.push(valid.entries[0].clone());
    assert_eq!(
        ApprovalBook::restore(dup).unwrap_err(),
        ApprovalError::InvalidSnapshot
    );

    // Mismatched project_id vs rendered_state.key.project_id.
    let mut bad_key = valid.clone();
    bad_key.entries[0].evidence.project_id = ProjectId::new("project-other");
    assert_eq!(
        ApprovalBook::restore(bad_key).unwrap_err(),
        ApprovalError::InvalidSnapshot
    );

    // Invalid DPI.
    let mut bad_dpi = valid.clone();
    bad_dpi.entries[0].evidence.dpi = 0.0;
    assert_eq!(
        ApprovalBook::restore(bad_dpi).unwrap_err(),
        ApprovalError::InvalidSnapshot
    );

    // Tampered Coverage geometry (art rect inconsistent with target/bleed/excess).
    let tampered_cov = CoverageSnapshot {
        scale: 1.5,
        art: Rect::new(0.0, 0.0, 999.0, 999.0),
        target: Size::new(500.0, 700.0),
        bleed: Insets::default(),
        excess: Insets::default(),
    };
    assert_eq!(
        Coverage::restore(tampered_cov),
        Err(GeometryError::InvalidDimensions)
    );
    let mut bad_cov = valid.clone();
    bad_cov.entries[0].evidence.rendered_state.coverage = Some(tampered_cov);
    assert_eq!(
        ApprovalBook::restore(bad_cov).unwrap_err(),
        ApprovalError::InvalidSnapshot
    );

    // Unapproved text warning inside restored approval must be rejected.
    let mut bad_text = valid.clone();
    let back_entry = bad_text
        .entries
        .iter_mut()
        .find(|e| e.evidence.piece_id == f.back)
        .unwrap();
    let warn_dec = back_entry
        .evidence
        .text_decisions
        .iter_mut()
        .find(|d| d.status == TextFitStatus::OverflowWarning)
        .unwrap();
    warn_dec.preview_approved = false;
    assert_eq!(
        ApprovalBook::restore(bad_text).unwrap_err(),
        ApprovalError::InvalidSnapshot
    );

    // Blocked or Output fidelity report inside restored preview approval must be rejected.
    let mut bad_fid = valid.clone();
    let front_entry = bad_fid
        .entries
        .iter_mut()
        .find(|e| e.evidence.piece_id == f.front)
        .unwrap();
    front_entry.fidelity.as_mut().unwrap().status = FidelityStatus::Blocked;
    assert_eq!(
        ApprovalBook::restore(bad_fid).unwrap_err(),
        ApprovalError::InvalidSnapshot
    );

    let mut bad_ctx = valid.clone();
    let front_entry = bad_ctx
        .entries
        .iter_mut()
        .find(|e| e.evidence.piece_id == f.front)
        .unwrap();
    front_entry.fidelity.as_mut().unwrap().context = FidelityContext::Output {
        format: "PDF".into(),
    };
    assert_eq!(
        ApprovalBook::restore(bad_ctx).unwrap_err(),
        ApprovalError::InvalidSnapshot
    );

    // Empty book roundtrips cleanly.
    let empty = ApprovalBook::restore(ApprovalBookSnapshot::default()).unwrap();
    assert!(empty.snapshot().entries.is_empty());
}

#[test]
fn relink_master_candidate_allows_moved_identical_file_and_blocks_homonymous_different_file() {
    let mut f = build_fixture();
    let mut book = ApprovalBook::new();
    let session = connected_session();

    book.approve_piece(&f.project, &f.catalog, front_evidence(&f, 0, "sha-front-1"))
        .unwrap();
    book.approve_piece(
        &f.project,
        &f.catalog,
        sleeve_evidence(&f, 0, "sha-sleeve-1"),
    )
    .unwrap();
    book.approve_piece(
        &f.project,
        &f.catalog,
        sleeve_evidence(&f, 1, "sha-sleeve-1"),
    )
    .unwrap();

    // 1. Move Frente to a new path with IDENTICAL SHA-256 -> relinks safely, keeps approval valid!
    let moved_front = master("/clientes/2026/clube/frente.tdraw", "sha-front-1");
    let outcome = f
        .project
        .artwork_mut(&f.shirt)
        .unwrap()
        .piece_mut(f.front)
        .unwrap()
        .relink_master_candidate(moved_front.clone())
        .unwrap();
    assert_eq!(
        outcome,
        MasterRelinkOutcome::SameContentRelinked {
            previous_reference: "/artes/clube/frente.tdraw".into(),
            updated_reference: "/clientes/2026/clube/frente.tdraw".into(),
            fingerprint: "sha-front-1".into(),
        }
    );
    assert_eq!(
        f.project
            .artwork(&f.shirt)
            .unwrap()
            .piece(f.front)
            .unwrap()
            .bindings
            .master(),
        Some(&moved_front)
    );
    assert_eq!(
        f.project
            .artwork(&f.shirt)
            .unwrap()
            .piece(f.front)
            .unwrap()
            .bindings
            .master_status(),
        &MasterStatus::Valid
    );
    assert!(matches!(
        book.piece_status(&f.project, &f.catalog, &f.rows[0], f.front),
        PieceApprovalStatus::Approved { .. }
    ));

    // 2. Move BaseGrading sleeve with IDENTICAL SHA-256 -> updates BOTH bindings AND graded pattern
    //    master reference so prepare_piece and approval remain valid!
    let moved_sleeve = master("/clientes/2026/clube/manga.tdraw", "sha-sleeve-1");
    let sleeve_outcome = f
        .project
        .artwork_mut(&f.shirt)
        .unwrap()
        .piece_mut(f.graded_sleeve)
        .unwrap()
        .relink_master_candidate(moved_sleeve)
        .unwrap();
    assert!(matches!(
        sleeve_outcome,
        MasterRelinkOutcome::SameContentRelinked { .. }
    ));
    assert!(
        f.project
            .prepare_piece(&f.catalog, &f.rows[1], f.graded_sleeve)
            .is_ok()
    );
    assert!(matches!(
        book.piece_status(&f.project, &f.catalog, &f.rows[1], f.graded_sleeve),
        PieceApprovalStatus::Approved { .. }
    ));

    // 3. User accidentally picks ANOTHER file with the SAME filename ("frente.tdraw") in another folder
    //    whose SHA-256 differs! Grade MUST refuse silent substitution, keep original master, flag
    //    MasterStatus::Changed, mark bindings SourceChanged, and invalidate approvals!
    let wrong_homonym = master("/outro-cliente/frente.tdraw", "sha-wrong-999");
    let blocked = f
        .project
        .artwork_mut(&f.shirt)
        .unwrap()
        .piece_mut(f.front)
        .unwrap()
        .relink_master_candidate(wrong_homonym.clone())
        .unwrap();
    assert_eq!(
        blocked,
        MasterRelinkOutcome::DifferentContentBlocked {
            expected_fingerprint: "sha-front-1".into(),
            observed_fingerprint: "sha-wrong-999".into(),
            candidate: wrong_homonym.clone(),
        }
    );
    {
        let front_piece = f.project.artwork(&f.shirt).unwrap().piece(f.front).unwrap();
        // Original master is NOT silently overwritten!
        assert_eq!(front_piece.bindings.master(), Some(&moved_front));
        assert_eq!(
            front_piece.bindings.master_status(),
            &MasterStatus::Changed(wrong_homonym.clone())
        );
        assert!(
            front_piece
                .bindings
                .all()
                .iter()
                .all(|b| b.status == BindingStatus::SourceChanged)
        );
        let inv = front_piece.bindings.invalidated();
        assert!(inv.areas && inv.preview && inv.preflight);
    }
    // Preflight blocks and ApprovalBook immediately invalidates!
    assert_eq!(
        f.project
            .prepare_piece(&f.catalog, &f.rows[0], f.front)
            .unwrap_err(),
        ArtError::UnresolvedSource
    );
    assert!(matches!(
        book.piece_status(&f.project, &f.catalog, &f.rows[0], f.front),
        PieceApprovalStatus::Invalidated { ref reasons }
            if reasons.contains(&InvalidationReason::MasterSourceChanged)
                && reasons.contains(&InvalidationReason::BindingChanged)
                && reasons.contains(&InvalidationReason::PreflightBlocked(ArtError::UnresolvedSource))
    ));
    // Snapshot/restore MUST preserve this blocked MasterStatus::Changed state cleanly.
    let restored_blocked = Project::restore(f.project.snapshot()).unwrap();
    assert_eq!(
        restored_blocked
            .artwork(&f.shirt)
            .unwrap()
            .piece(f.front)
            .unwrap()
            .bindings
            .master_status(),
        &MasterStatus::Changed(wrong_homonym.clone())
    );

    // 4. User realizes the mistake and now points to the REAL original file at a third path:
    //    fingerprint matches original -> updates reference to third path, sets Unverified until editor
    //    reconciles objects, and editor reconcile restores Valid cleanly!
    let recovered = master("/arquivo-morto/frente.tdraw", "sha-front-1");
    let rec_outcome = f
        .project
        .artwork_mut(&f.shirt)
        .unwrap()
        .piece_mut(f.front)
        .unwrap()
        .relink_master_candidate(recovered.clone())
        .unwrap();
    assert!(matches!(
        rec_outcome,
        MasterRelinkOutcome::SameContentRelinked { .. }
    ));
    assert_eq!(
        f.project
            .artwork(&f.shirt)
            .unwrap()
            .piece(f.front)
            .unwrap()
            .bindings
            .master_status(),
        &MasterStatus::Unverified
    );
    f.project
        .artwork_mut(&f.shirt)
        .unwrap()
        .piece_mut(f.front)
        .unwrap()
        .bindings
        .reconcile(
            &session,
            SourceObservation::Present(
                recovered,
                vec![
                    editor_obj("bg-front", 500.0, 700.0),
                    editor_obj("crest", 40.0, 20.0),
                ],
            ),
        )
        .unwrap();
    assert_eq!(
        f.project
            .artwork(&f.shirt)
            .unwrap()
            .piece(f.front)
            .unwrap()
            .bindings
            .master_status(),
        &MasterStatus::Valid
    );

    // 5. Error guards: unset master or empty candidate fields.
    let mut fresh_piece_proj = ProjectDraft::new("Sem Master").confirm().unwrap();
    fresh_piece_proj.add_garment(&f.catalog, &f.shirt).unwrap();
    let pid = fresh_piece_proj
        .artwork_mut(&f.shirt)
        .unwrap()
        .add_piece("Nova", Origin::Rectangle, Operation::Adapt)
        .unwrap();
    assert_eq!(
        fresh_piece_proj
            .artwork_mut(&f.shirt)
            .unwrap()
            .piece_mut(pid)
            .unwrap()
            .relink_master_candidate(master("/a.tdraw", "sha-1")),
        Err(BindingError::MasterNotSet)
    );
    assert_eq!(
        f.project
            .artwork_mut(&f.shirt)
            .unwrap()
            .piece_mut(f.front)
            .unwrap()
            .relink_master_candidate(master("   ", "sha-front-1")),
        Err(BindingError::EmptyField)
    );
}

#[test]
fn review_regressions_project_approval_coverage_and_relink_transitions() {
    use grade_core::fidelity::{
        CrossEditorEquivalence, EquivalenceViolation, FidelityFinding, FidelityFindingCode,
        FidelitySeverity,
    };

    let mut f = build_fixture();
    let mut book = ApprovalBook::new();
    book.approve_piece_with_fidelity(
        &f.project,
        &f.catalog,
        front_evidence(&f, 0, "sha-front-1"),
        sample_preview_fidelity(),
    )
    .unwrap();
    book.approve_piece(&f.project, &f.catalog, back_evidence(&f, 0, "sha-back-1"))
        .unwrap();
    let valid_book = book.snapshot();

    // H1: Missing text_decisions on Operation::Both must be rejected.
    let mut missing_td = valid_book.clone();
    missing_td
        .entries
        .iter_mut()
        .find(|e| e.evidence.piece_id == f.back)
        .unwrap()
        .evidence
        .text_decisions
        .clear();
    assert_eq!(
        ApprovalBook::restore(missing_td).unwrap_err(),
        ApprovalError::InvalidSnapshot
    );

    // H1: Overflowing Fits text decision (measured_width_mm > max_width_mm) must be rejected.
    let mut bad_fits = valid_book.clone();
    let back_entry = bad_fits
        .entries
        .iter_mut()
        .find(|e| e.evidence.piece_id == f.back)
        .unwrap();
    let num_dec = back_entry
        .evidence
        .text_decisions
        .iter_mut()
        .find(|d| d.object_id == "txt-num")
        .unwrap();
    num_dec.measured_width_mm = Some(9999.0);
    assert_eq!(
        ApprovalBook::restore(bad_fits).unwrap_err(),
        ApprovalError::InvalidSnapshot
    );

    // H1: Unexpected text_decisions on Operation::Adapt must be rejected.
    let mut extra_td = valid_book.clone();
    let cloned_td = valid_book
        .entries
        .iter()
        .find(|e| e.evidence.piece_id == f.back)
        .unwrap()
        .evidence
        .text_decisions[0]
        .clone();
    extra_td
        .entries
        .iter_mut()
        .find(|e| e.evidence.piece_id == f.front)
        .unwrap()
        .evidence
        .text_decisions
        .push(cloned_td);
    assert_eq!(
        ApprovalBook::restore(extra_td).unwrap_err(),
        ApprovalError::InvalidSnapshot
    );

    // H2: Unsorted size_bindings, duplicate Mold binding, missing Mold for ClipToMold,
    //     Personalize with coverage, and area.needs_review == true must all be rejected.
    let mut unsorted_b = valid_book.clone();
    unsorted_b
        .entries
        .iter_mut()
        .find(|e| e.evidence.piece_id == f.front)
        .unwrap()
        .evidence
        .rendered_state
        .size_bindings
        .reverse();
    assert_eq!(
        ApprovalBook::restore(unsorted_b).unwrap_err(),
        ApprovalError::InvalidSnapshot
    );

    let mut dup_mold = valid_book.clone();
    let b_entry = dup_mold
        .entries
        .iter_mut()
        .find(|e| e.evidence.piece_id == f.back)
        .unwrap();
    let mut extra_mold = b_entry.evidence.rendered_state.size_bindings[0].clone();
    extra_mold.id = grade_core::bindings::BindingId(9999);
    extra_mold.role = BindingRole::Mold;
    b_entry
        .evidence
        .rendered_state
        .size_bindings
        .push(extra_mold);
    assert_eq!(
        ApprovalBook::restore(dup_mold).unwrap_err(),
        ApprovalError::InvalidSnapshot
    );

    let mut no_mold = valid_book.clone();
    no_mold
        .entries
        .iter_mut()
        .find(|e| e.evidence.piece_id == f.back)
        .unwrap()
        .evidence
        .rendered_state
        .size_bindings
        .retain(|b| b.role != BindingRole::Mold);
    assert_eq!(
        ApprovalBook::restore(no_mold).unwrap_err(),
        ApprovalError::InvalidSnapshot
    );

    let mut pers_with_cov = valid_book.clone();
    pers_with_cov
        .entries
        .iter_mut()
        .find(|e| e.evidence.piece_id == f.front)
        .unwrap()
        .evidence
        .rendered_state
        .operation = Operation::Personalize;
    assert_eq!(
        ApprovalBook::restore(pers_with_cov).unwrap_err(),
        ApprovalError::InvalidSnapshot
    );

    let mut area_review = valid_book.clone();
    area_review
        .entries
        .iter_mut()
        .find(|e| e.evidence.piece_id == f.front)
        .unwrap()
        .evidence
        .rendered_state
        .areas
        .areas
        .values_mut()
        .next()
        .unwrap()
        .needs_review = true;
    assert_eq!(
        ApprovalBook::restore(area_review).unwrap_err(),
        ApprovalError::InvalidSnapshot
    );

    // M1: Coverage::restore rejects 1e-6 mm coverage deficit and overflowing scale.
    let deficit_cov = CoverageSnapshot {
        scale: 1.0,
        art: Rect::new(-5.0 + 9e-7, -5.0, 590.0 - 9e-7, 850.0),
        target: Size::new(580.0, 840.0),
        bleed: Insets {
            left: 5.0,
            right: 5.0,
            top: 5.0,
            bottom: 5.0,
        },
        excess: Insets::default(),
    };
    assert_eq!(
        Coverage::restore(deficit_cov),
        Err(GeometryError::InvalidDimensions)
    );
    let overflow_scale = CoverageSnapshot {
        scale: 1e-308,
        art: Rect::new(-5.0, -5.0, 590.0, 850.0),
        target: Size::new(580.0, 840.0),
        bleed: Insets {
            left: 5.0,
            right: 5.0,
            top: 5.0,
            bottom: 5.0,
        },
        excess: Insets::default(),
    };
    assert_eq!(
        Coverage::restore(overflow_scale),
        Err(GeometryError::InvalidDimensions)
    );

    // M2: Smuggled blocking finding code under Info severity & invalid Divergent metrics rejected.
    let mut bad_finding = valid_book.clone();
    bad_finding
        .entries
        .iter_mut()
        .find(|e| e.evidence.piece_id == f.front)
        .unwrap()
        .fidelity
        .as_mut()
        .unwrap()
        .findings
        .push(FidelityFinding {
            severity: FidelitySeverity::Info,
            code: FidelityFindingCode::InvalidIccProfile,
            object_id: None,
            detail: "smuggled".into(),
        });
    assert_eq!(
        ApprovalBook::restore(bad_finding).unwrap_err(),
        ApprovalError::InvalidSnapshot
    );

    let mut bad_div = valid_book;
    bad_div
        .entries
        .iter_mut()
        .find(|e| e.evidence.piece_id == f.front)
        .unwrap()
        .fidelity
        .as_mut()
        .unwrap()
        .equivalence = CrossEditorEquivalence::Divergent {
        reference_editor: "TraceDraw".into(),
        candidate_editor: "CorelDRAW".into(),
        tolerance_ref: "D05".into(),
        violations: vec![EquivalenceViolation::MaxDeltaE00Exceeded {
            observed: 1.0,
            allowed: 2.0,
        }],
    };
    assert_eq!(
        ApprovalBook::restore(bad_div).unwrap_err(),
        ApprovalError::InvalidSnapshot
    );

    // H3: Project::restore rejects impossible record hierarchies and untrimmed fields.
    let valid_proj = f.project.snapshot();
    let mut bad_hier = valid_proj.clone();
    bad_hier.records[0].garment_id = None;
    assert_eq!(
        Project::restore(bad_hier).unwrap_err(),
        ProjectError::InvalidSnapshot
    );

    let mut bad_grp = valid_proj.clone();
    bad_grp.records[0].group_id = None;
    assert_eq!(
        Project::restore(bad_grp).unwrap_err(),
        ProjectError::InvalidSnapshot
    );

    let mut bad_var = valid_proj.clone();
    bad_var.records[0].variation_id = Some(grade_core::records::VariationId::new("variation-999"));
    assert_eq!(
        Project::restore(bad_var).unwrap_err(),
        ProjectError::InvalidSnapshot
    );

    let mut untrimmed_num = valid_proj.clone();
    untrimmed_num.records[0].number = Some(" 07 ".into());
    assert_eq!(
        Project::restore(untrimmed_num).unwrap_err(),
        ProjectError::InvalidSnapshot
    );

    let mut qty_contradiction = valid_proj.clone();
    qty_contradiction.records[0].source_quantity = Some("2".into());
    assert_eq!(
        Project::restore(qty_contradiction).unwrap_err(),
        ProjectError::InvalidSnapshot
    );

    let mut empty_var_list = valid_proj;
    empty_var_list
        .variations
        .push((f.shorts.clone(), Vec::new()));
    assert_eq!(
        Project::restore(empty_var_list).unwrap_err(),
        ProjectError::InvalidSnapshot
    );

    // Relink transitions: Missing (with bindings -> Unverified, empty bindings -> Valid) & Unverified.
    let session = connected_session();
    let front_piece = f
        .project
        .artwork_mut(&f.shirt)
        .unwrap()
        .piece_mut(f.front)
        .unwrap();
    front_piece
        .bindings
        .reconcile(&session, SourceObservation::Missing)
        .unwrap();
    assert_eq!(front_piece.bindings.master_status(), &MasterStatus::Missing);
    let outcome = front_piece
        .relink_master_candidate(master("/novo/frente.tdraw", "sha-front-1"))
        .unwrap();
    assert!(matches!(
        outcome,
        MasterRelinkOutcome::SameContentRelinked { .. }
    ));
    assert_eq!(
        front_piece.bindings.master_status(),
        &MasterStatus::Unverified
    );
    assert!(
        front_piece
            .bindings
            .all()
            .iter()
            .all(|b| b.status == BindingStatus::SourceChanged)
    );
    // Snapshot/restore MUST accept this Unverified + SourceChanged state cleanly!
    let _ = Project::restore(f.project.snapshot()).unwrap();

    // Empty bindings + Missing -> SameContentRelinked restores Valid cleanly.
    let mut empty_proj = ProjectDraft::new("Sem Vinculos").confirm().unwrap();
    empty_proj.add_garment(&f.catalog, &f.shirt).unwrap();
    let pid = empty_proj
        .artwork_mut(&f.shirt)
        .unwrap()
        .add_piece("Limpa", Origin::Rectangle, Operation::Adapt)
        .unwrap();
    let clean_piece = empty_proj
        .artwork_mut(&f.shirt)
        .unwrap()
        .piece_mut(pid)
        .unwrap();
    clean_piece
        .bindings
        .set_master(&session, master("/a/limpa.tdraw", "sha-clean"))
        .unwrap();
    clean_piece
        .bindings
        .reconcile(&session, SourceObservation::Missing)
        .unwrap();
    clean_piece
        .relink_master_candidate(master("/b/limpa.tdraw", "sha-clean"))
        .unwrap();
    assert_eq!(clean_piece.bindings.master_status(), &MasterStatus::Valid);
}
