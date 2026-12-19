use std::collections::BTreeSet;
use std::fs;
use std::num::{NonZeroU64, NonZeroUsize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use grade_core::{
    approval::{
        AdaptationMode, ApprovalBook, InvalidationReason, PieceApprovalStatus, PreviewEvidence,
        RenderedPieceState, TextDecisionEvidence,
    },
    areas::{Anchor, FitMode, Placement as AreaPlacement, SmartArea},
    art::{ArtError, Layout, Operation, Origin, PieceId, SizeKey},
    batch::{
        BatchJob, BatchPieceId, CollisionPolicy, FailurePolicy, LoadProfile, NameToken,
        OutputFormat, OutputOrganization, OutputProfile, PieceOutputSpec, QueueItemInput,
    },
    bindings::{
        BindingRole, BindingStatus, EditorObject, EditorSession, MasterRelinkOutcome, MasterSource,
        MasterStatus, SessionState, SourceObservation,
    },
    catalog::{Catalog, GarmentId},
    elements::{ElementRule, ObjectKind, OverflowPolicy, SceneObject, VariableField, VariableRule},
    fidelity::{
        ColorModel, DocumentFidelityProfile, FidelityReport, IccColorSpace, IccProfileInfo,
        evaluate_preview_fidelity,
    },
    geometry::{Align, Insets, Point, Rect, Size},
    grading::{Axis, SizeMark},
    import::{ImportConflictPolicy, SpreadsheetWorkbook},
    preflight::TextReviewState,
    project::{EditorPreference, Project, ProjectDraft, ProjectId},
    records::RecordId,
    sizing::MeasurementUnit,
};
use grade_store::{
    AppSettings, CURRENT_PROJECT_SCHEMA_VERSION, GlobalStore, MasterFileHealth,
    PROJECT_STORE_APPLICATION_ID, ProjectStore, StoreError, WorkspaceStore,
    inspect_project_master_files, sha256_hex,
};
use rusqlite::Connection;

static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "grade-project-store-test-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp test dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn connected_session() -> EditorSession {
    EditorSession {
        state: SessionState::Connected,
        inspect: true,
        select: true,
        bounds: true,
        clip_to_mold: true,
    }
}

fn editor_obj(id: &str, w: f64, h: f64) -> EditorObject {
    EditorObject {
        page_id: "1".into(),
        layer_id: "1".into(),
        object_id: id.into(),
        dimensions: Size::new(w, h),
    }
}

fn default_layout() -> Layout {
    Layout {
        bleed: Insets {
            left: 5.0,
            right: 5.0,
            top: 5.0,
            bottom: 5.0,
        },
        horizontal: Align::Center,
        vertical: Align::Start,
        offset: Point::default(),
    }
}

fn var_rule(field: VariableField, policy: OverflowPolicy, max_width_mm: f64) -> ElementRule {
    ElementRule::Variable(VariableRule {
        field,
        font_family: "Athletic".into(),
        height_mm: 50.0,
        min_height_mm: 30.0,
        tracking_mm: 0.0,
        min_tracking_mm: None,
        max_width_mm,
        align: Align::Start,
        uppercase: true,
        overflow_policy: policy,
        placement: None,
    })
}

fn scene_text(id: &str) -> SceneObject {
    SceneObject {
        id: id.into(),
        parent_id: None,
        kind: ObjectKind::Text,
        bounds: Rect::new(0.0, 0.0, 150.0, 50.0),
    }
}

fn sample_preview_fidelity() -> FidelityReport {
    let mut colors = BTreeSet::new();
    colors.insert(ColorModel::Cmyk);
    evaluate_preview_fidelity(&DocumentFidelityProfile {
        color_models: colors,
        icc_profiles: vec![IccProfileInfo {
            name: "ISO Coated v2".into(),
            color_space: IccColorSpace::Cmyk,
            sha256: "icc-sha-01".into(),
            valid: true,
        }],
        ..Default::default()
    })
}

struct StoreFixture {
    catalog: Catalog,
    project: Project,
    book: ApprovalBook,
    fidelity: FidelityReport,
    shirt: GarmentId,
    rows: Vec<RecordId>,
    keys: Vec<SizeKey>,
    front: PieceId,
    back: PieceId,
    sleeve: PieceId,
    front_path: PathBuf,
    sleeve_path: PathBuf,
    front_sha: String,
    sleeve_sha: String,
}

