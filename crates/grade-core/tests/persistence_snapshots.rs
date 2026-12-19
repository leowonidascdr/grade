use std::collections::{BTreeMap, HashMap};

use grade_core::areas::{Anchor, AreaSet, FitMode, Placement as AreaPlacement, SmartArea};
use grade_core::art::{
    ArtError, Artwork, Layout, Library, LibrarySnapshot, Operation, Origin, PieceId, Revision,
    SizeKey,
};
use grade_core::bindings::{
    BindingRole, Bindings, BindingsSnapshot, EditorObject, EditorSession, MasterSource,
    MasterStatus, SessionState,
};
use grade_core::catalog::{
    Catalog, CatalogError, CatalogImage, GarmentCreationDraft, ItemRepresentation,
    SectionCreationDraft,
};
use grade_core::elements::{
    AdaptiveSizing, ElementRule, ElementSet, ElementSetSnapshot, FixedSize, OverflowPolicy,
    PlacementRule, VariableField, VariableRule,
};
use grade_core::geometry::{Align, Insets, Point, Rect, Size};
use grade_core::grading::{Axis, SizeMark};
use grade_core::project::ProjectId;
use grade_core::sizing::{
    DimensionId, DimensionValue, MeasurementUnit, SizeGroup, SizeGroupId, SizeGroupPreset, SizeId,
    SizingError,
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

fn minimal_png() -> Vec<u8> {
    vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0]
}

#[test]
fn catalog_snapshot_roundtrip_preserves_hierarchy_representations_groups_and_sequences() {
    let mut catalog = Catalog::empty();

    let mut root_draft = SectionCreationDraft::new(None, "Esportiva");
    root_draft.set_lucide_icon("shirt").unwrap();
    let sports = catalog.confirm_section_creation(root_draft).unwrap();

    let mut sub_draft = SectionCreationDraft::new(Some(sports.clone()), "Parte Superior");
    sub_draft.set_image(minimal_png()).unwrap();
    let upper = catalog.confirm_section_creation(sub_draft).unwrap();

    let mut shirt_draft = GarmentCreationDraft::new(upper.clone(), "Camisa");
    shirt_draft.set_lucide_icon("tag").unwrap();
    let shirt = catalog.confirm_garment_creation(shirt_draft).unwrap();

    let regata = catalog.create_garment(&upper, "Regata").unwrap();

    let youth_sec = catalog.create_section(None, "Infantil").unwrap();
    let _youth_shirt = catalog.create_garment(&youth_sec, "Camisa").unwrap();

    let special_group = catalog
        .create_size_group(&shirt, "Infantil Especial", SizeGroupPreset::Standard)
        .unwrap();
    {
        let group = catalog.size_group_mut(&shirt, &special_group).unwrap();
        group.set_display_unit(MeasurementUnit::Millimeters);
        group.set_identification("INF-", "-B").unwrap();
        let sleeve = group.add_dimension("Manga").unwrap();
        let m_id = group.find_size_by_label("M").unwrap().id.clone();
        let g_id = group.find_size_by_label("G").unwrap().id.clone();
        let width_id = group.width_dimension_id().clone();
        group
            .set_physical_measurement(&m_id, &width_id, 500.0, MeasurementUnit::Millimeters)
            .unwrap();
        group
            .set_percentage_measurement(&g_id, &width_id, 110.0)
            .unwrap();
        // Awaiting-reference percentage on a custom dimension whose base is unset.
        group
            .set_percentage_measurement(&g_id, &sleeve, 105.0)
            .unwrap();
    }

    let snap = catalog.snapshot();
    let mut restored = Catalog::restore(snap).unwrap();
    assert_eq!(restored, catalog);

    let restored_group = restored.size_group(&shirt, &special_group).unwrap();
    assert_eq!(restored_group.display_unit(), MeasurementUnit::Millimeters);
    assert_eq!(restored_group.identification(), ("INF-", "-B"));
    let g_id = restored_group.find_size_by_label("G").unwrap().id.clone();
    let width_id = restored_group.width_dimension_id().clone();
    assert_eq!(
        restored_group
            .resolve_measurement(&g_id, &width_id)
            .unwrap()
            .mm(),
        Some(550.0)
    );
    assert_eq!(
        restored_group.print_label(&g_id).unwrap(),
        "INF-G-B".to_string()
    );
    assert_eq!(restored.garment(&regata).unwrap().size_groups.len(), 1);

    // Subsequent allocations after restore must never collide with existing IDs.
    let new_sec = restored.create_section(None, "Casual").unwrap();
    let new_garment = restored.create_garment(&new_sec, "Polo").unwrap();
    let new_group = restored
        .create_size_group(&new_garment, "Slim", SizeGroupPreset::Empty)
        .unwrap();
    assert_ne!(new_sec, sports);
    assert_ne!(new_garment, shirt);
    assert_ne!(new_group, special_group);
}

