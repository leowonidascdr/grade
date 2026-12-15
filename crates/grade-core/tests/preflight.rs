use grade_core::{
    art::{ArtError, Operation, Origin, SizeKey},
    catalog::{Catalog, GarmentId},
    geometry::Size,
    import::SpreadsheetWorkbook,
    preflight::{Blocker, CountError},
    project::{Project, ProjectDraft},
    records::RecordIssue,
};

fn project(lines: &str) -> (Catalog, Project, GarmentId) {
    import_rows("Peça;Grupo;Tam;Qtd", lines)
}

fn import_rows(header: &str, lines: &str) -> (Catalog, Project, GarmentId) {
    let mut catalog = Catalog::empty();
    let section = catalog.create_section(None, "Clube").unwrap();
    let shirt = catalog.create_garment(&section, "Camisa").unwrap();
    let mut project = ProjectDraft::new("Uniforme").confirm().unwrap();
    let csv = SpreadsheetWorkbook::from_csv("f.csv", &format!("{header}\n{lines}")).unwrap();
    project.apply_import(&catalog, &csv, None).unwrap();
    (catalog, project, shirt)
}

#[test]
fn empty_list_is_a_blocker() {
    let p = ProjectDraft::new("Uniforme").confirm().unwrap();
    assert_eq!(
        p.local_preflight(&Catalog::empty()).blockers,
        [Blocker::EmptyList]
    );
}

#[test]
fn counts_each_side_and_rechecks_after_fixing_a_missing_size() {
    let (catalog, mut p, shirt) = project("Camisa;Padrão;M;2\nCamisa;Padrão;GG;1");
    let keys: Vec<_> = p
        .records()
        .iter()
        .map(|r| SizeKey {
            group: r.group_id.clone().unwrap(),
            size: r.size_id.clone().unwrap(),
        })
        .collect();
    let art = p.artwork_mut(&shirt).unwrap();
    let front = art
        .add_piece("Frente", Origin::Rectangle, Operation::Personalize)
        .unwrap();
    let back = art
        .add_piece("Costas", Origin::Rectangle, Operation::Personalize)
        .unwrap();
    let size = Size::new(500., 700.);
    for key in &keys {
        art.piece_mut(front)
            .unwrap()
            .set_rectangle(key.clone(), size)
            .unwrap();
    }
    art.piece_mut(back)
        .unwrap()
        .set_rectangle(keys[0].clone(), size)
        .unwrap();
    let report = p.local_preflight(&catalog);
    assert_eq!(
        (report.records, report.units, report.physical_pieces),
        (2, Ok(3), Ok(6))
    );
    assert_eq!(
        report.blockers,
        [Blocker::Piece(
            p.records()[1].id.clone(),
            back,
            ArtError::MissingRectangle
        )]
    );
    p.artwork_mut(&shirt)
        .unwrap()
        .piece_mut(back)
        .unwrap()
        .set_rectangle(keys[1].clone(), size)
        .unwrap();
    assert!(p.local_preflight(&catalog).blockers.is_empty());
    p.artwork_mut(&shirt)
        .unwrap()
        .add_piece("Manga", Origin::ReadyMold, Operation::Personalize)
        .unwrap();
    let report = p.local_preflight(&catalog);
    assert_eq!(report.blockers.len(), 2);
    assert!(
        report
            .blockers
            .iter()
            .all(|b| matches!(b, Blocker::Piece(_, _, ArtError::MissingMold)))
    );
}

#[test]
fn invalid_rows_keep_all_reasons_and_never_report_partial_totals() {
    let (catalog, mut p, _) = project("Camisa;Padrão;XX;0\nCamisa;Padrão;M;3");
    let id = p.records()[0].id.clone();
    let report = p.local_preflight(&catalog);
    assert_eq!(report.units, Err(CountError::Incomplete));
    for issue in [
        RecordIssue::UnresolvedSize,
        RecordIssue::InvalidOrMissingQuantity,
    ] {
        assert!(report.blockers.iter().any(
            |b| matches!(b, Blocker::Record(row,pending) if row==&id && pending.issue==issue)
        ));
    }
    assert!(
        report
            .blockers
            .contains(&Blocker::MissingPieces(p.records()[1].id.clone()))
    );
    p.set_record_quantity(&id, "2").unwrap();
    let report = p.local_preflight(&catalog);
    assert_eq!(report.units, Ok(5));
    assert_eq!(report.physical_pieces, Err(CountError::Incomplete));
}

