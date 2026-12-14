//! Isolated Phase 4 harness. Only the generated garment and synthetic roster
//! are used. SQLite state and JPEG files remain in the specified job directory.
#[path = "support/checkpoint.rs"]
mod checkpoint;
#[path = "../src/economic_text.rs"]
mod economic_text;
#[path = "support/jersey.rs"]
mod jersey;
mod support;
use grade_connector_ipc::{
    MemoryPolicy, MemoryTelemetrySnapshot,
    economy::{Boundary, Economy},
    sample_process_memory, sha256_hex, validate_confined_file,
};
use rusqlite::{Connection, params};
use serde_json::json;
use std::{
    env, fs,
    path::Path,
    process::{self, Command},
    time::Instant,
};
use tracedraw_core::{Document, Engine};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn create(dir: &Path, count: u32, dpi: u32, mode: &str) -> Result<()> {
    if count == 0
        || count == u32::MAX
        || !matches!(dpi, 96 | 300)
        || !matches!(mode, "standard" | "economic" | "rotate")
    {
        return Err("expected positive count, 96 or 300 DPI and standard/economic/rotate".into());
    }
    fs::create_dir(dir)?;
    let master = dir.join("master.tdraw");
    support::build_garment_fixture(
        &master,
        "Jersey",
        300.,
        200.,
        if dpi == 300 { 245 } else { 45 },
    )?;
    let db = Connection::open(dir.join("job.sqlite"))?;
    // A local job is single-writer. Keep durable commits while avoiding
    // rewriting the rollback journal twice per exported unit.
    let journal: String = db.query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))?;
    if journal != "wal" {
        return Err("job requires a local SQLite WAL".into());
    }
    db.execute_batch(
        "CREATE TABLE job (count INTEGER, dpi INTEGER, mode TEXT, revision TEXT, state TEXT);
        CREATE TABLE units (id INTEGER PRIMARY KEY, digest TEXT NOT NULL, staging BLOB);
        CREATE TABLE failures (unit INTEGER, detail TEXT);",
    )?;
    db.execute(
        "INSERT INTO job VALUES(?,?,?,?, 'ready')",
        params![count, dpi, mode, sha256_hex(&fs::read(master)?)],
    )?;
    Ok(())
}

fn stage_jpeg(db: &Connection, id: u32, digest: &str, jpeg: &[u8]) -> Result<()> {
    db.execute(
        "INSERT INTO units VALUES (?,?,?)",
        params![id, digest, jpeg],
    )?;
    Ok(())
}

fn state(db: &Connection, s: &str) -> Result<()> {
    db.execute("UPDATE job SET state=?", [s])?;
    Ok(())
}

fn reconcile(db: &Connection, dir: &Path, count: u32, current: &mut u32) -> Result<u32> {
    let mut query = db.prepare("SELECT id,digest,staging FROM units ORDER BY id")?;
    let mut rows = query.query([])?;
    let mut next = 1;
    while let Some(row) = rows.next()? {
        let id: u32 = row.get(0)?;
        *current = id;
        if id != next || id > count {
            return Err("non-contiguous checkpoint".into());
        }
        let hash: String = row.get(1)?;
        let data: Option<Vec<u8>> = row.get(2)?;
        checkpoint::commit(db, dir, "jpg", id, &hash, data.as_deref())?;
        next += 1;
    }
    Ok(next)
}

fn stop_requested(dir: &Path) -> Result<Option<&'static str>> {
    Ok(if dir.join("CANCEL_CONFIRMED").try_exists()? {
        Some("cancelled")
    } else if dir.join("PAUSE").try_exists()? || Economy::critical(Economy::available_pct()) {
        Some("paused")
    } else {
        None
    })
}