#[test]
fn catalog_and_sizing_restore_reject_corrupted_invariants() {
    let mut catalog = Catalog::empty();
    let sec = catalog.create_section(None, "Esportiva").unwrap();
    let shirt = catalog.create_garment(&sec, "Camisa").unwrap();
    let base_snap = catalog.snapshot();

    // 1. Duplicate sibling section names (accent/case insensitive).
    let mut dup_sec = base_snap.clone();
    let mut clone_sec = dup_sec.sections[0].clone();
    clone_sec.id = grade_core::catalog::SectionId::new("section-99");
    clone_sec.name = "esportíva".to_string();
    clone_sec.garments.clear();
    dup_sec.sections.push(clone_sec);
    assert_eq!(Catalog::restore(dup_sec), Err(CatalogError::DuplicateName));

    // 2. Duplicate section ID across tree.
    let mut dup_id = base_snap.clone();
    let mut child = dup_id.sections[0].clone();
    child.name = "Outra".to_string();
    child.garments.clear();
    dup_id.sections[0].sections.push(child);
    assert_eq!(Catalog::restore(dup_id), Err(CatalogError::InvalidSnapshot));

    // 3. Invalid icon name in snapshot.
    let mut bad_icon = base_snap.clone();
    bad_icon.sections[0].representation = ItemRepresentation::LucideIcon("BAD ICON!".to_string());
    assert!(matches!(
        Catalog::restore(bad_icon),
        Err(CatalogError::Representation(_))
    ));

    // 4. Zero sequence counter rejected.
    let mut zero_seq = base_snap.clone();
    zero_seq.next_section_seq = 0;
    assert_eq!(
        Catalog::restore(zero_seq),
        Err(CatalogError::InvalidSnapshot)
    );

    // 5. Sizing snapshot: percentage on reference size rejected.
    let group_snap = catalog.garment(&shirt).unwrap().size_groups[0].snapshot();
    let ref_id = group_snap.reference_size.clone().unwrap();
    let width_id = group_snap.dimensions[0].id.clone();

    let mut pct_on_ref = group_snap.clone();
    pct_on_ref
        .sizes
        .iter_mut()
        .find(|s| s.id == ref_id)
        .unwrap()
        .values
        .insert(
            width_id.as_str().to_string(),
            DimensionValue::PercentOfReference(100.0),
        );
    assert_eq!(
        SizeGroup::restore(pct_on_ref),
        Err(SizingError::ReferenceCannotUsePercentage)
    );

    // 6. Sizing snapshot: measurement referencing unknown dimension ID rejected.
    let mut unknown_dim = group_snap.clone();
    unknown_dim.sizes[0].values.insert(
        "dimension-ghost".to_string(),
        DimensionValue::PhysicalMm(500.0),
    );
    assert_eq!(
        SizeGroup::restore(unknown_dim),
        Err(SizingError::UnknownDimension)
    );

    // 7. Sizing snapshot: NaN physical value rejected.
    let mut nan_val = group_snap.clone();
    nan_val.sizes[0].values.insert(
        width_id.as_str().to_string(),
        DimensionValue::PhysicalMm(f64::NAN),
    );
    assert_eq!(
        SizeGroup::restore(nan_val),
        Err(SizingError::InvalidPhysicalValue)
    );

    // 8. Sizing snapshot: missing reference size target rejected.
    let mut ghost_ref = group_snap;
    ghost_ref.reference_size = Some(SizeId::new("size-missing"));
    assert_eq!(SizeGroup::restore(ghost_ref), Err(SizingError::UnknownSize));
}