#[test]
fn physical_overflow_does_not_corrupt_unit_count() {
    let (catalog, mut p, shirt) = project("Camisa;Padrão;M;1");
    let id = p.records()[0].id.clone();
    p.set_record_quantity(&id, &u64::MAX.to_string()).unwrap();
    for name in ["Frente", "Costas"] {
        p.artwork_mut(&shirt)
            .unwrap()
            .add_piece(name, Origin::ReadyMold, Operation::Personalize)
            .unwrap();
    }
    let report = p.local_preflight(&catalog);
    assert_eq!(report.units, Ok(u64::MAX));
    assert_eq!(report.physical_pieces, Err(CountError::Overflow));
    assert!(report.blockers.contains(&Blocker::CountOverflow));
}

#[test]
fn incomplete_rows_do_not_hide_overflow_in_either_order() {
    for lines in [
        "Camisa;Padrão;M;0\nCamisa;Padrão;M;18446744073709551615\nCamisa;Padrão;M;0\nCamisa;Padrão;M;1",
        "Camisa;Padrão;M;0\nCamisa;Padrão;M;18446744073709551615\nCamisa;Padrão;M;1",
        "Camisa;Padrão;M;18446744073709551615\nCamisa;Padrão;M;1\nCamisa;Padrão;M;0",
    ] {
        let (catalog, mut p, shirt) = project(lines);
        p.artwork_mut(&shirt)
            .unwrap()
            .add_piece("Frente", Origin::ReadyMold, Operation::Personalize)
            .unwrap();
        let report = p.local_preflight(&catalog);
        assert_eq!(report.units, Err(CountError::Overflow));
        assert_eq!(report.physical_pieces, Err(CountError::Overflow));
        assert!(report.blockers.contains(&Blocker::CountOverflow));
        assert!(
            report
                .blockers
                .iter()
                .any(|b| matches!(b, Blocker::Record(_, pending) if pending.issue==RecordIssue::InvalidOrMissingQuantity))
        );
    }
}

#[test]
fn routes_blockers_to_their_correction_stage() {
    use grade_core::project::ProjectStage;
    let (catalog, mut p, shirt) = project("Camisa;Padrão;XX;1\nCamisa;Padrão;M;2");
    let report = p.local_preflight(&catalog);
    assert_eq!(&report.project_id, p.id());
    assert_eq!(
        report.blockers[0].destination(),
        ProjectStage::SizesAndGroups
    );
    assert_eq!(
        report.blockers[1].destination(),
        ProjectStage::PiecesAndSizes
    );
    let art = p.artwork_mut(&shirt).unwrap();
    art.add_piece("Frente", Origin::ReadyMold, Operation::Personalize)
        .unwrap();
    let report = p.local_preflight(&catalog);
    assert_eq!(
        report.blockers[1].destination(),
        ProjectStage::ModelsAndBindings
    );
}

#[test]
fn missing_pieces_are_visible_even_while_correcting_quantity() {
    let (catalog, p, _) = project("Camisa;Padrão;M;0");
    let report = p.local_preflight(&catalog);
    assert_eq!(report.blockers.len(), 2);
    assert!(
        report
            .blockers
            .contains(&Blocker::MissingPieces(p.records()[0].id.clone()))
    );
}

mod text {
    use super::*;
    use grade_core::elements::*;
    use grade_core::geometry::{Align, Rect};
    use grade_core::preflight::TextReviewState;

    fn scene(id: &str) -> SceneObject {
        SceneObject {
            id: id.into(),
            parent_id: None,
            kind: ObjectKind::Text,
            bounds: Rect::new(0., 0., 200., 60.),
        }
    }

