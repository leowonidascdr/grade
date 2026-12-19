//! Shared durable SQLite lifecycle engine (read-only preflight, WAL + `synchronous=FULL`,
//! staged `VACUUM INTO` backups, and forward-only atomic schema migrations).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};

use crate::{BackupReceipt, DurabilityStatus, StoreError, security};

static BACKUP_SEQ: AtomicU64 = AtomicU64::new(1);

/// One forward-only atomic migration step between adjacent schema versions.
#[derive(Clone, Copy)]
pub(crate) struct MigrationStep {
    pub from_version: i64,
    pub to_version: i64,
    pub apply: fn(&Transaction<'_>) -> Result<(), StoreError>,
}

/// RAII deferred-read transaction guard ensuring consistent WAL snapshot reads on `&Connection`.
pub(crate) struct ReadTxGuard<'a> {
    conn: &'a Connection,
    finished: bool,
}

impl<'a> ReadTxGuard<'a> {
    pub(crate) fn begin(conn: &'a Connection) -> Result<Self, StoreError> {
        conn.execute_batch("BEGIN DEFERRED")?;
        Ok(Self {
            conn,
            finished: false,
        })
    }

    pub(crate) fn finish(mut self) -> Result<(), StoreError> {
        self.conn.execute_batch("COMMIT")?;
        self.finished = true;
        Ok(())
    }
}

impl Drop for ReadTxGuard<'_> {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.conn.execute_batch("ROLLBACK");
        }
    }
}

