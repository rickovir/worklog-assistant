//! Which app this build is (ADR-0024). Debug builds are a separate app with their own data
//! folder and tokens, so that development can never migrate or change your real data.
//!
//! This is the only place that decides it. Tauri derives the data folder, the webview's
//! folder and the name of the single-instance check from the identifier.

use worklog_credentials::{CredentialSpace, WindowsCredentialStore};

/// This build.
pub const IDENTITY: Identity = Identity::of(cfg!(debug_assertions));

/// What separates the installed app from the development app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    /// Tauri's app identifier; replaces the one in `tauri.conf.json`.
    pub identifier: &'static str,
    /// Whose tokens this app uses.
    pub credentials: CredentialSpace,
}

impl Identity {
    const fn of(debug_build: bool) -> Self {
        if debug_build {
            Self {
                identifier: "com.worklogassistant.desktop.dev",
                credentials: CredentialSpace::Development,
            }
        } else {
            Self {
                identifier: "com.worklogassistant.desktop",
                credentials: CredentialSpace::Installed,
            }
        }
    }
}

/// The Credential Manager entries of this app. Always use this, never a store of your own.
pub const fn credential_store() -> WindowsCredentialStore {
    WindowsCredentialStore::new(IDENTITY.credentials)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_and_release_builds_share_nothing() {
        let (debug, release) = (Identity::of(true), Identity::of(false));
        assert_ne!(debug.identifier, release.identifier);
        assert_ne!(debug.credentials.prefix(), release.credentials.prefix());
        assert_eq!(debug.identifier, "com.worklogassistant.desktop.dev");
        assert_eq!(IDENTITY, Identity::of(cfg!(debug_assertions)));
    }

    /// The installer takes the identifier from the file.
    #[test]
    fn the_release_identity_is_the_one_in_tauri_conf_json() {
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        assert_eq!(config["identifier"], Identity::of(false).identifier);
    }
}
