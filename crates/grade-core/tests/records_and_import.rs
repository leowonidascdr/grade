use std::num::NonZeroU64;

use grade_core::catalog::{Catalog, GarmentId};
use grade_core::import::{
    ColumnTarget, ImportConflictPolicy, ImportError, SpreadsheetCell, SpreadsheetSheet,
    SpreadsheetWorkbook,
};
use grade_core::project::{Project, ProjectDraft};
use grade_core::records::{RecordError, RecordIssue};
use grade_core::sizing::{SizeGroupId, SizeGroupPreset};

#[test]
fn u05_contextual_record_entry_group_switch_and_project_variations() {
    let (catalog, shirt, shorts, player_group, goalie_group) = setup_sports_catalog();
    let mut draft = ProjectDraft::new("Campeonato");
    draft.toggle_garment(&catalog, &shirt).unwrap();
    draft.toggle_garment(&catalog, &shorts).unwrap();
    let mut project = draft.confirm().unwrap();

    // U05: add line under Camisa, choose group Jogador and size M.
    let line_id = project.add_record(&catalog, &shirt).unwrap();
    project
        .set_record_name(&line_id, Some("Gabriel".into()))
        .unwrap();
    project
        .set_record_number(&line_id, Some("07".into()))
        .unwrap();
    project
        .set_record_group(&catalog, &line_id, &player_group)
        .unwrap();

    let player_sizes: Vec<_> = project
        .available_sizes_for_record(&catalog, &line_id)
        .unwrap()
        .into_iter()
        .map(|s| s.label.as_str())
        .collect();
    assert_eq!(player_sizes, ["PP", "P", "M", "G", "GG"]);

    let size_m = catalog
        .size_group(&shirt, &player_group)
        .unwrap()
        .find_size_by_label("M")
        .unwrap()
        .id
        .clone();
    project
        .set_record_size(&catalog, &line_id, &size_m)
        .unwrap();
    assert!(project.is_record_ready(&catalog, &line_id).unwrap());

    // U05: switching to another group clears old size and requires reviewing available sizes.
    let needs_size_review = project
        .set_record_group(&catalog, &line_id, &goalie_group)
        .unwrap();
    assert!(needs_size_review);
    assert_eq!(project.record(&line_id).unwrap().size_id, None);
    assert_eq!(
        project.record(&line_id).unwrap().source_size.as_deref(),
        Some("M")
    );
    assert_eq!(
        project.record_issues(&catalog, &line_id).unwrap(),
        vec![RecordIssue::UnresolvedSize]
    );
    let goalie_sizes: Vec<_> = project
        .available_sizes_for_record(&catalog, &line_id)
        .unwrap()
        .into_iter()
        .map(|s| s.label.as_str())
        .collect();
    assert_eq!(goalie_sizes, ["G1", "G2"]);

    // Size from Jogador cannot be assigned while record is on Goleiro.
    assert_eq!(
        project.set_record_size(&catalog, &line_id, &size_m),
        Err(RecordError::SizeNotInGroup)
    );
    let size_g1 = catalog
        .size_group(&shirt, &goalie_group)
        .unwrap()
        .find_size_by_label("G1")
        .unwrap()
        .id
        .clone();
    project
        .set_record_size(&catalog, &line_id, &size_g1)
        .unwrap();
    assert!(project.is_record_ready(&catalog, &line_id).unwrap());

    // U05 + LIS-04: Raglan can only be selected after registering it on Camisa in this project.
    let shorts_var = project.add_variation(&shorts, "Raglan").unwrap();
    assert_eq!(
        project.set_record_variation(&line_id, Some(&shorts_var)),
        Err(RecordError::VariationNotInProjectGarment)
    );

    let shirt_raglan = project.add_variation(&shirt, "Raglan").unwrap();
    assert_eq!(
        project.add_variation(&shirt, "raglán"),
        Err(RecordError::DuplicateVariationName)
    );
    project
        .set_record_variation(&line_id, Some(&shirt_raglan))
        .unwrap();
    assert!(project.is_record_ready(&catalog, &line_id).unwrap());

    // Removing a variation requires confirmation and marks affected lines for review.
    let del_var = project
        .request_delete_variation(&shirt, &shirt_raglan)
        .unwrap();
    assert_eq!(del_var.affected_record_count(), 1);
    assert!(del_var.is_irreversible());
    del_var.cancel();
    assert_eq!(project.variations_for(&shirt).len(), 1);

    let del_var = project
        .request_delete_variation(&shirt, &shirt_raglan)
        .unwrap();
    project.confirm_delete_variation(del_var).unwrap();
    assert!(project.variations_for(&shirt).is_empty());
    assert_eq!(
        project.record_issues(&catalog, &line_id).unwrap(),
        vec![RecordIssue::UnresolvedVariation]
    );

    // Clearing variation resolves the issue; record keeps leading-zero number intact.
    project.set_record_variation(&line_id, None).unwrap();
    assert!(project.is_record_ready(&catalog, &line_id).unwrap());
    assert_eq!(
        project.record(&line_id).unwrap().number.as_deref(),
        Some("07")
    );

    // Deleting a record requires confirmation and recalculates totals.
    let del_rec = project.request_delete_record(&line_id).unwrap();
    del_rec.cancel();
    assert_eq!(project.record_count(), 1);

    let del_rec = project.request_delete_record(&line_id).unwrap();
    project.confirm_delete_record(del_rec).unwrap();
    assert_eq!(project.record_count(), 0);
    assert_eq!(project.total_units(), 0);
}