fn build_disk_fixture(root: &Path) -> StoreFixture {
    let art_dir = root.join("artes-originais");
    fs::create_dir_all(&art_dir).unwrap();
    let front_path = art_dir.join("frente.tdraw");
    let back_path = art_dir.join("costas.tdraw");
    let sleeve_path = art_dir.join("manga.tdraw");
    let front_bytes = b"TDRAW-FRONT-V1-ORIGINAL-CONTENT";
    let back_bytes = b"TDRAW-BACK-V1-ORIGINAL-CONTENT";
    let sleeve_bytes = b"TDRAW-SLEEVE-V1-ORIGINAL-CONTENT";
    fs::write(&front_path, front_bytes).unwrap();
    fs::write(&back_path, back_bytes).unwrap();
    fs::write(&sleeve_path, sleeve_bytes).unwrap();
    let front_sha = sha256_hex(front_bytes);
    let back_sha = sha256_hex(back_bytes);
    let sleeve_sha = sha256_hex(sleeve_bytes);

    let mut catalog = Catalog::empty();
    let sec = catalog.create_section(None, "Esportiva").unwrap();
    let shirt = catalog.create_garment(&sec, "Camisa").unwrap();
    let shorts = catalog.create_garment(&sec, "Calção").unwrap();

    let shirt_group_id = catalog.garment(&shirt).unwrap().size_groups[0].id.clone();
    {
        let grp = catalog.size_group_mut(&shirt, &shirt_group_id).unwrap();
        let w_dim = grp.dimensions()[0].id.clone();
        let h_dim = grp.dimensions()[1].id.clone();
        let m_id = grp.find_size_by_label("M").unwrap().id.clone();
        let g_id = grp.find_size_by_label("G").unwrap().id.clone();
        grp.set_physical_measurement(&m_id, &w_dim, 58.0, MeasurementUnit::Centimeters)
            .unwrap();
        grp.set_physical_measurement(&m_id, &h_dim, 84.0, MeasurementUnit::Centimeters)
            .unwrap();
        grp.set_physical_measurement(&g_id, &w_dim, 62.0, MeasurementUnit::Centimeters)
            .unwrap();
        grp.set_physical_measurement(&g_id, &h_dim, 90.0, MeasurementUnit::Centimeters)
            .unwrap();
    }

    let mut draft = ProjectDraft::new("Clube Esperança");
    draft.set_client_reference(Some("OS-404"));
    draft.set_description(Some("Kit temporada 2026"));
    draft.set_editor_preference(Some(EditorPreference::TraceDraw));
    draft.toggle_garment(&catalog, &shirt).unwrap();
    draft.toggle_garment(&catalog, &shorts).unwrap();
    let mut project = draft.confirm().unwrap();

    let titular = project.add_variation(&shirt, "Titular").unwrap();
    let csv = SpreadsheetWorkbook::from_csv(
        "lista.csv",
        concat!(
            "Peça;Grupo;Tam;Qtd;Nome;Nº\n",
            "Camisa;Padrão;M;2;João Silva;07\n",
            "Camisa;Padrão;G;1;Ana;001"
        ),
    )
    .unwrap();
    let rows = project
        .apply_import(&catalog, &csv, None)
        .unwrap()
        .imported_records;
    project
        .set_record_variation(&rows[0], Some(&titular))
        .unwrap();

    let keys: Vec<SizeKey> = project
        .records()
        .iter()
        .map(|r| SizeKey {
            group: r.group_id.clone().unwrap(),
            size: r.size_id.clone().unwrap(),
        })
        .collect();
    let session = connected_session();

    let (front, back, sleeve) = {
        let art = project.artwork_mut(&shirt).unwrap();
        let front = art
            .add_piece("Frente", Origin::Rectangle, Operation::Adapt)
            .unwrap();
        let back = art
            .add_piece("Costas", Origin::ReadyMold, Operation::Both)
            .unwrap();
        let sleeve = art
            .add_piece("Manga", Origin::BaseGrading, Operation::Adapt)
            .unwrap();

        {
            let p = art.piece_mut(front).unwrap();
            p.bindings
                .set_master(
                    &session,
                    MasterSource {
                        reference: front_path.to_str().unwrap().to_owned(),
                        fingerprint: front_sha.clone(),
                    },
                )
                .unwrap();
            p.areas
                .set_anchor(
                    "peito",
                    Anchor::Relative(
                        Align::End,
                        Align::End,
                        Point {
                            x: -160.0,
                            y: -220.0,
                        },
                    ),
                )
                .unwrap();
            let mut crest = SmartArea::new("Brasão", Rect::new(0.0, 0.0, 80.0, 80.0));
            crest.fit = FitMode::Inside;
            crest.placement = AreaPlacement::Anchored {
                anchor_id: "peito".into(),
                offset: Point::default(),
                align_x: Align::Center,
                align_y: Align::Center,
            };
            crest.vector_objects.push("crest".into());
            p.areas.add_area(crest).unwrap();
            for (key, target) in [
                (&keys[0], Size::new(580.0, 840.0)),
                (&keys[1], Size::new(620.0, 900.0)),
            ] {
                p.set_rectangle(key.clone(), target).unwrap();
                p.layouts.insert(key.clone(), default_layout());
                p.bindings
                    .bind(
                        &session,
                        key.clone(),
                        BindingRole::Background,
                        editor_obj("bg-front", 500.0, 700.0),
                    )
                    .unwrap();
                p.bindings
                    .bind(
                        &session,
                        key.clone(),
                        BindingRole::Element,
                        editor_obj("crest", 40.0, 20.0),
                    )
                    .unwrap();
            }
        }

        {
            let p = art.piece_mut(back).unwrap();
            p.bindings
                .set_master(
                    &session,
                    MasterSource {
                        reference: back_path.to_str().unwrap().to_owned(),
                        fingerprint: back_sha.clone(),
                    },
                )
                .unwrap();
            p.elements
                .set_rule(
                    "txt-name",
                    var_rule(VariableField::Name, OverflowPolicy::WarnAndReview, 200.0),
                )
                .unwrap();
            p.elements
                .set_rule(
                    "txt-num",
                    var_rule(VariableField::Number, OverflowPolicy::Block, 200.0),
                )
                .unwrap();
            for (key, target) in [
                (&keys[0], Size::new(580.0, 840.0)),
                (&keys[1], Size::new(620.0, 900.0)),
            ] {
                p.layouts.insert(key.clone(), default_layout());
                p.bindings
                    .bind(
                        &session,
                        key.clone(),
                        BindingRole::Mold,
                        editor_obj("mold-back", target.width, target.height),
                    )
                    .unwrap();
                p.bindings
                    .bind(
                        &session,
                        key.clone(),
                        BindingRole::Background,
                        editor_obj("bg-back", 500.0, 700.0),
                    )
                    .unwrap();
            }
        }

        {
            let p = art.piece_mut(sleeve).unwrap();
            p.bindings
                .set_master(
                    &session,
                    MasterSource {
                        reference: sleeve_path.to_str().unwrap().to_owned(),
                        fingerprint: sleeve_sha.clone(),
                    },
                )
                .unwrap();
            p.bindings
                .bind(
                    &session,
                    keys[0].clone(),
                    BindingRole::Mold,
                    editor_obj("mold-sleeve-m", 580.0, 840.0),
                )
                .unwrap();
            for key in &keys {
                p.layouts.insert(key.clone(), default_layout());
                p.bindings
                    .bind(
                        &session,
                        key.clone(),
                        BindingRole::Background,
                        editor_obj("bg-sleeve", 500.0, 700.0),
                    )
                    .unwrap();
            }
        }

        (front, back, sleeve)
    };

    {
        let group = catalog.size_group(&shirt, &shirt_group_id).unwrap();
        let s = project
            .artwork_mut(&shirt)
            .unwrap()
            .piece_mut(sleeve)
            .unwrap();
        s.start_grading(
            group,
            &keys[0].size,
            SizeMark {
                anchor: Point { x: 20.0, y: 20.0 },
                height_mm: 12.0,
                suffix: String::new(),
            },
        )
        .unwrap();
        s.grade_from(group, &keys[0].size, &keys[1].size, Axis::Width, "+40")
            .unwrap();
    }

    let mut book = ApprovalBook::new();
    let fidelity = sample_preview_fidelity();
    for (idx, row) in rows.iter().enumerate() {
        let ev_front = PreviewEvidence {
            project_id: project.id().clone(),
            record_id: row.clone(),
            piece_id: front,
            rendered_state: RenderedPieceState::capture(&project, &catalog, row, front).unwrap(),
            adaptation: Some(AdaptationMode::Full {
                origin: Point { x: 10.0, y: 12.0 },
            }),
            master_sha256: front_sha.clone(),
            composition_sha256: format!("comp-f-{idx}"),
            preview_sha256: format!("prev-f-{idx}"),
            dpi: 96.0,
            text_decisions: Vec::new(),
        };
        if idx == 0 {
            book.approve_piece_with_fidelity(&project, &catalog, ev_front, fidelity.clone())
                .unwrap();
        } else {
            book.approve_piece(&project, &catalog, ev_front).unwrap();
        }

        let plan_back = project.prepare_piece(&catalog, row, back).unwrap();
        let measure =
            |_: &str, text: &str, h: f64, _: f64| Some(text.chars().count() as f64 * h * 0.5);
        let mut reviews = plan_back
            .review_text(&[scene_text("txt-name"), scene_text("txt-num")], measure)
            .unwrap()
            .unwrap();
        for r in &mut reviews {
            if r.state() == TextReviewState::Warning {
                r.accept_preview().unwrap();
            }
        }
        let decisions = reviews
            .iter()
            .map(|r| TextDecisionEvidence::from_review(r).unwrap())
            .collect();
        book.approve_piece(
            &project,
            &catalog,
            PreviewEvidence {
                project_id: project.id().clone(),
                record_id: row.clone(),
                piece_id: back,
                rendered_state: RenderedPieceState::capture(&project, &catalog, row, back).unwrap(),
                adaptation: Some(AdaptationMode::ClipToMold),
                master_sha256: back_sha.clone(),
                composition_sha256: format!("comp-b-{idx}"),
                preview_sha256: format!("prev-b-{idx}"),
                dpi: 96.0,
                text_decisions: decisions,
            },
        )
        .unwrap();

        book.approve_piece(
            &project,
            &catalog,
            PreviewEvidence {
                project_id: project.id().clone(),
                record_id: row.clone(),
                piece_id: sleeve,
                rendered_state: RenderedPieceState::capture(&project, &catalog, row, sleeve)
                    .unwrap(),
                adaptation: Some(AdaptationMode::ClipToMold),
                master_sha256: sleeve_sha.clone(),
                composition_sha256: format!("comp-s-{idx}"),
                preview_sha256: format!("prev-s-{idx}"),
                dpi: 96.0,
                text_decisions: Vec::new(),
            },
        )
        .unwrap();
    }

    StoreFixture {
        catalog,
        project,
        book,
        fidelity,
        shirt,
        rows,
        keys,
        front,
        back,
        sleeve,
        front_path,
        sleeve_path,
        front_sha,
        sleeve_sha,
    }
}

