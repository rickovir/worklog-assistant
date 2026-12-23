//! Opening the database at start, and the message when that fails (ADR-0024).
//!
//! A release build has no console, so an error that only ends the app looks like an icon
//! that does nothing. [`open`] runs before any window exists; if it fails, the caller shows
//! [`StartupError::message`] and exits.

use std::io;
use std::path::Path;
use std::ptr;

use chrono::Utc;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MessageBoxW,
};
use worklog_core::{StoreError, TrackingSession};
use worklog_storage::{BackupError, OpenMode, SqliteStore, StoreOptions, is_private_database};
use worklog_tracker::recover_interrupted_sessions;

/// The database, ready for the tracker.
#[derive(Debug)]
pub struct Opened {
    /// The connection that migrated the schema; it goes to the tracker.
    pub store: SqliteStore,
    /// Sessions that were running when the app last ended without saving.
    pub recovered: Vec<TrackingSession>,
}

/// Why the app cannot start. Holds nothing that was recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupError {
    /// Windows redirects the database, or the files SQLite would create beside it, into
    /// another program's private storage. Nothing was opened or created.
    PrivateStorage,
    /// A newer version of the app has migrated the database.
    NewerDatabase {
        /// Version in the database.
        found: i64,
        /// Version this build knows.
        expected: i64,
    },
    /// Another program holds the database.
    Locked,
    /// The backup before a migration failed, so nothing was migrated.
    Backup,
    /// The database folder cannot be found, checked or created.
    Folder(io::ErrorKind),
    /// Any other failure of the database.
    Database,
}

impl From<StoreError> for StartupError {
    fn from(err: StoreError) -> Self {
        match err {
            StoreError::Busy => Self::Locked,
            StoreError::SchemaVersion { found, expected } if found > expected => {
                Self::NewerDatabase { found, expected }
            }
            StoreError::Backend(source) if source.is::<BackupError>() => Self::Backup,
            _ => Self::Database,
        }
    }
}

impl StartupError {
    /// What the user reads: the reason, what to do, and where the database is. Fixed text
    /// only: the text of an error could contain recorded data.
    pub fn message(self, folder: Option<&Path>) -> String {
        let (reason, advice) = match self {
            Self::PrivateStorage => (
                "It was started by another program, such as Claude, and Windows would keep its \
                 database in that program's private folder. Recorded work could be lost, so \
                 nothing was opened."
                    .to_owned(),
                "Start it yourself, from the Start menu, Explorer or your own terminal window.",
            ),
            Self::NewerDatabase { found, expected } => (
                format!(
                    "The database was upgraded by a newer version of the app (database version \
                     {found}, this version knows {expected}). Your data was not changed."
                ),
                "Install the newest version of Worklog Assistant, then start it again.",
            ),
            Self::Locked => (
                "Another program is using the database.".to_owned(),
                "Close other programs that have it open, for example a database viewer or a \
                 backup, then start the app again. If that does not help, restart the PC.",
            ),
            Self::Backup => (
                "The database must be upgraded, but the backup that is made first failed. \
                 Nothing was upgraded and your data was not changed."
                    .to_owned(),
                "Check that the disk has free space and that you can create files in the \
                 database folder, then start the app again.",
            ),
            Self::Folder(kind) => (
                format!("The database folder cannot be used ({kind})."),
                "Check that the folder exists and that you can create files in it and beside \
                 it, then start the app again.",
            ),
            Self::Database => (
                "The database could not be opened or read. It may be damaged. Nothing was \
                 deleted."
                    .to_owned(),
                "Restart the PC and try again. If the message comes back, make a copy of the \
                 database folder before you try anything else. The files ending in .bak in it \
                 are backups.",
            ),
        };
        let mut text = format!("Worklog Assistant could not start.\n\n{reason}\n\n{advice}");
        if let Some(folder) = folder {
            text.push_str(&format!("\n\nDatabase folder:\n{}", folder.display()));
        }
        text
    }
}

