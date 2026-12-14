use std::num::NonZeroU64;

use grade_core::catalog::{Catalog, CatalogError, GarmentId};
use grade_core::sizing::{
    DemandLine, DemandReviewReason, DemandStatus, MeasurementUnit, ResolvedMeasurement,
    SizeGroupPreset, SizingError,
};

#[test]
fn u06_physical_and_percentage_measurements_with_reference_guards() {
    let (mut catalog, shirt, _) = catalog_with_two_garments();
    let group_id = catalog
        .create_size_group(&shirt, "Jogador", SizeGroupPreset::Standard)
        .unwrap();

    let group = catalog.size_group_mut(&shirt, &group_id).unwrap();
    let width = group.width_dimension_id().clone();
    let height = group.height_dimension_id().clone();
    let size_m = group.find_size_by_label("M").unwrap().id.clone();
    let size_g = group.find_size_by_label("G").unwrap().id.clone();

    // Standard preset starts with M as reference and empty measurements.
    assert_eq!(group.reference_size(), Some(&size_m));
    assert_eq!(
        group.resolve_measurement(&size_m, &width).unwrap(),
        ResolvedMeasurement::Unset
    );

    // U06: M width = 50 cm, G width = 110% -> G = 55 cm (550 mm).
    group
        .set_physical_measurement(&size_m, &width, 50.0, MeasurementUnit::Centimeters)
        .unwrap();
    group
        .set_percentage_measurement(&size_g, &width, 110.0)
        .unwrap();

    let g_width = group.resolve_measurement(&size_g, &width).unwrap();
    assert_eq!(
        g_width,
        ResolvedMeasurement::Calculated {
            mm: 550.0,
            percent: 110.0,
            reference_mm: 500.0,
        }
    );
    assert_approx(g_width.in_unit(MeasurementUnit::Centimeters).unwrap(), 55.0);
    assert_approx(
        g_width.in_unit(MeasurementUnit::Millimeters).unwrap(),
        550.0,
    );

    // Height stays independent of width.
    assert_eq!(
        group.resolve_measurement(&size_g, &height).unwrap(),
        ResolvedMeasurement::Unset
    );

    // Changing display unit preserves the exact physical length.
    group.set_display_unit(MeasurementUnit::Millimeters);
    assert_approx(
        group
            .resolve_measurement(&size_m, &width)
            .unwrap()
            .in_unit(MeasurementUnit::Millimeters)
            .unwrap(),
        500.0,
    );
    group.set_display_unit(MeasurementUnit::Centimeters);
    assert_approx(
        group
            .resolve_measurement(&size_m, &width)
            .unwrap()
            .in_unit(MeasurementUnit::Centimeters)
            .unwrap(),
        50.0,
    );

    // U06: reference size cannot have a percentage of itself.
    assert_eq!(
        group.set_percentage_measurement(&size_m, &width, 100.0),
        Err(SizingError::ReferenceCannotUsePercentage)
    );

    // U06: reference size in use by active proportions cannot be deleted.
    assert_eq!(
        group.request_delete_size(&size_m),
        Err(SizingError::ReferenceInUseByProportions)
    );

    // Invalid physical and percentage values are rejected.
    for bad in [0.0, -5.0, f64::NAN, f64::INFINITY] {
        assert_eq!(
            group.set_physical_measurement(&size_m, &height, bad, MeasurementUnit::Centimeters),
            Err(SizingError::InvalidPhysicalValue)
        );
        assert_eq!(
            group.set_percentage_measurement(&size_g, &height, bad),
            Err(SizingError::InvalidPercentage)
        );
    }

    // U06: clearing M width leaves G awaiting base (never zero).
    assert!(group.clear_measurement(&size_m, &width).unwrap());
    let awaiting = group.resolve_measurement(&size_g, &width).unwrap();
    assert_eq!(
        awaiting,
        ResolvedMeasurement::AwaitingReference { percent: 110.0 }
    );
    assert_eq!(awaiting.mm(), None);
    assert_eq!(group.sizes_awaiting_reference(), vec![(size_g, width)]);
}

