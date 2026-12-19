//! Cross-platform filesystem confinement and integrity checks for SQLite databases and backups.

use std::fs::{self, File};
use std::io::{self, ErrorKind, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use sha2::{Digest, Sha256};

use crate::StoreError;

const SQLITE_SIDECARS: [&str; 3] = ["-wal", "-shm", "-journal"];
static TEMP_BACKUP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Computes lowercase hexadecimal SHA-256 of an in-memory byte slice.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

/// Computes lowercase hexadecimal SHA-256 and exact byte length of a regular non-symlink file
/// in a single 64 KiB streaming pass (eliminating metadata/content TOCTOU).
pub(crate) fn file_sha256_and_len(path: &Path) -> Result<(String, u64), StoreError> {
    let meta = fs::symlink_metadata(path)?;
    if is_symlink_or_reparse(&meta) || !meta.is_file() {
        return Err(StoreError::PathSecurity(format!(
            "expected a regular non-symlink file at '{}'",
            path.display()
        )));
    }
    let mut file = File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(StoreError::PathSecurity(format!(
            "opened handle at '{}' is not a regular file",
            path.display()
        )));
    }
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total_bytes = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total_bytes = total_bytes
            .checked_add(n as u64)
            .ok_or_else(|| StoreError::CorruptedStore("backup byte length overflow".to_string()))?;
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok((hex, total_bytes))
}

/// Validates a single database filename component across Linux, macOS, and Windows:
/// rejects blank/untrimmed strings, separators, traversal, control/illegal Windows chars,
/// trailing dots, SQLite special `:memory:`, and Windows reserved device names (`CON`, `NUL`, etc.).
pub(crate) fn validate_db_filename(name: &str) -> Result<(), StoreError> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed != name {
        return Err(StoreError::InvalidInput(
            "database filename cannot be blank or have surrounding whitespace".to_string(),
        ));
    }
    if trimmed.eq_ignore_ascii_case(":memory:") {
        return Err(StoreError::PathSecurity(
            "SQLite ':memory:' pseudo-path is not allowed for persisted stores".to_string(),
        ));
    }
    if trimmed.ends_with('.')
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains(':')
        || trimmed.contains('\0')
        || trimmed
            .chars()
            .any(|c| c.is_control() || matches!(c, '<' | '>' | '"' | '|' | '?' | '*'))
    {
        return Err(StoreError::PathSecurity(format!(
            "unsafe database filename '{trimmed}'"
        )));
    }

    for part in trimmed.split('.') {
        if part != part.trim_end() {
            return Err(StoreError::PathSecurity(format!(
                "trailing spaces before extension are not allowed in database filename: '{trimmed}'"
            )));
        }
    }
    let stem = trimmed.split('.').next().unwrap_or(trimmed).trim_end();
    if is_windows_reserved_stem(stem) {
        return Err(StoreError::PathSecurity(format!(
            "Windows reserved device name not allowed as database filename: '{trimmed}'"
        )));
    }

    let mut comps = Path::new(trimmed).components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => Ok(()),
        _ => Err(StoreError::PathSecurity(format!(
            "database filename must be a single path component: '{trimmed}'"
        ))),
    }
}

/// Validates `path` for opening/creating a SQLite database, creating missing parent directories
/// only after verifying that the nearest existing parent, the target, and all SQLite sidecars
/// (`-wal`, `-shm`, `-journal`) are safe non-symlink/non-reparse files.
pub(crate) fn prepare_database_path(path: &Path) -> Result<PathBuf, StoreError> {
    validate_file_path_syntax(path)?;
    ensure_safe_parent(path)?;
    ensure_target_regular_or_absent(path)?;
    check_sidecars(path, true)?;
    Ok(path.to_path_buf())
}

/// Validates `path` for creating a brand-new standalone SQLite backup.
/// Refuses symlinks/reparse points, refuses overwriting an existing file, and refuses any
/// pre-existing SQLite sidecars (`-wal`, `-shm`, `-journal`) next to `path`.
pub(crate) fn prepare_new_backup_path(path: &Path) -> Result<PathBuf, StoreError> {
    validate_file_path_syntax(path)?;
    ensure_safe_parent(path)?;

    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                return Err(StoreError::PathSecurity(format!(
                    "backup target '{}' is a symlink or reparse point",
                    path.display()
                )));
            }
            return Err(StoreError::TargetAlreadyExists(path.display().to_string()));
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => return Err(StoreError::Io(err)),
    }

    check_sidecars(path, false)?;
    Ok(path.to_path_buf())
}

