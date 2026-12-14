use grade_core::catalog::{
    Catalog, CatalogError, CatalogImage, CatalogSection, Garment, GarmentCreationDraft, GarmentId,
    ImageFormat, ItemRepresentation, MAX_REPRESENTATION_IMAGE_BYTES, RepresentationError,
    SectionCreationDraft, SectionId, SizeGroup,
};
use grade_core::project::ProjectDraft;

#[test]
fn u02_and_cat_04_creates_sections_and_garments_with_default_sizes() {
    let mut catalog = Catalog::empty();

    let sports = catalog.create_section(None, " Esportiva ").unwrap();
    let upper = catalog
        .create_section(Some(&sports), "Parte Superior")
        .unwrap();
    let training = catalog
        .create_section(Some(&upper), "Treino técnico")
        .unwrap();
    let shirt = catalog
        .create_garment(&training, " Camisa de treino ")
        .unwrap();

    let section_names: Vec<_> = catalog
        .section_path(&training)
        .unwrap()
        .into_iter()
        .map(|s| s.name.as_str())
        .collect();
    assert_eq!(
        section_names,
        ["Esportiva", "Parte Superior", "Treino técnico"]
    );

    let (ancestors, garment) = catalog.garment_path(&shirt).unwrap();
    assert_eq!(ancestors.len(), 3);
    assert_eq!(garment.name, "Camisa de treino");
    assert_eq!(garment.representation, ItemRepresentation::None);
    assert_eq!(
        garment.size_groups,
        vec![SizeGroup {
            name: "Padrão".into(),
            sizes: ["PP", "P", "M", "G", "GG"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
        }]
    );

    let results = catalog.search_garments("treino tecnico camisa");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].section.id, sports);
    assert_eq!(results[0].sections[0].section.id, upper);
    assert_eq!(results[0].sections[0].sections[0].section.id, training);
    assert_eq!(results[0].sections[0].sections[0].garments[0].id, shirt);
}

#[test]
fn cat_04_validates_names_duplicates_and_contextual_creation() {
    let mut catalog = Catalog::empty();
    let sports = catalog.create_section(None, "Esportiva").unwrap();
    let casual = catalog.create_section(None, "Casual").unwrap();
    let sports_upper = catalog
        .create_section(Some(&sports), "Parte Superior")
        .unwrap();

    // Empty names and unknown parents are refused.
    assert_eq!(
        catalog.create_section(None, "   "),
        Err(CatalogError::EmptyName)
    );
    assert_eq!(
        catalog.create_section(Some(&SectionId::new("missing")), "Sub"),
        Err(CatalogError::UnknownParentSection)
    );
    assert_eq!(
        catalog.create_garment(&sports_upper, " \t "),
        Err(CatalogError::EmptyName)
    );
    assert_eq!(
        catalog.create_garment(&SectionId::new("missing"), "Camisa"),
        Err(CatalogError::UnknownParentSection)
    );

    // Same-type duplicate in same parent (ignoring case & accents) is refused.
    assert_eq!(
        catalog.create_section(None, "esportíva"),
        Err(CatalogError::DuplicateName)
    );
    assert_eq!(
        catalog.create_section(Some(&sports), "parte supérior"),
        Err(CatalogError::DuplicateName)
    );

    // Homonymous sections in different branches are allowed.
    let casual_upper = catalog
        .create_section(Some(&casual), "Parte Superior")
        .unwrap();
    assert_ne!(sports_upper, casual_upper);

    // A garment and a subsection with the same name in the same parent are distinct types.
    let jersey = catalog.create_garment(&sports_upper, "Regata").unwrap();
    assert!(
        catalog
            .create_section(Some(&sports_upper), "Regata")
            .is_ok()
    );
    assert_eq!(
        catalog.create_garment(&sports_upper, "regáta"),
        Err(CatalogError::DuplicateName)
    );
    assert!(catalog.garment(&jersey).is_some());

    // Canceling creation drafts leaves the catalog untouched.
    let sec_draft = SectionCreationDraft::new(Some(casual.clone()), "Cancelada");
    sec_draft.cancel();
    assert_eq!(catalog.section(&casual).unwrap().sections.len(), 1);

    let mut gar_draft = GarmentCreationDraft::new(casual_upper.clone(), "Top casual");
    assert_eq!(
        gar_draft.try_set_parent(None),
        Err(CatalogError::GarmentRequiresParentSection)
    );
    gar_draft.cancel();
    assert!(catalog.section(&casual_upper).unwrap().garments.is_empty());

    // Contextual garment creation from a project draft creates and selects it immediately.
    let mut project_draft = ProjectDraft::new("Copa 2026");
    let created = project_draft
        .create_garment_and_select(&mut catalog, &casual_upper, "Polo")
        .unwrap();
    assert_eq!(project_draft.garments(), std::slice::from_ref(&created));
    assert_eq!(catalog.garment(&created).unwrap().name, "Polo");
}

