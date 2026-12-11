use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use sha2::{Digest, Sha256};

use crate::ConnectorError;

static SESSION_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Computes the lowercase hexadecimal SHA-256 digest of a byte slice.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Validates that `path` is a safe regular file without symlinks, hardlinks, or reparse points.
///
/// # Errors
///
/// Returns [`ConnectorError::MasterSecurityViolation`] if the path is missing, not a regular file,
/// a symlink, a Windows reparse point, or a Unix hardlink (`nlink > 1`).
pub fn validate_safe_regular_file(path: &Path) -> Result<fs::Metadata, ConnectorError> {
    let meta = fs::symlink_metadata(path).map_err(|e| {
        ConnectorError::MasterSecurityViolation(format!("unable to inspect file metadata: {e}"))
    })?;
    if meta.file_type().is_symlink() {
        return Err(ConnectorError::MasterSecurityViolation(
            "symlinks are forbidden".to_string(),
        ));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(ConnectorError::MasterSecurityViolation(
                "reparse points and junctions are forbidden".to_string(),
            ));
        }
    }
    if !meta.file_type().is_file() {
        return Err(ConnectorError::MasterSecurityViolation(
            "path must be a regular file".to_string(),
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() > 1 {
            return Err(ConnectorError::MasterSecurityViolation(
                "hardlinks are forbidden".to_string(),
            ));
        }
    }
    Ok(meta)
}

/// Validates that `candidate` is a safe regular file strictly confined inside `session_dir`
/// without `..` traversal, symlinks, reparse points, or hardlinks.
///
/// # Errors
///
/// Returns [`ConnectorError::MasterSecurityViolation`] if confinement or link checks fail.
pub fn validate_confined_file(
    session_dir: &Path,
    candidate: &Path,
) -> Result<PathBuf, ConnectorError> {
    if candidate
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(ConnectorError::MasterSecurityViolation(
            "parent directory traversal is forbidden".to_string(),
        ));
    }

    let canonical_root = fs::canonicalize(session_dir).map_err(|e| {
        ConnectorError::MasterSecurityViolation(format!("invalid session directory: {e}"))
    })?;

    // Check symlink metadata on every component below session_dir before canonicalizing.
    let _ = validate_safe_regular_file(candidate)?;
    let canonical_candidate = fs::canonicalize(candidate).map_err(|e| {
        ConnectorError::MasterSecurityViolation(format!("unable to canonicalize candidate: {e}"))
    })?;

    if !canonical_candidate.starts_with(&canonical_root) || canonical_candidate == canonical_root {
        return Err(ConnectorError::MasterSecurityViolation(
            "candidate path escapes session directory".to_string(),
        ));
    }

    // Verify no intermediate directory inside session_dir is a symlink or reparse point.
    if let Ok(rel) = candidate.strip_prefix(session_dir) {
        let mut cursor = session_dir.to_path_buf();
        for comp in rel.components() {
            cursor.push(comp);
            let meta = fs::symlink_metadata(&cursor).map_err(|e| {
                ConnectorError::MasterSecurityViolation(format!(
                    "unable to inspect intermediate path: {e}"
                ))
            })?;
            if meta.file_type().is_symlink() {
                return Err(ConnectorError::MasterSecurityViolation(
                    "intermediate symlink inside session directory is forbidden".to_string(),
                ));
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
                if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                    return Err(ConnectorError::MasterSecurityViolation(
                        "intermediate reparse point inside session directory is forbidden"
                            .to_string(),
                    ));
                }
            }
        }
    }

    Ok(canonical_candidate)
}

/// Manages an isolated per-session directory containing a verified copy of a read-only master file.
///
/// Dropping this handle removes only the temporary session directory and never touches the master.
#[derive(Debug)]
pub struct SessionWorkspace {
    master_canonical: PathBuf,
    #[cfg(unix)]
    master_identity: (u64, u64),
    master_revision_sha256: String,
    session_dir: PathBuf,
    working_copy_path: PathBuf,
}

