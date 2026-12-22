//! Whether the message "still running in the tray" was shown (ADR-0023), as one key of the
//! `settings` table.

use rusqlite::OptionalExtension;
use worklog_core::StoreError;

use crate::SqliteStore;
use crate::connection::{map_err, write};

const KEY: &str = "tray_hint_shown";
const SHOWN: &str = "true";

impl SqliteStore {
    /// Whether the message was shown before.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure.
    pub fn tray_hint_shown(&self) -> Result<bool, StoreError> {
        let value: Option<String> = self
            .conn
            .query_row("SELECT value FROM settings WHERE key = ?1", [KEY], |row| {
                row.get(0)
            })
            .optional()
            .map_err(map_err)?;
        Ok(value.as_deref() == Some(SHOWN))
    }

    /// Remembers that the message was shown, so it does not come again.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure.
    pub fn set_tray_hint_shown(&mut self) -> Result<(), StoreError> {
        write(&mut self.conn, self.options, |tx| {
            tx.execute(
                "INSERT INTO settings (key, value) VALUES (?1, ?2)
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                [KEY, SHOWN],
            )
            .map_err(map_err)?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use worklog_core::{ActivityStore as _, TitleCaptureMode};

    use super::*;
    use crate::{ClaudeSettings, OpenMode, StoreOptions};

    #[test]
    fn the_hint_is_remembered_without_touching_other_settings() {
        let dir = tempfile::tempdir().unwrap();
        let open = || {
            SqliteStore::open(
                &dir.path().join("w.db"),
                OpenMode::ReadWriteMigrate,
                StoreOptions::default(),
            )
            .unwrap()
        };
        let mut store = open();
        assert!(!store.tray_hint_shown().unwrap());
        store.set_title_mode(TitleCaptureMode::Redacted).unwrap();
        let claude = ClaudeSettings {
            path: None,
            model: Some("haiku".to_owned()),
        };
        store.set_claude_settings(&claude).unwrap();

        store.set_tray_hint_shown().unwrap();
        store.set_tray_hint_shown().unwrap();

        let mut store = open();
        assert!(store.tray_hint_shown().unwrap());
        assert_eq!(store.claude_settings().unwrap(), claude);
        assert_eq!(
            store.privacy_policy().unwrap().title_mode,
            TitleCaptureMode::Redacted
        );
    }
}
