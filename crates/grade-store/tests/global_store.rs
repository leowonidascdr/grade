use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use grade_core::areas::{Anchor, FitMode, Placement as AreaPlacement, SmartArea};
use grade_core::art::{Artwork, Layout, Operation, Origin, Revision, SizeKey};
use grade_core::bindings::{BindingRole, EditorObject, EditorSession, MasterSource, SessionState};
use grade_core::catalog::{
    Catalog, GarmentCreationDraft, ItemRepresentation, SectionCreationDraft,
};
use grade_core::elements::{
    AdaptiveSizing, ElementRule, FixedSize, OverflowPolicy, PlacementRule, VariableField,
    VariableRule,
};
use grade_core::geometry::{Align, Insets, Point, Rect, Size};
use grade_core::grading::{Axis, SizeMark};
use grade_core::project::{EditorPreference, ProjectId};
use grade_core::sizing::{MeasurementUnit, SizeGroup, SizeGroupId, SizeGroupPreset};
use grade_store::{
    AppSettings, CURRENT_GLOBAL_SCHEMA_VERSION, GlobalStore, ProjectIndexEntry, StoreError,
};
use rusqlite::Connection;

static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("grade-store-{prefix}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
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

fn minimal_png() -> Vec<u8> {
    vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3, 4]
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

fn build_rich_artwork() -> Artwork {
    let session = connected_session();
    let group = SizeGroup::new_standard(SizeGroupId::new("group-default"), "Padrão");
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
                offset: Point { x: 1.5, y: -2.0 },
            },
        );
        front
            .bindings
            .set_master(
                &session,
                MasterSource {
                    reference: "/artes/camisa_frente.tdraw".to_string(),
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
                        x: -35.0,
                        y: -110.0,
                    },
                ),
            )
            .unwrap();
        let mut area = SmartArea::new("escudo", Rect::new(300.0, 500.0, 90.0, 90.0));
        area.fit = FitMode::Inside;
        area.placement = AreaPlacement::Anchored {
            anchor_id: "peito".to_string(),
            offset: Point::default(),
            align_x: Align::Center,
            align_y: Align::Center,
        };
        area.vector_objects = vec!["logo-1".to_string()];
        area.overrides
            .insert(g_key.clone(), Rect::new(310.0, 515.0, 96.0, 96.0));
        front.areas.add_area(area).unwrap();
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
        let mut size_table = HashMap::new();
        size_table.insert(m_key.clone(), FixedSize::HeightMm(45.0));
        front
            .elements
            .set_rule(
                "sponsor-1",
                ElementRule::Adaptive {
                    sizing: AdaptiveSizing::SizeTable(size_table),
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
                    min_height_mm: 30.0,
                    tracking_mm: 0.0,
                    min_tracking_mm: Some(-1.0),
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
                    reference: "/artes/camisa_costas.tdraw".to_string(),
                    fingerprint: "b".repeat(64),
                },
            )
            .unwrap();
        back.bindings
            .bind(
                &session,
                m_key,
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
                anchor: Point { x: 18.0, y: 16.0 },
                height_mm: 9.0,
                suffix: "-G".to_string(),
            },
        )
        .unwrap();
        back.grade_from(&group, &m_id, &g_id, Axis::Width, "+20")
            .unwrap();
    }

    art
}