#[test]
fn library_snapshot_roundtrip_preserves_full_artwork_and_monotonic_revisions() {
    let session = connected_session();
    let group = SizeGroup::new_standard(SizeGroupId::new("group-std"), "Padrão");
    let m_id = group.find_size_by_label("M").unwrap().id.clone();
    let g_id = group.find_size_by_label("G").unwrap().id.clone();
    let m_key = SizeKey {
        group: group.id.clone(),
        size: m_id.clone(),
    };
    let g_key = SizeKey {
        group: group.id.clone(),
        size: g_id.clone(),
    };

    let mut art = Artwork::default();
    let front_id = art
        .add_piece("Frente", Origin::Rectangle, Operation::Both)
        .unwrap();
    {
        let front = art.piece_mut(front_id).unwrap();
        front
            .set_rectangle(m_key.clone(), Size::new(500.0, 700.0))
            .unwrap();
        front.layouts.insert(
            m_key.clone(),
            Layout {
                bleed: Insets {
                    left: 6.0,
                    right: 14.0,
                    top: 18.0,
                    bottom: 10.0,
                },
                horizontal: Align::Center,
                vertical: Align::Start,
                offset: Point { x: 2.0, y: -1.5 },
            },
        );
        front
            .bindings
            .set_master(
                &session,
                MasterSource {
                    reference: "/artes/frente.tdraw".to_string(),
                    fingerprint: "a".repeat(64),
                },
            )
            .unwrap();
        front
            .bindings
            .bind(
                &session,
                m_key.clone(),
                BindingRole::Background,
                EditorObject {
                    page_id: "p1".to_string(),
                    layer_id: "l1".to_string(),
                    object_id: "bg-1".to_string(),
                    dimensions: Size::new(500.0, 700.0),
                },
            )
            .unwrap();

        front
            .areas
            .set_anchor(
                "peito",
                Anchor::Relative(
                    Align::End,
                    Align::End,
                    Point {
                        x: -40.0,
                        y: -120.0,
                    },
                ),
            )
            .unwrap();
        front
            .areas
            .set_anchor("fixo", Anchor::Fixed(Point { x: 50.0, y: 60.0 }))
            .unwrap();

        let mut crest_area = SmartArea::new("escudo", Rect::new(300.0, 500.0, 90.0, 90.0));
        crest_area.margin = Insets {
            left: 2.0,
            right: 2.0,
            top: 2.0,
            bottom: 2.0,
        };
        crest_area.fit = FitMode::Inside;
        crest_area.placement = AreaPlacement::Anchored {
            anchor_id: "peito".to_string(),
            offset: Point { x: 0.0, y: 0.0 },
            align_x: Align::Center,
            align_y: Align::Center,
        };
        crest_area.vector_objects = vec!["logo-1".to_string()];
        crest_area
            .overrides
            .insert(g_key.clone(), Rect::new(320.0, 520.0, 95.0, 95.0));
        front.areas.add_area(crest_area).unwrap();

        front
            .elements
            .set_rule("bg-1", ElementRule::BaseArt)
            .unwrap();
        front
            .elements
            .set_rule(
                "logo-1",
                ElementRule::Protected {
                    size: FixedSize::FitWithin(Size::new(80.0, 80.0)),
                    placement: Some(PlacementRule {
                        anchor_id: "escudo".to_string(),
                        align_x: Align::Center,
                        align_y: Align::Center,
                        offset: Point::default(),
                        insets: Insets::default(),
                    }),
                },
            )
            .unwrap();
        let mut table = HashMap::new();
        table.insert(m_key.clone(), FixedSize::WidthMm(120.0));
        front
            .elements
            .set_rule(
                "patrocinio-1",
                ElementRule::Adaptive {
                    sizing: AdaptiveSizing::SizeTable(table),
                    placement: None,
                },
            )
            .unwrap();
        front
            .elements
            .set_rule(
                "nome-1",
                ElementRule::Variable(VariableRule {
                    field: VariableField::Name,
                    font_family: "Liberation Sans".to_string(),
                    height_mm: 55.0,
                    min_height_mm: 32.0,
                    tracking_mm: 0.0,
                    min_tracking_mm: Some(-1.5),
                    max_width_mm: 240.0,
                    align: Align::Center,
                    uppercase: true,
                    overflow_policy: OverflowPolicy::FitWithinLimits,
                    placement: None,
                }),
            )
            .unwrap();
    }

    let back_id = art
        .add_piece("Costas", Origin::BaseGrading, Operation::Personalize)
        .unwrap();
    {
        let back = art.piece_mut(back_id).unwrap();
        back.bindings
            .set_master(
                &session,
                MasterSource {
                    reference: "/artes/costas.tdraw".to_string(),
                    fingerprint: "b".repeat(64),
                },
            )
            .unwrap();
        back.bindings
            .bind(
                &session,
                m_key.clone(),
                BindingRole::Mold,
                EditorObject {
                    page_id: "p1".to_string(),
                    layer_id: "l1".to_string(),
                    object_id: "mold-m".to_string(),
                    dimensions: Size::new(500.0, 700.0),
                },
            )
            .unwrap();
        back.start_grading(
            &group,
            &m_id,
            SizeMark {
                anchor: Point { x: 20.0, y: 20.0 },
                height_mm: 10.0,
                suffix: "-G".to_string(),
            },
        )
        .unwrap();
        back.grade_from(&group, &m_id, &g_id, Axis::Width, "+20")
            .unwrap();
    }

    let mut library = Library::default();
    let v1 = library.save("Camisa Raglan", &art).unwrap();
    assert_eq!(v1.version, 1);

    // Modify artwork and save v2; v1 must remain intact.
    let mut art_v2 = art.clone();
    art_v2
        .piece_mut(front_id)
        .unwrap()
        .set_rectangle(g_key.clone(), Size::new(520.0, 728.0))
        .unwrap();
    let v2 = library.save("Camisa Raglan", &art_v2).unwrap();
    assert_eq!(v2.version, 2);

    let snap = library.snapshot();
    let mut restored = Library::restore(snap).unwrap();
    assert_eq!(restored.get(&v1), library.get(&v1));
    assert_eq!(restored.get(&v2), library.get(&v2));
    assert_eq!(restored.revisions().count(), 2);

    // Saving a new revision after restore continues monotonically at v3.
    let v3 = restored.save("camisa raglan", &art_v2).unwrap();
    assert_eq!(
        v3,
        Revision {
            name: "Camisa Raglan".to_string(),
            version: 3
        }
    );

    // Adding a piece to restored artwork must allocate a non-colliding PieceId.
    let mut restored_art = restored.get(&v1).unwrap().clone();
    let sleeve_id = restored_art
        .add_piece("Manga", Origin::ReadyMold, Operation::Adapt)
        .unwrap();
    assert_ne!(sleeve_id, front_id);
    assert_ne!(sleeve_id, back_id);

    // Ensure group variable remains used cleanly.
    let _ = group.revision();
}