    fn fixture() -> (Catalog, Project, Vec<grade_core::art::PieceId>) {
        let (catalog, mut p, shirt) = import_rows(
            "Peça;Grupo;Tam;Qtd;Nome",
            "Camisa;Padrão;M;1;João Silva\nCamisa;Padrão;M;1;Ana\nCamisa;Padrão;M;1;",
        );
        let row = &p.records()[0];
        let key = SizeKey {
            group: row.group_id.clone().unwrap(),
            size: row.size_id.clone().unwrap(),
        };
        let art = p.artwork_mut(&shirt).unwrap();
        let mut ids = Vec::new();
        for name in ["Frente", "Costas"] {
            let id = art
                .add_piece(name, Origin::Rectangle, Operation::Personalize)
                .unwrap();
            ids.push(id);
            let piece = art.piece_mut(id).unwrap();
            piece
                .set_rectangle(key.clone(), Size::new(500., 700.))
                .unwrap();
            for (id, policy) in [
                ("warn", OverflowPolicy::WarnAndReview),
                ("fit", OverflowPolicy::FitWithinLimits),
                ("block", OverflowPolicy::Block),
            ] {
                piece
                    .elements
                    .set_rule(
                        id,
                        ElementRule::Variable(VariableRule {
                            field: VariableField::Name,
                            font_family: "Athletic".into(),
                            height_mm: 50.,
                            min_height_mm: 30.,
                            tracking_mm: 0.,
                            min_tracking_mm: None,
                            max_width_mm: 200.,
                            align: Align::Center,
                            uppercase: true,
                            overflow_policy: policy,
                            placement: None,
                        }),
                    )
                    .unwrap();
            }
        }
        (catalog, p, ids)
    }

    #[test]
    fn decisions_are_local_to_a_measured_object_and_never_clear_blockers() {
        let (catalog, p, ids) = fixture();
        let row = &p.records()[0].id;
        let front = p.prepare_piece(&catalog, row, ids[0]).unwrap();
        let objects = [scene("warn"), scene("fit"), scene("block")];
        let measure =
            |_: &str, text: &str, h: f64, _: f64| Some(text.chars().count() as f64 * h * 0.5);
        let mut review = front.review_text(&objects, measure).unwrap().unwrap();
        let warning = review
            .iter_mut()
            .find(|r| r.text().object_id == "warn")
            .unwrap();
        assert_eq!(warning.piece_id(), ids[0]);
        assert_eq!(&warning.text().record_id, row);
        assert_eq!(warning.state(), TextReviewState::Warning);
        assert_eq!(warning.reviewed_content(), Err(TextReviewState::Warning));
        warning.accept_preview().unwrap();
        assert_eq!(warning.state(), TextReviewState::Accepted);
        assert_eq!(warning.reviewed_content(), Ok("JOÃO SILVA"));
        warning.request_correction();
        assert_eq!(
            warning.reviewed_content(),
            Err(TextReviewState::CorrectionRequested)
        );
        assert_eq!(warning.state(), TextReviewState::CorrectionRequested);
        assert!(!warning.text().is_ready_for_approval());
        let fit = review
            .iter_mut()
            .find(|r| r.text().object_id == "fit")
            .unwrap();
        assert_eq!(fit.state(), TextReviewState::PreviewRequired);
        fit.accept_preview().unwrap();
        assert_eq!(fit.state(), TextReviewState::Accepted);
        let block = review
            .iter_mut()
            .find(|r| r.text().object_id == "block")
            .unwrap();
        assert_eq!(
            block.accept_preview(),
            Err(ElementError::CannotApproveBlocked)
        );
        assert_eq!(block.state(), TextReviewState::Blocked);
        for id in ids {
            let plan = p.prepare_piece(&catalog, row, id).unwrap();
            let fresh = plan.review_text(&objects, measure).unwrap().unwrap();
            assert!(fresh.iter().any(|r| r.state() == TextReviewState::Warning));
            assert!(
                fresh
                    .iter()
                    .any(|r| r.state() == TextReviewState::PreviewRequired)
            );
        }
        let other = p
            .prepare_piece(&catalog, &p.records()[1].id, front.piece.id())
            .unwrap();
        assert!(
            other
                .review_text(&objects, measure)
                .unwrap()
                .unwrap()
                .iter()
                .all(|r| r.state() == TextReviewState::NoReviewNeeded)
        );
    }