#[test]
fn global_store_persists_and_reopens_full_catalog_settings_and_durability() {
    let dir = TempDir::new("catalog-settings");
    let db_path = dir.path().join("grade-global.sqlite");

    let mut catalog = Catalog::empty();
    let mut root_draft = SectionCreationDraft::new(None, "Esportiva");
    root_draft.set_lucide_icon("shirt").unwrap();
    let sports = catalog.confirm_section_creation(root_draft).unwrap();

    let mut sub_draft = SectionCreationDraft::new(Some(sports.clone()), "Parte Superior");
    sub_draft.set_image(minimal_png()).unwrap();
    let upper = catalog.confirm_section_creation(sub_draft).unwrap();

    let mut shirt_draft = GarmentCreationDraft::new(upper.clone(), "Camisa Esportiva");
    shirt_draft.set_lucide_icon("tag").unwrap();
    let shirt = catalog.confirm_garment_creation(shirt_draft).unwrap();

    let regata = catalog.create_garment(&upper, "Regata").unwrap();
    let youth_sec = catalog.create_section(None, "Infantil").unwrap();
    let _youth_shirt = catalog
        .create_garment(&youth_sec, "Camisa Esportiva")
        .unwrap();

    let custom_group = catalog
        .create_size_group(&shirt, "Infantil", SizeGroupPreset::Standard)
        .unwrap();
    {
        let group = catalog.size_group_mut(&shirt, &custom_group).unwrap();
        group.set_display_unit(MeasurementUnit::Millimeters);
        group.set_identification("INF-", "-A").unwrap();
        let sleeve = group.add_dimension("Manga").unwrap();
        let m_id = group.find_size_by_label("M").unwrap().id.clone();
        let g_id = group.find_size_by_label("G").unwrap().id.clone();
        let width_id = group.width_dimension_id().clone();
        group
            .set_physical_measurement(&m_id, &width_id, 50.0, MeasurementUnit::Centimeters)
            .unwrap();
        group
            .set_percentage_measurement(&g_id, &width_id, 110.0)
            .unwrap();
        group
            .set_percentage_measurement(&g_id, &sleeve, 108.0)
            .unwrap();
    }

    let settings = AppSettings {
        default_unit: MeasurementUnit::Millimeters,
        default_editor: Some(EditorPreference::TraceDraw),
        last_project_id: Some(ProjectId::new("proj-001")),
    };

    {
        let mut store = GlobalStore::open(&db_path).unwrap();
        let durability = store.durability_status().unwrap();
        assert_eq!(durability.journal_mode.to_ascii_lowercase(), "wal");
        assert_eq!(durability.synchronous, 2);
        assert!(durability.foreign_keys);
        assert_eq!(durability.schema_version, CURRENT_GLOBAL_SCHEMA_VERSION);

        store.save_settings(&settings).unwrap();
        store.save_catalog(&catalog).unwrap();
        store.verify_integrity().unwrap();
    }

    // Reopen from scratch in a fresh connection and confirm exact lossless restoration.
    let reopened = GlobalStore::open(&db_path).unwrap();
    assert_eq!(reopened.load_settings().unwrap(), settings);
    let mut loaded_catalog = reopened.load_catalog().unwrap();
    assert_eq!(loaded_catalog, catalog);

    // Representations (icon and image bytes) survived intact.
    assert_eq!(
        loaded_catalog.section(&sports).unwrap().representation,
        ItemRepresentation::lucide_icon("shirt").unwrap()
    );
    assert_eq!(
        loaded_catalog.section(&upper).unwrap().representation,
        ItemRepresentation::image(minimal_png()).unwrap()
    );
    assert_eq!(
        loaded_catalog.garment(&regata).unwrap().size_groups.len(),
        1
    );

    // Allocations after reload keep advancing without collisions.
    let new_sec = loaded_catalog.create_section(None, "Casual").unwrap();
    assert_ne!(new_sec, sports);
    assert_ne!(new_sec, youth_sec);
}

