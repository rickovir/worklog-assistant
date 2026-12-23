//! [`WindowsCredentialStore`]: the Windows Credential Manager through Win32
//! (`CredWriteW`, `CredReadW`, `CredDeleteW`, `CredEnumerateW`, `CredFree`).
//!
//! - Generic credentials (`CRED_TYPE_GENERIC`) with `CRED_PERSIST_LOCAL_MACHINE`: visible
//!   only to the current Windows user, kept across logons on this computer, not roamed
//!   to other computers (`CRED_PERSIST_ENTERPRISE` would roam).
//! - The secret is passed to `CredWriteW` straight from the [`Secret`]'s own buffer, with
//!   no intermediate copy. On read, the blob Windows returns is copied once into a
//!   [`Secret`], then zeroed before `CredFree`.
//! - Logs name the credential and the operation, never the secret.

use std::ffi::c_void;
use std::fmt;
use std::ptr;

use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, GetLastError};
use windows_sys::Win32::Security::Credentials::{
    CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredEnumerateW,
    CredFree, CredReadW, CredWriteW,
};
use zeroize::Zeroize;

use crate::{
    CredentialError, CredentialName, CredentialOperation, CredentialSpace, CredentialStore, Secret,
};

const COMMENT: &str = "Worklog Assistant connection token";

/// The current user's Windows Credential Manager, limited to one [`CredentialSpace`].
pub struct WindowsCredentialStore {
    space: CredentialSpace,
}

impl WindowsCredentialStore {
    /// The tokens of `space`, of the user running this process. There is no default: the
    /// caller says whose tokens it means.
    #[must_use]
    pub const fn new(space: CredentialSpace) -> Self {
        Self { space }
    }

    /// The entry that holds `name`, NUL-terminated.
    fn target(&self, name: &CredentialName) -> Vec<u16> {
        wide(&self.space.target(name))
    }
}

impl fmt::Debug for WindowsCredentialStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "WindowsCredentialStore({:?})", self.space)
    }
}

/// NUL-terminated UTF-16.
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn last_error(operation: CredentialOperation) -> CredentialError {
    // SAFETY: GetLastError only reads the calling thread's last-error value.
    let code = unsafe { GetLastError() };
    CredentialError::Platform { operation, code }
}

/// Writes a generic credential. Separate from the trait method so tests can reach the
/// Win32 error paths with inputs the public API refuses.
pub(crate) fn write_blob(
    target: &[u16],
    user_name: Option<&[u16]>,
    blob: &[u8],
) -> Result<(), CredentialError> {
    debug_assert_eq!(target.last(), Some(&0), "target must be NUL-terminated");
    let mut comment = wide(COMMENT);
    let size = u32::try_from(blob.len()).map_err(|_| CredentialError::InvalidSecret {
        reason: "longer than 2560 bytes",
    })?;
    let credential = CREDENTIALW {
        Flags: 0,
        Type: CRED_TYPE_GENERIC,
        // CredWriteW reads through these pointers and never writes to them.
        TargetName: target.as_ptr().cast_mut(),
        Comment: comment.as_mut_ptr(),
        LastWritten: Default::default(),
        CredentialBlobSize: size,
        CredentialBlob: if blob.is_empty() {
            ptr::null_mut()
        } else {
            blob.as_ptr().cast_mut()
        },
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        AttributeCount: 0,
        Attributes: ptr::null_mut(),
        TargetAlias: ptr::null_mut(),
        UserName: user_name.map_or(ptr::null_mut(), |name| name.as_ptr().cast_mut()),
    };
    // SAFETY: `credential` and every buffer it points to (target, comment, user name,
    // blob) are alive and unchanged for the whole call; the strings are NUL-terminated;
    // the blob pointer is valid for `CredentialBlobSize` bytes; CredWriteW copies what it
    // needs and keeps no pointer after returning.
    let ok = unsafe { CredWriteW(&credential, 0) };
    if ok == 0 {
        Err(last_error(CredentialOperation::Write))
    } else {
        Ok(())
    }
}

/// A buffer returned by `CredReadW` (one credential) or `CredEnumerateW` (an array of
/// pointers to credentials). On drop, every secret blob in it is zeroed and the buffer is
/// released with `CredFree`.
struct CredBuffer {
    buffer: *mut c_void,
    credentials: Vec<*mut CREDENTIALW>,
}

impl CredBuffer {
    fn credential(&self, index: usize) -> &CREDENTIALW {
        // SAFETY: every pointer in `credentials` came from the Credential Manager for this
        // buffer, is non-null, and stays valid until `CredFree` in `drop`, which cannot
        // run while `&self` is borrowed.
        unsafe { &*self.credentials[index] }
    }
}

