use grade_core::{
    art::*, bindings::*, catalog::Catalog, geometry::*, grading::*, import::SpreadsheetWorkbook,
    project::ProjectDraft, sizing::*,
};

#[test]
fn import_matches_only_configured_unique_codes_within_the_garment() {
    let mut c = Catalog::empty();
    let section = c.create_section(None, "Esporte").unwrap();
    let shirt = c.create_garment(&section, "Camisa").unwrap();
    let shorts = c.create_garment(&section, "Calção").unwrap();
    let bl = c
        .create_size_group(&shirt, "Babylook", SizeGroupPreset::Standard)
        .unwrap();
    let youth = c
        .create_size_group(&shirt, "Infantil", SizeGroupPreset::Standard)
        .unwrap();
    let mut p = ProjectDraft::new("Time").confirm().unwrap();
    let file=SpreadsheetWorkbook::from_csv("a.csv","Peça;Grupo;Tam;Qtd\nCamisa;;mbl;2\nCamisa;Babylook;M;3\nCamisa;Padrão;MBL;1\nCamisa;;M;1\nCalção;;MBL;1\nCamisa;;I-GJ;1\n;;MBL;1\nCamisa;Outro;MBL;1").unwrap();
    p.apply_import(&c, &file, None).unwrap();
    assert!(p.records()[0].group_id.is_none());
    c.size_group_mut(&shirt, &bl)
        .unwrap()
        .set_identification("", "BL")
        .unwrap();
    c.size_group_mut(&shirt, &youth)
        .unwrap()
        .set_identification("I-", "J")
        .unwrap();
    let rows = p
        .apply_import(
            &c,
            &file,
            Some(grade_core::import::ImportConflictPolicy::Replace),
        )
        .unwrap()
        .imported_records;
    let r = p.records();
    assert_eq!(r[0].group_id.as_ref(), Some(&bl));
    assert_eq!(r[0].size_id, r[1].size_id);
    assert!(r[0].size_id.is_some());
    assert_eq!(r[2].source_size.as_deref(), Some("MBL"));
    assert!(r[2].size_id.is_none());
    assert!(r[3].group_id.is_none());
    assert_eq!(r[4].garment_id.as_ref(), Some(&shorts));
    assert!(r[4].group_id.is_none());
    assert_eq!(r[5].group_id.as_ref(), Some(&youth));
    assert!(r[7].group_id.is_none());
    assert!(
        p.infer_demand(&c)
            .iter()
            .any(|d| d.group_id.as_ref() == Some(&bl)
                && d.size_label == "M"
                && d.total_quantity == 5)
    );
    p.associate_records_to_garment(&c, &rows[6..7], &shirt)
        .unwrap();
    assert_eq!(p.records()[6].group_id.as_ref(), Some(&bl));
    c.size_group_mut(&shirt, &youth)
        .unwrap()
        .set_identification("", "BL")
        .unwrap();
    let mut other = ProjectDraft::new("Outro").confirm().unwrap();
    other.apply_import(&c, &file, None).unwrap();
    assert!(other.records()[0].group_id.is_none());
    assert_eq!(other.records()[0].source_size.as_deref(), Some("mbl"));
    other
        .associate_records_to_group(&c, &[other.records()[0].id.clone()], &bl)
        .unwrap();
    assert!(other.records()[0].size_id.is_some());
}

#[test]
fn labels_follow_the_group_and_grading_is_isolated() {
    let mut art = Artwork::default();
    let id = art
        .add_piece("Frente", Origin::BaseGrading, Operation::Both)
        .unwrap();
    let piece = art.piece_mut(id).unwrap();
    let s = EditorSession {
        state: SessionState::Connected,
        inspect: true,
        select: true,
        bounds: true,
        ..Default::default()
    };
    piece
        .bindings
        .set_master(
            &s,
            MasterSource {
                reference: "file".into(),
                fingerprint: "a".into(),
            },
        )
        .unwrap();
    let plain = SizeGroup::new_standard(SizeGroupId::new("plain"), "Tradicional");
    let mut bl = SizeGroup::new_standard(SizeGroupId::new("fitted"), "Babylook");
    bl.set_identification("", "BL").unwrap();
    let key = |g: &SizeGroup, label: &str| SizeKey {
        group: g.id.clone(),
        size: g.find_size_by_label(label).unwrap().id.clone(),
    };
    for g in [&plain, &bl] {
        let m = key(g, "M");
        piece
            .bindings
            .bind(
                &s,
                m.clone(),
                BindingRole::Mold,
                EditorObject {
                    page_id: "p".into(),
                    layer_id: "l".into(),
                    object_id: g.name.clone(),
                    dimensions: Size::new(500., 700.),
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
            .grade_from(g, &m.size, &key(g, "G").size, Axis::Width, "+2cm")
            .unwrap();
    }
    let large = key(&bl, "G");
    assert_eq!(piece.graded_pattern(&bl, &large.size).unwrap().label, "GBL");
    assert!(
        piece
            .adjust_patterns(
                &plain,
                Scope::Selected(std::slice::from_ref(&large.size)),
                Axis::Width,
                "+20"
            )
            .is_err()
    );
    piece
        .adjust_patterns(&plain, Scope::Group, Axis::Width, "+20")
        .unwrap();
    assert_eq!(piece.target(&large).unwrap().width, 520.);
    assert_eq!(piece.target(&key(&plain, "G")).unwrap().width, 540.);
    bl.set_identification("F-", "BL").unwrap();
    assert_eq!(
        piece.graded_pattern(&bl, &large.size).unwrap().label,
        "F-GBL"
    );
    assert!(bl.set_identification("", "BL\n").is_err());
    assert_eq!(bl.print_label(&large.size).unwrap(), "F-GBL");
}

#[test]
fn print_plan_reflects_group_changes_without_reimporting() {
    let mut c = Catalog::empty();
    let section = c.create_section(None, "Clube").unwrap();
    let garment = c.create_garment(&section, "Camisa").unwrap();
    let group = c.garment(&garment).unwrap().size_groups[0].id.clone();
    c.size_group_mut(&garment, &group)
        .unwrap()
        .set_identification("J-", "")
        .unwrap();
    let mut p = ProjectDraft::new("Time").confirm().unwrap();
    let file = SpreadsheetWorkbook::from_csv("a.csv", "Peça;Tam\nCamisa;J-M").unwrap();
    let rows = p.apply_import(&c, &file, None).unwrap().imported_records;
    p.associate_records_to_garment(&c, &rows, &garment).unwrap();
    let key = SizeKey::from_demand(&p.infer_demand(&c)[0]).unwrap();
    let art = p.artwork_mut(&garment).unwrap();
    let id = art
        .add_piece("Manga", Origin::Rectangle, Operation::Personalize)
        .unwrap();
    art.piece_mut(id)
        .unwrap()
        .set_rectangle(key, Size::new(200., 120.))
        .unwrap();
    assert_eq!(
        p.prepare_piece(&c, &rows[0], id).unwrap().print_label,
        "J-M"
    );
    c.size_group_mut(&garment, &group)
        .unwrap()
        .set_identification("", "")
        .unwrap();
    assert_eq!(p.prepare_piece(&c, &rows[0], id).unwrap().print_label, "M");
}