#[test]
fn global_store_retains_all_model_revisions_enforces_in_use_delete_guard_and_monotonic_versions() {
    let dir = TempDir::new("models-d01");
    let db_path = dir.path().join("grade-global.sqlite");
    let art_v1 = build_rich_artwork();
    let mut art_v2 = art_v1.clone();
    let _ = art_v2
        .add_piece("Manga", Origin::ReadyMold, Operation::Adapt)
        .unwrap();

    let (v1, v2, v3) = {
        let mut store = GlobalStore::open(&db_path).unwrap();
        let v1 = store.save_model_revision("Camisa Raglan", &art_v1).unwrap();
        let v2 = store.save_model_revision("camisa raglan", &art_v2).unwrap();
        let v3 = store.save_model_revision("Camisa Raglan", &art_v2).unwrap();
        assert_eq!(
            v1,
            Revision {
                name: "Camisa Raglan".to_string(),
                version: 1
            }
        );
        assert_eq!(
            v2,
            Revision {
                name: "Camisa Raglan".to_string(),
                version: 2
            }
        );
        assert_eq!(
            v3,
            Revision {
                name: "Camisa Raglan".to_string(),
                version: 3
            }
        );

        // Register Project A depending on v1 (Option 1: deletion of v1 MUST be blocked!).
        let proj_a = ProjectId::new("proj-a");
        store
            .register_project(&ProjectIndexEntry {
                project_id: proj_a.clone(),
                display_name: "Time A - Temporada 2026".to_string(),
                client_reference: Some("Clube A".to_string()),
                description: None,
                editor_preference: Some(EditorPreference::TraceDraw),
                db_filename: "proj-a.sqlite".to_string(),
            })
            .unwrap();
        store
            .set_project_model_references(&proj_a, std::slice::from_ref(&v1))
            .unwrap();

        // Attempting to delete v1 while Project A uses it MUST fail with RevisionInUse!
        let err = store.delete_model_revision(&v1).unwrap_err();
        assert!(matches!(err, StoreError::ModelRevisionInUse { .. }));

        // Unused revision v3 can be deleted manually, and version 3 is NEVER reused!
        store.delete_model_revision(&v3).unwrap();
        (v1, v2, v3)
    };

    // Reopen fresh connection and verify v1 & v2 intact, v3 gone, and next save gets v4!
    let mut reopened = GlobalStore::open(&db_path).unwrap();
    let library = reopened.load_model_library().unwrap();
    assert_eq!(library.revisions().count(), 2);
    assert!(library.get(&v1).is_some());
    assert!(library.get(&v2).is_some());
    assert!(library.get(&v3).is_none());

    let loaded_v1 = library.get(&v1).unwrap();
    assert_eq!(loaded_v1.pieces().len(), art_v1.pieces().len());
    assert_eq!(loaded_v1.pieces()[0].name(), "Frente");
    assert_eq!(loaded_v1.pieces()[1].name(), "Costas");

    let v4 = reopened
        .save_model_revision("Camisa Raglan", &art_v2)
        .unwrap();
    assert_eq!(v4.version, 4);

    // Clearing project A's reference to v1 now unlocks manual deletion of v1.
    reopened
        .set_project_model_references(&ProjectId::new("proj-a"), &[])
        .unwrap();
    reopened.delete_model_revision(&v1).unwrap();
    assert!(reopened.load_model_library().unwrap().get(&v1).is_none());
}

#[test]
fn project_index_allows_free_renaming_preserving_stable_id_and_db_filename() {
    let dir = TempDir::new("project-rename");
    let db_path = dir.path().join("grade-global.sqlite");
    let proj_id = ProjectId::new("proj-42");

    {
        let mut store = GlobalStore::open(&db_path).unwrap();
        store
            .register_project(&ProjectIndexEntry {
                project_id: proj_id.clone(),
                display_name: "Pedido Inicial".to_string(),
                client_reference: Some("Cliente X".to_string()),
                description: Some("Uniforme casa".to_string()),
                editor_preference: Some(EditorPreference::TraceDraw),
                db_filename: "proj-42.sqlite".to_string(),
            })
            .unwrap();

        // Blank rename is rejected without altering saved name.
        assert!(store.rename_project(&proj_id, "   ").is_err());

        // Valid rename updates only display_name while keeping stable ID and db_filename.
        store
            .rename_project(&proj_id, "Time X - Copa Regional 2026")
            .unwrap();
    }

    let reopened = GlobalStore::open(&db_path).unwrap();
    let list = reopened.list_projects().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].project_id, proj_id);
    assert_eq!(list[0].display_name, "Time X - Copa Regional 2026");
    assert_eq!(list[0].db_filename, "proj-42.sqlite");

    // Search matches new display name ignoring accents, case, and word order (PRJ-01 / M7).
    let found = reopened.search_projects("copa regional").unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].project_id, proj_id);
    let multi_term = reopened.search_projects("2026 time").unwrap();
    assert_eq!(multi_term.len(), 1);
    assert_eq!(multi_term[0].project_id, proj_id);
    assert!(
        reopened
            .search_projects("Pedido Inicial")
            .unwrap()
            .is_empty()
    );
}

