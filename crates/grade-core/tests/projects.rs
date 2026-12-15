use grade_core::catalog::{Catalog, GarmentId};
use grade_core::import::{ImportConflictPolicy, SpreadsheetWorkbook};
use grade_core::project::{
    EditorPreference, MissingProjectName, NavigationRedirectReason, Project, ProjectDraft,
    ProjectError, ProjectId, ProjectSpace, ProjectStage,
};
use grade_core::records::RecordIssue;
use grade_core::sizing::{DemandReviewReason, DemandStatus, SizeGroupId, SizeGroupPreset};

#[test]
fn prj_02_creates_project_with_optional_metadata_and_preserves_draft_on_blank_name() {
    let (catalog, shirt, shorts, _, _) = setup_sports_catalog();
    let mut space = ProjectSpace::default();
    assert_eq!(space.active_stage(), ProjectStage::Projects);
    assert!(space.active_project().is_none());

    let mut draft = ProjectDraft::new("   ");
    draft.set_client_reference(Some("  Clube Atlético  "));
    draft.set_description(Some("  Uniformes temporada 2026  "));
    draft.set_editor_preference(Some(EditorPreference::TraceDraw));
    draft.toggle_garment(&catalog, &shirt).unwrap();
    draft.toggle_garment(&catalog, &shorts).unwrap();
    assert!(draft.remove_garment(&shorts));

    // PRJ-02: blank name preserves the draft for correction without mutating space.
    assert_eq!(space.create_project(&draft), Err(MissingProjectName));
    assert!(space.projects().is_empty());
    assert_eq!(space.active_stage(), ProjectStage::Projects);
    assert_eq!(draft.client_reference(), Some("Clube Atlético"));
    assert_eq!(draft.description(), Some("Uniformes temporada 2026"));
    let draft_editor = draft.editor_preference();
    assert_eq!(draft_editor, Some(EditorPreference::TraceDraw));
    assert_eq!(draft.garments(), std::slice::from_ref(&shirt));

    // Valid name confirms creation, trims metadata, records editor preference, and opens List.
    draft.set_name("  Copa Sub-20  ");
    let project_id = space.create_project(&draft).unwrap();
    assert_eq!(space.active_project_id(), Some(&project_id));
    assert_eq!(space.active_stage(), ProjectStage::List);

    let project = space.active_project().unwrap();
    assert_eq!(project.id(), &project_id);
    assert_eq!(project.name(), "Copa Sub-20");
    assert_eq!(project.client_reference(), Some("Clube Atlético"));
    assert_eq!(project.description(), Some("Uniformes temporada 2026"));
    assert_eq!(
        project.editor_preference(),
        Some(EditorPreference::TraceDraw)
    );
    assert_eq!(project.garments(), std::slice::from_ref(&shirt));

    // Blank optional metadata normalizes back to None; editor preference can switch cleanly.
    let project = space.active_project_mut().unwrap();
    project.set_client_reference(Some(" \t "));
    project.set_description(None);
    project.set_editor_preference(Some(EditorPreference::CorelDraw));
    assert_eq!(project.client_reference(), None);
    assert_eq!(project.description(), None);
    assert_eq!(
        project.editor_preference(),
        Some(EditorPreference::CorelDraw)
    );
    project.set_editor_preference(Some(EditorPreference::AdobeIllustrator));
    assert_eq!(
        project.editor_preference(),
        Some(EditorPreference::AdobeIllustrator)
    );
    project.set_editor_preference(None);
    assert_eq!(project.editor_preference(), None);
}