fn sample_batch_job(dest_dir: &Path) -> BatchJob {
    let profile = OutputProfile {
        destination_dir: dest_dir.to_str().unwrap().to_owned(),
        format: OutputFormat::Pdf,
        organization: OutputOrganization::Flat,
        separator: "_".into(),
        name_template: vec![NameToken::Size, NameToken::Number, NameToken::Piece],
        collision_policy: CollisionPolicy::GenerateUniqueName,
    };
    let items = vec![QueueItemInput {
        record_id: RecordId::new("record-1"),
        quantity: NonZeroU64::new(1).unwrap(),
        garment_name: "Camisa".into(),
        variation: Some("Titular".into()),
        size: "M".into(),
        player_name: Some("João Silva".into()),
        player_number: Some("07".into()),
        pieces: vec![PieceOutputSpec {
            piece_id: BatchPieceId::new("piece-1"),
            piece_name: "Frente".into(),
            model_name: "Kit Oficial".into(),
            revision: "v1".into(),
        }],
    }];
    BatchJob::plan(
        profile,
        &[OutputFormat::Pdf],
        LoadProfile::Manual {
            units_per_batch: NonZeroUsize::new(2).unwrap(),
        },
        FailurePolicy::ContinueOnFailure,
        items,
        &BTreeSet::new(),
    )
    .unwrap()
}

#[test]
fn project_store_durability_preflight_and_cross_store_isolation() {
    let tmp = TempDir::new("durability");
    let proj_db = tmp.path().join("project-1.sqlite");
    let global_db = tmp.path().join("global.sqlite");

    // 1. Fresh ProjectStore enforces WAL + synchronous=FULL + foreign_keys=ON + user_version=1.
    let store = ProjectStore::open(&proj_db).unwrap();
    let status = store.durability_status().unwrap();
    assert!(status.journal_mode.eq_ignore_ascii_case("wal"));
    assert_eq!(status.synchronous, 2);
    assert!(status.foreign_keys);
    assert_eq!(status.schema_version, CURRENT_PROJECT_SCHEMA_VERSION);
    assert!(matches!(
        store.load_project(),
        Err(StoreError::EmptyProjectStore)
    ));
    drop(store);

    // 2. Opening a ProjectStore as GlobalStore (or vice versa) MUST fail cleanly without mutating bytes.
    let _g = GlobalStore::open(&global_db).unwrap();
    drop(_g);
    assert!(matches!(
        GlobalStore::open(&proj_db),
        Err(StoreError::CorruptedStore(_))
    ));
    assert!(matches!(
        ProjectStore::open(&global_db),
        Err(StoreError::CorruptedStore(_))
    ));

    // 3. Future schema version (user_version = 99) rejected read-only, file stays byte-for-byte identical.
    let future_db = tmp.path().join("future.sqlite");
    {
        let conn = Connection::open(&future_db).unwrap();
        conn.execute_batch(&format!(
            "PRAGMA application_id = {PROJECT_STORE_APPLICATION_ID};
             PRAGMA user_version = 99;
             CREATE TABLE placeholder (id INTEGER PRIMARY KEY);"
        ))
        .unwrap();
    }
    let bytes_before = fs::read(&future_db).unwrap();
    let err = ProjectStore::open(&future_db).err().unwrap();
    assert!(matches!(
        err,
        StoreError::UnsupportedSchemaVersion {
            found: 99,
            supported: 1
        }
    ));
    assert_eq!(fs::read(&future_db).unwrap(), bytes_before);

    // 4. Non-empty foreign SQLite DB (user_version = 0) rejected without overwriting.
    let foreign_db = tmp.path().join("foreign.sqlite");
    {
        let conn = Connection::open(&foreign_db).unwrap();
        conn.execute_batch("CREATE TABLE unrelated (x TEXT);")
            .unwrap();
    }
    assert!(matches!(
        ProjectStore::open(&foreign_db),
        Err(StoreError::CorruptedStore(_))
    ));
}