#[test]
fn tam_01_and_tam_02_creates_renames_moves_and_deletes_size_groups() {
    let (mut catalog, shirt, shorts) = catalog_with_two_garments();

    // Unique group names within the same garment (ignoring case and accents).
    let goalie = catalog
        .create_size_group(&shirt, "Goleiro", SizeGroupPreset::Standard)
        .unwrap();
    let player = catalog
        .create_size_group(&shirt, "Jogador", SizeGroupPreset::Empty)
        .unwrap();
    assert_eq!(
        catalog.create_size_group(&shirt, "goleíro", SizeGroupPreset::Empty),
        Err(CatalogError::DuplicateName)
    );
    assert_eq!(
        catalog.create_size_group(&shirt, "  ", SizeGroupPreset::Empty),
        Err(CatalogError::EmptyName)
    );

    // Empty preset starts with no sizes, no reference, and initial dimensions Largura/Altura.
    let player_group = catalog.size_group(&shirt, &player).unwrap();
    assert!(player_group.sizes().is_empty());
    assert_eq!(player_group.reference_size(), None);
    assert_eq!(player_group.dimension_names(), vec!["Largura", "Altura"]);

    // Configure measurements on Goalie before moving it to another garment.
    {
        let g = catalog.size_group_mut(&shirt, &goalie).unwrap();
        let width = g.width_dimension_id().clone();
        let m = g.find_size_by_label("M").unwrap().id.clone();
        g.set_physical_measurement(&m, &width, 54.0, MeasurementUnit::Centimeters)
            .unwrap();
    }

    // Renaming enforces uniqueness within the garment.
    assert_eq!(
        catalog.rename_size_group(&shirt, &player, "Goleiro"),
        Err(CatalogError::DuplicateName)
    );
    catalog
        .rename_size_group(&shirt, &player, "Reserva")
        .unwrap();
    assert_eq!(catalog.size_group(&shirt, &player).unwrap().name, "Reserva");

    // Collision in target garment blocks move without losing data.
    let existing_in_shorts = catalog
        .create_size_group(&shorts, "Goleiro", SizeGroupPreset::Empty)
        .unwrap();
    assert_eq!(
        catalog.move_size_group(&shirt, &goalie, &shorts),
        Err(CatalogError::DuplicateName)
    );
    assert!(catalog.size_group(&shirt, &goalie).is_some());

    // Remove colliding group after explicit confirmation (cancel first preserves it).
    let del = catalog
        .request_delete_size_group(&shorts, &existing_in_shorts)
        .unwrap();
    assert!(del.is_irreversible());
    del.cancel();
    assert!(catalog.size_group(&shorts, &existing_in_shorts).is_some());

    let del = catalog
        .request_delete_size_group(&shorts, &existing_in_shorts)
        .unwrap();
    catalog.confirm_delete_size_group(del).unwrap();
    assert!(catalog.size_group(&shorts, &existing_in_shorts).is_none());

    // Moving now succeeds and preserves sizes, reference, and measurements.
    catalog.move_size_group(&shirt, &goalie, &shorts).unwrap();
    assert!(catalog.size_group(&shirt, &goalie).is_none());
    let moved = catalog.size_group(&shorts, &goalie).unwrap();
    let m = moved.find_size_by_label("M").unwrap().id.clone();
    assert_eq!(moved.reference_size(), Some(&m));
    assert_eq!(
        moved
            .resolve_measurement(&m, moved.width_dimension_id())
            .unwrap()
            .mm(),
        Some(540.0)
    );
}