/// Allocates a brand-new sibling temp path in the same directory as `target` for atomic
/// `VACUUM INTO` staging without ever touching `target` on failure.
pub(crate) fn allocate_sibling_vacuum_path(target: &Path) -> Result<(PathBuf, String), StoreError> {
    let parent = match target.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let stem = target
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("backup");
    loop {
        let seq = TEMP_BACKUP_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(
            ".{stem}.vacuum-tmp-{}-{seq}.sqlite",
            std::process::id()
        ));
        if fs::symlink_metadata(&candidate).is_err() {
            let utf8 = ensure_utf8_path(&candidate)?.to_owned();
            return Ok((candidate, utf8));
        }
    }
}

/// Publishes a verified staged backup file to `target` without ever overwriting an existing file.
pub(crate) fn publish_new_file_no_overwrite(
    tmp_path: &Path,
    target: &Path,
) -> Result<(), StoreError> {
    match fs::hard_link(tmp_path, target) {
        Ok(()) => {
            let _ = fs::remove_file(tmp_path);
            sync_parent_dir(target)?;
            Ok(())
        }
        Err(err) if err.kind() == ErrorKind::AlreadyExists => Err(StoreError::TargetAlreadyExists(
            target.display().to_string(),
        )),
        Err(err) if err.kind() == ErrorKind::Unsupported => match fs::symlink_metadata(target) {
            Ok(meta) if is_symlink_or_reparse(&meta) => Err(StoreError::PathSecurity(format!(
                "backup target '{}' became a symlink or reparse point",
                target.display()
            ))),
            Ok(_) => Err(StoreError::TargetAlreadyExists(
                target.display().to_string(),
            )),
            Err(e) if e.kind() == ErrorKind::NotFound => {
                fs::rename(tmp_path, target)?;
                sync_parent_dir(target)?;
                Ok(())
            }
            Err(e) => Err(StoreError::Io(e)),
        },
        Err(err) => Err(StoreError::Io(err)),
    }
}

fn validate_file_path_syntax(path: &Path) -> Result<(), StoreError> {
    let raw = ensure_utf8_path(path)?;
    if raw.trim().eq_ignore_ascii_case(":memory:") {
        return Err(StoreError::PathSecurity(
            "SQLite ':memory:' pseudo-path is not allowed for persisted stores".to_string(),
        ));
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(StoreError::PathSecurity(format!(
            "path must not contain parent-directory traversal: '{}'",
            path.display()
        )));
    }
    let file_name = path.file_name().and_then(|s| s.to_str()).ok_or_else(|| {
        StoreError::PathSecurity(format!(
            "path must end with a valid UTF-8 filename: '{}'",
            path.display()
        ))
    })?;
    validate_db_filename(file_name)
}

fn ensure_utf8_path(path: &Path) -> Result<&str, StoreError> {
    let s = path.to_str().ok_or_else(|| {
        StoreError::PathSecurity("database or backup path must be valid UTF-8".to_string())
    })?;
    if s.trim().is_empty() || s.contains('\0') || s.chars().any(char::is_control) {
        return Err(StoreError::PathSecurity(
            "database or backup path cannot be empty or contain control characters".to_string(),
        ));
    }
    Ok(s)
}

fn ensure_safe_parent(path: &Path) -> Result<(), StoreError> {
    let Some(parent) = path.parent() else {
        return Ok(());
    };
    if parent.as_os_str().is_empty() {
        return Ok(());
    }

    verify_no_symlink_or_reparse_in_prefixes(parent)?;
    fs::create_dir_all(parent)?;
    verify_no_symlink_or_reparse_in_prefixes(parent)?;
    let parent_meta = fs::symlink_metadata(parent)?;
    if is_symlink_or_reparse(&parent_meta) || !parent_meta.is_dir() {
        return Err(StoreError::PathSecurity(format!(
            "parent directory '{}' is unsafe",
            parent.display()
        )));
    }
    Ok(())
}

