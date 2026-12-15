//! Exercise durable recovery across real IPC calls on a fixed synthetic job.
#[path = "support/checkpoint.rs"]
mod checkpoint;
mod support;
use grade_connector_ipc::{
    ConnectorSession, ExportFormat, ExportRequest, ObjectTarget, PlanOperation, SessionConfig,
    SessionWorkspace, TextOverflowPolicy, sha256_hex,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    env, fs,
    path::{Path, PathBuf},
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn export(master: &Path, worker: &Path, id: u32, revision: &str) -> Result<Vec<u8>> {
    let ws = SessionWorkspace::prepare(master).map_err(|e| e.to_string())?;
    if ws.master_revision_sha256() != revision {
        return Err("master revision changed".into());
    }
    let config = SessionConfig::new(ws.session_dir().to_owned());
    #[cfg(target_os = "linux")]
    let config = if env::var_os("GRADE_ISOLATE_NETWORK").is_some() {
        config.with_isolated_network()
    } else {
        config
    };
    let mut session =
        ConnectorSession::connect_economic(worker, config).map_err(|e| e.to_string())?;
    let state = ws.staging_path("state.tdraw").map_err(|e| e.to_string())?;
    let output = ws.staging_path("out.pdf").map_err(|e| e.to_string())?;
    let operations = [
        ("player_name", format!("ATLETA {id}")),
        ("player_number", format!("{id:03}")),
    ]
    .into_iter()
    .map(|(field, new_text)| PlanOperation::SetText {
        target: ObjectTarget::Name { name: field.into() },
        new_text,
        overflow_policy: TextOverflowPolicy::ReportOnly,
    })
    .collect();
    let plan = session
        .apply_plan(
            &ws,
            ws.working_copy_path(),
            revision,
            operations,
            Some(&state),
        )
        .map_err(|e| e.to_string())?
        .result;
    let result = session
        .export_unit(
            &ws,
            ExportRequest {
                working_copy_path: state,
                expected_revision_sha256: plan.revision_sha256,
                format: ExportFormat::Pdf,
                output_path: output.clone(),
                page_index: 0,
                dpi: None,
                cdr_version: None,
                text_as_curves: false,
            },
        )
        .map_err(|e| e.to_string())?
        .result;
    let bytes = fs::read(output)?;
    if !bytes.starts_with(b"%PDF-")
        || !bytes.trim_ascii_end().ends_with(b"%%EOF")
        || sha256_hex(&bytes) != result.output_sha256
    {
        return Err("invalid export".into());
    }
    Ok(bytes)
}

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let dir = PathBuf::from(args.next().ok_or("job directory required")?);
    let worker = PathBuf::from(args.next().ok_or("worker required")?);
    let pause = args.next().is_some_and(|s| s == "pause");
    let new = match fs::create_dir(&dir) {
        Ok(()) => true,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => false,
        Err(e) => return Err(e.into()),
    };
    let dir = dir.canonicalize()?;
    let master = dir.join("master.tdraw");
    let path = dir.join("job.sqlite");
    if new {
        support::build_garment_fixture(&master, "IPC", 300., 200., 45)?;
    }
    let revision = sha256_hex(&fs::read(&master)?);
    let db = if new {
        Connection::open(path)?
    } else {
        Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?
    };
    db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;")?;
    if new {
        db.execute_batch("CREATE TABLE job(revision TEXT NOT NULL); CREATE TABLE units(id INTEGER PRIMARY KEY,digest TEXT,staging BLOB);")?;
        db.execute("INSERT INTO job VALUES (?)", [&revision])?;
    }
    if db.query_row("SELECT revision FROM job", [], |row| {
        row.get::<_, String>(0)
    })? != revision
    {
        return Err("changed master".into());
    }
    for id in 1..=3u32 {
        let existing = db
            .query_row(
                "SELECT digest, staging FROM units WHERE id=?",
                [id],
                |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)?,
                        row.get::<_, Option<Vec<u8>>>(1)?,
                    ))
                },
            )
            .optional()?;
        let (hash, data) = match existing {
            Some((None, _)) => return Err(format!("unit {id} in flight, review required").into()),
            Some((Some(hash), data)) => (hash, data),
            None => {
                db.execute("INSERT INTO units(id) VALUES (?)", [id])?;
                let bytes = export(&master, &worker, id, &revision)?;
                let hash = sha256_hex(&bytes);
                db.execute(
                    "UPDATE units SET digest=?, staging=? WHERE id=?",
                    params![hash, bytes, id],
                )?;
                if pause && id == 2 {
                    return Ok(());
                }
                (hash, Some(bytes))
            }
        };
        checkpoint::commit(&db, &dir, "pdf", id, &hash, data.as_deref())?;
    }
    Ok(())
}