#[test]
fn tam_03_med_01_and_med_03_custom_sizes_dimensions_and_reference_swap() {
    let (mut catalog, shirt, _) = catalog_with_two_garments();
    let group_id = catalog
        .create_size_group(&shirt, "Infantil", SizeGroupPreset::Empty)
        .unwrap();
    let group = catalog.size_group_mut(&shirt, &group_id).unwrap();

    // Custom numeric, kids, and alphabetic labels.
    let s4 = group.add_size("4").unwrap();
    let s6 = group.add_size("6").unwrap();
    let s8 = group.add_size("8").unwrap();
    assert_eq!(group.add_size(" "), Err(SizingError::EmptyName));
    assert_eq!(group.add_size("6"), Err(SizingError::DuplicateSizeLabel));

    // Rename size and check previous label returned.
    assert_eq!(group.rename_size(&s8, "8 anos").unwrap(), "8");
    assert_eq!(
        group.rename_size(&s8, "6"),
        Err(SizingError::DuplicateSizeLabel)
    );

    // MED-01: custom dimension propagates to every size in the group.
    let sleeve = group.add_dimension("Manga").unwrap();
    assert_eq!(
        group.add_dimension("manga"),
        Err(SizingError::DuplicateDimensionName)
    );
    assert_eq!(
        group.add_dimension("LARGURA"),
        Err(SizingError::DuplicateDimensionName)
    );
    assert_eq!(
        group.resolve_measurement(&s4, &sleeve).unwrap(),
        ResolvedMeasurement::Unset
    );

    // Set initial reference s6 (with physical width and sleeve) and percentage on s8.
    let width = group.width_dimension_id().clone();
    group
        .set_physical_measurement(&s6, &width, 36.0, MeasurementUnit::Centimeters)
        .unwrap();
    group
        .set_physical_measurement(&s6, &sleeve, 18.0, MeasurementUnit::Centimeters)
        .unwrap();

    let init_ref = group.request_change_reference(&s6).unwrap();
    assert!(!init_ref.has_active_proportions());
    group.confirm_change_reference(init_ref).unwrap();

    group
        .set_percentage_measurement(&s8, &width, 110.0)
        .unwrap();
    group
        .set_percentage_measurement(&s8, &sleeve, 105.0)
        .unwrap();

    // MED-03: a size with active percentages cannot be promoted directly to reference.
    assert_eq!(
        group.request_change_reference(&s8),
        Err(SizingError::TargetHasActivePercentages)
    );

    // Set physical width (but NOT sleeve) on s4 and preview swapping reference to s4.
    group
        .set_physical_measurement(&s4, &width, 32.0, MeasurementUnit::Centimeters)
        .unwrap();
    let swap = group.request_change_reference(&s4).unwrap();
    assert!(swap.has_active_proportions());
    assert_eq!(swap.previous_reference(), Some(&s6));
    assert_eq!(swap.new_reference(), &s4);
    assert_eq!(
        swap.affected_awaiting_dimensions(),
        &[(s8.clone(), sleeve.clone())]
    );

    // Canceling swap keeps s6 as reference and preserves revision.
    let before_rev = group.revision();
    swap.cancel();
    assert_eq!(group.reference_size(), Some(&s6));
    assert_eq!(group.revision(), before_rev);

    // Confirming swap updates reference, invalidates dependents (revision++),
    // recalculates width against s4, and leaves sleeve awaiting base (never zero).
    let swap = group.request_change_reference(&s4).unwrap();
    let outcome = group.confirm_change_reference(swap).unwrap();
    assert!(outcome.invalidated_dependents);
    assert_eq!(outcome.awaiting_review, vec![(s8.clone(), sleeve.clone())]);
    assert!(group.revision() > before_rev);
    assert_approx(
        group
            .resolve_measurement(&s8, &width)
            .unwrap()
            .mm()
            .unwrap(),
        352.0,
    );
    assert_eq!(
        group.resolve_measurement(&s8, &sleeve).unwrap(),
        ResolvedMeasurement::AwaitingReference { percent: 105.0 }
    );

    // Now s6 is no longer the reference and can be deleted after confirmation.
    let del_s6 = group.request_delete_size(&s6).unwrap();
    assert!(del_s6.is_irreversible());
    del_s6.cancel();
    assert!(group.size(&s6).is_some());

    let del_s6 = group.request_delete_size(&s6).unwrap();
    group.confirm_delete_size(del_s6).unwrap();
    assert!(group.size(&s6).is_none());
}