/// Opens or initializes a versioned Grade SQLite database with strict read-only preflight,
/// WAL + `synchronous=FULL` + `foreign_keys=ON`, `application_id` verification, automatic
/// pre-migration `VACUUM INTO` backups, and startup integrity verification.
pub(crate) fn open_versioned_db(
    db_path: &Path,
    target_version: i64,
    expected_app_id: i32,
    store_kind: &str,
    required_tables: &[&str],
    init_v1: fn(&Transaction<'_>) -> Result<(), StoreError>,
    migrations: &[MigrationStep],
) -> Result<(Connection, PathBuf, Option<BackupReceipt>), StoreError> {
    let db_path = security::prepare_database_path(db_path)?;

    // Read-only preflight on any existing file so unsupported future DBs or foreign SQLite
    // files are rejected without rewriting a single byte (not even WAL header flags).
    if fs::symlink_metadata(&db_path).is_ok() {
        preflight_existing_db_readonly(
            &db_path,
            target_version,
            expected_app_id,
            store_kind,
            required_tables,
        )?;
    }

    let mut conn = Connection::open(&db_path)?;
    configure_connection(&conn)?;

    let current_version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    let mut last_migration_backup = None;

    if current_version < 0 {
        return Err(StoreError::CorruptedStore(format!(
            "invalid negative SQLite user_version {current_version}"
        )));
    } else if current_version == 0 {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let recheck: i64 = tx.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if recheck == 0 {
            ensure_empty_sqlite_master(&tx)?;
            init_v1(&tx)?;
        } else {
            verify_application_id_tx(&tx, expected_app_id, store_kind)?;
        }
        tx.commit()?;

        let post_init: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if post_init < 1 {
            return Err(StoreError::CorruptedStore(format!(
                "unexpected schema version {post_init} after initialization"
            )));
        } else if post_init > target_version {
            return Err(StoreError::UnsupportedSchemaVersion {
                found: post_init,
                supported: target_version,
            });
        } else if post_init < target_version {
            last_migration_backup = run_migrations(
                &mut conn,
                &db_path,
                post_init,
                target_version,
                expected_app_id,
                store_kind,
                migrations,
            )?;
        }
    } else if current_version < target_version {
        verify_application_id(&conn, expected_app_id, store_kind)?;
        last_migration_backup = run_migrations(
            &mut conn,
            &db_path,
            current_version,
            target_version,
            expected_app_id,
            store_kind,
            migrations,
        )?;
    } else if current_version > target_version {
        return Err(StoreError::UnsupportedSchemaVersion {
            found: current_version,
            supported: target_version,
        });
    } else {
        verify_application_id(&conn, expected_app_id, store_kind)?;
    }

    verify_required_tables(&conn, required_tables, store_kind)?;
    verify_connection_integrity(&conn)?;
    Ok((conn, db_path, last_migration_backup))
}

pub(crate) fn durability_status(conn: &Connection) -> Result<DurabilityStatus, StoreError> {
    let journal_mode: String = conn.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
    let synchronous: i64 = conn.query_row("PRAGMA synchronous", [], |row| row.get(0))?;
    let fk: i64 = conn.query_row("PRAGMA foreign_keys", [], |row| row.get(0))?;
    let schema_version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    Ok(DurabilityStatus {
        journal_mode,
        synchronous,
        foreign_keys: fk != 0,
        schema_version,
    })
}

pub(crate) fn verify_connection_integrity(conn: &Connection) -> Result<(), StoreError> {
    let mut stmt = conn.prepare("PRAGMA integrity_check")?;
    let messages: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<_, _>>()?;
    if messages.as_slice() != ["ok"] {
        return Err(StoreError::CorruptedStore(format!(
            "SQLite integrity_check failed: {}",
            messages.join("; ")
        )));
    }
    let mut fk_stmt = conn.prepare("PRAGMA foreign_key_check")?;
    let fk_violations: usize = fk_stmt.query_map([], |_| Ok(()))?.count();
    if fk_violations > 0 {
        return Err(StoreError::CorruptedStore(format!(
            "SQLite foreign_key_check detected {fk_violations} violation(s)"
        )));
    }
    Ok(())
}

pub(crate) fn create_verified_backup(
    conn: &Connection,
    backup_path: &Path,
    expected_app_id: i32,
    store_kind: &str,
) -> Result<BackupReceipt, StoreError> {
    let target_path = security::prepare_new_backup_path(backup_path)?;
    let schema_version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let (tmp_path, tmp_utf8) = security::allocate_sibling_vacuum_path(&target_path)?;

    let res = (|| -> Result<BackupReceipt, StoreError> {
        conn.execute("VACUUM INTO ?1", params![tmp_utf8])?;

        // Verify the standalone staged backup strictly read-only so verification never mutates it.
        let ro_flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let backup_conn = Connection::open_with_flags(&tmp_path, ro_flags)?;
        backup_conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        verify_connection_integrity(&backup_conn)?;
        verify_application_id(&backup_conn, expected_app_id, store_kind)?;
        let backup_ver: i64 = backup_conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if backup_ver != schema_version {
            return Err(StoreError::CorruptedStore(format!(
                "backup schema version {backup_ver} differs from source {schema_version}"
            )));
        }
        drop(backup_conn);

        let (sha256, byte_len) = security::file_sha256_and_len(&tmp_path)?;
        security::publish_new_file_no_overwrite(&tmp_path, &target_path)?;
        Ok(BackupReceipt {
            path: target_path,
            schema_version,
            sha256,
            byte_len,
        })
    })();

    if res.is_err() {
        // Only ever delete our own temp staging file — never delete `backup_path`!
        let _ = fs::remove_file(&tmp_path);
    }
    res
}

fn preflight_existing_db_readonly(
    db_path: &Path,
    target_version: i64,
    expected_app_id: i32,
    store_kind: &str,
    required_tables: &[&str],
) -> Result<(), StoreError> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let ro = Connection::open_with_flags(db_path, flags)?;
    let version: i64 = ro.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 0 {
        return Err(StoreError::CorruptedStore(format!(
            "invalid negative SQLite user_version {version}"
        )));
    }
    if version > target_version {
        return Err(StoreError::UnsupportedSchemaVersion {
            found: version,
            supported: target_version,
        });
    }
    let app_id: i32 = ro.query_row("PRAGMA application_id", [], |r| r.get(0))?;
    if version == 0 {
        let obj_count: i64 = ro.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type IN ('table', 'index', 'trigger', 'view')",
            [],
            |r| r.get(0),
        )?;
        if obj_count > 0 || (app_id != 0 && app_id != expected_app_id) {
            return Err(StoreError::CorruptedStore(format!(
                "refusing to initialize non-empty or foreign SQLite database as Grade {store_kind}"
            )));
        }
    } else if app_id != expected_app_id {
        return Err(StoreError::CorruptedStore(format!(
            "SQLite database is not a Grade {store_kind} (application_id={app_id:#x}, expected {expected_app_id:#x})"
        )));
    } else if version == target_version {
        verify_required_tables(&ro, required_tables, store_kind)?;
    }
    Ok(())
}

fn verify_required_tables(
    conn: &Connection,
    required_tables: &[&str],
    store_kind: &str,
) -> Result<(), StoreError> {
    for table in required_tables {
        let found: Option<String> = conn
            .query_row(
                "SELECT name FROM sqlite_master WHERE type = 'table' AND name = ?1",
                params![table],
                |r| r.get(0),
            )
            .optional()?;
        if found.is_none() {
            return Err(StoreError::CorruptedStore(format!(
                "Grade {store_kind} is missing required table '{table}'"
            )));
        }
    }
    Ok(())
}

fn ensure_empty_sqlite_master(tx: &Transaction<'_>) -> Result<(), StoreError> {
    let obj_count: i64 = tx.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type IN ('table', 'index', 'trigger', 'view')",
        [],
        |r| r.get(0),
    )?;
    if obj_count > 0 {
        return Err(StoreError::CorruptedStore(
            "refusing to initialize non-empty foreign SQLite database".to_string(),
        ));
    }
    Ok(())
}

fn verify_application_id(
    conn: &Connection,
    expected_app_id: i32,
    store_kind: &str,
) -> Result<(), StoreError> {
    let app_id: i32 = conn.query_row("PRAGMA application_id", [], |r| r.get(0))?;
    if app_id != expected_app_id {
        return Err(StoreError::CorruptedStore(format!(
            "SQLite database is not a Grade {store_kind} (application_id={app_id:#x}, expected {expected_app_id:#x})"
        )));
    }
    Ok(())
}