#[test]
fn cat_05_validates_icons_images_and_reversible_representation_edits() {
    assert_eq!(
        ItemRepresentation::lucide_icon("   "),
        Err(RepresentationError::InvalidIconName)
    );
    assert_eq!(
        ItemRepresentation::lucide_icon("Bad Icon!"),
        Err(RepresentationError::InvalidIconName)
    );
    assert_eq!(
        ItemRepresentation::lucide_icon("shirt-outline"),
        Ok(ItemRepresentation::LucideIcon("shirt-outline".into()))
    );

    // Empty, unsupported format, and >400 KB images are rejected.
    assert_eq!(
        CatalogImage::from_bytes(vec![]),
        Err(RepresentationError::EmptyImage)
    );
    assert_eq!(
        CatalogImage::from_bytes(b"GIF89a......".to_vec()),
        Err(RepresentationError::UnsupportedImageFormat)
    );
    let mut oversized_png = png_bytes();
    oversized_png.resize(MAX_REPRESENTATION_IMAGE_BYTES + 1, 0);
    assert_eq!(
        CatalogImage::from_bytes(oversized_png),
        Err(RepresentationError::ImageTooLarge {
            size: MAX_REPRESENTATION_IMAGE_BYTES + 1,
            max: MAX_REPRESENTATION_IMAGE_BYTES,
        })
    );

    // PNG, JPEG, and WebP up to 400 KB are accepted.
    assert_eq!(
        CatalogImage::from_bytes(png_bytes()).unwrap().format(),
        ImageFormat::Png
    );
    assert_eq!(
        CatalogImage::from_bytes(jpeg_bytes()).unwrap().format(),
        ImageFormat::Jpeg
    );
    let mut max_webp = webp_bytes();
    max_webp.resize(MAX_REPRESENTATION_IMAGE_BYTES, 0);
    assert_eq!(
        CatalogImage::from_bytes(max_webp).unwrap().format(),
        ImageFormat::Webp
    );

    // Removing or changing image in draft does not alter the catalog until saved.
    let mut catalog = Catalog::empty();
    let sports = catalog.create_section(None, "Esportiva").unwrap();
    let shirt = catalog.create_garment(&sports, "Camisa").unwrap();

    let mut draft = catalog.edit_garment(&shirt).unwrap();
    draft.set_image(png_bytes()).unwrap();
    catalog.save_garment_edit(draft).unwrap();
    assert!(matches!(
        catalog.garment(&shirt).unwrap().representation,
        ItemRepresentation::Image(_)
    ));

    let mut cancel_draft = catalog.edit_garment(&shirt).unwrap();
    cancel_draft.remove_representation();
    cancel_draft.set_name("Outro nome");
    cancel_draft.cancel();
    assert_eq!(catalog.garment(&shirt).unwrap().name, "Camisa");
    assert!(matches!(
        catalog.garment(&shirt).unwrap().representation,
        ItemRepresentation::Image(_)
    ));

    let mut save_draft = catalog.edit_garment(&shirt).unwrap();
    save_draft.remove_representation();
    catalog.save_garment_edit(save_draft).unwrap();
    assert_eq!(
        catalog.garment(&shirt).unwrap().representation,
        ItemRepresentation::None
    );
}