#[test]
fn u07_tam_04_and_med_04_infers_contextual_demand_and_graduation_summary() {
    let (mut catalog, shirt, _) = catalog_with_two_garments();
    let player = catalog
        .create_size_group(&shirt, "Jogador", SizeGroupPreset::Standard)
        .unwrap();
    let goalie = catalog
        .create_size_group(&shirt, "Goleiro", SizeGroupPreset::Standard)
        .unwrap();

    // Give M different widths in Jogador (50 cm) vs Goleiro (56 cm).
    {
        let g = catalog.size_group_mut(&shirt, &player).unwrap();
        let w = g.width_dimension_id().clone();
        let m = g.find_size_by_label("M").unwrap().id.clone();
        let gg = g.find_size_by_label("GG").unwrap().id.clone();
        g.set_physical_measurement(&m, &w, 50.0, MeasurementUnit::Centimeters)
            .unwrap();
        g.set_percentage_measurement(&gg, &w, 120.0).unwrap();
    }
    {
        let g = catalog.size_group_mut(&shirt, &goalie).unwrap();
        let w = g.width_dimension_id().clone();
        let m = g.find_size_by_label("M").unwrap().id.clone();
        g.set_physical_measurement(&m, &w, 56.0, MeasurementUnit::Centimeters)
            .unwrap();
    }

    // U07: two M lines in distinct groups (qty 1 and 2) + one unknown label "XGG" + one missing group.
    let lines = vec![
        DemandLine {
            garment_id: shirt.clone(),
            group_id: Some(player.clone()),
            size_label: "M".into(),
            quantity: NonZeroU64::new(1).unwrap(),
        },
        DemandLine {
            garment_id: shirt.clone(),
            group_id: Some(goalie.clone()),
            size_label: "M".into(),
            quantity: NonZeroU64::new(2).unwrap(),
        },
        DemandLine {
            garment_id: shirt.clone(),
            group_id: Some(player.clone()),
            size_label: "m".into(),
            quantity: NonZeroU64::new(3).unwrap(),
        },
        DemandLine {
            garment_id: shirt.clone(),
            group_id: Some(player.clone()),
            size_label: "GG".into(),
            quantity: NonZeroU64::new(1).unwrap(),
        },
        DemandLine {
            garment_id: shirt.clone(),
            group_id: Some(player.clone()),
            size_label: "XGG".into(),
            quantity: NonZeroU64::new(2).unwrap(),
        },
        DemandLine {
            garment_id: shirt.clone(),
            group_id: None,
            size_label: "P".into(),
            quantity: NonZeroU64::new(1).unwrap(),
        },
    ];

    let demand = catalog.infer_demand(&lines);
    assert_eq!(demand.len(), 5);

    // Jogador M aggregated across 2 lines ("M" + "m") -> 4 units.
    assert_eq!(demand[0].group_id, Some(player.clone()));
    assert_eq!(demand[0].line_count, 2);
    assert_eq!(demand[0].total_quantity, 4);
    assert!(matches!(demand[0].status, DemandStatus::Resolved { .. }));

    // Goleiro M kept separate -> 1 line, 2 units.
    assert_eq!(demand[1].group_id, Some(goalie.clone()));
    assert_eq!(demand[1].line_count, 1);
    assert_eq!(demand[1].total_quantity, 2);
    assert!(matches!(demand[1].status, DemandStatus::Resolved { .. }));

    // Unknown size label XGG flagged for review without inventing measures.
    assert_eq!(demand[3].size_label, "XGG");
    assert_eq!(
        demand[3].status,
        DemandStatus::NeedsReview(DemandReviewReason::UnknownSizeInGroup)
    );

    // Missing group flagged for review.
    assert_eq!(
        demand[4].status,
        DemandStatus::NeedsReview(DemandReviewReason::MissingOrUnknownGroup)
    );

    // MED-04: graduation summary resolves physical and proportional dimensions per group.
    let summary = catalog.graduation_summary(&shirt, &lines).unwrap();
    assert_eq!(summary.len(), 5);

    let player_m = &summary[0];
    assert_eq!(player_m.group_name.as_deref(), Some("Jogador"));
    assert_approx(player_m.dimensions[0].value.mm().unwrap(), 500.0);
    assert!(!player_m.dimensions[0].value.is_proportional());

    let goalie_m = &summary[1];
    assert_eq!(goalie_m.group_name.as_deref(), Some("Goleiro"));
    assert_approx(goalie_m.dimensions[0].value.mm().unwrap(), 560.0);

    let player_gg = &summary[2];
    assert_approx(player_gg.dimensions[0].value.mm().unwrap(), 600.0);
    assert!(player_gg.dimensions[0].value.is_proportional());

    // Unresolved demand lines have empty resolved dimensions and remain flagged.
    assert!(summary[3].dimensions.is_empty());
    assert_eq!(
        summary[3].status,
        DemandStatus::NeedsReview(DemandReviewReason::UnknownSizeInGroup)
    );
}