#[test]
fn library_retains_all_revisions_blocks_in_use_delete_and_never_reuses_version_numbers() {
    let mut art = Artwork::default();
    let _ = art
        .add_piece("Frente", Origin::ReadyMold, Operation::Personalize)
        .unwrap();

    let mut library = Library::default();
    let v1 = library.save("Camisa Oficial", &art).unwrap();
    let v2 = library.save("Camisa Oficial", &art).unwrap();
    let v3 = library.save("Camisa Oficial", &art).unwrap();
    assert_eq!((v1.version, v2.version, v3.version), (1, 2, 3));

    // Deleting a revision referenced by any project MUST be blocked (D01 Option 1).
    let in_use = library.delete_revision(&v1, &[ProjectId::new("proj-time-a")]);
    assert_eq!(in_use, Err(ArtError::RevisionInUse));
    assert!(library.get(&v1).is_some());

    // Deleting an unused latest revision succeeds, AND version 3 is NEVER reused.
    let removed = library.delete_revision(&v3, &[]).unwrap();
    assert_eq!(removed.revision(), Some(&v3));
    assert!(library.get(&v3).is_none());

    let v4 = library.save("Camisa Oficial", &art).unwrap();
    assert_eq!(v4.version, 4);

    // Roundtrip preserves next monotonic version even after deleting v4!
    library.delete_revision(&v4, &[]).unwrap();
    let mut restored = Library::restore(library.snapshot()).unwrap();
    let v5 = restored.save("Camisa Oficial", &art).unwrap();
    assert_eq!(v5.version, 5);
}