#[test]
fn u03_reversible_section_edit_move_and_cycle_prevention() {
    let mut catalog = Catalog::empty();
    let sports = catalog.create_section(None, "Esportiva").unwrap();
    let casual = catalog.create_section(None, "Casual").unwrap();
    let upper = catalog
        .create_section(Some(&sports), "Parte Superior")
        .unwrap();
    let lower = catalog
        .create_section(Some(&sports), "Parte Inferior")
        .unwrap();
    let training = catalog.create_section(Some(&upper), "Treino").unwrap();
    let top = catalog.create_garment(&training, "Top").unwrap();

    // U03 part 1: move section to another parent + change icon, then cancel.
    let mut draft = catalog.edit_section(&upper).unwrap();
    draft.set_parent(Some(casual.clone()));
    draft.set_lucide_icon("shirt").unwrap();
    draft.cancel();

    assert_eq!(
        catalog
            .section_path(&upper)
            .unwrap()
            .into_iter()
            .map(|s| s.id.clone())
            .collect::<Vec<_>>(),
        vec![sports.clone(), upper.clone()]
    );
    assert_eq!(
        catalog.section(&upper).unwrap().representation,
        ItemRepresentation::None
    );

    // U03 part 2: repeat and save -> applies both, keeps identity & descendants, updates search.
    let mut draft = catalog.edit_section(&upper).unwrap();
    draft.set_parent(Some(casual.clone()));
    draft.set_lucide_icon("shirt").unwrap();
    catalog.save_section_edit(draft).unwrap();

    assert_eq!(
        catalog.section(&upper).unwrap().representation,
        ItemRepresentation::LucideIcon("shirt".into())
    );
    assert_eq!(
        catalog
            .garment_path(&top)
            .unwrap()
            .0
            .into_iter()
            .map(|s| s.id.clone())
            .collect::<Vec<_>>(),
        vec![casual.clone(), upper.clone(), training.clone()]
    );
    let results = catalog.search_garments("casual top");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].section.id, casual);
    assert_eq!(results[0].sections[0].section.id, upper);
    assert_eq!(
        results[0].sections[0].section.representation,
        ItemRepresentation::LucideIcon("shirt".into())
    );

    // U03 part 3: prevent cycle (move into self or descendant).
    assert_eq!(
        catalog.can_move_section(&upper, Some(&upper)),
        Err(CatalogError::CannotMoveIntoSelf)
    );
    assert_eq!(
        catalog.can_move_section(&upper, Some(&training)),
        Err(CatalogError::CannotMoveIntoDescendant)
    );

    let mut cycle_draft = catalog.edit_section(&upper).unwrap();
    cycle_draft.set_parent(Some(training.clone()));
    assert_eq!(
        catalog.save_section_edit(cycle_draft),
        Err(CatalogError::CannotMoveIntoDescendant)
    );

    // Prevent name collision in target parent without corrupting original tree.
    let dup = catalog
        .create_section(Some(&sports), "Parte Superior")
        .unwrap();
    let mut collide = catalog.edit_section(&dup).unwrap();
    collide.set_parent(Some(casual.clone()));
    assert_eq!(
        catalog.save_section_edit(collide),
        Err(CatalogError::DuplicateName)
    );
    assert_eq!(catalog.section(&sports).unwrap().sections.len(), 2);
    assert_eq!(catalog.section(&sports).unwrap().sections[0].id, lower);

    // Editing without changing parent preserves sibling order.
    let mut rename_lower = catalog.edit_section(&lower).unwrap();
    rename_lower.set_name("Inferior");
    catalog.save_section_edit(rename_lower).unwrap();
    assert_eq!(catalog.section(&sports).unwrap().sections[0].id, lower);
    assert_eq!(
        catalog.section(&sports).unwrap().sections[0].name,
        "Inferior"
    );
}

