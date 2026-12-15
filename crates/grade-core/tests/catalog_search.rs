use grade_core::catalog::{
    Catalog, CatalogSearchSection, CatalogSection, Garment, GarmentId, SectionId,
};

#[test]
fn cat_02_browses_the_immediate_children_of_each_level() {
    let catalog = sports_catalog();
    let [sports] = catalog.sections() else {
        panic!("expected a single root section");
    };
    let [upper, lower, empty] = sports.sections.as_slice() else {
        panic!("expected three immediate subsections");
    };

    assert_eq!(sports.name, "Esportiva");
    assert!(sports.garments.is_empty());
    assert_eq!(upper.name, "Parte Superior");
    assert_eq!(upper.garments.len(), 3);
    assert_eq!(lower.name, "Parte Inferior");
    assert_eq!(lower.garments[0].name, "Calção");
    assert_eq!(empty.name, "Acessórios");
    assert!(empty.garments.is_empty());
    assert!(empty.sections.is_empty());
}

#[test]
fn u02_blank_or_ancestor_search_groups_garments_once_in_catalog_order() {
    let catalog = sports_catalog();

    for query in ["", " \t", "ESPORT"] {
        let results = catalog.search_garments(query);
        let [sports] = results.as_slice() else {
            panic!("expected a single root in the search results");
        };
        let [upper, lower] = sports.sections.as_slice() else {
            panic!("expected only subsections containing garments");
        };

        assert_eq!(sports.section.name, "Esportiva");
        assert_eq!(upper.section.name, "Parte Superior");
        assert_eq!(garment_names(upper), ["Camisa esportiva", "Regata", "Top"]);
        assert_eq!(lower.section.name, "Parte Inferior");
        assert_eq!(garment_names(lower), ["Calção"]);
    }
}

#[test]
fn u02_top_search_keeps_only_the_matching_garment_and_its_ancestors() {
    let catalog = sports_catalog();
    let results = catalog.search_garments("top");
    let [sports] = results.as_slice() else {
        panic!("expected a single sports section");
    };
    let [upper] = sports.sections.as_slice() else {
        panic!("expected a single upper-wear section");
    };

    assert_eq!(sports.section.name, "Esportiva");
    assert_eq!(upper.section.name, "Parte Superior");
    assert_eq!(garment_names(upper), ["Top"]);
    assert_eq!(upper.section.garments.len(), 3);
}

#[test]
fn cat_03_matches_unordered_partial_terms_ignoring_case_and_unicode_accents() {
    let catalog = sports_catalog();

    for query in ["  CALCAO  INFER  SPORT  ", "calc\u{327}a\u{303}o Esportiva"] {
        let results = catalog.search_garments(query);
        let [sports] = results.as_slice() else {
            panic!("expected one branch for {query:?}");
        };
        let [lower] = sports.sections.as_slice() else {
            panic!("expected one subsection for {query:?}");
        };

        assert_eq!(lower.section.name, "Parte Inferior");
        assert_eq!(garment_names(lower), ["Calção"]);
    }
}

#[test]
fn u02_keeps_every_ancestor_at_a_deeper_level() {
    let mut sports = sports_section();
    sports.sections[0].sections.push(section(
        "Treino técnico",
        &[("training-top", "Top de treino")],
        vec![],
    ));
    let catalog = Catalog::new(vec![sports]);

    let results = catalog.search_garments("top tecnico");
    let [sports] = results.as_slice() else {
        panic!("expected a single root in the search results");
    };
    let [upper] = sports.sections.as_slice() else {
        panic!("expected the upper-wear ancestor");
    };
    let [training] = upper.sections.as_slice() else {
        panic!("expected a single matching nested subsection");
    };

    assert_eq!(sports.section.name, "Esportiva");
    assert_eq!(upper.section.name, "Parte Superior");
    assert!(upper.garments.is_empty());
    assert_eq!(training.section.name, "Treino técnico");
    assert_eq!(garment_names(training), ["Top de treino"]);
}

#[test]
fn cat_03_keeps_homonymous_sections_in_their_own_branches() {
    let catalog = Catalog::new(vec![
        sports_section(),
        section(
            "Casual",
            &[],
            vec![section(
                "Parte Superior",
                &[("casual-top", "Top casual")],
                vec![],
            )],
        ),
    ]);

    let results = catalog.search_garments("parte top");
    let [sports, casual] = results.as_slice() else {
        panic!("expected both catalog branches");
    };
    let ([sports_upper], [casual_upper]) = (sports.sections.as_slice(), casual.sections.as_slice())
    else {
        panic!("expected an upper-wear section in each branch");
    };

    assert_eq!(sports.section.name, "Esportiva");
    assert_eq!(casual.section.name, "Casual");
    assert_eq!(sports_upper.section.name, casual_upper.section.name);
    assert_ne!(sports_upper.section.id, casual_upper.section.id);
    assert_eq!(garment_names(sports_upper), ["Top"]);
    assert_eq!(garment_names(casual_upper), ["Top casual"]);
    assert_ne!(sports_upper.garments[0].id, casual_upper.garments[0].id);
}

#[test]
fn cat_03_returns_no_results_when_any_term_is_missing() {
    let catalog = sports_catalog();

    assert!(catalog.search_garments("top inexistente").is_empty());
    assert!(catalog.search_garments("top calção").is_empty());
    assert!(Catalog::new(vec![]).search_garments("").is_empty());
}

fn garment_names<'a>(result: &CatalogSearchSection<'a>) -> Vec<&'a str> {
    result
        .garments
        .iter()
        .map(|garment| garment.name.as_str())
        .collect()
}

fn sports_catalog() -> Catalog {
    Catalog::new(vec![sports_section()])
}

fn sports_section() -> CatalogSection {
    section(
        "Esportiva",
        &[],
        vec![
            section(
                "Parte Superior",
                &[
                    ("shirt", "Camisa esportiva"),
                    ("tank", "Regata"),
                    ("top", "Top"),
                ],
                vec![],
            ),
            section("Parte Inferior", &[("shorts", "Calção")], vec![]),
            section("Acessórios", &[], vec![]),
        ],
    )
}

fn section(name: &str, garments: &[(&str, &str)], sections: Vec<CatalogSection>) -> CatalogSection {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    let id = SectionId::new(format!("sec-{}", NEXT_ID.fetch_add(1, Ordering::Relaxed)));
    let mut built = CatalogSection::new(id, name);
    built.garments = garments
        .iter()
        .map(|&(id, name)| Garment::new(GarmentId::new(id), name))
        .collect();
    built.sections = sections;
    built
}