// A segment closes normally when pressure persists after trimming. The
// supervisor starts a fresh process only after receiving that explicit status.
fn segment(db: &Connection, dir: &Path, parent: u32, current: &mut u32) -> Result<&'static str> {
    let (count, dpi, mode, revision, status): (u32, u32, String, String, String) =
        db.query_row("SELECT count,dpi,mode,revision,state FROM job", [], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })?;
    if status == "cancelled" {
        return Ok("cancelled");
    }
    let master = validate_confined_file(dir, &dir.join("master.tdraw"))?;
    let bytes = fs::read(&master)?;
    if sha256_hex(&bytes) != revision {
        return Err("master revision changed".into());
    }
    if !matches!(dpi, 96 | 300)
        || !matches!(mode.as_str(), "standard" | "economic" | "rotate")
        || count == 0
        || count == u32::MAX
    {
        return Err("invalid job configuration".into());
    }
    let first = reconcile(db, dir, count, current)?;
    if first > count {
        return Ok("complete");
    }
    if let Some(s) = stop_requested(dir)? {
        return Ok(s);
    }
    state(db, "running")?;
    tracedraw_text::install();
    tracedraw_io::emf::install();
    let mut engine = Engine::new(Document::from_tdraw_bytes(&bytes)?);
    drop(bytes);
    engine.set_max_history(1);
    let mut policy = Economy::default();
    let (mut rgb, mut jpeg) = (Vec::new(), Vec::new());
    for unit in first..=count {
        *current = unit;
        if let Some(s) = stop_requested(dir)? {
            return Ok(s);
        }
        let target = dir.join(format!("{unit:04}.jpg"));
        if target.try_exists()? {
            return Err(format!("untracked destination at unit {unit}").into());
        }
        let start = Instant::now();
        let (w, h, [edit, render, encode]) = jersey::render(
            &mut engine,
            unit as usize,
            dpi.into(),
            (mode != "economic").then_some(&mut rgb),
            &mut jpeg,
        )?;
        let t = Instant::now();
        let decoded = image::load_from_memory_with_format(&jpeg, image::ImageFormat::Jpeg)?;
        let pixels = |mm: f64| tracedraw_render::whole_pixels(mm * f64::from(dpi) / 25.4) as u32;
        if (decoded.width(), decoded.height()) != (w, h) || (w, h) != (pixels(300.), pixels(200.)) {
            return Err(format!("unexpected JPEG dimensions {w}x{h}").into());
        }
        drop(decoded);
        let digest = sha256_hex(&jpeg);
        let validation = t.elapsed().as_micros();
        let t = Instant::now();
        // The entire provisional JPEG and its digest become durable together.
        stage_jpeg(db, unit, &digest, &jpeg)?;
        let stage = t.elapsed().as_micros();
        let t = Instant::now();
        checkpoint::commit(db, dir, "jpg", unit, &digest, Some(&jpeg))?;
        let publish = t.elapsed().as_micros();
        let snap = MemoryTelemetrySnapshot::from_samples(
            sample_process_memory(parent),
            sample_process_memory(process::id()),
        );
        let pct = Economy::available_pct();
        let alert = MemoryPolicy::official_default()
            .evaluate(&snap)
            .consolidated_alert_triggered;
        let action = if unit == count {
            Boundary::Continue
        } else if mode == "economic" {
            policy.after_confirmation(snap.worker.rss_bytes, pct, alert)
        } else if mode == "rotate" && (unit - first + 1).is_multiple_of(80) {
            Boundary::Recycle
        } else {
            Boundary::Continue
        };
        if action == Boundary::Trim {
            economic_text::reset_offline_caches();
        }
        println!(
            "{}",
            json!({"unit":unit,"pid":process::id(),"rss":snap.worker.rss_bytes,"peak":snap.worker.peak_rss_bytes,
            "combined":snap.consolidated_rss_bytes,"available_pct":pct,"action":format!("{action:?}"),
            "edit_us":edit,"render_us":render,"encode_us":encode,"validate_us":validation,"stage_us":stage,
            "publish_us":publish,"total_us":start.elapsed().as_micros()})
        );
        if unit < count {
            if let Some(s) = stop_requested(dir)? {
                return Ok(s);
            }
            match action {
                Boundary::Pause => return Ok("paused"),
                Boundary::Recycle => return Ok("recycle"),
                _ => {}
            }
        }
    }
    if sha256_hex(&fs::read(&master)?) != revision {
        return Err("master changed".into());
    }
    Ok("complete")
}