#[test]
fn prj_01_searches_switches_and_renames_projects_preserving_identity_and_context() {
    let (catalog, shirt, shorts, player_group, _) = setup_sports_catalog();
    let mut space = ProjectSpace::new();

    // Operations requiring an active project fail explicitly when space is empty.
    assert_eq!(
        space.rename_active_project("Novo"),
        Err(ProjectError::NoActiveProject)
    );
    assert_eq!(
        space.active_project_summary(&catalog),
        Err(ProjectError::NoActiveProject)
    );
    assert_eq!(
        space.navigate_to(ProjectStage::List),
        Err(ProjectError::NoActiveProject)
    );
    let cat_nav = space.navigate_to(ProjectStage::Catalog).unwrap();
    assert_eq!(cat_nav.destination, ProjectStage::Catalog);

    let mut d1 = ProjectDraft::new("Série A 2026");
    d1.set_client_reference(Some("LIGA-01"));
    d1.set_editor_preference(Some(EditorPreference::TraceDraw));
    d1.toggle_garment(&catalog, &shirt).unwrap();
    let p1 = space.create_project(&d1).unwrap();
    let size_m = catalog
        .size_group(&shirt, &player_group)
        .unwrap()
        .find_size_by_label("M")
        .unwrap()
        .id
        .clone();
    {
        let project = space.active_project_mut().unwrap();
        let raglan = project.add_variation(&shirt, "Raglan").unwrap();
        let r1 = project.add_record(&catalog, &shirt).unwrap();
        project
            .set_record_group(&catalog, &r1, &player_group)
            .unwrap();
        project.set_record_size(&catalog, &r1, &size_m).unwrap();
        project.set_record_variation(&r1, Some(&raglan)).unwrap();
    }

    let mut d2 = ProjectDraft::new("Treino Técnico");
    d2.toggle_garment(&catalog, &shorts).unwrap();
    let p2 = space.create_project(&d2).unwrap();

    // PRJ-01: search by partial name ignoring case, diacritics, and term order.
    let found_serie: Vec<_> = space
        .search_projects("2026 serie")
        .into_iter()
        .map(Project::id)
        .collect();
    assert_eq!(found_serie, [&p1]);

    let found_training: Vec<_> = space
        .search_projects("TECNICO treino")
        .into_iter()
        .map(Project::id)
        .collect();
    assert_eq!(found_training, [&p2]);

    // No match returns empty without altering projects; clearing term restores all projects.
    assert!(space.search_projects("inexistente").is_empty());
    let all_ids: Vec<_> = space
        .search_projects("  ")
        .into_iter()
        .map(Project::id)
        .collect();
    assert_eq!(all_ids, [&p1, &p2]);

    // Switching projects restores records, variations, garments, and metadata.
    let missing = ProjectId::new("missing");
    assert_eq!(
        space.open_project(&missing).unwrap_err(),
        ProjectError::UnknownProject
    );
    assert_eq!(space.active_project_id(), Some(&p2));

    let opened = space.open_project(&p1).unwrap();
    assert_eq!(opened.id(), &p1);
    assert_eq!(opened.record_count(), 1);
    assert_eq!(opened.variations_for(&shirt).len(), 1);
    assert_eq!(opened.client_reference(), Some("LIGA-01"));
    assert_eq!(space.active_stage(), ProjectStage::List);

    // PRJ-01: blank rename is rejected; valid rename preserves ID, records, and settings.
    assert_eq!(
        space.rename_active_project("   "),
        Err(ProjectError::EmptyName)
    );
    assert_eq!(space.active_project().unwrap().name(), "Série A 2026");

    let new_name = "  Série Ouro 2026  ";
    space.rename_active_project(new_name).unwrap();
    let renamed = space.active_project().unwrap();
    assert_eq!(renamed.id(), &p1);
    assert_eq!(renamed.name(), "Série Ouro 2026");
    assert_eq!(renamed.record_count(), 1);
    assert_eq!(renamed.variations_for(&shirt).len(), 1);
    assert_eq!(renamed.client_reference(), Some("LIGA-01"));
    assert_eq!(
        renamed.editor_preference(),
        Some(EditorPreference::TraceDraw)
    );
    assert_eq!(space.search_projects("ouro").len(), 1);
    assert!(space.search_projects("serie a").is_empty());

    // Duplicate ProjectId insertion fails explicitly without mutating existing projects.
    let standalone = ProjectDraft::new("Avulso").confirm().unwrap();
    let duplicate = standalone.clone();
    let standalone_id = space.insert_project(standalone).unwrap();
    assert_eq!(
        space.insert_project(duplicate),
        Err(ProjectError::DuplicateProjectId)
    );
    assert!(space.project(&standalone_id).is_some());
}