#[test]
fn project_store_roundtrips_complete_project_approvals_and_detects_tampering() {
    let tmp = TempDir::new("roundtrip");
    let mut f = build_disk_fixture(tmp.path());

    // Add a pending imported row with invalid quantity and leading zeros.
    let pending_csv = SpreadsheetWorkbook::from_csv(
        "pendentes.csv",
        "Peça;Grupo;Tam;Qtd;Nome;Nº\nMeião;Padrão;U;xyz;Pedro;009",
    )
    .unwrap();
    let pending_id = f
        .project
        .apply_import(&f.catalog, &pending_csv, Some(ImportConflictPolicy::Append))
        .unwrap()
        .imported_records
        .remove(0);

    let db_path = tmp.path().join("proj.sqlite");
    {
        let mut store = ProjectStore::open(&db_path).unwrap();
        store
            .save_project_and_approvals(&f.project, &f.book)
            .unwrap();

        // Trying to save a DIFFERENT project into this DB must fail with ProjectIdentityMismatch.
        let other = ProjectDraft::new("Outro Projeto").confirm().unwrap();
        assert!(matches!(
            store.save_project(&other),
            Err(StoreError::ProjectIdentityMismatch { .. })
        ));
    }

    // Reopen from disk and verify lossless roundtrip.
    {
        let store = ProjectStore::open(&db_path).unwrap();
        let loaded = store.load_project().unwrap();
        let loaded_book = store.load_approvals().unwrap();
        assert_eq!(loaded.snapshot(), f.project.snapshot());
        assert_eq!(loaded_book.snapshot(), f.book.snapshot());
        assert_eq!(
            loaded.record(&f.rows[0]).unwrap().number.as_deref(),
            Some("07")
        );
        assert_eq!(
            loaded.record(&f.rows[1]).unwrap().number.as_deref(),
            Some("001")
        );
        assert_eq!(
            loaded
                .record(&pending_id)
                .unwrap()
                .source_quantity
                .as_deref(),
            Some("xyz")
        );
        assert_eq!(
            loaded_book.approved_fidelity(&loaded, &f.catalog, &f.rows[0], f.front),
            Some(&f.fidelity)
        );
        assert!(matches!(
            loaded_book.piece_status(&loaded, &f.catalog, &f.rows[0], f.front),
            PieceApprovalStatus::Approved { .. }
        ));

        // Cross-session catalog edit invalidates ONLY size M, leaving size G Approved!
        let grp_id = f.keys[0].group.clone();
        let w_dim = f
            .catalog
            .size_group(&f.shirt, &grp_id)
            .unwrap()
            .dimensions()[0]
            .id
            .clone();
        f.catalog
            .size_group_mut(&f.shirt, &grp_id)
            .unwrap()
            .set_physical_measurement(&f.keys[0].size, &w_dim, 61.0, MeasurementUnit::Centimeters)
            .unwrap();
        assert!(matches!(
            loaded_book.piece_status(&loaded, &f.catalog, &f.rows[0], f.front),
            PieceApprovalStatus::Invalidated { ref reasons }
                if reasons.contains(&InvalidationReason::CatalogSizeChanged)
        ));
        assert!(matches!(
            loaded_book.piece_status(&loaded, &f.catalog, &f.rows[1], f.front),
            PieceApprovalStatus::Approved { .. }
        ));
    }

    // Tamper with artwork_json directly in SQLite -> SHA-256 mismatch caught on load!
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute(
            "UPDATE project_artworks SET artwork_json = artwork_json || ' '",
            [],
        )
        .unwrap();
    }
    let tampered = ProjectStore::open(&db_path).unwrap();
    assert!(matches!(
        tampered.load_project(),
        Err(StoreError::CorruptedStore(_))
    ));
}

#[test]
fn project_store_colocated_batch_store_and_atomic_vacuum_backup() {
    let tmp = TempDir::new("colocated-batch");
    let f = build_disk_fixture(tmp.path());
    let db_path = tmp.path().join("project-batch.sqlite");
    let out_dir = tmp.path().join("saidas");
    fs::create_dir_all(&out_dir).unwrap();

    let mut store = ProjectStore::open(&db_path).unwrap();
    store
        .save_project_and_approvals(&f.project, &f.book)
        .unwrap();

    // Open co-located BatchStore on the SAME project SQLite database.
    let mut batch_store = store.open_batch_store().unwrap();
    let job = sample_batch_job(&out_dir);
    batch_store.create_job("job-001", &job).unwrap();

    // Verify project data and batch checkpoints coexist cleanly.
    assert_eq!(store.load_project().unwrap().id(), f.project.id());
    assert_eq!(
        batch_store.load_job("job-001").unwrap().snapshot(),
        job.snapshot()
    );

    // Create consistent standalone backup via VACUUM INTO.
    let backup_path = tmp.path().join("backup-project.sqlite");
    let receipt = store.create_backup(&backup_path).unwrap();
    assert_eq!(receipt.schema_version, CURRENT_PROJECT_SCHEMA_VERSION);
    assert!(receipt.byte_len > 0);

    // Refuses overwriting an existing backup file without destroying it.
    let existing_sha = sha256_hex(&fs::read(&backup_path).unwrap());
    assert!(matches!(
        store.create_backup(&backup_path),
        Err(StoreError::TargetAlreadyExists(_))
    ));
    assert_eq!(sha256_hex(&fs::read(&backup_path).unwrap()), existing_sha);

    drop(batch_store);
    drop(store);

    // Standalone backup contains BOTH full project/approvals AND co-located batch jobs!
    let restored_store = ProjectStore::open(&backup_path).unwrap();
    assert_eq!(
        restored_store.load_project().unwrap().snapshot(),
        f.project.snapshot()
    );
    assert_eq!(
        restored_store.load_approvals().unwrap().snapshot(),
        f.book.snapshot()
    );
    let restored_batch = restored_store.open_batch_store().unwrap();
    assert_eq!(
        restored_batch.load_job("job-001").unwrap().snapshot(),
        job.snapshot()
    );
}

