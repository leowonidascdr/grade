use grade_core::{
    catalog::Catalog,
    import::{
        ClientMappingStore, ColumnTarget, ImportConflictPolicy::*, ImportError, SpreadsheetWorkbook,
    },
    project::ProjectDraft,
};

#[test]
fn client_mapping_follows_headers_and_remains_editable() {
    let mut store = ClientMappingStore::default();
    let mut first = SpreadsheetWorkbook::from_csv(
        "1.csv",
        "Apelido;Dorsal;Tam. Camisa;Tipo\nGabriel;07;M;Titular",
    )
    .unwrap();
    for (i, t) in [
        ColumnTarget::Name,
        ColumnTarget::Number,
        ColumnTarget::Size,
        ColumnTarget::Ignore,
    ]
    .into_iter()
    .enumerate()
    {
        first.set_column_target(i, t).unwrap();
    }
    store.save("Clube Atlético", &first).unwrap();
    let mut next = SpreadsheetWorkbook::from_csv(
        "2.csv",
        "tam. camisa;TIPO;dorsal;APELIDO\nG;Reserva;10;Lucas",
    )
    .unwrap();
    assert!(store.preview("Outro", &next).is_none());
    let preview = store.preview(" clube  atletico ", &next).unwrap();
    assert_eq!(next.mapping()[1], ColumnTarget::Garment);
    assert_eq!(
        preview.mapping,
        [
            ColumnTarget::Size,
            ColumnTarget::Ignore,
            ColumnTarget::Number,
            ColumnTarget::Name
        ]
    );
    assert!(preview.missing_headers.is_empty());
    assert_eq!(next.sample_rows(1)[0][2], "10");
    store.apply("Clube Atlético", &mut next).unwrap();
    assert_eq!(next.mapping(), preview.mapping);
    next.set_column_target(1, ColumnTarget::Variation).unwrap();
    next.validate_mapping().unwrap();
    let mut changed =
        SpreadsheetWorkbook::from_csv("3.csv", "Apelido;apelido;Nova\nAna;Bia;G").unwrap();
    let report = store.apply("Clube Atlético", &mut changed).unwrap();
    assert_eq!(report.ambiguous_columns, [0, 1]);
    assert_eq!(report.new_columns, [2]);
    assert!(report.missing_headers.contains(&"Tam. Camisa".to_string()));
    assert_eq!(
        changed.validate_mapping(),
        Err(ImportError::MissingSizeColumn)
    );
    assert!(store.save("Clube Atlético", &changed).is_err());
    assert_eq!(store.preview("Clube Atlético", &next).unwrap(), preview);
}

#[test]
fn duplicate_review_is_advisory_and_policy_aware() {
    let catalog = Catalog::empty();
    let mut project = ProjectDraft::new("Copa").confirm().unwrap();
    let session=SpreadsheetWorkbook::from_csv("1.csv","Nome;Nº;Tamanho;Qtd;Variação\nGabriel;07;M;2;Raglan\n GABRIEL ;07;m;1;raglan\nGabriel;7;M;1;Raglan\nGabriel;07;M;1;Tradicional\n;;M;1;\n;;M;1;").unwrap();
    let within = project
        .suspected_duplicates(&catalog, &session, Append)
        .unwrap();
    assert_eq!(within.len(), 1);
    assert_eq!(within[0].incoming_rows, [0, 1]);
    assert_eq!(project.record_count(), 0);
    project.apply_import(&catalog, &session, None).unwrap();
    let review = project
        .suspected_duplicates(&catalog, &session, Append)
        .unwrap();
    assert_eq!(review.len(), 3);
    assert_eq!(review[0].existing_records.len(), 2);
    assert_eq!(
        project
            .suspected_duplicates(&catalog, &session, Replace)
            .unwrap(),
        within
    );
    assert!(
        project
            .suspected_duplicates(&catalog, &session, Cancel)
            .unwrap()
            .is_empty()
    );
    project
        .apply_import(&catalog, &session, Some(Append))
        .unwrap();
    assert_eq!(project.record_count(), 12);
}

#[test]
fn matching_uses_catalog_identity_and_keeps_homonyms_unresolved() {
    let mut catalog = Catalog::empty();
    let sports = catalog.create_section(None, "Esportiva").unwrap();
    let shirt = catalog.create_garment(&sports, "Camisa").unwrap();
    let group = &catalog.garment(&shirt).unwrap().size_groups[0];
    let mut draft = ProjectDraft::new("Copa");
    draft.toggle_garment(&catalog, &shirt).unwrap();
    let mut project = draft.confirm().unwrap();
    let id = project.add_record(&catalog, &shirt).unwrap();
    project.set_record_number(&id, Some("09".into())).unwrap();
    project.set_record_group(&catalog, &id, &group.id).unwrap();
    project
        .set_record_size(&catalog, &id, &group.find_size_by_label("M").unwrap().id)
        .unwrap();
    let session =
        SpreadsheetWorkbook::from_csv("2.csv", "Vestimenta;Grupo;Tamanho;Nº\nCamisa;Padrão;M;09")
            .unwrap();
    let matches = project
        .suspected_duplicates(&catalog, &session, Append)
        .unwrap();
    assert_eq!(matches[0].existing_records, [id]);
    let other = catalog.create_section(None, "Social").unwrap();
    catalog.create_garment(&other, "Camisa").unwrap();
    assert!(
        project
            .suspected_duplicates(&catalog, &session, Append)
            .unwrap()
            .is_empty()
    );
    let result = project
        .apply_import(&catalog, &session, Some(Append))
        .unwrap();
    assert_eq!(result.records_needing_review, 1);
    assert_eq!(project.records()[1].garment_id, None);
}