#[test]
fn u04_and_lis_02_03_removing_garment_keeps_records_for_batch_reassociation() {
    let (catalog, shirt, shorts, player_group, _) = setup_sports_catalog();
    let mut draft = ProjectDraft::new("Sub-20");
    draft.toggle_garment(&catalog, &shirt).unwrap();
    draft.toggle_garment(&catalog, &shorts).unwrap();
    let mut project = draft.confirm().unwrap();

    let r1 = project.add_record(&catalog, &shirt).unwrap();
    let r2 = project.add_record(&catalog, &shirt).unwrap();
    for r in [&r1, &r2] {
        project
            .set_record_group(&catalog, r, &player_group)
            .unwrap();
        let m = catalog
            .size_group(&shirt, &player_group)
            .unwrap()
            .find_size_by_label("M")
            .unwrap()
            .id
            .clone();
        project.set_record_size(&catalog, r, &m).unwrap();
    }

    // U04: removing garment from project requires confirmation and keeps both records for association.
    let rem = project.request_remove_garment(&catalog, &shirt).unwrap();
    assert_eq!(rem.affected_record_count(), 2);
    rem.cancel();
    assert_eq!(project.garments().len(), 2);

    let rem = project.request_remove_garment(&catalog, &shirt).unwrap();
    let detached = project.confirm_remove_garment(&catalog, rem).unwrap();
    assert_eq!(detached, 2);
    assert_eq!(project.garments(), std::slice::from_ref(&shorts));
    assert_eq!(project.record_count(), 2);
    assert!(catalog.garment(&shirt).is_some());

    // Both records now appear in a single unresolved bucket and are not ready for production.
    let buckets = project.unresolved_garment_buckets();
    assert_eq!(buckets.len(), 1);
    assert_eq!(buckets[0].source_label, "Camisa esportiva");
    assert_eq!(buckets[0].record_ids, vec![r1.clone(), r2.clone()]);
    assert!(!project.is_record_ready(&catalog, &r1).unwrap());

    // Re-adding Camisa and batch-associating restores both records cleanly.
    project.add_garment(&catalog, &shirt).unwrap();
    let updated = project
        .associate_records_to_garment(&catalog, &buckets[0].record_ids, &shirt)
        .unwrap();
    assert_eq!(updated, 2);
    assert!(project.unresolved_garment_buckets().is_empty());
    assert!(project.is_record_ready(&catalog, &r1).unwrap());
    assert!(project.is_record_ready(&catalog, &r2).unwrap());
}