#[test]
fn backup_produces_verified_independent_snapshot_and_rejects_overwrite_or_future_schema() {
    let dir = TempDir::new("backup-and-schema");
    let db_path = dir.path().join("grade-global.sqlite");
    let backup_path = dir.path().join("backups").join("snapshot-v1.sqlite");

    let mut catalog = Catalog::empty();
    let sec = catalog.create_section(None, "Esportiva").unwrap();
    let _shirt = catalog.create_garment(&sec, "Camisa").unwrap();
    let art = build_rich_artwork();

    {
        let mut store = GlobalStore::open(&db_path).unwrap();
        store.save_catalog(&catalog).unwrap();
        let _ = store.save_model_revision("Modelo Base", &art).unwrap();

        let receipt = store.create_backup(&backup_path).unwrap();
        assert_eq!(receipt.path, backup_path);
        assert_eq!(receipt.schema_version, CURRENT_GLOBAL_SCHEMA_VERSION);
        assert_eq!(receipt.sha256.len(), 64);

        // Must refuse overwriting an existing backup file.
        assert!(matches!(
            store.create_backup(&backup_path),
            Err(StoreError::TargetAlreadyExists(_))
        ));
    }

    // Backup opens cleanly as an independent GlobalStore with identical data.
    let from_backup = GlobalStore::open(&backup_path).unwrap();
    assert_eq!(from_backup.load_catalog().unwrap(), catalog);
    assert_eq!(
        from_backup
            .load_model_library()
            .unwrap()
            .revisions()
            .count(),
        1
    );

    // Database with an unsupported future user_version MUST fail explicitly WITHOUT mutating a single byte (H2).
    let future_db = dir.path().join("future.sqlite");
    fs::copy(&backup_path, &future_db).unwrap();
    {
        let conn = Connection::open(&future_db).unwrap();
        conn.execute_batch("PRAGMA user_version = 99;").unwrap();
    }
    let future_sha_before = grade_store::sha256_hex(&fs::read(&future_db).unwrap());
    let err = GlobalStore::open(&future_db).err().unwrap();
    assert!(matches!(
        err,
        StoreError::UnsupportedSchemaVersion {
            found: 99,
            supported: CURRENT_GLOBAL_SCHEMA_VERSION
        }
    ));
    let future_sha_after = grade_store::sha256_hex(&fs::read(&future_db).unwrap());
    assert_eq!(
        future_sha_before, future_sha_after,
        "future-version database bytes must remain 100% untouched on rejection"
    );

    // Non-empty foreign SQLite DB (user_version = 0) and wrong application_id DB (user_version = 1)
    // must both be rejected without polluting or accepting them (H2).
    let foreign_v0 = dir.path().join("foreign_v0.sqlite");
    {
        let conn = Connection::open(&foreign_v0).unwrap();
        conn.execute_batch("CREATE TABLE other_app (id INTEGER PRIMARY KEY);")
            .unwrap();
    }
    assert!(matches!(
        GlobalStore::open(&foreign_v0),
        Err(StoreError::CorruptedStore(_))
    ));
    let foreign_v1 = dir.path().join("foreign_v1.sqlite");
    {
        let conn = Connection::open(&foreign_v1).unwrap();
        conn.execute_batch(
            "CREATE TABLE batch_jobs (job_id TEXT PRIMARY KEY); PRAGMA user_version = 1;",
        )
        .unwrap();
    }
    assert!(matches!(
        GlobalStore::open(&foreign_v1),
        Err(StoreError::CorruptedStore(_))
    ));

    // SQLite ':memory:' pseudo-path is rejected explicitly (M8).
    assert!(matches!(
        GlobalStore::open(Path::new(":memory:")),
        Err(StoreError::PathSecurity(_))
    ));
}

