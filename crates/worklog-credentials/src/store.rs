//! The credential store port.

use std::fmt;

use crate::{CredentialError, CredentialName, Secret};

/// Where connection tokens are kept. Implementations hold credentials of the current
/// user only and never log, print or persist a secret anywhere else.
pub trait CredentialStore: fmt::Debug {
    /// Stores a credential, replacing any existing one with the same name. `user_name`
    /// (the account login) is shown next to it in the Credential Manager; it is not
    /// secret.
    ///
    /// # Errors
    /// [`CredentialError::Platform`] when the store rejects the write.
    fn put(
        &mut self,
        name: &CredentialName,
        user_name: Option<&str>,
        secret: &Secret,
    ) -> Result<(), CredentialError>;

    /// Retrieves a credential; `None` when there is none with this name.
    ///
    /// # Errors
    /// [`CredentialError::Platform`] when the store fails, or
    /// [`CredentialError::InvalidSecret`] when the stored value is unusable.
    fn get(&self, name: &CredentialName) -> Result<Option<Secret>, CredentialError>;

    /// Deletes a credential. Returns `false` when there was none, which is not an error.
    ///
    /// # Errors
    /// [`CredentialError::Platform`] when the store fails.
    fn delete(&mut self, name: &CredentialName) -> Result<bool, CredentialError>;

    /// Names of the credentials in this store, sorted: only this app's, and only those of
    /// the store's own [`crate::CredentialSpace`].
    ///
    /// # Errors
    /// [`CredentialError::Platform`] when the store fails.
    fn list(&self) -> Result<Vec<CredentialName>, CredentialError>;
}
