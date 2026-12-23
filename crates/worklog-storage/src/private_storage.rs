//! Recognising files that Windows redirects into another program's private storage.
//!
//! Programs started by a packaged app (Claude Desktop, and so every Claude Code session in
//! it) see `%APPDATA%` merged with a private folder,
//! `%LOCALAPPDATA%\Packages\<package>\LocalCache\Roaming`: a private file hides the real one
//! of the same name, and **new files are created there**. SQLite then mixes two databases
//! and saved rows are lost without an error (ADR-0021, ADR-0024). Such a process has no
//! package identity to ask for; only the resolved path of a file tells.
//!
//! - [`is_private_file`] tests one existing file. The MCP server uses it: it never creates a
//!   file of the database.
//! - [`is_private_database`] also tests where new files would go. The app uses it before it
//!   opens the database, because SQLite creates whatever is missing.
//!
//! Neither opens, creates or changes a file of the database.

use std::ffi::OsStr;
use std::fs::OpenOptions;
use std::io;
use std::path::{Component, Path, PathBuf};

/// The files of the database at `db_path`: itself, its `-wal` and its `-shm`.
#[must_use]
pub fn database_files(db_path: &Path) -> [PathBuf; 3] {
    ["", "-wal", "-shm"].map(|suffix| {
        let mut path = db_path.as_os_str().to_owned();
        path.push(suffix);
        path.into()
    })
}

/// Whether the file behind `path` is in a package's private storage. A missing file is not.
///
/// # Errors
/// When the path exists but cannot be resolved.
pub fn is_private_file(path: &Path) -> io::Result<bool> {
    match path.canonicalize() {
        Ok(real) => Ok(is_package_storage(&real)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

/// Whether a file of the database at `db_path` is in a package's private storage, or would
/// be if it were created now. The database and its folder need not exist.
///
/// Where new files go is tested with an empty file **beside** the database's folder, in
/// `%APPDATA%` itself, so nothing is ever created in the folder. Windows deletes it when it
/// is closed, even if the process is killed. The test is always made: `-wal` and `-shm` are
/// new files at every start, also beside an existing database.
///
/// # Errors
/// When this cannot be found out. Treat it as "do not open the database".
pub fn is_private_database(db_path: &Path) -> io::Result<bool> {
    for file in database_files(db_path) {
        if is_private_file(&file)? {
            return Ok(true);
        }
    }
    let beside = db_path.parent().and_then(Path::parent).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "the database has no folder that lies in another one",
        )
    })?;
    new_files_are_private(beside)
}

/// Creates an empty file in `folder`, resolves it and deletes it.
fn new_files_are_private(folder: &Path) -> io::Result<bool> {
    let path = folder.join(format!(
        "worklog-assistant-check-{}.tmp",
        std::process::id()
    ));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
        const DELETE: u32 = 0x0001_0000;
        const GENERIC_WRITE: u32 = 0x4000_0000;
        options
            .access_mode(GENERIC_WRITE | DELETE)
            .custom_flags(FILE_FLAG_DELETE_ON_CLOSE);
    }
    let file = options.open(&path)?;
    let real = path.canonicalize();
    drop(file);
    #[cfg(not(windows))]
    std::fs::remove_file(&path)?;
    Ok(is_package_storage(&real?))
}

/// Whether `path` is under `…\Packages\<package>\LocalCache`.
fn is_package_storage(path: &Path) -> bool {
    let names: Vec<&OsStr> = path
        .components()
        .filter_map(|part| match part {
            Component::Normal(name) => Some(name),
            _ => None,
        })
        .collect();
    names.windows(3).any(|part| {
        part[0].eq_ignore_ascii_case("Packages") && part[2].eq_ignore_ascii_case("LocalCache")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder like `%APPDATA%`: normal, or in a package's private storage.
    fn appdata(root: &Path, private: bool) -> PathBuf {
        let folder = if private {
            root.join("Packages/Claude_x/LocalCache/Roaming")
        } else {
            root.join("Roaming")
        };
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    fn count(folder: &Path) -> usize {
        std::fs::read_dir(folder).unwrap().count()
    }

    #[test]
    fn package_storage_is_recognised_by_its_path() {
        for private in [
            r"\\?\C:\Users\me\AppData\Local\Packages\Claude_x\LocalCache\Roaming\app\worklog.db",
            r"C:\Users\me\AppData\Local\packages\Other_y\localcache\Local\worklog.db",
        ] {
            assert!(is_package_storage(Path::new(private)), "{private}");
        }
        for real in [
            r"C:\Users\me\AppData\Roaming\com.worklogassistant.desktop\worklog.db",
            r"C:\Packages\worklog.db",
            r"C:\Packages\LocalCache\worklog.db",
        ] {
            assert!(!is_package_storage(Path::new(real)), "{real}");
        }
    }

    #[test]
    fn each_file_of_the_database_is_tested_on_its_own() {
        let dir = tempfile::tempdir().unwrap();
        for file in database_files(&appdata(dir.path(), true).join("w.db")) {
            assert!(!is_private_file(&file).unwrap(), "missing");
            std::fs::write(&file, b"").unwrap();
            assert!(is_private_file(&file).unwrap(), "{}", file.display());
        }
    }

    #[test]
    fn a_normal_folder_is_accepted_with_and_without_a_database() {
        let dir = tempfile::tempdir().unwrap();
        let appdata = appdata(dir.path(), false);
        let folder = appdata.join("app");
        let db = folder.join("w.db");
        // First start: not even the folder exists, and it is not created.
        assert!(!is_private_database(&db).unwrap());
        assert_eq!(count(&appdata), 0, "nothing is left behind");

        std::fs::create_dir(&folder).unwrap();
        assert!(!is_private_database(&db).unwrap());
        assert_eq!(count(&folder), 0);

        std::fs::write(&db, b"").unwrap();
        assert!(!is_private_database(&db).unwrap());
        assert_eq!(count(&folder), 1);
        assert_eq!(count(&appdata), 1);
    }

    #[test]
    fn redirected_new_files_are_recognised_without_any_database() {
        let dir = tempfile::tempdir().unwrap();
        let appdata = appdata(dir.path(), true);
        assert!(is_private_database(&appdata.join("app").join("w.db")).unwrap());
        assert_eq!(count(&appdata), 0, "nothing is left behind");
    }

    #[test]
    fn a_path_that_cannot_be_tested_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(is_private_database(&dir.path().join("missing/app/w.db")).is_err());
        assert!(is_private_database(Path::new("w.db")).is_err());
    }

    /// The path says "Roaming", the files are elsewhere: only resolving it tells.
    #[cfg(windows)]
    #[test]
    fn the_resolved_path_counts_not_the_one_asked_for() {
        let dir = tempfile::tempdir().unwrap();
        let private = appdata(dir.path(), true);
        let link = dir.path().join("Roaming");
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([
                &link,
                &PathBuf::from(private.to_str().unwrap().replace('/', r"\")),
            ])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        // Created by their real path: inside Claude Desktop's container, Windows refuses to
        // create a new file through a junction.
        let (real, asked) = (private.join("w.db"), link.join("w.db"));
        for (real, asked) in database_files(&real).iter().zip(database_files(&asked)) {
            std::fs::write(real, b"").unwrap();
            assert!(is_private_file(&asked).unwrap(), "{}", asked.display());
            assert!(is_private_database(&link.join("w.db")).unwrap());
            std::fs::remove_file(real).unwrap();
        }
    }
}
