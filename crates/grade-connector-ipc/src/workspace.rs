use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use sha2::{Digest, Sha256};

use crate::ConnectorError;

static SESSION_COUNTER: AtomicU64 = AtomicU64::new(0);
static STAGE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Computes the lowercase hexadecimal SHA-256 digest of a byte slice.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex_digest(Sha256::digest(bytes))
}

fn hex_digest(digest: impl AsRef<[u8]>) -> String {
    let mut out = String::with_capacity(64);
    for byte in digest.as_ref() {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

// Keep supervisor memory bounded even for a large master or exported page.
fn copy_and_hash(mut source: File, mut sink: impl Write) -> std::io::Result<String> {
    let mut buffer = [0; 64 * 1024];
    let mut digest = Sha256::new();
    loop {
        let n = match source.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        };
        sink.write_all(&buffer[..n])?;
        digest.update(&buffer[..n]);
    }
    Ok(hex_digest(digest.finalize()))
}

/// Validates `path` as a safe regular file (rejecting symlinks, hardlinks, and reparse points)
/// and streams its lowercase hexadecimal SHA-256 digest in fixed 64 KiB chunks.
///
/// # Errors
///
/// Returns [`ConnectorError::MasterSecurityViolation`] or [`ConnectorError::Io`] on link/type
/// violations, file replacement during open, or read failures.
pub fn verified_file_sha256(path: &Path) -> Result<String, ConnectorError> {
    file_sha256(path)
}

pub(crate) fn file_sha256(path: &Path) -> Result<String, ConnectorError> {
    let expected = validate_safe_regular_file(path)?;
    let source = open_verified(path, &expected)?;
    Ok(copy_and_hash(source, std::io::sink())?)
}

fn open_verified(path: &Path, expected: &fs::Metadata) -> Result<File, ConnectorError> {
    let file = File::open(path)?;
    let opened = file.metadata()?;
    validate_file_metadata(&opened)?;
    #[cfg(unix)]
    if identity(&opened) != identity(expected) {
        return Err(ConnectorError::MasterSecurityViolation(
            "file replaced during open".into(),
        ));
    }
    #[cfg(not(unix))]
    let _ = expected;
    Ok(file)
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
    validate_file_metadata(&meta)?;
    Ok(meta)
}

fn validate_file_metadata(meta: &fs::Metadata) -> Result<(), ConnectorError> {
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
    Ok(())
}

fn validate_directory(path: &Path) -> Result<fs::Metadata, ConnectorError> {
    let meta = fs::symlink_metadata(path).map_err(|e| {
        ConnectorError::MasterSecurityViolation(format!("invalid session directory: {e}"))
    })?;
    if !meta.is_dir() {
        return Err(ConnectorError::MasterSecurityViolation(
            "expected a real session directory".into(),
        ));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x0400 != 0 {
            return Err(ConnectorError::MasterSecurityViolation(
                "directory reparse points are forbidden".into(),
            ));
        }
    }
    Ok(meta)
}

/// Validates an existing regular file under the same confinement rules as staged outputs.
///
/// # Errors
///
/// Returns [`ConnectorError::MasterSecurityViolation`] for missing files or confinement violations.
pub fn validate_confined_file(
    session_dir: &Path,
    candidate: &Path,
) -> Result<PathBuf, ConnectorError> {
    let resolved = validate_confined_output_path(session_dir, candidate)?;
    validate_safe_regular_file(&resolved)?;
    Ok(resolved)
}

/// Validates that a staged output path lies strictly inside `session_dir` without `..` traversal,
/// symlinks, reparse points, or hardlinks (the final file need not exist yet).
///
/// # Errors
///
/// Returns [`ConnectorError::MasterSecurityViolation`] on any confinement or link breach.
pub fn validate_confined_output_path(
    session_dir: &Path,
    candidate: &Path,
) -> Result<PathBuf, ConnectorError> {
    if candidate
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(ConnectorError::MasterSecurityViolation(
            "parent directory traversal is forbidden in output path".to_string(),
        ));
    }

    let canonical_root = fs::canonicalize(session_dir).map_err(|e| {
        ConnectorError::MasterSecurityViolation(format!("invalid session directory: {e}"))
    })?;

    let file_name = candidate.file_name().ok_or_else(|| {
        ConnectorError::MasterSecurityViolation("output path must specify a filename".to_string())
    })?;

    let parent = candidate.parent().ok_or_else(|| {
        ConnectorError::MasterSecurityViolation("output path has no parent directory".to_string())
    })?;

    validate_directory(session_dir)?;
    let relative = parent
        .strip_prefix(session_dir)
        .or_else(|_| parent.strip_prefix(&canonical_root))
        .map_err(|_| {
            ConnectorError::MasterSecurityViolation(
                "path must originate inside the session directory".into(),
            )
        })?;
    let mut cursor = canonical_root.clone();
    for component in relative.components() {
        cursor.push(component);
        validate_directory(&cursor)?;
    }

    let canonical_parent = fs::canonicalize(parent).map_err(|e| {
        ConnectorError::MasterSecurityViolation(format!("invalid output parent directory: {e}"))
    })?;
    if !canonical_parent.starts_with(&canonical_root) {
        return Err(ConnectorError::MasterSecurityViolation(
            "output path escapes session directory".to_string(),
        ));
    }

    let resolved = canonical_parent.join(file_name);
    if resolved == canonical_root {
        return Err(ConnectorError::MasterSecurityViolation(
            "output path cannot target session directory itself".to_string(),
        ));
    }

    match fs::symlink_metadata(&resolved) {
        Ok(meta) => validate_file_metadata(&meta)?,
        Err(err) if err.kind() == ErrorKind::NotFound => (),
        Err(err) => return Err(err.into()),
    }

    Ok(resolved)
}