impl SessionWorkspace {
    /// Reads `master_path` read-only, computes its SHA-256 revision, and prepares an isolated
    /// verified working copy in an exclusive session directory.
    ///
    /// # Errors
    ///
    /// Returns [`ConnectorError::MasterSecurityViolation`] or [`ConnectorError::Io`] on invalid
    /// master paths, link violations, or verification mismatch.
    pub fn prepare(master_path: &Path) -> Result<Self, ConnectorError> {
        let master_meta = validate_safe_regular_file(master_path)?;
        let master_canonical = fs::canonicalize(master_path).map_err(|e| {
            ConnectorError::MasterSecurityViolation(format!("unable to canonicalize master: {e}"))
        })?;

        #[cfg(unix)]
        let master_identity = {
            use std::os::unix::fs::MetadataExt;
            (master_meta.dev(), master_meta.ino())
        };
        #[cfg(not(unix))]
        let _ = master_meta;

        let master_bytes = fs::read(&master_canonical)?;
        let master_revision_sha256 = sha256_hex(&master_bytes);

        let session_id = SESSION_COUNTER.fetch_add(1, Ordering::Relaxed);
        let raw_session_dir =
            std::env::temp_dir().join(format!("grade-session-{}-{session_id}", std::process::id()));
        fs::create_dir_all(&raw_session_dir)?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&raw_session_dir, fs::Permissions::from_mode(0o700))?;
        }

        let session_dir = fs::canonicalize(&raw_session_dir)?;

        let safe_ext = sanitized_extension(&master_canonical);
        let working_copy_name = match safe_ext {
            Some(ext) => format!("working-copy.{ext}"),
            None => "working-copy".to_string(),
        };
        let working_copy_path = session_dir.join(working_copy_name);
        fs::write(&working_copy_path, &master_bytes)?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&working_copy_path, fs::Permissions::from_mode(0o600))?;
        }

        let copy_bytes = fs::read(&working_copy_path)?;
        let copy_hash = sha256_hex(&copy_bytes);
        if copy_hash != master_revision_sha256 {
            let _ = fs::remove_dir_all(&session_dir);
            return Err(ConnectorError::RevisionMismatch {
                expected: master_revision_sha256,
                actual: copy_hash,
            });
        }

        let ws = Self {
            master_canonical,
            #[cfg(unix)]
            master_identity,
            master_revision_sha256,
            session_dir,
            working_copy_path,
        };
        ws.validate_worker_path(&ws.working_copy_path)?;
        Ok(ws)
    }

    pub fn session_dir(&self) -> &Path {
        &self.session_dir
    }

    pub fn working_copy_path(&self) -> &Path {
        &self.working_copy_path
    }

    pub fn master_revision_sha256(&self) -> &str {
        &self.master_revision_sha256
    }

    /// Confirms that `candidate` is confined to this session directory and does not alias the master.
    ///
    /// # Errors
    ///
    /// Returns [`ConnectorError::MasterSecurityViolation`] on confinement breach or master alias.
    pub fn validate_worker_path(&self, candidate: &Path) -> Result<PathBuf, ConnectorError> {
        let canonical = validate_confined_file(&self.session_dir, candidate)?;
        if canonical == self.master_canonical {
            return Err(ConnectorError::MasterSecurityViolation(
                "worker path must never alias the master file".to_string(),
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let meta = fs::symlink_metadata(&canonical)?;
            if (meta.dev(), meta.ino()) == self.master_identity {
                return Err(ConnectorError::MasterSecurityViolation(
                    "worker path shares filesystem identity with master".to_string(),
                ));
            }
        }
        Ok(canonical)
    }
}

impl Drop for SessionWorkspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.session_dir);
    }
}

fn sanitized_extension(path: &Path) -> Option<String> {
    let ext = path.extension()?.to_str()?;
    let lower = ext.to_ascii_lowercase();
    if !lower.is_empty() && lower.len() <= 12 && lower.bytes().all(|b| b.is_ascii_alphanumeric()) {
        Some(lower)
    } else {
        None
    }
}