fn verify_application_id_tx(
    tx: &Transaction<'_>,
    expected_app_id: i32,
    store_kind: &str,
) -> Result<(), StoreError> {
    let app_id: i32 = tx.query_row("PRAGMA application_id", [], |r| r.get(0))?;
    if app_id != expected_app_id {
        return Err(StoreError::CorruptedStore(format!(
            "SQLite database is not a Grade {store_kind} (application_id={app_id:#x}, expected {expected_app_id:#x})"
        )));
    }
    Ok(())
}

fn configure_connection(conn: &Connection) -> Result<(), StoreError> {
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         PRAGMA busy_timeout = 5000;
         PRAGMA synchronous = FULL;",
    )?;
    let journal_mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
    if !journal_mode.eq_ignore_ascii_case("wal") {
        return Err(StoreError::CorruptedStore(format!(
            "expected SQLite WAL journal mode, got '{journal_mode}'"
        )));
    }
    Ok(())
}

fn verify_tx_foreign_keys(tx: &Transaction<'_>) -> Result<(), StoreError> {
    let mut fk_stmt = tx.prepare("PRAGMA foreign_key_check")?;
    let fk_violations: usize = fk_stmt.query_map([], |_| Ok(()))?.count();
    if fk_violations > 0 {
        return Err(StoreError::CorruptedStore(format!(
            "migration produced {fk_violations} foreign key violation(s)"
        )));
    }
    Ok(())
}

fn next_migration_backup_path(db_path: &Path, from_version: i64) -> PathBuf {
    let parent = match db_path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let stem = db_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("grade-db");
    loop {
        let seq = BACKUP_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(
            "{stem}.pre-migration-v{from_version}-{}-{seq}.sqlite",
            std::process::id()
        ));
        if fs::symlink_metadata(&candidate).is_err() {
            return candidate;
        }
    }
}

fn run_migrations(
    conn: &mut Connection,
    db_path: &Path,
    from_version: i64,
    target_version: i64,
    expected_app_id: i32,
    store_kind: &str,
    steps: &[MigrationStep],
) -> Result<Option<BackupReceipt>, StoreError> {
    // Verify complete contiguous migration path before creating backup or mutating DB.
    let mut plan = Vec::new();
    let mut cursor = from_version;
    while cursor < target_version {
        let Some(step) = steps
            .iter()
            .find(|s| s.from_version == cursor && s.to_version == cursor + 1)
        else {
            return Err(StoreError::MigrationFailed {
                from_version: cursor,
                to_version: cursor + 1,
                backup_path: None,
                detail: format!(
                    "no migration step registered from v{cursor} to v{}",
                    cursor + 1
                ),
            });
        };
        plan.push(*step);
        cursor += 1;
    }

    // Create verified consistent backup via VACUUM INTO before acquiring the migration write lock.
    let backup_path = next_migration_backup_path(db_path, from_version);
    let receipt = create_verified_backup(conn, &backup_path, expected_app_id, store_kind)?;

    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // Re-read user_version under the write lock to prevent concurrent double-application.
    let tx_version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if tx_version == target_version {
        tx.commit()?;
        let _ = fs::remove_file(&receipt.path);
        return Ok(None);
    }
    if tx_version > target_version {
        drop(tx);
        let _ = fs::remove_file(&receipt.path);
        return Err(StoreError::UnsupportedSchemaVersion {
            found: tx_version,
            supported: target_version,
        });
    }
    if tx_version < from_version {
        return Err(StoreError::CorruptedStore(format!(
            "schema version regressed concurrently from {from_version} to {tx_version}"
        )));
    }

    for step in plan.into_iter().filter(|s| s.from_version >= tx_version) {
        if let Err(err) = (step.apply)(&tx) {
            return Err(StoreError::MigrationFailed {
                from_version: step.from_version,
                to_version: step.to_version,
                backup_path: Some(receipt.path),
                detail: err.to_string(),
            });
        }
        tx.pragma_update(None, "user_version", step.to_version)
            .map_err(|err| StoreError::MigrationFailed {
                from_version: step.from_version,
                to_version: step.to_version,
                backup_path: Some(receipt.path.clone()),
                detail: err.to_string(),
            })?;
    }

    // Verify foreign-key integrity inside the transaction before committing the upgrade.
    if let Err(err) = verify_tx_foreign_keys(&tx) {
        return Err(StoreError::MigrationFailed {
            from_version: tx_version,
            to_version: target_version,
            backup_path: Some(receipt.path),
            detail: err.to_string(),
        });
    }

    tx.commit().map_err(|err| StoreError::MigrationFailed {
        from_version: tx_version,
        to_version: target_version,
        backup_path: Some(receipt.path.clone()),
        detail: err.to_string(),
    })?;
    Ok(Some(receipt))
}