#[test]
fn workspace_store_lifecycle_free_rename_model_guard_and_safe_deletion() {
    let tmp = TempDir::new("workspace");
    let ws_root = tmp.path().join("grade-workspace");
    let out_dir = tmp.path().join("exports");
    fs::create_dir_all(&out_dir).unwrap();

    let mut f = build_disk_fixture(tmp.path());
    let mut ws = WorkspaceStore::open(&ws_root).unwrap();
    ws.global_mut().save_catalog(&f.catalog).unwrap();

    // Save two revisions of "Kit Oficial" in global library.
    let rev_v1 = ws
        .global_mut()
        .save_model_revision("Kit Oficial", f.project.artwork(&f.shirt).unwrap())
        .unwrap();
    let rev_v2 = ws
        .global_mut()
        .save_model_revision("Kit Oficial", f.project.artwork(&f.shirt).unwrap())
        .unwrap();
    assert_eq!(rev_v1.version, 1);
    assert_eq!(rev_v2.version, 2);

    // Apply rev_v1 to project and reconcile back to Valid.
    let lib = ws.global().load_model_library().unwrap();
    f.project.apply_model(&f.shirt, &lib, &rev_v1).unwrap();

    // Create project in workspace -> DB lives at projects/<project_id>.sqlite and blocks deleting rev_v1!
    let entry = ws.create_project(&f.project).unwrap();
    let expected_filename = format!("{}.sqlite", f.project.id().as_str());
    assert_eq!(entry.db_filename, expected_filename);
    let db_disk_path = ws.projects_dir().join(&entry.db_filename);
    assert!(db_disk_path.is_file());

    // Set as last_project_id in app settings.
    ws.global_mut()
        .save_settings(&AppSettings {
            default_unit: MeasurementUnit::Centimeters,
            default_editor: Some(EditorPreference::TraceDraw),
            last_project_id: Some(f.project.id().clone()),
        })
        .unwrap();

    // Deleting referenced v1 MUST be blocked; unused v2 CAN be deleted and version 2 is never recycled.
    assert!(matches!(
        ws.global_mut().delete_model_revision(&rev_v1),
        Err(StoreError::ModelRevisionInUse { .. })
    ));
    ws.global_mut().delete_model_revision(&rev_v2).unwrap();
    let rev_v3 = ws
        .global_mut()
        .save_model_revision("Kit Oficial", f.project.artwork(&f.shirt).unwrap())
        .unwrap();
    assert_eq!(rev_v3.version, 3);

    // Create a co-located batch job inside this project.
    let expected_batch = sample_batch_job(&out_dir);
    {
        let mut bs = ws.open_project_batch_store(f.project.id()).unwrap();
        bs.create_job("lote-rename-check", &expected_batch).unwrap();
    }

    // Rename project freely in UI without moving/renaming its SQLite file (PRJ-01, D01).
    let renamed = ws
        .rename_project(f.project.id(), "Copa Estadual — Nome Atualizado")
        .unwrap();
    assert_eq!(renamed.project_id, *f.project.id());
    assert_eq!(renamed.db_filename, expected_filename);
    assert_eq!(renamed.display_name, "Copa Estadual — Nome Atualizado");
    assert!(db_disk_path.is_file());

    // Search finds renamed project; reopening returns updated name + intact records + intact batch job.
    let found = ws.global().search_projects("estadual atualizado").unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].project_id, *f.project.id());

    let (reopened, _) = ws.open_project(f.project.id()).unwrap();
    assert_eq!(reopened.name(), "Copa Estadual — Nome Atualizado");
    assert_eq!(
        reopened.record(&f.rows[0]).unwrap().number.as_deref(),
        Some("07")
    );
    {
        let bs = ws.open_project_batch_store(f.project.id()).unwrap();
        assert_eq!(
            bs.load_job("lote-rename-check").unwrap().snapshot(),
            expected_batch.snapshot()
        );
    }

    // Upgrade project to rev_v3 and save -> v1 becomes unlocked, v3 becomes protected!
    let lib2 = ws.global().load_model_library().unwrap();
    let mut updated = reopened;
    updated.apply_model(&f.shirt, &lib2, &rev_v3).unwrap();
    ws.save_project(&updated, &ApprovalBook::new()).unwrap();
    ws.global_mut().delete_model_revision(&rev_v1).unwrap();
    assert!(matches!(
        ws.global_mut().delete_model_revision(&rev_v3),
        Err(StoreError::ModelRevisionInUse { .. })
    ));

    // Delete project -> removes DB file, clears last_project_id, releases rev_v3 for manual deletion!
    ws.delete_project(f.project.id()).unwrap();
    assert!(!db_disk_path.exists());
    assert_eq!(ws.global().load_settings().unwrap().last_project_id, None);
    ws.global_mut().delete_model_revision(&rev_v3).unwrap();
}

#[test]
fn real_disk_master_audit_and_strict_content_verified_relinking() {
    let tmp = TempDir::new("relink-disk");
    let ws_root = tmp.path().join("workspace");
    let f = build_disk_fixture(tmp.path());

    let mut ws = WorkspaceStore::open(&ws_root).unwrap();
    ws.global_mut().save_catalog(&f.catalog).unwrap();
    ws.create_project(&f.project).unwrap();
    ws.save_project(&f.project, &f.book).unwrap();

    // 1. Initial audit: all 3 master files are Intact on disk.
    let audit = inspect_project_master_files(&f.project);
    assert_eq!(audit.len(), 3);
    assert!(
        audit
            .iter()
            .all(|item| matches!(item.health, MasterFileHealth::Intact { .. }))
    );

    // 2. Move Frente & Manga to a brand-new folder (identical bytes!).
    let moved_dir = tmp.path().join("clientes").join("2026");
    fs::create_dir_all(&moved_dir).unwrap();
    let moved_front = moved_dir.join("frente.tdraw");
    let moved_sleeve = moved_dir.join("manga.tdraw");
    fs::rename(&f.front_path, &moved_front).unwrap();
    fs::rename(&f.sleeve_path, &moved_sleeve).unwrap();

    let missing_audit = inspect_project_master_files(&f.project);
    assert!(missing_audit.iter().any(|item| {
        item.piece_id == f.front && matches!(item.health, MasterFileHealth::Missing { .. })
    }));
    assert!(missing_audit.iter().any(|item| {
        item.piece_id == f.sleeve && matches!(item.health, MasterFileHealth::Missing { .. })
    }));

    // Relink moved identical files -> SameContentRelinked, persisted cleanly, approvals remain Approved!
    let r_front = ws
        .relink_project_master_file(f.project.id(), &f.shirt, f.front, &moved_front)
        .unwrap();
    assert_eq!(
        r_front,
        MasterRelinkOutcome::SameContentRelinked {
            previous_reference: f.front_path.to_str().unwrap().to_owned(),
            updated_reference: moved_front.to_str().unwrap().to_owned(),
            fingerprint: f.front_sha.clone(),
        }
    );
    let r_sleeve = ws
        .relink_project_master_file(f.project.id(), &f.shirt, f.sleeve, &moved_sleeve)
        .unwrap();
    assert!(matches!(
        r_sleeve,
        MasterRelinkOutcome::SameContentRelinked { .. }
    ));

    let (reloaded, reloaded_book) = ws.open_project(f.project.id()).unwrap();
    assert!(
        inspect_project_master_files(&reloaded)
            .iter()
            .all(|item| matches!(item.health, MasterFileHealth::Intact { .. }))
    );
    assert!(
        reloaded_book
            .evaluate(&reloaded, &f.catalog)
            .editor_previews_complete
    );

    // 3. CRITICAL USER RULE: Another file with the EXACT SAME FILENAME ("frente.tdraw") in another
    //    folder with DIFFERENT bytes! Grade MUST refuse silent substitution, persist MasterStatus::Changed,
    //    invalidate bindings/approvals, and require explicit confirmation + new preview!
    let wrong_dir = tmp.path().join("outro-cliente");
    fs::create_dir_all(&wrong_dir).unwrap();
    let homonym_wrong = wrong_dir.join("frente.tdraw");
    let wrong_bytes = b"TDRAW-FRONT-COMPLETELY-DIFFERENT-CLIENT";
    fs::write(&homonym_wrong, wrong_bytes).unwrap();
    let wrong_sha = sha256_hex(wrong_bytes);

    let blocked = ws
        .relink_project_master_file(f.project.id(), &f.shirt, f.front, &homonym_wrong)
        .unwrap();
    assert_eq!(
        blocked,
        MasterRelinkOutcome::DifferentContentBlocked {
            expected_fingerprint: f.front_sha.clone(),
            observed_fingerprint: wrong_sha.clone(),
            candidate: MasterSource {
                reference: homonym_wrong.to_str().unwrap().to_owned(),
                fingerprint: wrong_sha,
            },
        }
    );

    // Reopen from disk to prove the invalidated/blocked state survived persistence!
    let (blocked_proj, blocked_book) = ws.open_project(f.project.id()).unwrap();
    let front_piece = blocked_proj
        .artwork(&f.shirt)
        .unwrap()
        .piece(f.front)
        .unwrap();
    // Original path stays intact (no silent swap!).
    assert_eq!(
        front_piece.bindings.master().unwrap().reference,
        moved_front.to_str().unwrap()
    );
    assert!(matches!(
        front_piece.bindings.master_status(),
        MasterStatus::Changed(_)
    ));
    assert!(
        front_piece
            .bindings
            .all()
            .iter()
            .all(|b| b.status == BindingStatus::SourceChanged)
    );
    assert!(matches!(
        blocked_book.piece_status(&blocked_proj, &f.catalog, &f.rows[0], f.front),
        PieceApprovalStatus::Invalidated { ref reasons }
            if reasons.contains(&InvalidationReason::MasterSourceChanged)
                && reasons.contains(&InvalidationReason::BindingChanged)
                && reasons.contains(&InvalidationReason::PreflightBlocked(ArtError::UnresolvedSource))
    ));
    // Unaffected Costas and Manga stay Approved!
    assert!(matches!(
        blocked_book.piece_status(&blocked_proj, &f.catalog, &f.rows[0], f.back),
        PieceApprovalStatus::Approved { .. }
    ));

    // 4. In-place modification of Manga on disk is detected as ModifiedOnDisk by real SHA-256.
    fs::write(&moved_sleeve, b"TDRAW-SLEEVE-EDITED-IN-PLACE").unwrap();
    let mod_audit = inspect_project_master_files(&blocked_proj);
    assert!(mod_audit.iter().any(|item| {
        item.piece_id == f.sleeve
            && matches!(
                &item.health,
                MasterFileHealth::ModifiedOnDisk {
                    expected_sha256,
                    observed_sha256,
                    ..
                } if expected_sha256 == &f.sleeve_sha && observed_sha256 != &f.sleeve_sha
            )
    }));

    // 5. Missing file & traversal path are rejected cleanly.
    let missing_candidate = tmp.path().join("nao-existe.tdraw");
    assert!(matches!(
        ws.relink_project_master_file(f.project.id(), &f.shirt, f.front, &missing_candidate),
        Err(StoreError::MasterFileNotFound(_))
    ));
    let traversal = tmp.path().join("..").join("escape.tdraw");
    assert!(matches!(
        ws.relink_project_master_file(f.project.id(), &f.shirt, f.front, &traversal),
        Err(StoreError::PathSecurity(_))
    ));
}

