use grade_connector_ipc::{sha256_hex, validate_confined_file};
use rusqlite::{Connection, params};
use rustix::fs::{RenameFlags, renameat_with};
use std::{
    env,
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    time::Instant,
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
struct Unit {
    id: u32,
    hash: String,
    bytes: Option<Vec<u8>>,
}
#[derive(Default, serde::Serialize)]
struct Times {
    hash: u128,
    stage_sql: u128,
    write: u128,
    verify: u128,
    file_sync: u128,
    dir_sync: u128,
    publish: u128,
    confirm_sql: u128,
}

fn stop(point: &str) {
    if env::var("GRADE_STOP").as_deref() == Ok(point) {
        std::process::exit(73)
    }
}
fn check(dir: &Path, path: &Path, hash: &str, t: &mut Times) -> Result<()> {
    let now = Instant::now();
    let file = validate_confined_file(dir, path).map_err(|e| e.to_string())?;
    if sha256_hex(&fs::read(file)?) != hash {
        return Err(format!("conflict: {}", path.display()).into());
    }
    t.verify += now.elapsed().as_micros();
    Ok(())
}
fn sync_dir(dir: &Path, t: &mut Times) -> Result<()> {
    let now = Instant::now();
    File::open(dir)?.sync_all()?;
    t.dir_sync += now.elapsed().as_micros();
    Ok(())
}
fn write_checked(dir: &Path, path: &Path, u: &Unit, t: &mut Times) -> Result<()> {
    let now = Instant::now();
    let mut f = File::create_new(path)?;
    f.write_all(u.bytes.as_deref().ok_or("missing staged bytes")?)?;
    t.write += now.elapsed().as_micros();
    check(dir, path, &u.hash, t)?;
    let now = Instant::now();
    f.sync_all()?;
    t.file_sync += now.elapsed().as_micros();
    Ok(())
}
fn publish(
    db: &mut Connection,
    dir: &Path,
    units: &[Unit],
    files: bool,
    t: &mut Times,
) -> Result<()> {
    let handle = File::open(dir)?;
    for (i, u) in units.iter().enumerate() {
        let name = format!("{:04}.jpg", u.id);
        let path = dir.join(&name);
        let tmp = format!(".{name}.pending");
        if path.try_exists()? {
            if files && dir.join(&tmp).try_exists()? {
                return Err("both pending and final exist".into());
            }
            check(dir, &path, &u.hash, t)?;
            File::options().write(true).open(&path)?.sync_all()?;
        } else if files {
            check(dir, &dir.join(&tmp), &u.hash, t)?;
            let now = Instant::now();
            renameat_with(
                &handle,
                tmp.as_str(),
                &handle,
                name.as_str(),
                RenameFlags::NOREPLACE,
            )?;
            t.publish += now.elapsed().as_micros();
        } else {
            if u.bytes.as_deref().map(sha256_hex).as_ref() != Some(&u.hash) {
                return Err("invalid blob".into());
            }
            write_checked(dir, &path, u, t)?;
        }
        if i == 0 {
            stop("first")
        }
    }
    sync_dir(dir, t)?;
    stop("synced");
    let now = Instant::now();
    let tx = db.transaction()?;
    for u in units {
        if tx.execute(
            "UPDATE units SET staging=NULL,done=1 WHERE id=? AND digest=? AND done=0",
            params![u.id, u.hash],
        )? != 1
        {
            return Err("checkpoint changed".into());
        }
    }
    tx.commit()?;
    t.confirm_sql += now.elapsed().as_micros();
    stop("committed");
    Ok(())
}

pub fn recover(dir: &Path) -> Result<()> {
    let mut db = Connection::open_with_flags(
        dir.join("job.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
    )?;
    db.execute_batch("PRAGMA synchronous=FULL;")?;
    let (files, count): (bool, u32) = db.query_row("SELECT files,total FROM job", [], |row| {
        Ok((row.get(0)?, row.get(1)?))
    })?;
    let mut pending = Vec::new();
    let mut seen = 0;
    let mut times = Times::default();
    {
        let mut stmt = db.prepare("SELECT id,digest,staging,done FROM units ORDER BY id")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let u = Unit {
                id: row.get(0)?,
                hash: row.get(1)?,
                bytes: row.get(2)?,
            };
            seen += 1;
            if u.id != seen {
                return Err("non-contiguous journal".into());
            }
            if row.get::<_, bool>(3)? {
                check(
                    dir,
                    &dir.join(format!("{:04}.jpg", u.id)),
                    &u.hash,
                    &mut times,
                )?;
            } else {
                pending.push(u)
            }
        }
    }
    if !pending.is_empty() {
        publish(&mut db, dir, &pending, files, &mut times)?;
    }
    for entry in fs::read_dir(dir)? {
        if entry?.file_name().to_string_lossy().ends_with(".pending") {
            return Err("orphan: review required".into());
        }
    }
    if seen != count {
        return Err("incomplete job or orphan: review required".into());
    }
    Ok(())
}

pub fn persist(
    out: &Path,
    mode: &str,
    batch: usize,
    count: u32,
    mut produce: impl FnMut(u32) -> Result<Vec<u8>>,
) -> Result<()> {
    let files = match mode {
        "blob" => false,
        "files" | "pipeline" => true,
        _ => return Err("bad mode".into()),
    };
    if !(1..=8).contains(&batch) || count == 0 {
        return Err("invalid limits".into());
    }
    fs::DirBuilder::new().mode(0o700).create(out)?;
    use std::os::unix::fs::DirBuilderExt;
    let dir = &PathBuf::from(out).canonicalize()?;
    let db = Connection::open(dir.join("job.sqlite"))?;
    db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; CREATE TABLE job(files INTEGER NOT NULL,total INTEGER NOT NULL); CREATE TABLE units(id INTEGER PRIMARY KEY,digest TEXT NOT NULL,staging BLOB,done INTEGER NOT NULL DEFAULT 0);")?;
    db.execute("INSERT INTO job VALUES(?,?)", params![files, count])?;
    if mode != "pipeline" {
        return consume(db, dir, mode, batch, count, produce);
    }
    // Only the writer touches SQLite. No queued frames or borrowed raster data.
    std::thread::scope(|scope| {
        let (tx, rx) = std::sync::mpsc::sync_channel(0);
        let writer = scope.spawn(move || {
            consume(db, dir, mode, batch, count, |_| Ok(rx.recv()?)).map_err(|e| e.to_string())
        });
        let generation = (|| -> Result<()> {
            for id in 1..=count {
                if tx.send(produce(id)?).is_err() {
                    break;
                }
            }
            Ok(())
        })();
        drop(tx);
        let result = writer.join().map_err(|_| "persistence thread panicked")?;
        generation?;
        result?;
        Ok(())
    })
}

fn consume(
    mut db: Connection,
    dir: &Path,
    mode: &str,
    batch: usize,
    count: u32,
    mut produce: impl FnMut(u32) -> Result<Vec<u8>>,
) -> Result<()> {
    let files = mode != "blob";
    let mut t = Times::default();
    let mut units = Vec::new();
    let mut elapsed = 0;
    for id in 1..=count {
        let bytes = produce(id)?;
        let start = Instant::now();
        let hash = sha256_hex(&bytes);
        t.hash += start.elapsed().as_micros();
        let mut unit = Unit {
            id,
            hash,
            bytes: Some(bytes),
        };
        if files {
            write_checked(
                dir,
                &dir.join(format!(".{id:04}.jpg.pending")),
                &unit,
                &mut t,
            )?;
            unit.bytes = None;
        }
        units.push(unit);
        if units.len() == batch || id == count {
            if files {
                sync_dir(dir, &mut t)?;
                stop("before_journal");
            }
            let now = Instant::now();
            let tx = db.transaction()?;
            for u in &units {
                tx.execute(
                    "INSERT INTO units(id,digest,staging) VALUES(?,?,?)",
                    params![u.id, u.hash, u.bytes],
                )?;
            }
            tx.commit()?;
            t.stage_sql += now.elapsed().as_micros();
            stop("staged");
            publish(&mut db, dir, &units, files, &mut t)?;
            units.clear();
        }
        elapsed += start.elapsed().as_micros();
    }
    let start = Instant::now();
    db.close().map_err(|(_, e)| e)?;
    let close = start.elapsed().as_micros();
    println!(
        "{}",
        serde_json::json!({"mode":mode,"batch":batch,"count":count,"elapsed_us":elapsed+close,"close_us":close,"stages_us":t})
    );
    Ok(())
}