#[test]
fn tam_02_03_and_med_03_stale_confirmations_reference_removal_and_moved_group_demand() {
    let (mut catalog, shirt, shorts) = catalog_with_two_garments();
    let group_id = catalog
        .create_size_group(&shirt, "Adulto", SizeGroupPreset::Standard)
        .unwrap();

    // Moving a group flags existing lines referencing the old garment+group for review (TAM-02).
    let line = DemandLine {
        garment_id: shirt.clone(),
        group_id: Some(group_id.clone()),
        size_label: "M".into(),
        quantity: NonZeroU64::new(2).unwrap(),
    };
    assert!(matches!(
        catalog.infer_demand(std::slice::from_ref(&line))[0].status,
        DemandStatus::Resolved { .. }
    ));
    catalog.move_size_group(&shirt, &group_id, &shorts).unwrap();
    assert_eq!(
        catalog.infer_demand(std::slice::from_ref(&line))[0].status,
        DemandStatus::NeedsReview(DemandReviewReason::MissingOrUnknownGroup)
    );

    let group = catalog.size_group_mut(&shorts, &group_id).unwrap();
    let width = group.width_dimension_id().clone();
    let size_m = group.find_size_by_label("M").unwrap().id.clone();
    let size_g = group.find_size_by_label("G").unwrap().id.clone();
    let size_p = group.find_size_by_label("P").unwrap().id.clone();

    // Stale size deletion confirmation fails closed if a proportion starts using M before confirm.
    let stale_del_m = group.request_delete_size(&size_m).unwrap();
    group
        .set_percentage_measurement(&size_g, &width, 110.0)
        .unwrap();
    assert_eq!(
        group.confirm_delete_size(stale_del_m),
        Err(SizingError::ReferenceInUseByProportions)
    );

    // Stale reference swap fails closed if the target gains a percentage before confirm.
    let stale_swap = group.request_change_reference(&size_p).unwrap();
    group
        .set_percentage_measurement(&size_p, &width, 90.0)
        .unwrap();
    assert_eq!(
        group.confirm_change_reference(stale_swap),
        Err(SizingError::TargetHasActivePercentages)
    );

    // Clearing all active proportions allows deleting the reference size and clears reference_size.
    group.clear_measurement(&size_g, &width).unwrap();
    group.clear_measurement(&size_p, &width).unwrap();
    let del_m = group.request_delete_size(&size_m).unwrap();
    group.confirm_delete_size(del_m).unwrap();
    assert_eq!(group.reference_size(), None);
}

fn catalog_with_two_garments() -> (Catalog, GarmentId, GarmentId) {
    let mut catalog = Catalog::empty();
    let sports = catalog.create_section(None, "Esportiva").unwrap();
    let shirt = catalog.create_garment(&sports, "Camisa esportiva").unwrap();
    let shorts = catalog.create_garment(&sports, "Calção").unwrap();
    (catalog, shirt, shorts)
}

fn assert_approx(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 1e-6,
        "expected {expected}, got {actual}"
    );
}