    #[test]
    fn empty_field_clears_the_placeholder_only_on_editable_text() {
        let (catalog, p, ids) = fixture();
        let plan = p
            .prepare_piece(&catalog, &p.records()[2].id, ids[0])
            .unwrap();
        let mut curves = scene("fit");
        curves.kind = ObjectKind::Vector;
        let items = plan
            .review_text(&[scene("warn"), curves], |_, _, _, _| {
                panic!("empty field must not be measured")
            })
            .unwrap()
            .unwrap();
        let by_id = |id: &str| items.iter().find(|r| r.text().object_id == id).unwrap();
        assert_eq!(by_id("warn").reviewed_content(), Ok(""));
        assert_eq!(by_id("fit").text().status, TextFitStatus::NonEditableObject);
        assert_eq!(
            by_id("fit").reviewed_content(),
            Err(TextReviewState::Blocked)
        );
        assert_eq!(
            by_id("block").reviewed_content(),
            Err(TextReviewState::Blocked)
        );
    }

    #[test]
    fn missing_font_requires_explicit_rule_change_and_new_measurement() {
        let (catalog, mut p, ids) = fixture();
        let row = p.records()[1].clone();
        let measure = |font: &str, _: &str, _: f64, _: f64| (font == "Replacement").then_some(85.);
        let objects = [scene("fit"), scene("warn"), scene("block")];
        let first = p.prepare_piece(&catalog, &row.id, ids[0]).unwrap();
        let review = first.review_text(&objects, measure).unwrap().unwrap();
        assert!(
            review
                .iter()
                .all(|r| r.reviewed_content() == Err(TextReviewState::Blocked))
        );
        let elements = &mut p
            .artwork_mut(row.garment_id.as_ref().unwrap())
            .unwrap()
            .piece_mut(ids[0])
            .unwrap()
            .elements;
        let ElementRule::Variable(mut rule) = elements.rule("fit").unwrap().clone() else {
            panic!()
        };
        rule.font_family = "Replacement".into();
        elements
            .set_rule("fit", ElementRule::Variable(rule))
            .unwrap();
        let second = p.prepare_piece(&catalog, &row.id, ids[0]).unwrap();
        for r in second.review_text(&objects, measure).unwrap().unwrap() {
            assert_eq!(
                r.reviewed_content(),
                if r.text().object_id == "fit" {
                    Ok("ANA")
                } else {
                    Err(TextReviewState::Blocked)
                }
            );
        }
    }

    #[test]
    fn invalid_measurement_cannot_yield_an_empty_successful_review() {
        let (catalog, p, ids) = fixture();
        let plan = p
            .prepare_piece(&catalog, &p.records()[0].id, ids[0])
            .unwrap();
        assert_eq!(
            plan.review_text(&[scene("warn")], |_, _, _, _| Some(f64::NAN))
                .unwrap_err(),
            ElementError::InvalidFontMetric
        );
    }

    #[test]
    fn unavailable_font_or_object_is_not_a_reviewable_warning() {
        let (catalog, p, ids) = fixture();
        let plan = p
            .prepare_piece(&catalog, &p.records()[0].id, ids[0])
            .unwrap();
        let mut review = plan
            .review_text(&[scene("fit")], |_, _, _, _| None)
            .unwrap()
            .unwrap();
        for item in &mut review {
            assert_eq!(
                item.text().status,
                if item.text().object_id == "fit" {
                    TextFitStatus::MissingFont
                } else {
                    TextFitStatus::MissingObject
                }
            );
            assert!(item.accept_preview().is_err());
            assert_eq!(item.state(), TextReviewState::Blocked);
        }
    }
}