#[test]
fn acceptance_g_flexible_csv_import_preserves_leading_zero_and_resolves_batch() {
    let (catalog, shirt, _, player_group, _) = setup_sports_catalog();
    let mut draft = ProjectDraft::new("Série G");
    draft.toggle_garment(&catalog, &shirt).unwrap();
    let mut project = draft.confirm().unwrap();

    // CSV with Portuguese headers, semicolon delimiter, quoted field, and leading zero "07".
    let csv = "\u{feff}Jogador;Nº;Tam.;Qtd.;Obs\n\"Gabriel\";10;M;2;titular\nLucas;07;G;1;\nRafael;9;GG;3;capitao\n";
    let mut session = SpreadsheetWorkbook::from_csv("elenco.csv", csv).unwrap();

    assert_eq!(session.source_name(), "elenco.csv");
    assert_eq!(session.row_count(), 3);
    assert_eq!(
        session.mapping(),
        &[
            ColumnTarget::Name,
            ColumnTarget::Number,
            ColumnTarget::Size,
            ColumnTarget::Quantity,
            ColumnTarget::Ignore,
        ]
    );
    assert_eq!(session.sample_rows(2)[1][1], "07");

    // Duplicate target mapping and missing Size mapping are rejected.
    session.set_column_target(4, ColumnTarget::Name).unwrap();
    assert_eq!(
        session.validate_mapping(),
        Err(ImportError::DuplicateTarget(ColumnTarget::Name))
    );
    session.set_column_target(4, ColumnTarget::Ignore).unwrap();
    session.set_column_target(2, ColumnTarget::Ignore).unwrap();
    assert_eq!(
        session.validate_mapping(),
        Err(ImportError::MissingSizeColumn)
    );
    session.set_column_target(2, ColumnTarget::Size).unwrap();
    assert!(session.validate_mapping().is_ok());

    // Apply import (empty project needs no conflict policy).
    let outcome = project.apply_import(&catalog, &session, None).unwrap();
    assert!(!outcome.cancelled);
    assert_eq!(outcome.imported_records.len(), 3);
    assert_eq!(project.record_count(), 3);
    assert_eq!(project.total_units(), 6);

    // Resolve garment and group in batch (scenario G).
    let ids = outcome.imported_records;
    project
        .associate_records_to_garment(&catalog, &ids, &shirt)
        .unwrap();
    project
        .associate_records_to_group(&catalog, &ids, &player_group)
        .unwrap();

    // Verify all 3 records ready, 6 total units, and Lucas's number "07" intact.
    assert!(
        ids.iter()
            .all(|id| project.is_record_ready(&catalog, id).unwrap())
    );
    assert_eq!(
        project.record(&ids[0]).unwrap().name.as_deref(),
        Some("Gabriel")
    );
    assert_eq!(
        project.record(&ids[1]).unwrap().name.as_deref(),
        Some("Lucas")
    );
    assert_eq!(
        project.record(&ids[1]).unwrap().number.as_deref(),
        Some("07")
    );
    assert_eq!(
        project.record(&ids[2]).unwrap().quantity,
        NonZeroU64::new(3)
    );
    assert_eq!(project.total_units(), 6);
}