/// Opens the database at `db_path`, migrates it and closes what a crash left open.
///
/// First checks that Windows does not redirect its files; until that is certain, nothing is
/// opened and nothing is created, not even the folder.
///
/// # Errors
/// [`StartupError`]; the details are only logged.
pub fn open(db_path: &Path, options: StoreOptions) -> Result<Opened, StartupError> {
    let folder_error = |err: io::Error| {
        tracing::error!(error = %err, "the database folder cannot be used");
        StartupError::Folder(err.kind())
    };
    if is_private_database(db_path).map_err(folder_error)? {
        tracing::error!(path = %db_path.display(), "the database is in private storage");
        return Err(StartupError::PrivateStorage);
    }
    if let Some(folder) = db_path.parent() {
        std::fs::create_dir_all(folder).map_err(folder_error)?;
    }
    tracing::info!(path = %db_path.display(), "opening database");
    open_store(db_path, options).map_err(|err| {
        tracing::error!(error = %err, "could not open the database");
        err.into()
    })
}

fn open_store(db_path: &Path, options: StoreOptions) -> Result<Opened, StoreError> {
    let mut store = SqliteStore::open(db_path, OpenMode::ReadWriteMigrate, options)?;
    let recovered = recover_interrupted_sessions(&mut store, Utc::now())?;
    let interrupted = store.mark_interrupted_jira_worklogs(Utc::now())?;
    if interrupted > 0 {
        tracing::warn!(
            interrupted,
            "worklogs were being sent when the app last closed"
        );
    }
    Ok(Opened { store, recovered })
}

