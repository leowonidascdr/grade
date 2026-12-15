use grade_connector_ipc::{sha256_hex, validate_confined_file};
use rusqlite::Connection;
use std::{fs, path::Path};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub fn commit(
    db: &Connection,
    dir: &Path,
    extension: &str,
    id: u32,
    hash: &str,
    bytes: Option<&[u8]>,
) -> Result<()> {
    if !matches!(extension, "jpg" | "pdf") {
        return Err("unsupported extension".into());
    }
    let path = dir.join(format!("{id:04}.{extension}"));
    if let Some(data) = bytes {
        if sha256_hex(data) != hash {
            return Err(format!("invalid staging hash at unit {id}").into());
        }
        match fs::File::create_new(&path) {
            Ok(mut file) => {
                use std::io::Write;
                file.write_all(data)?;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err.into()),
        }
    }
    let verified = validate_confined_file(dir, &path)
        .map_err(|e| format!("unit {id} requires review: {e}"))?;
    if sha256_hex(&fs::read(&verified)?) != hash {
        return Err(format!("unit {id} requires review: conflicting or partial output").into());
    }
    if bytes.is_some() {
        // Also flush an already present file on recovery: the previous process
        // might have died between writing the last byte and syncing it.
        fs::File::options().write(true).open(verified)?.sync_all()?;
        #[cfg(unix)]
        fs::File::open(dir)?.sync_all()?;
        let rows = db.execute(
            "UPDATE units SET staging=NULL WHERE id=? AND digest=? AND staging IS NOT NULL",
            rusqlite::params![id, hash],
        )?;
        if rows != 1 {
            return Err("staging checkpoint changed".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reconcile_never_overwrites_or_regenerates_confirmed_files() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("grade-eco-check-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let db = Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE units (id INTEGER PRIMARY KEY, digest TEXT, staging BLOB); INSERT INTO units VALUES (1,'',x'01');")?;
        let path = dir.join("0001.jpg");
        let hash = sha256_hex(b"valid");
        db.execute(
            "UPDATE units SET digest=?, staging=?",
            rusqlite::params![hash, b"valid".as_slice()],
        )?;
        fs::write(&path, b"conflict")?;
        assert!(commit(&db, &dir, "jpg", 1, &hash, Some(b"valid")).is_err());
        assert_eq!(fs::read(&path)?, b"conflict");
        fs::remove_file(&path)?;
        assert!(commit(&db, &dir, "jpg", 1, &hash, None).is_err());
        commit(&db, &dir, "jpg", 1, &hash, Some(b"valid"))?;
        assert!(
            db.query_row("SELECT staging IS NULL FROM units", [], |row| row
                .get::<_, bool>(0))?
        );
        commit(&db, &dir, "jpg", 1, &hash, None)?;
        fs::write(&path, b"tampered")?;
        assert!(commit(&db, &dir, "jpg", 1, &hash, None).is_err());
        fs::remove_dir_all(&dir)?;
        Ok(())
    }
}