#[test]
fn workspace_detects_swapped_project_database_file_on_open() {
    let tmp = TempDir::new("swapped-db");
    let ws_root = tmp.path().join("workspace");
    let mut ws = WorkspaceStore::open(&ws_root).unwrap();

    let proj_a = ProjectDraft::new("Projeto A").confirm().unwrap();
    let proj_b = ProjectDraft::new("Projeto B").confirm().unwrap();
    let entry_a = ws.create_project(&proj_a).unwrap();
    let entry_b = ws.create_project(&proj_b).unwrap();

    // Simulate external file tampering: overwrite A's SQLite file with B's SQLite file!
    let path_a = ws.projects_dir().join(&entry_a.db_filename);
    let path_b = ws.projects_dir().join(&entry_b.db_filename);
    fs::copy(&path_b, &path_a).unwrap();

    assert!(matches!(
        ws.open_project(proj_a.id()),
        Err(StoreError::ProjectIdentityMismatch { .. })
    ));

    // Also reject unsafe project IDs like Windows reserved device names or traversal.
    let mut bad_snap = proj_a.snapshot();
    bad_snap.id = ProjectId::new("CON");
    let bad_proj = Project::restore(bad_snap).unwrap();
    assert!(matches!(
        ws.create_project(&bad_proj),
        Err(StoreError::PathSecurity(_))
    ));
}

#[cfg(unix)]
#[test]
fn project_store_and_relink_reject_symlinks_and_sidecars() {
    use std::os::unix::fs::symlink;

    let tmp = TempDir::new("unix-symlinks");
    let real_db = tmp.path().join("real.sqlite");
    let _s = ProjectStore::open(&real_db).unwrap();
    drop(_s);

    // Symlinked DB path rejected.
    let link_db = tmp.path().join("link.sqlite");
    symlink(&real_db, &link_db).unwrap();
    assert!(matches!(
        ProjectStore::open(&link_db),
        Err(StoreError::PathSecurity(_))
    ));

    // Symlinked -wal sidecar rejected.
    let db_with_bad_wal = tmp.path().join("bad-wal.sqlite");
    let decoy = tmp.path().join("decoy.txt");
    fs::write(&decoy, b"decoy").unwrap();
    let mut wal_path = db_with_bad_wal.as_os_str().to_os_string();
    wal_path.push("-wal");
    symlink(&decoy, PathBuf::from(wal_path)).unwrap();
    assert!(matches!(
        ProjectStore::open(&db_with_bad_wal),
        Err(StoreError::PathSecurity(_))
    ));

    // Symlinked master artwork candidate rejected during relink!
    let ws_root = tmp.path().join("workspace");
    let f = build_disk_fixture(tmp.path());
    let mut ws = WorkspaceStore::open(&ws_root).unwrap();
    ws.global_mut().save_catalog(&f.catalog).unwrap();
    ws.create_project(&f.project).unwrap();
    let link_master = tmp.path().join("frente-link.tdraw");
    symlink(&f.front_path, &link_master).unwrap();
    assert!(matches!(
        ws.relink_project_master_file(f.project.id(), &f.shirt, f.front, &link_master),
        Err(StoreError::PathSecurity(_))
    ));
}