#[test]
fn library_and_component_restore_reject_corrupted_snapshots() {
    // 1. Bindings with no master but non-Unset status rejected.
    let bad_bindings = BindingsSnapshot {
        master: None,
        master_status: MasterStatus::Valid,
        items: Vec::new(),
        invalidated: Default::default(),
        next_id: Default::default(),
    };
    assert!(Bindings::restore(bad_bindings).is_err());

    // 2. ElementSet with invalid rule (min_height > height) rejected.
    let mut rules = BTreeMap::new();
    rules.insert(
        "nome".to_string(),
        ElementRule::Variable(VariableRule {
            field: VariableField::Name,
            font_family: "Sans".to_string(),
            height_mm: 20.0,
            min_height_mm: 40.0,
            tracking_mm: 0.0,
            min_tracking_mm: None,
            max_width_mm: 100.0,
            align: Align::Center,
            uppercase: false,
            overflow_policy: OverflowPolicy::Block,
            placement: None,
        }),
    );
    assert!(ElementSet::restore(ElementSetSnapshot { rules }).is_err());

    // 3. AreaSet with anchored area referencing missing anchor rejected.
    let mut areas = BTreeMap::new();
    let mut bad_area = SmartArea::new("escudo", Rect::new(0.0, 0.0, 50.0, 50.0));
    bad_area.placement = AreaPlacement::Anchored {
        anchor_id: "ghost-anchor".to_string(),
        offset: Point::default(),
        align_x: Align::Center,
        align_y: Align::Center,
    };
    areas.insert("escudo".to_string(), bad_area);
    assert!(AreaSet::restore(BTreeMap::new(), areas).is_err());

    // 4. Library with version 0 or empty model rejected.
    let bad_lib = LibrarySnapshot {
        revisions: vec![(
            Revision {
                name: "Vazio".to_string(),
                version: 0,
            },
            Artwork::default().snapshot(),
        )],
        next_version_by_model: BTreeMap::new(),
    };
    assert!(Library::restore(bad_lib).is_err());

    // 5. Oversized (> 400 KB) and invalid-magic images rejected on CatalogImage and restore (M9).
    let mut oversized_png = minimal_png();
    oversized_png.resize(grade_core::catalog::MAX_REPRESENTATION_IMAGE_BYTES + 1, 0);
    assert!(CatalogImage::from_bytes(oversized_png).is_err());
    assert!(CatalogImage::from_bytes(b"NOT_AN_IMAGE_HEADER".to_vec()).is_err());

    // 6. PieceId::from_raw rejects 0 and usize::MAX (H6).
    assert_eq!(PieceId::from_raw(0), None);
    assert_eq!(PieceId::from_raw(usize::MAX), None);
    assert!(PieceId::from_raw(1).is_some());

    // 7. Library::save rejects combining-mark-only name (M3).
    let mut art = Artwork::default();
    let _ = art
        .add_piece("Frente", Origin::ReadyMold, Operation::Personalize)
        .unwrap();
    let mut lib = Library::default();
    assert_eq!(lib.save("\u{0301}", &art), Err(ArtError::EmptyName));

    // 8. Library::restore rejects next_version_by_model regression below existing revision (H7).
    let mut lib_ok = Library::default();
    let _ = lib_ok.save("Camisa", &art).unwrap();
    let _ = lib_ok.save("Camisa", &art).unwrap();
    let mut regressed_lib = lib_ok.snapshot();
    regressed_lib
        .next_version_by_model
        .insert("camisa".to_string(), 2); // must be >= 3
    assert_eq!(
        Library::restore(regressed_lib),
        Err(ArtError::InvalidSnapshot)
    );

    // 9. Bindings::restore rejects unresolved status with cleared invalidation flags & identical Changed (M1).
    let src = MasterSource {
        reference: "/artes/a.tdraw".to_string(),
        fingerprint: "a".repeat(64),
    };
    let same_changed = BindingsSnapshot {
        master: Some(src.clone()),
        master_status: MasterStatus::Changed(src.clone()),
        items: Vec::new(),
        invalidated: grade_core::bindings::InvalidatedDeps {
            areas: true,
            preview: true,
            preflight: true,
            revision: 1,
        },
        next_id: Default::default(),
    };
    assert!(Bindings::restore(same_changed).is_err());
    let missing_not_invalidated = BindingsSnapshot {
        master: Some(src),
        master_status: MasterStatus::Missing,
        items: Vec::new(),
        invalidated: grade_core::bindings::InvalidatedDeps {
            areas: false,
            preview: false,
            preflight: false,
            revision: 1,
        },
        next_id: Default::default(),
    };
    assert!(Bindings::restore(missing_not_invalidated).is_err());

    // 10. Blank/untrimmed SizeKey rejected in AreaSet overrides and ElementSet SizeTable (M2).
    let mut areas_bad_key = BTreeMap::new();
    let mut area_with_bad_override = SmartArea::new("z1", Rect::new(0.0, 0.0, 50.0, 50.0));
    area_with_bad_override.overrides.insert(
        SizeKey {
            group: SizeGroupId::new("  "),
            size: SizeId::new("M"),
        },
        Rect::new(0.0, 0.0, 40.0, 40.0),
    );
    areas_bad_key.insert("z1".to_string(), area_with_bad_override);
    assert!(AreaSet::restore(BTreeMap::new(), areas_bad_key).is_err());

    let mut bad_table = HashMap::new();
    bad_table.insert(
        SizeKey {
            group: SizeGroupId::new(" group-1 "),
            size: SizeId::new("M"),
        },
        FixedSize::WidthMm(50.0),
    );
    let mut rules_bad_key = BTreeMap::new();
    rules_bad_key.insert(
        "obj-1".to_string(),
        ElementRule::Adaptive {
            sizing: AdaptiveSizing::SizeTable(bad_table),
            placement: None,
        },
    );
    assert!(
        ElementSet::restore(ElementSetSnapshot {
            rules: rules_bad_key
        })
        .is_err()
    );

    // 11. Untrimmed IDs and u64::MAX sequence counters rejected in Catalog::restore (M4, M5).
    let mut c = Catalog::empty();
    let _ = c.create_section(None, "Esportiva").unwrap();
    let mut untrimmed_snap = c.snapshot();
    untrimmed_snap.sections[0].name = " Esportiva ".to_string();
    assert_eq!(
        Catalog::restore(untrimmed_snap),
        Err(CatalogError::InvalidSnapshot)
    );
    let mut max_seq_snap = c.snapshot();
    max_seq_snap.next_section_seq = u64::MAX;
    assert_eq!(
        Catalog::restore(max_seq_snap),
        Err(CatalogError::InvalidSnapshot)
    );
    let _ = DimensionId::new("d");
}