impl Drop for CredBuffer {
    fn drop(&mut self) {
        for &credential in &self.credentials {
            // SAFETY: as in `credential`; the buffer is still allocated here and it is
            // writable memory owned by this process until `CredFree`.
            let credential = unsafe { &*credential };
            let size = credential.CredentialBlobSize as usize;
            if !credential.CredentialBlob.is_null() && size > 0 {
                // SAFETY: the blob pointer is valid for `CredentialBlobSize` bytes inside
                // the buffer being freed below, and nothing else references it.
                unsafe { std::slice::from_raw_parts_mut(credential.CredentialBlob, size) }
                    .zeroize();
            }
        }
        // SAFETY: `buffer` was returned by CredReadW or CredEnumerateW and is freed once.
        unsafe { CredFree(self.buffer) };
    }
}

impl CredentialStore for WindowsCredentialStore {
    fn put(
        &mut self,
        name: &CredentialName,
        user_name: Option<&str>,
        secret: &Secret,
    ) -> Result<(), CredentialError> {
        let user_name = user_name.map(wide);
        let result = write_blob(
            &self.target(name),
            user_name.as_deref(),
            secret.expose().as_bytes(),
        );
        match &result {
            Ok(()) => tracing::debug!(credential = %name, "stored credential"),
            Err(err) => {
                tracing::warn!(credential = %name, error = %err, "could not store credential")
            }
        }
        result
    }