#[test]
fn prj_03_gates_technical_stages_until_a_record_has_a_size_label_without_validating_production() {
    let (catalog, shirt, _, player_group, _) = setup_sports_catalog();
    let mut space = ProjectSpace::new();

    let mut draft = ProjectDraft::new("Entrada");
    draft.toggle_garment(&catalog, &shirt).unwrap();
    space.create_project(&draft).unwrap();

    // A manual record without a size label still keeps technical stages locked.
    {
        let project = space.active_project_mut().unwrap();
        let manual_id = project.add_record(&catalog, &shirt).unwrap();
        project
            .set_record_name(&manual_id, Some("Ana".into()))
            .unwrap();
        project
            .set_record_group(&catalog, &manual_id, &player_group)
            .unwrap();
    }
    assert!(!space.active_project().unwrap().has_sized_records());

    // Preparation stages remain directly accessible while technical stages redirect to List.
    let preparation_stages = [
        ProjectStage::Projects,
        ProjectStage::Catalog,
        ProjectStage::SizesAndGroups,
        ProjectStage::List,
        ProjectStage::Import,
        ProjectStage::ColumnMapping,
        ProjectStage::RecordReview,
        ProjectStage::Diagnostics,
        ProjectStage::Summary,
    ];
    for stage in preparation_stages {
        let nav = space.navigate_to(stage).unwrap();
        assert_eq!(nav.requested, stage);
        assert_eq!(nav.destination, stage);
        assert!(!nav.was_redirected());
        assert_eq!(space.active_stage(), stage);
    }

    let technical_stages = [
        ProjectStage::PiecesAndSizes,
        ProjectStage::ModelsAndBindings,
        ProjectStage::CoverageAndCrop,
        ProjectStage::SmartAreas,
        ProjectStage::Personalization,
        ProjectStage::Preview,
        ProjectStage::Preflight,
        ProjectStage::ProductionOutput,
    ];
    for stage in technical_stages {
        let nav = space.navigate_to(stage).unwrap();
        assert_eq!(nav.requested, stage);
        assert_eq!(nav.destination, ProjectStage::List);
        assert_eq!(
            nav.redirect_reason,
            Some(NavigationRedirectReason::RequiresRecordWithSize)
        );
        assert!(nav.was_redirected());
        assert_eq!(space.active_stage(), ProjectStage::List);
    }

    // PRJ-03: importing a record with a filled size label unlocks technical navigation even if
    // garment and quantity are invalid/unresolved (never validating the line or production).
    let csv = "Tamanho;Quantidade\nM;0\n";
    let session = SpreadsheetWorkbook::from_csv("parcial.csv", csv).unwrap();
    let outcome = space
        .active_project_mut()
        .unwrap()
        .apply_import(&catalog, &session, Some(ImportConflictPolicy::Replace))
        .unwrap();
    let imported_id = outcome.imported_records[0].clone();

    let active = space.active_project().unwrap();
    assert!(active.has_sized_records());
    assert!(!active.is_record_ready(&catalog, &imported_id).unwrap());

    for stage in technical_stages {
        let nav = space.navigate_to(stage).unwrap();
        assert_eq!(nav.destination, stage);
        assert!(!nav.was_redirected());
        assert_eq!(space.active_stage(), stage);
    }

    // Navigating does not resolve pending issues.
    let summary = space.active_project_summary(&catalog).unwrap();
    assert!(summary.technical_context_unlocked);
    assert_eq!(summary.pending_record_count, 1);
    assert_eq!(summary.ready_record_count, 0);

    // Deleting the sized record locks technical navigation again dynamically.
    let del = space
        .active_project()
        .unwrap()
        .request_delete_record(&imported_id)
        .unwrap();
    space
        .active_project_mut()
        .unwrap()
        .confirm_delete_record(del)
        .unwrap();
    assert!(!space.active_project().unwrap().has_sized_records());
    let blocked = space.navigate_to(ProjectStage::Preview).unwrap();
    assert_eq!(blocked.destination, ProjectStage::List);
    assert!(blocked.was_redirected());
}