/// Walks every existing directory component prefix of `dir` top-down and rejects any symlink or
/// Windows NTFS junction/reparse point (even on grandparent or higher ancestor directories).
pub(crate) fn verify_no_symlink_or_reparse_in_prefixes(dir: &Path) -> Result<(), StoreError> {
    let mut prefix = PathBuf::new();
    for comp in dir.components() {
        prefix.push(comp.as_os_str());
        if matches!(
            comp,
            Component::Prefix(_) | Component::RootDir | Component::CurDir
        ) {
            continue;
        }
        #[cfg(target_os = "macos")]
        if matches!(prefix.to_str(), Some("/var" | "/tmp" | "/etc")) {
            continue;
        }
        match fs::symlink_metadata(&prefix) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) {
                    return Err(StoreError::PathSecurity(format!(
                        "directory '{}' is a symlink or reparse point",
                        prefix.display()
                    )));
                }
                if !meta.is_dir() {
                    return Err(StoreError::PathSecurity(format!(
                        "path '{}' is not a directory",
                        prefix.display()
                    )));
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => break,
            Err(err) => return Err(StoreError::Io(err)),
        }
    }
    Ok(())
}

fn ensure_target_regular_or_absent(path: &Path) -> Result<(), StoreError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                return Err(StoreError::PathSecurity(format!(
                    "database path '{}' is a symlink or reparse point",
                    path.display()
                )));
            }
            if !meta.is_file() {
                return Err(StoreError::PathSecurity(format!(
                    "database path '{}' is not a regular file",
                    path.display()
                )));
            }
            Ok(())
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(StoreError::Io(err)),
    }
}

fn check_sidecars(path: &Path, allow_existing_regular: bool) -> Result<(), StoreError> {
    for suffix in SQLITE_SIDECARS {
        let mut sidecar = path.as_os_str().to_os_string();
        sidecar.push(suffix);
        let sidecar_path = PathBuf::from(sidecar);
        match fs::symlink_metadata(&sidecar_path) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) {
                    return Err(StoreError::PathSecurity(format!(
                        "refusing symlink or reparse-point SQLite sidecar '{}'",
                        sidecar_path.display()
                    )));
                }
                if !allow_existing_regular {
                    return Err(StoreError::PathSecurity(format!(
                        "unexpected pre-existing SQLite sidecar '{}' at backup path",
                        sidecar_path.display()
                    )));
                }
                if !meta.is_file() {
                    return Err(StoreError::PathSecurity(format!(
                        "refusing non-regular SQLite sidecar '{}'",
                        sidecar_path.display()
                    )));
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(StoreError::Io(err)),
        }
    }
    Ok(())
}

fn is_windows_reserved_stem(stem: &str) -> bool {
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "CONIN$"
            | "CONOUT$"
            | "CLOCK$"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

#[cfg(windows)]
pub(crate) fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    meta.file_type().is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

#[cfg(not(windows))]
pub(crate) fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

pub(crate) fn sync_parent_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        let parent = match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p,
            _ => Path::new("."),
        };
        File::open(parent)?.sync_all()?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Validates a workspace root directory and safely ensures `<root>` and `<root>/projects`
/// exist as real non-symlink, non-reparse directories.
pub(crate) fn prepare_workspace_dir(root: &Path) -> Result<(PathBuf, PathBuf), StoreError> {
    let raw = ensure_utf8_path(root)?;
    if raw.trim().eq_ignore_ascii_case(":memory:") {
        return Err(StoreError::PathSecurity(
            "SQLite ':memory:' pseudo-path is not allowed as workspace directory".to_string(),
        ));
    }
    if root.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(StoreError::PathSecurity(format!(
            "workspace path must not contain parent-directory traversal: '{}'",
            root.display()
        )));
    }
    ensure_safe_dir_or_create(root)?;
    let projects_dir = root.join("projects");
    ensure_safe_dir_or_create(&projects_dir)?;
    Ok((root.to_path_buf(), projects_dir))
}