#[test]
fn cat_06_moves_garment_preserving_identity_and_sizes() {
    let mut catalog = Catalog::empty();
    let upper = catalog.create_section(None, "Parte Superior").unwrap();
    let lower = catalog.create_section(None, "Parte Inferior").unwrap();
    let shirt = catalog.create_garment(&upper, "Camisa").unwrap();
    let existing = catalog.create_garment(&lower, "Camisa").unwrap();

    // Collision in target parent is rejected.
    let mut collide = catalog.edit_garment(&shirt).unwrap();
    collide.set_parent(lower.clone());
    assert_eq!(
        catalog.save_garment_edit(collide),
        Err(CatalogError::DuplicateName)
    );
    assert_eq!(catalog.garment_path(&shirt).unwrap().0[0].id, upper);

    // Renaming and moving together succeeds and preserves identity and size groups.
    let mut move_draft = catalog.edit_garment(&shirt).unwrap();
    move_draft.set_name("Camisa longa");
    move_draft.set_parent(lower.clone());
    move_draft.set_lucide_icon("tag").unwrap();
    catalog.save_garment_edit(move_draft).unwrap();

    let (path, moved) = catalog.garment_path(&shirt).unwrap();
    assert_eq!(path[0].id, lower);
    assert_eq!(moved.id, shirt);
    assert_eq!(moved.name, "Camisa longa");
    assert_eq!(moved.size_groups, vec![SizeGroup::default_standard()]);
    assert!(catalog.garment(&existing).is_some());
}

#[test]
fn u04_and_cat_07_blocks_unsafe_deletions_and_requires_confirmation() {
    let mut catalog = Catalog::empty();
    let sports = catalog.create_section(None, "Esportiva").unwrap();
    let upper = catalog
        .create_section(Some(&sports), "Parte Superior")
        .unwrap();
    let empty_sec = catalog.create_section(Some(&sports), "Acessórios").unwrap();
    let shirt = catalog.create_garment(&upper, "Camisa esportiva").unwrap();
    let shorts = catalog.create_garment(&upper, "Calção").unwrap();

    // Deleting a non-empty section (with subsection or with garments) is blocked before confirmation.
    assert_eq!(
        catalog.request_delete_section(&sports),
        Err(CatalogError::SectionNotEmpty)
    );
    assert_eq!(
        catalog.request_delete_section(&upper),
        Err(CatalogError::SectionNotEmpty)
    );

    // Empty section: canceling confirmation preserves it; confirming removes it.
    let sec_confirm = catalog.request_delete_section(&empty_sec).unwrap();
    assert!(sec_confirm.is_irreversible());
    assert_eq!(sec_confirm.section_name(), "Acessórios");
    sec_confirm.cancel();
    assert!(catalog.section(&empty_sec).is_some());

    let sec_confirm = catalog.request_delete_section(&empty_sec).unwrap();
    catalog.confirm_delete_section(sec_confirm).unwrap();
    assert!(catalog.section(&empty_sec).is_none());

    // Garment in use in a project cannot be deleted.
    let mut draft = ProjectDraft::new("Time A");
    draft.toggle_garment(&catalog, &shirt).unwrap();
    let mut project = draft.confirm().unwrap();
    assert_eq!(
        catalog.request_delete_garment(&shirt, &[&project]),
        Err(CatalogError::GarmentInUseInProject)
    );

    // Removing the garment from the project (LIS-03) keeps it in the catalog.
    assert!(project.remove_garment(&shirt));
    assert!(project.garments().is_empty());
    assert!(catalog.garment(&shirt).is_some());

    // Now garment deletion requests explicit confirmation with group/size scope.
    let gar_confirm = catalog.request_delete_garment(&shirt, &[&project]).unwrap();
    assert!(gar_confirm.is_irreversible());
    assert_eq!(gar_confirm.size_group_count(), 1);
    assert_eq!(gar_confirm.size_count(), 5);
    gar_confirm.cancel();
    assert!(catalog.garment(&shirt).is_some());

    let gar_confirm = catalog.request_delete_garment(&shirt, &[&project]).unwrap();
    let removed = catalog
        .confirm_delete_garment(gar_confirm, &[&project])
        .unwrap();
    assert_eq!(removed.id, shirt);
    assert!(catalog.garment(&shirt).is_none());
    assert_eq!(catalog.garment_count(), 1);

    // Deleting the last remaining garment in the catalog is blocked.
    assert_eq!(
        catalog.request_delete_garment(&shorts, &[&project]),
        Err(CatalogError::CannotDeleteLastGarment)
    );
    assert!(catalog.garment(&shorts).is_some());

    // Helper sanity: verify direct constructors still build valid entities.
    let _ = CatalogSection::new(SectionId::new("s"), "S");
    let _ = Garment::new(GarmentId::new("g"), "G");
}