#[cfg(windows)]
#[test]
fn project_store_and_relink_reject_ntfs_junctions() {
    use std::process::Command;

    let tmp = TempDir::new("win-junction");
    let real_dir = tmp.path().join("real");
    let junction_dir = tmp.path().join("junction");
    fs::create_dir_all(&real_dir).unwrap();

    let status = Command::new("cmd")
        .args([
            "/C",
            "mklink",
            "/J",
            junction_dir.to_str().unwrap(),
            real_dir.to_str().unwrap(),
        ])
        .status()
        .expect("invoke mklink /J");
    assert!(status.success(), "mklink /J failed");

    let db_inside_junction = junction_dir.join("project.sqlite");
    assert!(matches!(
        ProjectStore::open(&db_inside_junction),
        Err(StoreError::PathSecurity(_))
    ));
    assert!(matches!(
        WorkspaceStore::open(&junction_dir),
        Err(StoreError::PathSecurity(_))
    ));

    // Master candidate inside NTFS junction is rejected during relink.
    let ws_root = tmp.path().join("ws");
    let f = build_disk_fixture(tmp.path());
    let mut ws = WorkspaceStore::open(&ws_root).unwrap();
    ws.global_mut().save_catalog(&f.catalog).unwrap();
    ws.create_project(&f.project).unwrap();
    let real_copy = real_dir.join("frente.tdraw");
    fs::copy(&f.front_path, &real_copy).unwrap();
    let junction_master = junction_dir.join("frente.tdraw");
    assert!(matches!(
        ws.relink_project_master_file(f.project.id(), &f.shirt, f.front, &junction_master),
        Err(StoreError::PathSecurity(_))
    ));

    let _ = fs::remove_dir(&junction_dir);
}

#[test]
fn project_reconcile_after_relink_restores_valid_state() {
    let tmp = TempDir::new("relink-recover");
    let ws_root = tmp.path().join("ws");
    let f = build_disk_fixture(tmp.path());
    let mut ws = WorkspaceStore::open(&ws_root).unwrap();
    ws.global_mut().save_catalog(&f.catalog).unwrap();
    ws.create_project(&f.project).unwrap();

    // Pick wrong homonymous file -> blocked.
    let wrong = tmp.path().join("frente.tdraw");
    fs::write(&wrong, b"WRONG-FILE-BYTES").unwrap();
    let blocked = ws
        .relink_project_master_file(f.project.id(), &f.shirt, f.front, &wrong)
        .unwrap();
    assert!(matches!(
        blocked,
        MasterRelinkOutcome::DifferentContentBlocked { .. }
    ));

    // User immediately selects the real original file -> SameContentRelinked, Unverified until editor reconciles.
    let ok = ws
        .relink_project_master_file(f.project.id(), &f.shirt, f.front, &f.front_path)
        .unwrap();
    assert!(matches!(
        ok,
        MasterRelinkOutcome::SameContentRelinked { .. }
    ));

    let (mut reloaded, _) = ws.open_project(f.project.id()).unwrap();
    let session = connected_session();
    reloaded
        .artwork_mut(&f.shirt)
        .unwrap()
        .piece_mut(f.front)
        .unwrap()
        .bindings
        .reconcile(
            &session,
            SourceObservation::Present(
                MasterSource {
                    reference: f.front_path.to_str().unwrap().to_owned(),
                    fingerprint: f.front_sha.clone(),
                },
                vec![
                    editor_obj("bg-front", 500.0, 700.0),
                    editor_obj("crest", 40.0, 20.0),
                ],
            ),
        )
        .unwrap();
    ws.save_project(&reloaded, &ApprovalBook::new()).unwrap();
    let (final_proj, _) = ws.open_project(f.project.id()).unwrap();
    assert_eq!(
        final_proj
            .artwork(&f.shirt)
            .unwrap()
            .piece(f.front)
            .unwrap()
            .bindings
            .master_status(),
        &MasterStatus::Valid
    );
}