/// Validates and streams a real master artwork file on disk, returning `(utf8_path, sha256, bytes)`.
///
/// Requires an absolute path and rejects traversal (`..`), control chars, non-UTF-8 paths,
/// missing files (`MasterFileNotFound`), symlinks/reparse points anywhere in the ancestor
/// directory chain or on the target file itself, and non-regular files.
pub(crate) fn inspect_master_file_on_disk(
    path: &Path,
) -> Result<(String, String, u64), StoreError> {
    let utf8 = ensure_utf8_path(path)?;
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(StoreError::PathSecurity(format!(
            "master artwork path must not contain parent-directory traversal: '{}'",
            path.display()
        )));
    }
    if !path.is_absolute() {
        return Err(StoreError::InvalidInput(format!(
            "master artwork path must be absolute: '{}'",
            path.display()
        )));
    }
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        verify_no_symlink_or_reparse_in_prefixes(parent)?;
        match fs::symlink_metadata(parent) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                    return Err(StoreError::PathSecurity(format!(
                        "master artwork parent directory '{}' is unsafe",
                        parent.display()
                    )));
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {
                return Err(StoreError::MasterFileNotFound(path.to_path_buf()));
            }
            Err(err) => return Err(StoreError::Io(err)),
        }
    }

    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                return Err(StoreError::PathSecurity(format!(
                    "master artwork '{}' is a symlink or reparse point",
                    path.display()
                )));
            }
            if !meta.is_file() {
                return Err(StoreError::PathSecurity(format!(
                    "master artwork '{}' is not a regular file",
                    path.display()
                )));
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {
            return Err(StoreError::MasterFileNotFound(path.to_path_buf()));
        }
        Err(err) => return Err(StoreError::Io(err)),
    }

    let (sha256, byte_len) = file_sha256_and_len(path)?;
    Ok((utf8.to_owned(), sha256, byte_len))
}

/// Verifies that `db_path`, its parent directory chain, and all SQLite sidecars are safe
/// regular non-symlink/non-reparse files before staging or performing a deletion.
pub(crate) fn verify_removable_db_and_sidecars(db_path: &Path) -> Result<(), StoreError> {
    validate_file_path_syntax(db_path)?;
    if let Some(parent) = db_path.parent()
        && !parent.as_os_str().is_empty()
    {
        verify_no_symlink_or_reparse_in_prefixes(parent)?;
    }
    ensure_target_regular_or_absent(db_path)?;
    check_sidecars(db_path, true)?;
    Ok(())
}

/// Safely deletes a SQLite database file and its regular non-symlink sidecars (`-wal`, `-shm`, `-journal`).
pub(crate) fn safe_remove_db_and_sidecars(db_path: &Path) -> Result<(), StoreError> {
    verify_removable_db_and_sidecars(db_path)?;
    remove_if_exists(db_path)?;
    for suffix in SQLITE_SIDECARS {
        let mut sidecar = db_path.as_os_str().to_os_string();
        sidecar.push(suffix);
        remove_if_exists(&PathBuf::from(sidecar))?;
    }
    Ok(())
}

/// Allocates a unique sibling tombstone path in the same directory for staged project DB removal.
pub(crate) fn allocate_sibling_delete_marker(db_path: &Path) -> Result<PathBuf, StoreError> {
    let parent = match db_path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let stem = db_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("project");
    loop {
        let seq = TEMP_BACKUP_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(
            ".{stem}.deleting-{}-{seq}.sqlite",
            std::process::id()
        ));
        if fs::symlink_metadata(&candidate).is_err() {
            return Ok(candidate);
        }
    }
}

fn ensure_safe_dir_or_create(dir: &Path) -> Result<(), StoreError> {
    verify_no_symlink_or_reparse_in_prefixes(dir)?;
    fs::create_dir_all(dir)?;
    verify_no_symlink_or_reparse_in_prefixes(dir)?;
    let meta = fs::symlink_metadata(dir)?;
    if is_symlink_or_reparse(&meta) || !meta.is_dir() {
        return Err(StoreError::PathSecurity(format!(
            "directory '{}' is unsafe",
            dir.display()
        )));
    }
    Ok(())
}

fn remove_if_exists(path: &Path) -> Result<(), StoreError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(StoreError::Io(err)),
    }
}