#[test]
fn u07_and_imp_01_to_03_multisheet_excel_zeros_conflict_policies_and_contextual_demand() {
    let (catalog, shirt, _, player_group, goalie_group) = setup_sports_catalog();
    let mut project = ProjectDraft::new("Lote U07").confirm().unwrap();

    // Multi-sheet workbook: sheet 0 empty, sheet 1 has data -> sheet 1 auto-selected (IMP-01).
    let empty_sheet = SpreadsheetSheet {
        name: "Capa".into(),
        headers: vec![],
        rows: vec![],
    };
    let data_sheet = SpreadsheetSheet {
        name: "Jogadores".into(),
        headers: vec![
            "Vestimenta".into(),
            "Grupo".into(),
            "Tamanho".into(),
            "Qtd.".into(),
            "Nº".into(),
            "Variação".into(),
        ],
        rows: vec![
            vec![
                SpreadsheetCell::text("Camisa esportiva"),
                SpreadsheetCell::text("Jogador"),
                SpreadsheetCell::text("M"),
                SpreadsheetCell::text("1"),
                SpreadsheetCell::formatted_number("7", Some("00".into())),
                SpreadsheetCell::text(""),
            ],
            vec![
                SpreadsheetCell::text("Camisa esportiva"),
                SpreadsheetCell::text("Goleiro"),
                SpreadsheetCell::text("M"),
                SpreadsheetCell::text("2"),
                SpreadsheetCell::formatted_number("1", Some("General".into())),
                SpreadsheetCell::text("Raglan"),
            ],
        ],
    };
    let alt_sheet = SpreadsheetSheet {
        name: "Reserva".into(),
        headers: vec!["Nome".into(), "Tam.".into()],
        rows: vec![vec![
            SpreadsheetCell::text("Ana"),
            SpreadsheetCell::text("P"),
        ]],
    };

    let mut session =
        SpreadsheetWorkbook::from_sheets("pedido.xlsx", vec![empty_sheet, data_sheet, alt_sheet])
            .unwrap();
    assert_eq!(session.active_sheet_index(), 1);
    assert_eq!(session.sheet_names(), ["Capa", "Jogadores", "Reserva"]);
    // Excel format "00" preserves "07"; plain "General" keeps "1" without inventing zeros.
    assert_eq!(session.sample_rows(2)[0][4], "07");
    assert_eq!(session.sample_rows(2)[1][4], "1");

    // Switching sheet refreshes sample, and switching back restores Jogadores.
    session.select_sheet(2).unwrap();
    assert_eq!(session.row_count(), 1);
    assert_eq!(session.sample_rows(1)[0], vec!["Ana", "P"]);
    session.select_sheet(1).unwrap();

    // First import recognizes Camisa esportiva automatically and adds it to the project.
    let first = project.apply_import(&catalog, &session, None).unwrap();
    assert_eq!(first.added_project_garments, vec![shirt.clone()]);
    assert_eq!(project.garments(), std::slice::from_ref(&shirt));
    // U07: 2 contextualized demands for "M" (Jogador qty 1 + Goleiro qty 2) = 3 total units.
    assert_eq!(first.demand.len(), 2);
    assert_eq!(first.demand[0].group_id, Some(player_group));
    assert_eq!(first.demand[0].total_quantity, 1);
    assert_eq!(first.demand[1].group_id, Some(goalie_group));
    assert_eq!(first.demand[1].total_quantity, 2);
    assert_eq!(project.total_units(), 3);
    // Unregistered variation "Raglan" remains pending review (LIS-04, IMP-03).
    assert!(
        project
            .record_issues(&catalog, &first.imported_records[1])
            .unwrap()
            .contains(&RecordIssue::UnresolvedVariation)
    );

    // U07 + IMP-03: importing when records already exist requires explicit Append/Replace/Cancel.
    session.select_sheet(2).unwrap();
    assert_eq!(
        project.apply_import(&catalog, &session, None),
        Err(ImportError::ExistingRecordsRequireDecision)
    );

    // Cancel keeps existing 2 records untouched.
    let cancelled = project
        .apply_import(&catalog, &session, Some(ImportConflictPolicy::Cancel))
        .unwrap();
    assert!(cancelled.cancelled);
    assert_eq!(project.record_count(), 2);

    // Append keeps existing 2 and adds 1 (with default quantity 1 when no Qtd column is mapped).
    let appended = project
        .apply_import(&catalog, &session, Some(ImportConflictPolicy::Append))
        .unwrap();
    assert_eq!(appended.imported_records.len(), 1);
    assert_eq!(project.record_count(), 3);
    assert_eq!(
        project
            .record(&appended.imported_records[0])
            .unwrap()
            .quantity,
        NonZeroU64::new(1)
    );

    // Replace swaps the list for the new import only.
    let replaced = project
        .apply_import(&catalog, &session, Some(ImportConflictPolicy::Replace))
        .unwrap();
    assert_eq!(replaced.imported_records.len(), 1);
    assert_eq!(project.record_count(), 1);
    assert_eq!(project.total_units(), 1);
}

