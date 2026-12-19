//! The path and model for Claude Code (ADR-0022), as two keys of the `settings` table.
//! Their form is checked by the caller (`worklog_drafting::ClaudePath`, `ClaudeModel`);
//! nothing about the Claude login is ever stored.

use rusqlite::OptionalExtension;
use worklog_core::StoreError;

use crate::SqliteStore;
use crate::connection::{map_err, write};

const PATH_KEY: &str = "claude_path";
const MODEL_KEY: &str = "claude_model";

/// What you set for Claude Code. `None` means the default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClaudeSettings {
    /// Full path of `claude.exe`; `None` looks for it.
    pub path: Option<String>,
    /// Model alias or name.
    pub model: Option<String>,
}

impl SqliteStore {
    /// The settings for Claude Code.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure.
    pub fn claude_settings(&self) -> Result<ClaudeSettings, StoreError> {
        let mut statement = self
            .conn
            .prepare("SELECT value FROM settings WHERE key = ?1")
            .map_err(map_err)?;
        let mut read = |key: &str| {
            statement
                .query_row([key], |row| row.get(0))
                .optional()
                .map_err(map_err)
        };
        Ok(ClaudeSettings {
            path: read(PATH_KEY)?,
            model: read(MODEL_KEY)?,
        })
    }

    /// Replaces both settings for Claude Code together.
    ///
    /// # Errors
    /// [`StoreError`] on backend failure.
    pub fn set_claude_settings(&mut self, settings: &ClaudeSettings) -> Result<(), StoreError> {
        write(&mut self.conn, self.options, |tx| {
            for (key, value) in [(PATH_KEY, &settings.path), (MODEL_KEY, &settings.model)] {
                match value {
                    Some(value) => tx.execute(
                        "INSERT INTO settings (key, value) VALUES (?1, ?2)
                         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                        [key, value],
                    ),
                    None => tx.execute("DELETE FROM settings WHERE key = ?1", [key]),
                }
                .map_err(map_err)?;
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use worklog_core::{ActivityStore as _, TitleCaptureMode};

    use super::*;
    use crate::{OpenMode, StoreOptions};

    #[test]
    fn settings_are_kept_replaced_and_cleared_without_touching_others() {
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
        assert_eq!(store.claude_settings().unwrap(), ClaudeSettings::default());
        store.set_title_mode(TitleCaptureMode::Redacted).unwrap();

        let both = ClaudeSettings {
            path: Some(r"C:\My Tools\claude.exe".to_owned()),
            model: Some("opus".to_owned()),
        };
        store.set_claude_settings(&both).unwrap();
        assert_eq!(open().claude_settings().unwrap(), both);

        let model_only = ClaudeSettings {
            path: None,
            model: Some("haiku".to_owned()),
        };
        store.set_claude_settings(&model_only).unwrap();
        assert_eq!(store.claude_settings().unwrap(), model_only);
        assert_eq!(
            store.privacy_policy().unwrap().title_mode,
            TitleCaptureMode::Redacted
        );
    }
}