#[test]
fn prj_04_dynamic_summary_lists_identified_sizes_and_review_destinations_per_record() {
    let (mut catalog, shirt, shorts, player_group, goalie_group) = setup_sports_catalog();
    let mut space = ProjectSpace::new();

    let mut draft = ProjectDraft::new("Resumo Dinâmico");
    draft.toggle_garment(&catalog, &shirt).unwrap();
    draft.toggle_garment(&catalog, &shorts).unwrap();
    space.create_project(&draft).unwrap();

    // Import two pending rows:
    // 1) Unresolved garment with size M and qty 2.
    // 2) Resolved garment + Jogador group with unknown size XGG and invalid qty 0.
    let csv = "\
Vestimenta;Grupo;Tamanho;Quantidade
Peça desconhecida;;M;2
Camisa esportiva;Jogador;XGG;0
";
    let session = SpreadsheetWorkbook::from_csv("lote.csv", csv).unwrap();
    let imported = space
        .active_project_mut()
        .unwrap()
        .apply_import(&catalog, &session, None)
        .unwrap()
        .imported_records;
    let rec_unresolved_garment = imported[0].clone();
    let rec_unknown_size_and_qty = imported[1].clone();

    // Record 3: manual Jogador M (qty 3) whose variation gets deleted -> UnresolvedVariation.
    let m_id = catalog
        .size_group(&shirt, &player_group)
        .unwrap()
        .find_size_by_label("M")
        .unwrap()
        .id
        .clone();
    let rec_removed_var = {
        let project = space.active_project_mut().unwrap();
        let rec = project.add_record(&catalog, &shirt).unwrap();
        let var = project.add_variation(&shirt, "Raglan").unwrap();
        project
            .set_record_group(&catalog, &rec, &player_group)
            .unwrap();
        project.set_record_size(&catalog, &rec, &m_id).unwrap();
        project.set_record_quantity(&rec, "3").unwrap();
        project.set_record_variation(&rec, Some(&var)).unwrap();
        let confirm_var = project.request_delete_variation(&shirt, &var).unwrap();
        project.confirm_delete_variation(confirm_var).unwrap();
        rec
    };

    // Record 4: ready Goleiro M (qty 1).
    let gm_id = catalog
        .size_group(&shirt, &goalie_group)
        .unwrap()
        .find_size_by_label("M")
        .unwrap()
        .id
        .clone();
    let rec_ready = {
        let project = space.active_project_mut().unwrap();
        let rec = project.add_record(&catalog, &shirt).unwrap();
        project
            .set_record_group(&catalog, &rec, &goalie_group)
            .unwrap();
        project.set_record_size(&catalog, &rec, &gm_id).unwrap();
        rec
    };

    // Record 5: Shorts with its only group removed -> UnresolvedGroup pointing to SizesAndGroups.
    let shorts_default = {
        let garment = catalog.garment(&shorts).unwrap();
        garment.size_groups[0].id.clone()
    };
    let del_grp = catalog
        .request_delete_size_group(&shorts, &shorts_default)
        .unwrap();
    catalog.confirm_delete_size_group(del_grp).unwrap();
    let rec_no_groups = space
        .active_project_mut()
        .unwrap()
        .add_record(&catalog, &shorts)
        .unwrap();

    // Check dynamic summary before fixing any issue.
    let summary = space.active_project_summary(&catalog).unwrap();
    assert_eq!(summary.garment_count, 2);
    assert_eq!(summary.record_count, 5);
    assert_eq!(summary.ready_record_count, 1);
    assert_eq!(summary.pending_record_count, 4);
    assert_eq!(summary.total_units, 7);
    assert_eq!(summary.ready_units, 1);
    assert_eq!(summary.pending_units, 6);
    assert!(summary.technical_context_unlocked);
    assert!(summary.has_pending_issues());
    assert_eq!(summary.pending_issue_count(), 5);

    // Identified sizes preserve contextual separation (unresolved M, Jogador XGG, Jogador M, Goleiro M).
    assert_eq!(summary.identified_sizes.len(), 4);
    assert_eq!(summary.identified_sizes[0].garment_id, None);
    assert_eq!(summary.identified_sizes[0].size_label, "M");
    assert_eq!(summary.identified_sizes[0].total_units, 2);
    assert_eq!(
        summary.identified_sizes[0].status,
        DemandStatus::NeedsReview(DemandReviewReason::UnknownGarment)
    );
    assert_eq!(summary.identified_sizes[1].size_label, "XGG");
    assert_eq!(summary.identified_sizes[1].total_units, 0);
    assert_eq!(
        summary.identified_sizes[1].status,
        DemandStatus::NeedsReview(DemandReviewReason::UnknownSizeInGroup)
    );
    assert_eq!(
        summary.identified_sizes[2].group_id,
        Some(player_group.clone())
    );
    assert_eq!(summary.identified_sizes[2].total_units, 3);
    assert_eq!(
        summary.identified_sizes[3].group_id,
        Some(goalie_group.clone())
    );
    assert_eq!(summary.identified_sizes[3].total_units, 1);

    // Per-record destinations point directly to the origin of each issue.
    let p_garment = summary.pending_record(&rec_unresolved_garment).unwrap();
    let primary = p_garment.primary_destination();
    assert_eq!(primary, ProjectStage::RecordReview);
    assert_eq!(
        p_garment.destination_for(&RecordIssue::UnresolvedGarment),
        Some(ProjectStage::RecordReview)
    );

    let p_size_qty = summary.pending_record(&rec_unknown_size_and_qty).unwrap();
    assert_eq!(
        p_size_qty.destination_for(&RecordIssue::UnresolvedSize),
        Some(ProjectStage::SizesAndGroups)
    );
    assert_eq!(
        p_size_qty.destination_for(&RecordIssue::InvalidOrMissingQuantity),
        Some(ProjectStage::List)
    );

    let p_var = summary.pending_record(&rec_removed_var).unwrap();
    assert_eq!(
        p_var.destination_for(&RecordIssue::UnresolvedVariation),
        Some(ProjectStage::List)
    );

    let p_no_grp = summary.pending_record(&rec_no_groups).unwrap();
    assert_eq!(
        p_no_grp.destination_for(&RecordIssue::UnresolvedGroup),
        Some(ProjectStage::SizesAndGroups)
    );

    // Navigating to every pending destination succeeds without resolving the issues.
    for pending in &summary.pending_records {
        for item in &pending.issues {
            let record = space
                .open_issue(
                    &catalog,
                    &summary.project_id,
                    &pending.record_id,
                    &item.issue,
                )
                .unwrap();
            assert_eq!(record.id, pending.record_id);
            assert_eq!(space.active_stage(), item.destination);
        }
    }
    let after_nav = space.active_project_summary(&catalog).unwrap();
    assert_eq!(after_nav.pending_record_count, 4);

    // Fix every issue at its origin and verify the summary updates dynamically.
    let xgg_id = catalog
        .size_group_mut(&shirt, &player_group)
        .unwrap()
        .add_size("XGG")
        .unwrap();
    let shorts_group = catalog
        .create_size_group(&shorts, "Adulto", SizeGroupPreset::Standard)
        .unwrap();
    let shorts_g = catalog
        .size_group(&shorts, &shorts_group)
        .unwrap()
        .find_size_by_label("G")
        .unwrap()
        .id
        .clone();

    {
        let project = space.active_project_mut().unwrap();
        project
            .associate_records_to_garment(
                &catalog,
                std::slice::from_ref(&rec_unresolved_garment),
                &shirt,
            )
            .unwrap();
        project
            .associate_records_to_group(
                &catalog,
                std::slice::from_ref(&rec_unresolved_garment),
                &player_group,
            )
            .unwrap();
        project
            .set_record_size(&catalog, &rec_unknown_size_and_qty, &xgg_id)
            .unwrap();
        project
            .set_record_quantity(&rec_unknown_size_and_qty, "2")
            .unwrap();
        project
            .set_record_variation(&rec_removed_var, None)
            .unwrap();
        project
            .set_record_group(&catalog, &rec_no_groups, &shorts_group)
            .unwrap();
        project
            .set_record_size(&catalog, &rec_no_groups, &shorts_g)
            .unwrap();
    }

    let updated = space.active_project_summary(&catalog).unwrap();
    assert!(!updated.has_pending_issues());
    assert_eq!(updated.pending_record_count, 0);
    assert_eq!(updated.ready_record_count, 5);
    assert_eq!(updated.total_units, 9);
    assert_eq!(updated.ready_units, 9);
    assert_eq!(updated.pending_units, 0);
    assert!(updated.pending_records.is_empty());
    assert_eq!(
        space.open_issue(
            &catalog,
            &summary.project_id,
            &rec_unresolved_garment,
            &RecordIssue::UnresolvedGarment,
        ),
        Err(ProjectError::StaleIssue)
    );
    for entry in &updated.identified_sizes {
        assert!(matches!(entry.status, DemandStatus::Resolved { .. }));
    }

    // Moving a size group later invalidates dependent records dynamically in the summary.
    catalog
        .move_size_group(&shirt, &goalie_group, &shorts)
        .unwrap();
    let after_move = space.active_project_summary(&catalog).unwrap();
    assert_eq!(after_move.pending_record_count, 1);
    let moved_pending = after_move.pending_record(&rec_ready).unwrap();
    assert_eq!(
        moved_pending.destination_for(&RecordIssue::UnresolvedGroup),
        Some(ProjectStage::RecordReview)
    );
}