#[test]
fn review_regressions_missing_db_delete_safety_tampered_approvals_reserved_names_and_relative_paths()
 {
    let tmp = TempDir::new("review-regressions");
    let ws_root = tmp.path().join("workspace");
    let mut ws = WorkspaceStore::open(&ws_root).unwrap();
    let mut f = build_disk_fixture(tmp.path());
    ws.global_mut().save_catalog(&f.catalog).unwrap();
    let rev = ws
        .global_mut()
        .save_model_revision("Kit Duplo", f.project.artwork(&f.shirt).unwrap())
        .unwrap();

    // Multi-garment project applying the SAME model revision to 2 garments deduplicates cleanly.
    let lib = ws.global().load_model_library().unwrap();
    let shorts = f.project.garments()[1].clone();
    f.project.apply_model(&f.shirt, &lib, &rev).unwrap();
    f.project.apply_model(&shorts, &lib, &rev).unwrap();
    assert_eq!(f.project.referenced_model_revisions(), vec![rev.clone()]);

    let entry = ws.create_project(&f.project).unwrap();
    let db_path = ws.projects_dir().join(&entry.db_filename);

    // H7: Windows reserved device name with trailing space before dot ("CON .1") rejected.
    let mut con_snap = f.project.snapshot();
    con_snap.id = ProjectId::new("CON .1");
    let con_proj = Project::restore(con_snap).unwrap();
    assert!(matches!(
        ws.create_project(&con_proj),
        Err(StoreError::PathSecurity(_))
    ));

    // L3: Case-insensitive filename collision ("PROJECT-X" vs "project-x") rejected without creating orphan DB.
    let mut upper_snap = f.project.snapshot();
    upper_snap.id = ProjectId::new(f.project.id().as_str().to_ascii_uppercase());
    let upper_proj = Project::restore(upper_snap).unwrap();
    let upper_db = ws
        .projects_dir()
        .join(format!("{}.sqlite", upper_proj.id().as_str()));
    assert!(matches!(
        ws.create_project(&upper_proj),
        Err(StoreError::InvalidInput(_))
    ));
    if !cfg!(windows) && !cfg!(target_os = "macos") {
        assert!(!upper_db.exists());
    }

    // M6: Relative master artwork path rejected cleanly.
    assert!(matches!(
        ws.relink_project_master_file(
            f.project.id(),
            &f.shirt,
            f.front,
            Path::new("artes/frente.tdraw")
        ),
        Err(StoreError::InvalidInput(_))
    ));

    // M3: Failed relink_piece_master_file for unknown piece must NOT mutate project in memory.
    let mut untouched = ProjectDraft::new("Sem Arte").confirm().unwrap();
    untouched.add_garment(&f.catalog, &f.shirt).unwrap();
    assert!(untouched.artwork(&f.shirt).is_none());
    let err =
        grade_store::relink_piece_master_file(&mut untouched, &f.shirt, f.front, &f.front_path);
    assert!(matches!(err, Err(StoreError::Art(ArtError::UnknownPiece))));
    assert!(untouched.artwork(&f.shirt).is_none());

    // M3: ProjectStore::relink_piece_master_on_disk does NOT clobber metadata/display_name.
    ws.rename_project(f.project.id(), "Nome Preservado")
        .unwrap();
    ws.relink_project_master_file(f.project.id(), &f.shirt, f.front, &f.front_path)
        .unwrap();
    let (after_relink, _) = ws.open_project(f.project.id()).unwrap();
    assert_eq!(after_relink.name(), "Nome Preservado");

    // H6: save_project with mismatched ApprovalBook fails BEFORE touching global.sqlite.
    let other_proj = ProjectDraft::new("Outro").confirm().unwrap();
    // Re-save f.book (which belongs to f.project) onto other_proj must fail with ProjectIdentityMismatch.
    ws.create_project(&other_proj).unwrap();
    assert!(matches!(
        ws.save_project(&other_proj, &f.book),
        Err(StoreError::ProjectIdentityMismatch { .. })
    ));
    ws.delete_project(other_proj.id()).unwrap();

    // H5: Missing project DB on disk fails WITHOUT creating a bogus empty .sqlite file!
    let backup_copy = tmp.path().join("saved-copy.sqlite");
    fs::copy(&db_path, &backup_copy).unwrap();
    fs::remove_file(&db_path).unwrap();
    assert!(matches!(
        ws.open_project(f.project.id()),
        Err(StoreError::CorruptedStore(_))
    ));
    assert!(
        !db_path.exists(),
        "open_project must never create an empty DB file when missing"
    );
    fs::copy(&backup_copy, &db_path).unwrap();

    // M4 & M5: Tampered project_approvals checksum, orphan approvals, and dropped required table!
    let tamper_db = tmp.path().join("tamper-approvals.sqlite");
    {
        let mut ps = ProjectStore::open(&tamper_db).unwrap();
        assert!(matches!(
            ps.save_approvals(f.project.id(), &f.book),
            Err(StoreError::EmptyProjectStore)
        ));
        ps.save_project_and_approvals(&f.project, &f.book).unwrap();
    }
    {
        let conn = Connection::open(&tamper_db).unwrap();
        conn.execute(
            "UPDATE project_approvals SET entry_json = entry_json || ' '",
            [],
        )
        .unwrap();
    }
    let tampered_ps = ProjectStore::open(&tamper_db).unwrap();
    assert!(matches!(
        tampered_ps.load_approvals(),
        Err(StoreError::CorruptedStore(_))
    ));
    drop(tampered_ps);

    // Orphan project_approvals with empty project_meta rejected.
    let orphan_db = tmp.path().join("orphan-approvals.sqlite");
    {
        let mut ps = ProjectStore::open(&orphan_db).unwrap();
        ps.save_project_and_approvals(&f.project, &f.book).unwrap();
    }
    {
        let conn = Connection::open(&orphan_db).unwrap();
        conn.execute("DELETE FROM project_meta", []).unwrap();
    }
    let orphan_ps = ProjectStore::open(&orphan_db).unwrap();
    assert!(matches!(
        orphan_ps.load_approvals(),
        Err(StoreError::CorruptedStore(_))
    ));
    drop(orphan_ps);

    // Dropped required table rejected immediately on ProjectStore::open (M5).
    let dropped_db = tmp.path().join("dropped-table.sqlite");
    {
        let _ps = ProjectStore::open(&dropped_db).unwrap();
    }
    {
        let conn = Connection::open(&dropped_db).unwrap();
        conn.execute_batch("DROP TABLE batch_files;").unwrap();
    }
    assert!(matches!(
        ProjectStore::open(&dropped_db),
        Err(StoreError::CorruptedStore(_))
    ));

    // C2 & H4 (Unix): Symlinked -wal sidecar during delete_project MUST NOT unregister project or
    // release D01 model revision lock; grandparent symlink MUST be rejected!
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let decoy = tmp.path().join("decoy.wal");
        fs::write(&decoy, b"decoy").unwrap();
        let mut wal_path = db_path.as_os_str().to_os_string();
        wal_path.push("-wal");
        let wal_buf = PathBuf::from(&wal_path);
        let _ = fs::remove_file(&wal_buf);
        symlink(&decoy, &wal_buf).unwrap();

        assert!(matches!(
            ws.delete_project(f.project.id()),
            Err(StoreError::PathSecurity(_))
        ));
        // Project MUST still be registered and model revision MUST still be protected!
        assert!(
            ws.global()
                .project_index_entry(f.project.id())
                .unwrap()
                .is_some()
        );
        assert!(matches!(
            ws.global_mut().delete_model_revision(&rev),
            Err(StoreError::ModelRevisionInUse { .. })
        ));
        fs::remove_file(&wal_buf).unwrap();

        // Grandparent symlink (H4): link_dir/existing_sub/proj.sqlite & master relink blocked!
        let real_root = tmp.path().join("real-gp");
        let existing_sub = real_root.join("existing_sub");
        fs::create_dir_all(&existing_sub).unwrap();
        fs::copy(&f.front_path, existing_sub.join("frente.tdraw")).unwrap();
        let link_gp = tmp.path().join("link-gp");
        symlink(&real_root, &link_gp).unwrap();

        assert!(matches!(
            ProjectStore::open(link_gp.join("existing_sub").join("proj.sqlite")),
            Err(StoreError::PathSecurity(_))
        ));
        assert!(matches!(
            WorkspaceStore::open(link_gp.join("existing_sub")),
            Err(StoreError::PathSecurity(_))
        ));
        assert!(matches!(
            ws.relink_project_master_file(
                f.project.id(),
                &f.shirt,
                f.front,
                link_gp.join("existing_sub").join("frente.tdraw"),
            ),
            Err(StoreError::PathSecurity(_))
        ));
    }

    // H4 (Windows): Grandparent NTFS junction (junction/existing_sub/...) blocked!
    #[cfg(windows)]
    {
        use std::process::Command;
        let real_root = tmp.path().join("real_gp_win");
        let existing_sub = real_root.join("existing_sub");
        fs::create_dir_all(&existing_sub).unwrap();
        fs::copy(&f.front_path, existing_sub.join("frente.tdraw")).unwrap();
        let junc_gp = tmp.path().join("junc_gp_win");
        let status = Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                junc_gp.to_str().unwrap(),
                real_root.to_str().unwrap(),
            ])
            .status()
            .expect("invoke mklink /J");
        assert!(status.success());

        assert!(matches!(
            ProjectStore::open(junc_gp.join("existing_sub").join("proj.sqlite")),
            Err(StoreError::PathSecurity(_))
        ));
        assert!(matches!(
            WorkspaceStore::open(junc_gp.join("existing_sub")),
            Err(StoreError::PathSecurity(_))
        ));
        assert!(matches!(
            ws.relink_project_master_file(
                f.project.id(),
                &f.shirt,
                f.front,
                junc_gp.join("existing_sub").join("frente.tdraw"),
            ),
            Err(StoreError::PathSecurity(_))
        ));
        let _ = fs::remove_dir(&junc_gp);
    }
}