#[test]
fn review_regressions_project_filename_guards_fk_restrict_unregister_and_tampered_rows() {
    let dir = TempDir::new("review-regressions");
    let db_path = dir.path().join("grade-global.sqlite");
    let art = build_rich_artwork();

    let mut store = GlobalStore::open(&db_path).unwrap();
    let v1 = store.save_model_revision("Camisa Base", &art).unwrap();

    // 1. Windows reserved filenames, trailing dots, and traversal rejected in register_project (H5).
    for bad_file in [
        "../escape.sqlite",
        "sub/proj.sqlite",
        "CON.sqlite",
        "nul.sqlite",
        "COM1.sqlite",
        "proj.sqlite.",
        "bad<name>.sqlite",
        ":memory:",
    ] {
        let entry = ProjectIndexEntry {
            project_id: ProjectId::new("proj-bad"),
            display_name: "Projeto".to_string(),
            client_reference: None,
            description: None,
            editor_preference: None,
            db_filename: bad_file.to_string(),
        };
        assert!(
            store.register_project(&entry).is_err(),
            "expected unsafe filename '{bad_file}' to be rejected"
        );
    }

    // 2. Case-insensitive db_filename collision rejected cleanly without leaking SQLite error (H5).
    let p1 = ProjectId::new("proj-1");
    let p2 = ProjectId::new("proj-2");
    store
        .register_project(&ProjectIndexEntry {
            project_id: p1.clone(),
            display_name: "Alpha".to_string(),
            client_reference: None,
            description: None,
            editor_preference: None,
            db_filename: "proj-alpha.sqlite".to_string(),
        })
        .unwrap();
    let dup_case_err = store
        .register_project(&ProjectIndexEntry {
            project_id: p2,
            display_name: "Beta".to_string(),
            client_reference: None,
            description: None,
            editor_preference: None,
            db_filename: "PROJ-ALPHA.sqlite".to_string(),
        })
        .unwrap_err();
    assert!(matches!(dup_case_err, StoreError::InvalidInput(_)));

    // 3. projects_using_revision matches exact canonical name (M7), and SQLite ON DELETE RESTRICT
    // blocks even raw DELETE FROM model_revisions while referenced!
    store
        .set_project_model_references(&p1, std::slice::from_ref(&v1))
        .unwrap();
    assert_eq!(
        store.projects_using_revision(&v1).unwrap(),
        vec![p1.clone()]
    );
    assert!(
        store
            .projects_using_revision(&Revision {
                name: "camisa base".to_string(),
                version: 1,
            })
            .unwrap()
            .is_empty()
    );

    store
        .save_settings(&AppSettings {
            default_unit: MeasurementUnit::Centimeters,
            default_editor: None,
            last_project_id: Some(p1.clone()),
        })
        .unwrap();

    // Raw SQLite delete of referenced model revision blocked by FK ON DELETE RESTRICT.
    {
        let raw = Connection::open(&db_path).unwrap();
        raw.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        assert!(
            raw.execute("DELETE FROM model_revisions WHERE version = 1", [])
                .is_err()
        );
    }

    // 4. unregister_project clears last_project_id and cascades project_model_usage,
    // allowing manual deletion of v1 afterwards.
    store.unregister_project(&p1).unwrap();
    assert_eq!(store.load_settings().unwrap().last_project_id, None);
    store.delete_model_revision(&v1).unwrap();

    // 5. Tampered project_index db_filename rejected on list_projects (H4), and tampered
    // model_families.next_version regression rejected on load_model_library (H7).
    let v2 = store.save_model_revision("Camisa Base", &art).unwrap();
    assert_eq!(v2.version, 2);
    store
        .register_project(&ProjectIndexEntry {
            project_id: ProjectId::new("proj-tamper"),
            display_name: "Safe".to_string(),
            client_reference: None,
            description: None,
            editor_preference: None,
            db_filename: "safe.sqlite".to_string(),
        })
        .unwrap();
    drop(store);

    {
        let raw = Connection::open(&db_path).unwrap();
        raw.execute(
            "UPDATE project_index SET db_filename = '../../evil.sqlite' WHERE project_id = 'proj-tamper'",
            [],
        )
        .unwrap();
    }
    let reopened = GlobalStore::open(&db_path).unwrap();
    assert!(matches!(
        reopened.list_projects(),
        Err(StoreError::CorruptedStore(_))
    ));
    drop(reopened);

    {
        let raw = Connection::open(&db_path).unwrap();
        raw.execute(
            "UPDATE project_index SET db_filename = 'safe.sqlite' WHERE project_id = 'proj-tamper'",
            [],
        )
        .unwrap();
        raw.execute("UPDATE model_families SET next_version = 1", [])
            .unwrap();
    }
    let reopened2 = GlobalStore::open(&db_path).unwrap();
    assert!(matches!(
        reopened2.load_model_library(),
        Err(StoreError::CorruptedStore(_))
    ));
}