#[test]
fn prj_04_safe_totals_avoid_overflow_and_summarize_many_records_linearly() {
    let (catalog, shirt, _, pg, _) = setup_sports_catalog();
    let size_m = catalog
        .size_group(&shirt, &pg)
        .unwrap()
        .find_size_by_label("M")
        .unwrap()
        .id
        .clone();

    let mut draft = ProjectDraft::new("Totais Seguros");
    draft.toggle_garment(&catalog, &shirt).unwrap();
    let mut project = draft.confirm().unwrap();

    let max_qty = u64::MAX.to_string();
    let r1 = project.add_record(&catalog, &shirt).unwrap();
    let r2 = project.add_record(&catalog, &shirt).unwrap();
    let r3 = project.add_record(&catalog, &shirt).unwrap();
    for rec in [&r1, &r2] {
        project.set_record_group(&catalog, rec, &pg).unwrap();
        project.set_record_size(&catalog, rec, &size_m).unwrap();
    }
    project.set_record_quantity(&r1, &max_qty).unwrap();
    project.set_record_quantity(&r2, "5").unwrap();
    project.set_record_quantity(&r3, &max_qty).unwrap();

    // Saturating totals never panic on overflow and keep ready/pending counts exact.
    let summary = project.summary(&catalog);
    assert_eq!(project.total_units(), u64::MAX);
    assert_eq!(summary.total_units, u64::MAX);
    assert_eq!(summary.ready_units, u64::MAX);
    assert_eq!(summary.pending_units, u64::MAX);
    assert_eq!(summary.ready_record_count, 2);
    assert_eq!(summary.pending_record_count, 1);
    assert_eq!(summary.identified_sizes.len(), 1);
    assert_eq!(summary.identified_sizes[0].record_count, 2);
    assert_eq!(summary.identified_sizes[0].total_units, u64::MAX);

    // Non-quadratic summary pass over a larger record set (1,000 records).
    let mut bulk = draft.confirm().unwrap();
    for idx in 0..1_000usize {
        let id = bulk.add_record(&catalog, &shirt).unwrap();
        if idx.is_multiple_of(2) {
            bulk.set_record_group(&catalog, &id, &pg).unwrap();
            bulk.set_record_size(&catalog, &id, &size_m).unwrap();
        }
    }
    let bulk_summary = bulk.summary(&catalog);
    assert_eq!(bulk_summary.record_count, 1_000);
    assert_eq!(bulk_summary.ready_record_count, 500);
    assert_eq!(bulk_summary.pending_record_count, 500);
    assert_eq!(bulk_summary.total_units, 1_000);
    assert_eq!(bulk_summary.ready_units, 500);
    assert_eq!(bulk_summary.pending_units, 500);
    assert_eq!(bulk_summary.pending_records.len(), 500);
    assert_eq!(bulk_summary.identified_sizes.len(), 1);
    assert_eq!(bulk_summary.identified_sizes[0].record_count, 500);
    assert_eq!(bulk_summary.identified_sizes[0].total_units, 500);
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
        .create_size_group(&shirt, "Goleiro", SizeGroupPreset::Standard)
        .unwrap();
    (catalog, shirt, shorts, player_group, goalie_group)
}