fn create_private_file(path: &Path) -> std::io::Result<File> {
    let mut options = File::options();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

fn create_session_directory() -> std::io::Result<PathBuf> {
    let base = fs::canonicalize(std::env::temp_dir())?;
    let builder = &mut fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    loop {
        let id = SESSION_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = base.join(format!("grade-session-{}-{id}", std::process::id()));
        match builder.create(&path) {
            Ok(()) => return Ok(path),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
}

/// Atomically writes `bytes` to a session-confined `target` via sibling temp file + sync + rename.
///
/// # Errors
///
/// Returns [`ConnectorError::MasterSecurityViolation`] on confinement breach or [`ConnectorError::Io`].
pub fn write_atomic_confined(
    session_dir: &Path,
    target: &Path,
    bytes: &[u8],
) -> Result<(PathBuf, String), ConnectorError> {
    let resolved = validate_confined_output_path(session_dir, target)?;
    let parent = resolved.parent().ok_or_else(|| {
        ConnectorError::MasterSecurityViolation("resolved output path has no parent".to_string())
    })?;

    let (tmp_path, mut file) = loop {
        let seq = STAGE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = parent.join(format!(".grade-stage-{}-{seq}.tmp", std::process::id()));
        if path == resolved {
            continue;
        }
        match create_private_file(&path) {
            Ok(file) => break (path, file),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err.into()),
        }
    };

    let write_res = (|| -> Result<(), ConnectorError> {
        file.write_all(bytes)?;
        file.sync_all()?;
        #[cfg(unix)]
        if identity(&file.metadata()?)
            != identity(&validate_confined_metadata(session_dir, &tmp_path)?)
        {
            return Err(ConnectorError::MasterSecurityViolation(
                "staging file replaced".into(),
            ));
        }
        validate_confined_output_path(session_dir, &resolved)?;
        fs::rename(&tmp_path, &resolved)?;
        Ok(())
    })();

    if let Err(err) = write_res {
        #[cfg(unix)]
        let owned = file
            .metadata()
            .ok()
            .zip(validate_confined_metadata(session_dir, &tmp_path).ok())
            .is_some_and(|(a, b)| identity(&a) == identity(&b));
        #[cfg(not(unix))]
        let owned = true;
        if owned {
            let _ = fs::remove_file(&tmp_path);
        }
        return Err(err);
    }

    Ok((resolved, sha256_hex(bytes)))
}

#[cfg(unix)]
fn identity(meta: &fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (meta.dev(), meta.ino())
}

#[cfg(unix)]
fn validate_confined_metadata(root: &Path, path: &Path) -> Result<fs::Metadata, ConnectorError> {
    validate_safe_regular_file(&validate_confined_output_path(root, path)?)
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
    #[cfg(unix)]
    session_identity: (u64, u64),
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

        let master = open_verified(&master_canonical, &master_meta)?;
        let session_dir = create_session_directory()?;
        #[cfg(unix)]
        let session_identity = identity(&validate_directory(&session_dir)?);

        let safe_ext = sanitized_extension(&master_canonical);
        let working_copy_name = match safe_ext {
            Some(ext) => format!("working-copy.{ext}"),
            None => "working-copy".to_string(),
        };
        let working_copy_path = session_dir.join(working_copy_name);
        let mut ws = Self {
            master_canonical,
            #[cfg(unix)]
            master_identity: identity(&master_meta),
            master_revision_sha256: String::new(),
            session_dir,
            #[cfg(unix)]
            session_identity,
            working_copy_path,
        };
        ws.master_revision_sha256 =
            copy_and_hash(master, create_private_file(&ws.working_copy_path)?)?;
        let verified = ws.validate_worker_path(&ws.working_copy_path)?;
        let copy_hash = file_sha256(&verified)?;
        if copy_hash != ws.master_revision_sha256 {
            return Err(ConnectorError::RevisionMismatch {
                expected: ws.master_revision_sha256.clone(),
                actual: copy_hash,
            });
        }
        Ok(ws)
    }

    fn ensure_session_directory(&self) -> Result<(), ConnectorError> {
        #[cfg(unix)]
        if identity(&validate_directory(&self.session_dir)?) != self.session_identity {
            return Err(ConnectorError::MasterSecurityViolation(
                "session directory replaced".into(),
            ));
        }
        #[cfg(not(unix))]
        validate_directory(&self.session_dir)?;
        Ok(())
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

    /// Returns a confined staging path directly inside this session directory for `filename`.
    ///
    /// # Errors
    ///
    /// Returns [`ConnectorError::MasterSecurityViolation`] if `filename` contains path separators,
    /// traversal segments, or is empty.
    pub fn staging_path(&self, filename: &str) -> Result<PathBuf, ConnectorError> {
        if filename.is_empty()
            || filename.contains('/')
            || filename.contains('\\')
            || filename == "."
            || filename == ".."
        {
            return Err(ConnectorError::MasterSecurityViolation(
                "staging filename must be a plain filename without path separators".to_string(),
            ));
        }
        let mut comps = Path::new(filename).components();
        match (comps.next(), comps.next()) {
            (Some(Component::Normal(_)), None) => Ok(self.session_dir.join(filename)),
            _ => Err(ConnectorError::MasterSecurityViolation(
                "staging filename must be a single normal path component".to_string(),
            )),
        }
    }

    /// Confirms that a candidate output path is confined to this session directory and never
    /// targets the master file.
    ///
    /// # Errors
    ///
    /// Returns [`ConnectorError::MasterSecurityViolation`] on confinement breach or master alias.
    pub fn validate_staging_output(&self, candidate: &Path) -> Result<PathBuf, ConnectorError> {
        self.ensure_session_directory()?;
        let resolved = validate_confined_output_path(&self.session_dir, candidate)?;
        if resolved == self.master_canonical {
            return Err(ConnectorError::MasterSecurityViolation(
                "staging output path must never alias the master file".to_string(),
            ));
        }
        Ok(resolved)
    }

    /// Confirms that `candidate` is confined to this session directory and does not alias the master.
    ///
    /// # Errors
    ///
    /// Returns [`ConnectorError::MasterSecurityViolation`] on confinement breach or master alias.
    pub fn validate_worker_path(&self, candidate: &Path) -> Result<PathBuf, ConnectorError> {
        self.ensure_session_directory()?;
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
        if self.ensure_session_directory().is_ok() {
            let _ = fs::remove_dir_all(&self.session_dir);
        }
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