fn main() -> Result<()> {
    let mut args = env::args().skip(1);
    let action = args.next().ok_or("expected new or resume")?;
    let path = args.next().ok_or("expected job directory")?;
    let dir = Path::new(&path);
    match action.as_str() {
        "new" => create(
            dir,
            args.next().ok_or("missing count")?.parse()?,
            args.next().unwrap_or("96".into()).parse()?,
            &args.next().unwrap_or("economic".into()),
        )?,
        "resume" => {}
        "segment" => {
            let parent = args.next().ok_or("expected supervisor PID")?.parse()?;
            let _segment_lock = lock_job(dir, "worker.lock")?;
            let db_path = validate_confined_file(dir, &dir.join("job.sqlite"))?;
            let db =
                Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
            db.execute_batch("PRAGMA synchronous=FULL; PRAGMA trusted_schema=OFF;")?;
            let mut current = 0;
            let status = match segment(&db, dir, parent, &mut current) {
                Ok(s) => s,
                Err(err) => {
                    db.execute(
                        "INSERT INTO failures VALUES (?,?)",
                        params![current, err.to_string()],
                    )?;
                    state(&db, "review")?;
                    return Err(err);
                }
            };
            state(&db, status)?;
            println!("{}", json!({"state":status}));
            drop(db);
            if status == "recycle" {
                process::exit(75)
            }
            return Ok(());
        }
        _ => return Err("expected new or resume".into()),
    }
    let dir = fs::canonicalize(dir)?;
    let _supervisor_lock = lock_job(&dir, "job.lock")?;
    let start = Instant::now();
    loop {
        let status = Command::new(env::current_exe()?)
            .arg("segment")
            .arg(&dir)
            .arg(process::id().to_string())
            .status()?;
        if status.success() {
            break;
        }
        if status.code() != Some(75) {
            return Err("worker failed; reconcile before continuing".into());
        }
    }
    println!("{}", json!({"seconds":start.elapsed().as_secs_f64()}));
    Ok(())
}

fn lock_job(dir: &Path, file: &str) -> Result<fs::File> {
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(file))?;
    lock.try_lock()?;
    Ok(lock)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sqlite_full_leaves_previous_confirmations_untouched() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE units (id INTEGER PRIMARY KEY,digest TEXT,staging BLOB);
            INSERT INTO units VALUES (1,'confirmed',NULL); PRAGMA max_page_count=2;",
        )?;
        let err = stage_jpeg(&db, 2, "pending", &vec![0; 131072]).unwrap_err();
        assert_eq!(
            err.downcast_ref::<rusqlite::Error>()
                .and_then(|e| e.sqlite_error_code()),
            Some(rusqlite::ErrorCode::DiskFull)
        );
        assert_eq!(
            db.query_row("SELECT COUNT(*) FROM units", [], |row| row.get::<_, u32>(0))?,
            1
        );
        assert_eq!(
            db.query_row("SELECT digest FROM units WHERE id=1", [], |row| row
                .get::<_, String>(0))?,
            "confirmed"
        );
        Ok(())
    }

    #[test]
    fn recover_after_staging_and_after_write_without_repeating_a_unit() -> Result<()> {
        let dir = env::temp_dir().join(format!(
            "grade-eco-reconcile-{}-{}",
            process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ));
        fs::create_dir(&dir)?;
        let db = Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE units (id INTEGER PRIMARY KEY,digest TEXT,staging BLOB)")?;
        let mut current = 0;
        for id in 1..=2 {
            let bytes = vec![id as u8; 32];
            db.execute(
                "INSERT INTO units VALUES (?,?,?)",
                params![id, sha256_hex(&bytes), bytes],
            )?;
            if id == 2 {
                fs::write(dir.join("0002.jpg"), &bytes)?;
            }
        }
        assert_eq!(reconcile(&db, &dir, 3, &mut current)?, 3);
        assert_eq!(reconcile(&db, &dir, 3, &mut current)?, 3);
        assert_eq!(fs::read_dir(&dir)?.count(), 2);
        fs::remove_file(dir.join("0001.jpg"))?;
        assert!(reconcile(&db, &dir, 3, &mut current).is_err());
        assert_eq!(current, 1);
        assert!(!dir.join("0001.jpg").exists());
        fs::remove_dir_all(&dir)?;
        Ok(())
    }
}
