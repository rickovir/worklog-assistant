//! Serialization and atomic file writing.
//!
//! The file is written to a new temporary file in the destination folder, flushed to
//! disk, then moved over the destination with `std::fs::rename`. On Windows the standard
//! library implements that as a replace-if-exists rename (a POSIX-semantics
//! `FileRenameInfoEx` where supported, otherwise `MoveFileExW` with
//! `MOVEFILE_REPLACE_EXISTING`). Because both files are in the same folder the rename
//! never crosses volumes: readers see either the old file or the complete new one, and
//! the old file is never deleted first. On any failure the temporary file is removed and
//! the destination is left untouched.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use crate::error::ExportError;
use crate::v1::ExportDocument;

/// The document as pretty-printed UTF-8 JSON (no BOM) with a trailing newline.
///
/// # Errors
///
/// [`ExportError::Serialize`] if serialization fails.
pub fn to_json(document: &ExportDocument) -> Result<Vec<u8>, ExportError> {
    let mut bytes = serde_json::to_vec_pretty(document)?;
    bytes.push(b'\n');
    Ok(bytes)
}

/// Serializes `document` and atomically creates or replaces the file at `path`.
/// Returns the number of bytes written.
///
/// # Errors
///
/// [`ExportError::Serialize`] or [`ExportError::Io`]; on error the destination is
/// unchanged and no temporary file is left behind.
pub fn write_export(document: &ExportDocument, path: &Path) -> Result<u64, ExportError> {
    let bytes = to_json(document)?;
    write_atomically(path, &bytes).map_err(|source| ExportError::Io {
        path: path.to_owned(),
        source,
    })?;
    Ok(u64::try_from(bytes.len()).unwrap_or(u64::MAX))
}

/// Removes the temporary file unless the rename succeeded.
struct TempFile {
    path: PathBuf,
    keep: bool,
}

impl Drop for TempFile {
    fn drop(&mut self) {
        if !self.keep {
            // Best effort: the file may never have been fully created.
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn write_atomically(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let file_name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the path has no file name"))?;
    let dir = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };

    let (mut temp, file) = create_temp(dir, &file_name.to_string_lossy())?;
    write_and_flush(file, bytes)?;
    fs::rename(&temp.path, path)?;
    temp.keep = true;
    Ok(())
}

fn write_and_flush(mut file: File, bytes: &[u8]) -> io::Result<()> {
    file.write_all(bytes)?;
    file.flush()?;
    // Data reaches the disk before the rename makes it visible under the final name.
    file.sync_all()
}

/// Creates a new, empty temporary file next to the destination (same folder, so the
/// rename never crosses volumes).
fn create_temp(dir: &Path, file_name: &str) -> io::Result<(TempFile, File)> {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let pid = std::process::id();
    for _ in 0..100 {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!(".{file_name}.{pid}.{n}.tmp"));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((TempFile { path, keep: false }, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not create a unique temporary file",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn creates_a_new_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.json");
        write_atomically(&path, b"{}\n").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"{}\n");
        assert_eq!(entries(dir.path()), ["out.json"]);
    }

    #[test]
    fn replaces_an_existing_file_without_leaving_temporaries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.json");
        fs::write(&path, b"old contents that are longer than the new ones").unwrap();
        write_atomically(&path, b"new").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert_eq!(entries(dir.path()), ["out.json"]);
    }

    #[test]
    fn a_failed_replace_keeps_the_destination_and_removes_the_temporary() {
        let dir = tempfile::tempdir().unwrap();
        // A directory cannot be replaced by a file: the rename fails after the
        // temporary file was fully written.
        let path = dir.path().join("taken");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("inside.txt"), b"keep me").unwrap();
        assert!(write_atomically(&path, b"new").is_err());
        assert_eq!(fs::read(path.join("inside.txt")).unwrap(), b"keep me");
        assert_eq!(entries(dir.path()), ["taken"]);
    }

    #[test]
    fn a_missing_folder_is_an_error_and_creates_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing").join("out.json");
        assert!(write_atomically(&path, b"{}").is_err());
        assert!(entries(dir.path()).is_empty());
    }
}