    fn get(&self, name: &CredentialName) -> Result<Option<Secret>, CredentialError> {
        let target = self.target(name);
        let mut credential: *mut CREDENTIALW = ptr::null_mut();
        // SAFETY: `target` is NUL-terminated and alive for the call; `credential` is a
        // valid out-pointer. On success Windows allocates the result, freed by CredBuffer.
        let ok = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut credential) };
        if ok == 0 {
            let err = last_error(CredentialOperation::Read);
            if err
                == (CredentialError::Platform {
                    operation: CredentialOperation::Read,
                    code: ERROR_NOT_FOUND,
                })
            {
                return Ok(None);
            }
            tracing::warn!(credential = %name, error = %err, "could not read credential");
            return Err(err);
        }
        let buffer = CredBuffer {
            buffer: credential.cast(),
            credentials: vec![credential],
        };
        let stored = buffer.credential(0);
        let size = stored.CredentialBlobSize as usize;
        let bytes = if stored.CredentialBlob.is_null() || size == 0 {
            Vec::new()
        } else {
            // SAFETY: the blob is valid for `CredentialBlobSize` bytes while `buffer` lives.
            unsafe { std::slice::from_raw_parts(stored.CredentialBlob, size) }.to_vec()
        };
        drop(buffer);
        tracing::debug!(credential = %name, "read credential");
        Secret::from_bytes(bytes).map(Some)
    }

    fn delete(&mut self, name: &CredentialName) -> Result<bool, CredentialError> {
        let target = self.target(name);
        // SAFETY: `target` is NUL-terminated and alive for the call.
        let ok = unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) };
        if ok != 0 {
            tracing::debug!(credential = %name, "deleted credential");
            return Ok(true);
        }
        let err = last_error(CredentialOperation::Delete);
        if err
            == (CredentialError::Platform {
                operation: CredentialOperation::Delete,
                code: ERROR_NOT_FOUND,
            })
        {
            return Ok(false);
        }
        tracing::warn!(credential = %name, error = %err, "could not delete credential");
        Err(err)
    }

    fn list(&self) -> Result<Vec<CredentialName>, CredentialError> {
        let filter = wide(&format!("{}*", self.space.prefix()));
        let mut count: u32 = 0;
        let mut array: *mut *mut CREDENTIALW = ptr::null_mut();
        // SAFETY: `filter` is NUL-terminated and alive for the call; `count` and `array`
        // are valid out-pointers. On success Windows allocates one buffer, freed by
        // CredBuffer.
        let ok = unsafe { CredEnumerateW(filter.as_ptr(), 0, &mut count, &mut array) };
        if ok == 0 {
            let err = last_error(CredentialOperation::List);
            if err
                == (CredentialError::Platform {
                    operation: CredentialOperation::List,
                    code: ERROR_NOT_FOUND,
                })
            {
                return Ok(Vec::new());
            }
            return Err(err);
        }
        let credentials = (0..count as usize)
            // SAFETY: `array` holds `count` credential pointers inside the same buffer.
            .map(|i| unsafe { *array.add(i) })
            .filter(|credential| !credential.is_null())
            .collect();
        let buffer = CredBuffer {
            buffer: array.cast(),
            credentials,
        };
        let mut names = Vec::new();
        for index in 0..buffer.credentials.len() {
            let credential = buffer.credential(index);
            if credential.Type != CRED_TYPE_GENERIC || credential.TargetName.is_null() {
                continue;
            }
            // SAFETY: TargetName is a NUL-terminated UTF-16 string inside the buffer.
            let target = unsafe {
                let mut len = 0;
                while *credential.TargetName.add(len) != 0 {
                    len += 1;
                }
                std::slice::from_raw_parts(credential.TargetName, len)
            };
            // Anything that is not exactly this space's format is ignored, never touched.
            if let Ok(target) = String::from_utf16(target)
                && let Some(name) = self.space.name(&target)
            {
                names.push(name);
            }
        }
        drop(buffer);
        names.sort();
        Ok(names)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CredentialProvider;

    const TOKEN: &str = "ghp_Win32ErrorPathSecret";
    /// Tests stay away from the installed app's tokens.
    const SPACE: CredentialSpace = CredentialSpace::Development;

    fn unique(provider: CredentialProvider, label: &str) -> CredentialName {
        CredentialName::new(provider, &format!("unit-{label}-{}", std::process::id())).unwrap()
    }

    fn platform_code(err: &CredentialError, operation: CredentialOperation) -> u32 {
        match *err {
            CredentialError::Platform {
                operation: op,
                code,
            } if op == operation => code,
            ref other => panic!("expected a {operation} platform error, got {other:?}"),
        }
    }

    #[test]
    fn an_oversized_blob_is_a_platform_error_without_the_secret() {
        let name = SPACE.target(&unique(CredentialProvider::GitHub, "oversized"));
        let blob = TOKEN.repeat(200); // far beyond CRED_MAX_CREDENTIAL_BLOB_SIZE
        let err = write_blob(&wide(&name), None, blob.as_bytes()).unwrap_err();
        let code = platform_code(&err, CredentialOperation::Write);
        assert_ne!(code, 0);
        let shown = format!("{err} {err:?}");
        assert!(!shown.contains(TOKEN), "{shown}");
        assert!(shown.contains(&code.to_string()));
    }

    #[test]
    fn an_empty_target_is_a_platform_error() {
        let err = write_blob(&wide(""), None, TOKEN.as_bytes()).unwrap_err();
        assert_eq!(platform_code(&err, CredentialOperation::Write), 87);
        assert!(err.to_string().contains("invalid parameter"));
    }

    #[test]
    fn an_over_long_target_is_a_platform_error() {
        let name = format!("{}github/{}", SPACE.prefix(), "x".repeat(40_000));
        let err = write_blob(&wide(&name), None, TOKEN.as_bytes()).unwrap_err();
        assert_ne!(platform_code(&err, CredentialOperation::Write), 0);
    }

    /// Reads the raw credential back to check how it was stored.
    fn raw_properties(name: &str) -> (u32, u32, Option<String>, Option<String>) {
        let target = wide(name);
        let mut credential: *mut CREDENTIALW = ptr::null_mut();
        // SAFETY: as in `get`.
        let ok = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut credential) };
        assert_ne!(ok, 0, "credential exists");
        let buffer = CredBuffer {
            buffer: credential.cast(),
            credentials: vec![credential],
        };
        let stored = buffer.credential(0);
        let text = |pointer: *mut u16| {
            (!pointer.is_null()).then(|| {
                // SAFETY: a NUL-terminated UTF-16 string inside the live buffer.
                let slice = unsafe {
                    let mut len = 0;
                    while *pointer.add(len) != 0 {
                        len += 1;
                    }
                    std::slice::from_raw_parts(pointer, len)
                };
                String::from_utf16(slice).unwrap()
            })
        };
        (
            stored.Type,
            stored.Persist,
            text(stored.UserName),
            text(stored.Comment),
        )
    }

    fn raw_delete(name: &str) {
        let target = wide(name);
        // SAFETY: `target` is NUL-terminated and alive for the call.
        unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) };
    }

    #[test]
    fn credentials_are_generic_per_user_and_not_roaming() {
        let mut store = WindowsCredentialStore::new(SPACE);
        let name = unique(CredentialProvider::GitHub, "props");
        store
            .put(
                &name,
                Some("octo-user"),
                &Secret::new(TOKEN.to_owned()).unwrap(),
            )
            .unwrap();
        let properties = raw_properties(&SPACE.target(&name));
        store.delete(&name).unwrap();
        assert_eq!(
            properties,
            (
                CRED_TYPE_GENERIC,
                CRED_PERSIST_LOCAL_MACHINE,
                Some("octo-user".to_owned()),
                Some(COMMENT.to_owned())
            )
        );
    }

    #[test]
    fn other_applications_credentials_are_never_listed() {
        // A credential outside this app's format, even one that shares the prefix.
        let foreign = format!("{}unit-foreign-{}", SPACE.prefix(), std::process::id());
        write_blob(&wide(&foreign), None, b"foreign").unwrap();
        let listed = WindowsCredentialStore::new(SPACE).list();
        raw_delete(&foreign);
        let listed = listed.unwrap();
        assert!(listed.iter().all(|name| SPACE.target(name) != foreign));
    }

    #[test]
    fn missing_credentials_are_not_errors() {
        let mut store = WindowsCredentialStore::new(SPACE);
        let name = unique(CredentialProvider::GitLab, "missing");
        assert!(store.get(&name).unwrap().is_none());
        assert!(!store.delete(&name).unwrap());
    }
}