#[test]
fn tampered_model_checksum_and_corrupted_catalog_rows_are_rejected_explicitly() {
    let dir = TempDir::new("corruption");
    let db_path = dir.path().join("grade-global.sqlite");

    let mut catalog = Catalog::empty();
    let sec = catalog.create_section(None, "Esportiva").unwrap();
    let _shirt = catalog.create_garment(&sec, "Camisa").unwrap();
    let art = build_rich_artwork();

    {
        let mut store = GlobalStore::open(&db_path).unwrap();
        store.save_catalog(&catalog).unwrap();
        store.save_model_revision("Modelo A", &art).unwrap();
    }

    // Tamper model JSON directly in SQLite without updating artwork_sha256.
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute(
            "UPDATE model_revisions SET artwork_json = '{}' WHERE version = 1",
            [],
        )
        .unwrap();
    }
    let store = GlobalStore::open(&db_path).unwrap();
    let err = store.load_model_library().unwrap_err();
    assert!(matches!(err, StoreError::CorruptedStore(_)));

    // Tamper catalog section into an orphan cycle directly in SQLite.
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute(
            "UPDATE catalog_sections SET parent_section_id = section_id",
            [],
        )
        .unwrap();
    }
    let err = store.load_catalog().unwrap_err();
    assert!(matches!(err, StoreError::CorruptedStore(_)));
}

#[cfg(unix)]
#[test]
fn global_store_rejects_symlinks_on_database_and_backup_paths() {
    use std::os::unix::fs::symlink;

    let dir = TempDir::new("symlink-guard");
    let real_db = dir.path().join("real.sqlite");
    let link_db = dir.path().join("link.sqlite");

    let store = GlobalStore::open(&real_db).unwrap();
    symlink(&real_db, &link_db).unwrap();
    assert!(matches!(
        GlobalStore::open(&link_db),
        Err(StoreError::PathSecurity(_))
    ));

    let outside = dir.path().join("outside.sqlite");
    let link_backup = dir.path().join("link-backup.sqlite");
    symlink(&outside, &link_backup).unwrap();
    assert!(matches!(
        store.create_backup(&link_backup),
        Err(StoreError::PathSecurity(_))
    ));

    // Symlinked -journal sidecar at DB path and pre-existing sidecar at backup path rejected (H1, H8).
    let sidecar_db = dir.path().join("sidecar.sqlite");
    let journal_link = dir.path().join("sidecar.sqlite-journal");
    symlink(&outside, &journal_link).unwrap();
    assert!(matches!(
        GlobalStore::open(&sidecar_db),
        Err(StoreError::PathSecurity(_))
    ));

    let backup_with_wal = dir.path().join("snap_with_wal.sqlite");
    fs::write(dir.path().join("snap_with_wal.sqlite-wal"), b"stale").unwrap();
    assert!(matches!(
        store.create_backup(&backup_with_wal),
        Err(StoreError::PathSecurity(_))
    ));
}

#[cfg(windows)]
#[test]
fn global_store_rejects_windows_ntfs_junction_parent_directory() {
    let dir = TempDir::new("win-junction");
    let real_target = dir.path().join("real-target");
    let junction_dir = dir.path().join("junction-dir");
    fs::create_dir_all(&real_target).unwrap();

    let status = std::process::Command::new("cmd")
        .args([
            "/C",
            "mklink",
            "/J",
            &junction_dir.to_string_lossy(),
            &real_target.to_string_lossy(),
        ])
        .status()
        .expect("run mklink /J");
    assert!(status.success(), "mklink /J must succeed on Windows");

    let db_via_junction = junction_dir.join("grade-global.sqlite");
    assert!(matches!(
        GlobalStore::open(&db_via_junction),
        Err(StoreError::PathSecurity(_))
    ));
}
