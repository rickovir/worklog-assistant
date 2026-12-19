//! An in-memory [`CredentialStore`] for tests. It works on every platform and can be
//! told to fail, to exercise error paths.

use std::collections::BTreeMap;
use std::fmt;

use crate::{CredentialError, CredentialName, CredentialOperation, CredentialStore, Secret};

/// Credentials kept in memory. `Debug` shows names and user names only.
#[derive(Default)]
pub struct MemoryCredentialStore {
    entries: BTreeMap<CredentialName, (Option<String>, Secret)>,
    failure: Option<(CredentialOperation, u32)>,
}

impl MemoryCredentialStore {
    /// An empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Makes every later `operation` fail with Win32 error `code` until
    /// [`Self::clear_failure`].
    pub fn fail(&mut self, operation: CredentialOperation, code: u32) {
        self.failure = Some((operation, code));
    }

    /// Stops injected failures.
    pub fn clear_failure(&mut self) {
        self.failure = None;
    }

    /// The user name stored with a credential.
    #[must_use]
    pub fn user_name(&self, name: &CredentialName) -> Option<&str> {
        self.entries.get(name).and_then(|(user, _)| user.as_deref())
    }

    fn check(&self, operation: CredentialOperation) -> Result<(), CredentialError> {
        match self.failure {
            Some((failing, code)) if failing == operation => {
                Err(CredentialError::Platform { operation, code })
            }
            _ => Ok(()),
        }
    }
}

impl CredentialStore for MemoryCredentialStore {
    fn put(
        &mut self,
        name: &CredentialName,
        user_name: Option<&str>,
        secret: &Secret,
    ) -> Result<(), CredentialError> {
        self.check(CredentialOperation::Write)?;
        let copy = Secret::new(secret.expose().to_owned())?;
        self.entries
            .insert(name.clone(), (user_name.map(str::to_owned), copy));
        Ok(())
    }

    fn get(&self, name: &CredentialName) -> Result<Option<Secret>, CredentialError> {
        self.check(CredentialOperation::Read)?;
        self.entries
            .get(name)
            .map(|(_, secret)| Secret::new(secret.expose().to_owned()))
            .transpose()
    }

    fn delete(&mut self, name: &CredentialName) -> Result<bool, CredentialError> {
        self.check(CredentialOperation::Delete)?;
        Ok(self.entries.remove(name).is_some())
    }

    fn list(&self) -> Result<Vec<CredentialName>, CredentialError> {
        self.check(CredentialOperation::List)?;
        Ok(self.entries.keys().cloned().collect())
    }
}

impl fmt::Debug for MemoryCredentialStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map()
            .entries(
                self.entries
                    .iter()
                    .map(|(name, (user, _))| (name.as_str(), user)),
            )
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CredentialProvider;

    fn name(provider: CredentialProvider, id: &str) -> CredentialName {
        CredentialName::new(provider, id).unwrap()
    }

    fn secret(text: &str) -> Secret {
        Secret::new(text.to_owned()).unwrap()
    }

    #[test]
    fn store_update_retrieve_and_delete() {
        let mut store = MemoryCredentialStore::new();
        let github = name(CredentialProvider::GitHub, "github.com");
        assert!(store.get(&github).unwrap().is_none(), "missing is None");
        assert!(
            !store.delete(&github).unwrap(),
            "deleting missing is not an error"
        );

        store
            .put(&github, Some("me"), &secret("ghp_first"))
            .unwrap();
        assert_eq!(store.get(&github).unwrap().unwrap().expose(), "ghp_first");
        store
            .put(&github, Some("me"), &secret("ghp_second"))
            .unwrap();
        assert_eq!(store.get(&github).unwrap().unwrap().expose(), "ghp_second");
        assert_eq!(store.user_name(&github), Some("me"));
        assert_eq!(store.list().unwrap(), std::slice::from_ref(&github));

        assert!(store.delete(&github).unwrap());
        assert!(store.get(&github).unwrap().is_none());
        assert!(store.list().unwrap().is_empty());
    }

    #[test]
    fn providers_and_instances_never_collide() {
        let mut store = MemoryCredentialStore::new();
        let names = [
            name(CredentialProvider::GitHub, "github.com"),
            name(CredentialProvider::GitHub, "github.com-2"),
            name(CredentialProvider::GitLab, "github.com"),
            name(CredentialProvider::GitLab, "scm.example.com"),
            name(CredentialProvider::GitLab, "scm.example.com:8443"),
            name(CredentialProvider::GitLab, "scm.example.com:9443"),
            name(CredentialProvider::Jira, "github.com"),
            name(CredentialProvider::Jira, "demo.atlassian.net"),
        ];
        for (i, name) in names.iter().enumerate() {
            store
                .put(name, None, &secret(&format!("token-{i}")))
                .unwrap();
        }
        for (i, name) in names.iter().enumerate() {
            assert_eq!(
                store.get(name).unwrap().unwrap().expose(),
                format!("token-{i}")
            );
        }
        assert_eq!(store.list().unwrap().len(), names.len());
    }

    #[test]
    fn injected_failures_and_debug_output_carry_no_secret() {
        let mut store = MemoryCredentialStore::new();
        let github = name(CredentialProvider::GitHub, "github.com");
        store
            .put(&github, Some("me"), &secret("ghp_MemoryStoreSecret"))
            .unwrap();
        let debug = format!("{store:?}");
        assert!(debug.contains("WorklogAssistant/github/github.com"));
        assert!(!debug.contains("ghp_MemoryStoreSecret"));

        store.fail(CredentialOperation::Read, 1312);
        let err = store.get(&github).unwrap_err();
        assert_eq!(
            err,
            CredentialError::Platform {
                operation: CredentialOperation::Read,
                code: 1312
            }
        );
        assert!(err.to_string().contains("no logon session"));
        store.clear_failure();
        assert!(store.get(&github).unwrap().is_some());
    }
}
