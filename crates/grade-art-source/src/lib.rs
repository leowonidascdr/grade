#![forbid(unsafe_code)]
//! Read-only adapter for MOD-04. Object identity comes from the editor.

use sha2::{Digest, Sha256};
use std::{fs, io, path::Path};

/// Returns the SHA-256 digest of the master, or None when it no longer exists.
/// Permission and read errors remain distinguishable from deletion.
pub fn fingerprint(path: &Path) -> io::Result<Option<String>> {
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a regular master file",
        ));
    }
    let mut file = fs::File::open(path)?;
    let mut hash = Sha256::new();
    let count = io::copy(&mut file, &mut hash)?;
    let after = fs::metadata(path)?;
    if count != meta.len() || count != after.len() || meta.modified()? != after.modified()? {
        return Err(io::Error::other("master changed while reading"));
    }
    Ok(Some(format!("{:x}", hash.finalize())))
}

/// Pair the master's current contents with the objects inspected by the editor.
/// The caller supplies the same stable path on each refresh.
pub fn observe(
    path: &Path,
    objects: Vec<grade_core::bindings::EditorObject>,
) -> io::Result<grade_core::bindings::SourceObservation> {
    use grade_core::bindings::{MasterSource, SourceObservation};
    let Some(fingerprint) = fingerprint(path)? else {
        return Ok(SourceObservation::Missing);
    };
    let reference = path
        .to_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "master path must be UTF-8"))?
        .to_owned();
    Ok(SourceObservation::Present(
        MasterSource {
            reference,
            fingerprint,
        },
        objects,
    ))
}