#[test]
fn imp_01_to_03_handles_invalid_csv_bad_mapped_quantities_and_ambiguous_garments() {
    // Empty/unusable CSV fails explicitly.
    assert_eq!(
        SpreadsheetWorkbook::from_csv("vazio.csv", "  \n \n"),
        Err(ImportError::NoUsableRows)
    );
    assert_eq!(
        SpreadsheetWorkbook::from_csv("so_cabecalho.csv", "Nome;Tamanho\n"),
        Err(ImportError::NoUsableRows)
    );

    // Two homonymous garments ("Camisa") in different branches must NOT be guessed (LIS-02).
    let mut catalog = Catalog::empty();
    let sports = catalog.create_section(None, "Esportiva").unwrap();
    let casual = catalog.create_section(None, "Casual").unwrap();
    let _g1 = catalog.create_garment(&sports, "Camisa").unwrap();
    let _g2 = catalog.create_garment(&casual, "Camisa").unwrap();

    let csv = "Vestimenta,Tamanho,Quantidade\nCamisa,M,0\nCamisa,G,\n";
    let session = SpreadsheetWorkbook::from_csv("amb.csv", csv).unwrap();
    let mut project = ProjectDraft::new("Revisar").confirm().unwrap();
    let outcome = project.apply_import(&catalog, &session, None).unwrap();

    assert!(outcome.added_project_garments.is_empty());
    assert_eq!(outcome.records_needing_review, 2);
    for id in &outcome.imported_records {
        let issues = project.record_issues(&catalog, id).unwrap();
        assert!(issues.contains(&RecordIssue::UnresolvedGarment));
        assert!(issues.contains(&RecordIssue::InvalidOrMissingQuantity));
    }

    // Correcting quantity via set_record_quantity rejects 0 and accepts positive integer.
    assert_eq!(
        project.set_record_quantity(&outcome.imported_records[0], "0"),
        Err(RecordError::InvalidQuantity)
    );
    let q = project
        .set_record_quantity(&outcome.imported_records[0], "4")
        .unwrap();
    assert_eq!(q.get(), 4);
}

fn setup_sports_catalog() -> (Catalog, GarmentId, GarmentId, SizeGroupId, SizeGroupId) {
    let mut catalog = Catalog::empty();
    let sports = catalog.create_section(None, "Esportiva").unwrap();
    let shirt = catalog.create_garment(&sports, "Camisa esportiva").unwrap();
    let shorts = catalog.create_garment(&sports, "Calção").unwrap();

    let player_group = catalog
        .create_size_group(&shirt, "Jogador", SizeGroupPreset::Standard)
        .unwrap();
    let goalie_group = catalog
        .create_size_group(&shirt, "Goleiro", SizeGroupPreset::Empty)
        .unwrap();
    {
        let g = catalog.size_group_mut(&shirt, &goalie_group).unwrap();
        g.add_size("G1").unwrap();
        g.add_size("G2").unwrap();
    }
    let _ = Project::name; // ensure Project is in scope
    (catalog, shirt, shorts, player_group, goalie_group)
}
