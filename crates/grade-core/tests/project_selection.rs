use grade_core::catalog::{Catalog, CatalogSection, Garment, GarmentId};
use grade_core::project::{GarmentSelectionError, MissingProjectName, ProjectDraft};

#[test]
fn u01_confirms_the_remaining_selection_and_rejects_duplicate_additions() {
    let shirt = GarmentId::new("sports-shirt");
    let shorts = GarmentId::new("shorts");
    let catalog = sports_catalog(&shirt, &shorts);
    let mut draft = ProjectDraft::new("Equipe");

    draft.toggle_garment(&catalog, &shirt).unwrap();
    draft.toggle_garment(&catalog, &shorts).unwrap();
    assert!(draft.remove_garment(&shirt));

    let mut project = draft.confirm().unwrap();
    assert_eq!(project.garments(), std::slice::from_ref(&shorts));
    assert_eq!(catalog.sections()[0].name, "Esportiva");
    assert_eq!(catalog.sections()[0].sections[0].garments[0].id, shirt);

    project.add_garment(&catalog, &shirt).unwrap();
    assert_eq!(
        project.add_garment(&catalog, &shirt),
        Err(GarmentSelectionError::AlreadyIncluded)
    );
    assert_eq!(project.garments(), &[shorts, shirt]);
}

#[test]
fn prj_02_toggle_removes_only_the_selected_garment() {
    let shirt = GarmentId::new("sports-shirt");
    let shorts = GarmentId::new("shorts");
    let catalog = sports_catalog(&shirt, &shorts);
    let mut draft = ProjectDraft::new("Equipe");

    draft.toggle_garment(&catalog, &shirt).unwrap();
    draft.toggle_garment(&catalog, &shorts).unwrap();
    draft.toggle_garment(&catalog, &shirt).unwrap();

    assert_eq!(draft.garments(), &[shorts]);
    assert!(!draft.remove_garment(&shirt));
}

#[test]
fn prj_02_preserves_the_draft_when_the_name_is_empty() {
    let shirt = GarmentId::new("sports-shirt");
    let catalog = sports_catalog(&shirt, &GarmentId::new("shorts"));

    for blank_name in ["", " \t"] {
        let mut draft = ProjectDraft::new(blank_name);
        draft.toggle_garment(&catalog, &shirt).unwrap();

        assert_eq!(draft.confirm().unwrap_err(), MissingProjectName);
        assert_eq!(draft.garments(), std::slice::from_ref(&shirt));

        draft.set_name("Equipe");
        let project = draft.confirm().unwrap();
        assert_eq!(project.name(), "Equipe");
        assert_eq!(project.garments(), std::slice::from_ref(&shirt));
    }
}

#[test]
fn prj_02_accepts_a_project_without_selected_garments() {
    let project = ProjectDraft::new("Equipe").confirm().unwrap();

    assert_eq!(project.name(), "Equipe");
    assert!(project.garments().is_empty());
}

#[test]
fn prj_02_and_lis_03_reject_unknown_garments_without_changing_the_selection() {
    let shirt = GarmentId::new("sports-shirt");
    let unknown = GarmentId::new("not-in-catalog");
    let catalog = sports_catalog(&shirt, &GarmentId::new("shorts"));
    let mut draft = ProjectDraft::new("Equipe");
    draft.toggle_garment(&catalog, &shirt).unwrap();

    assert_eq!(
        draft.toggle_garment(&catalog, &unknown),
        Err(GarmentSelectionError::UnknownGarment)
    );
    assert_eq!(draft.garments(), std::slice::from_ref(&shirt));

    let mut project = draft.confirm().unwrap();
    assert_eq!(
        project.add_garment(&catalog, &unknown),
        Err(GarmentSelectionError::UnknownGarment)
    );
    assert_eq!(project.garments(), &[shirt]);
}

fn sports_catalog(shirt: &GarmentId, shorts: &GarmentId) -> Catalog {
    Catalog::new(vec![CatalogSection {
        name: "Esportiva".into(),
        garments: vec![],
        sections: vec![
            CatalogSection {
                name: "Parte Superior".into(),
                garments: vec![Garment {
                    id: shirt.clone(),
                    name: "Camisa esportiva".into(),
                }],
                sections: vec![],
            },
            CatalogSection {
                name: "Parte Inferior".into(),
                garments: vec![Garment {
                    id: shorts.clone(),
                    name: "Calção".into(),
                }],
                sections: vec![],
            },
        ],
    }])
}