/// Shows an error message of Windows and waits until it is closed. It needs no window and no
/// running event loop, unlike the dialogs of the Tauri plugin.
pub fn show_error(title: &str, text: &str) {
    let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain(Some(0)).collect() };
    let (title, text) = (wide(title), wide(text));
    // SAFETY: both strings are NUL-terminated and alive for the whole call; a null owner
    // window is allowed.
    unsafe {
        MessageBoxW(
            ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
        );
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use rusqlite::Connection;
    use worklog_storage::{SCHEMA_VERSION, database_files};

    use super::*;

    const RECORDED: &str = "Recorded window title";

    fn quick() -> StoreOptions {
        StoreOptions {
            busy_timeout: Duration::from_millis(20),
            max_busy_retries: 0,
            retry_backoff: Duration::from_millis(1),
        }
    }

    fn files(folder: &Path) -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = std::fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        files.sort();
        files
    }

    /// A database of this version with a recorded title in it.
    fn existing(folder: &Path) -> PathBuf {
        std::fs::create_dir_all(folder).unwrap();
        let db = folder.join("worklog.db");
        drop(open(&db, quick()).unwrap());
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(&format!(
            "INSERT INTO tracking_sessions (id, started_at, ended_at, last_heartbeat_at, status)
                 VALUES (1, 0, 1000, 1000, 'stopped');
             INSERT INTO activities (session_id, process_name, window_title, title_state, started_at,
                                     ended_at)
                 VALUES (1, 'editor.exe', '{RECORDED}', 'full', 0, 1000);"
        ))
        .unwrap();
        db
    }

    fn set_version(db: &Path, version: i64) {
        let conn = Connection::open(db).unwrap();
        conn.pragma_update(None, "user_version", version).unwrap();
    }

    /// The error, after checking what every message must and must not say.
    fn failure(db: &Path) -> (StartupError, String) {
        let err = open(db, quick()).unwrap_err();
        let folder = db.parent().unwrap();
        let message = err.message(Some(folder));
        assert!(message.starts_with("Worklog Assistant could not start."));
        assert!(message.contains(folder.to_str().unwrap()), "{message}");
        for recorded in [RECORDED, "editor.exe"] {
            assert!(!message.contains(recorded), "{message}");
        }
        (err, message)
    }

    #[test]
    fn the_first_start_creates_the_folder_and_the_database() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("app").join("worklog.db");
        let opened = open(&db, quick()).unwrap();
        assert!(opened.recovered.is_empty());
        assert!(db.is_file());
        assert_eq!(files(dir.path()).len(), 1, "only the folder");
    }

    #[test]
    fn a_newer_database_says_to_install_the_newest_version() {
        let dir = tempfile::tempdir().unwrap();
        let db = existing(&dir.path().join("app"));
        let newer = SCHEMA_VERSION + 1;
        set_version(&db, newer);
        let (err, message) = failure(&db);
        let expected = SCHEMA_VERSION;
        assert_eq!(
            err,
            StartupError::NewerDatabase {
                found: newer,
                expected
            }
        );
        assert!(message.contains("newer version"), "{message}");
        assert!(message.contains("Install the newest version"), "{message}");
    }

    #[test]
    fn a_locked_database_says_to_close_other_programs() {
        let dir = tempfile::tempdir().unwrap();
        let db = existing(&dir.path().join("app"));
        let other = Connection::open(&db).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        let (err, message) = failure(&db);
        assert_eq!(err, StartupError::Locked);
        assert!(message.contains("Close other programs"), "{message}");
    }

    #[test]
    fn a_failed_backup_says_that_nothing_was_upgraded() {
        let dir = tempfile::tempdir().unwrap();
        let db = existing(&dir.path().join("app"));
        set_version(&db, SCHEMA_VERSION - 1);
        // No free name for the backup is left.
        for n in 1..=100 {
            let n = if n == 1 {
                String::new()
            } else {
                format!("-{n}")
            };
            let name = format!("worklog.db.pre-v{SCHEMA_VERSION}{n}.bak");
            std::fs::write(db.with_file_name(name), b"").unwrap();
        }
        let (err, message) = failure(&db);
        assert_eq!(err, StartupError::Backup);
        assert!(message.contains("Nothing was upgraded"), "{message}");
        assert!(message.contains("free space"), "{message}");
    }

    #[test]
    fn a_file_that_is_no_database_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("worklog.db");
        let bytes = RECORDED.repeat(200);
        std::fs::write(&db, &bytes).unwrap();
        assert_eq!(failure(&db).0, StartupError::Database);
        assert_eq!(std::fs::read_to_string(&db).unwrap(), bytes);
    }

    #[test]
    fn private_storage_is_refused_before_anything_is_opened_or_created() {
        let dir = tempfile::tempdir().unwrap();
        let private = dir.path().join("Packages/Claude_x/LocalCache/Roaming");
        std::fs::create_dir_all(&private).unwrap();
        let db = private.join("app").join("worklog.db");

        // Nothing there yet: Windows would put new files there.
        let (err, message) = failure(&db);
        assert_eq!(err, StartupError::PrivateStorage);
        assert!(message.contains("your own terminal"), "{message}");
        assert!(files(&private).is_empty(), "not even the folder");

        // Any one of the three files; none is opened, or it would be created or changed.
        std::fs::create_dir(db.parent().unwrap()).unwrap();
        for file in database_files(&db) {
            std::fs::write(&file, RECORDED).unwrap();
            assert_eq!(failure(&db).0, StartupError::PrivateStorage);
            assert_eq!(files(db.parent().unwrap()), std::slice::from_ref(&file));
            assert_eq!(std::fs::read_to_string(&file).unwrap(), RECORDED);
            std::fs::remove_file(&file).unwrap();
        }
    }

    #[test]
    fn a_folder_that_cannot_be_checked_is_not_used() {
        let dir = tempfile::tempdir().unwrap();
        let (err, message) = failure(&dir.path().join("missing/app/worklog.db"));
        assert_eq!(err, StartupError::Folder(io::ErrorKind::NotFound));
        assert!(message.contains("cannot be used"), "{message}");
        assert!(files(dir.path()).is_empty());
    }

    #[test]
    fn errors_with_recorded_data_keep_it_out_of_the_message() {
        let err = StartupError::from(StoreError::InvalidData(RECORDED.to_owned()));
        assert_eq!(err, StartupError::Database);
        assert!(!err.message(None).contains(RECORDED));
    }
}
