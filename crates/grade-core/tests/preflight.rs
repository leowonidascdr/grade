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
    let mut catalog = Catalog::empty();
    let section = catalog.create_section(None, "Clube").unwrap();
    let shirt = catalog.create_garment(&section, "Camisa").unwrap();
    let mut project = ProjectDraft::new("Uniforme").confirm().unwrap();
    let csv =
        SpreadsheetWorkbook::from_csv("f.csv", &format!("Peça;Grupo;Tam;Qtd\n{lines}")).unwrap();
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