#[test]
fn cat_04_to_07_edge_cases_root_move_self_rename_id_safety_and_stale_confirmations() {
    // Pre-existing "section-1" and "garment-1" never collide with newly allocated IDs.
    let mut seeded_sec = CatalogSection::new(SectionId::new("section-1"), "Raiz");
    seeded_sec
        .garments
        .push(Garment::new(GarmentId::new("garment-1"), "Base"));
    let mut catalog = Catalog::new(vec![seeded_sec]);

    let new_sec = catalog.create_section(None, "Nova").unwrap();
    assert_ne!(new_sec, SectionId::new("section-1"));
    let new_gar = catalog.create_garment(&new_sec, "camisa").unwrap();
    assert_ne!(new_gar, GarmentId::new("garment-1"));

    // Renaming an item with only case/accent changes does not collide with itself.
    let mut rename_self = catalog.edit_garment(&new_gar).unwrap();
    rename_self.set_name("Camisa");
    assert_eq!(
        rename_self.try_set_parent(None),
        Err(CatalogError::GarmentRequiresParentSection)
    );
    catalog.save_garment_edit(rename_self).unwrap();
    assert_eq!(catalog.garment(&new_gar).unwrap().name, "Camisa");

    // Creation drafts preserve representations on confirm.
    let mut sec_draft = SectionCreationDraft::new(Some(new_sec.clone()), "Filha");
    sec_draft.set_lucide_icon("folder").unwrap();
    let child = catalog.confirm_section_creation(sec_draft).unwrap();
    assert_eq!(
        catalog.section(&child).unwrap().representation,
        ItemRepresentation::LucideIcon("folder".into())
    );

    let mut gar_draft = GarmentCreationDraft::new(child.clone(), "Jaqueta");
    gar_draft.set_image(webp_bytes()).unwrap();
    let jacket = catalog.confirm_garment_creation(gar_draft).unwrap();
    assert!(matches!(
        catalog.garment(&jacket).unwrap().representation,
        ItemRepresentation::Image(ref img) if img.format() == ImageFormat::Webp
    ));

    // Moving a subsection up to root succeeds and rejects root name collision.
    let mut promote = catalog.edit_section(&child).unwrap();
    promote.set_parent(None);
    catalog.save_section_edit(promote).unwrap();
    assert_eq!(catalog.section_path(&child).unwrap().len(), 1);

    let sub_dup = catalog.create_section(Some(&new_sec), "Filha").unwrap();
    let mut collide_root = catalog.edit_section(&sub_dup).unwrap();
    collide_root.set_parent(None);
    assert_eq!(
        catalog.save_section_edit(collide_root),
        Err(CatalogError::DuplicateName)
    );

    // Stale deletion confirmations fail closed if state changed before confirmation.
    let stale_sec_confirm = catalog.request_delete_section(&sub_dup).unwrap();
    let blocker = catalog.create_garment(&sub_dup, "Colete").unwrap();
    assert_eq!(
        catalog.confirm_delete_section(stale_sec_confirm),
        Err(CatalogError::SectionNotEmpty)
    );

    let mut project = ProjectDraft::new("Teste").confirm().unwrap();
    let stale_gar_confirm = catalog
        .request_delete_garment(&blocker, &[&project])
        .unwrap();
    project.add_garment(&catalog, &blocker).unwrap();
    assert_eq!(
        catalog.confirm_delete_garment(stale_gar_confirm, &[&project]),
        Err(CatalogError::GarmentInUseInProject)
    );
}

fn png_bytes() -> Vec<u8> {
    let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
    bytes.extend_from_slice(&[0u8; 16]);
    bytes
}

fn jpeg_bytes() -> Vec<u8> {
    vec![0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46]
}

fn webp_bytes() -> Vec<u8> {
    let mut bytes = b"RIFF".to_vec();
    bytes.extend_from_slice(&12u32.to_le_bytes());
    bytes.extend_from_slice(b"WEBP");
    bytes.extend_from_slice(b"VP8 ");
    bytes
}
