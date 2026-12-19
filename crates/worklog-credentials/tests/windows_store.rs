//! The real Windows Credential Manager of the user running the tests.
//!
//! Every test uses names unique to this process (`WorklogAssistant/<provider>/it-<pid>-…`)
//! and deletes them even when it fails, so the user's own credentials are never touched.
#![cfg(windows)]
#![expect(clippy::unwrap_used, reason = "test helpers fail loudly")]

use worklog_credentials::{
    CredentialName, CredentialProvider, CredentialStore, Secret, WindowsCredentialStore,
};

/// Deletes its credentials on drop, also when an assertion fails.
struct Cleanup(Vec<CredentialName>);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let mut store = WindowsCredentialStore::new();
        for name in &self.0 {
            let _ = store.delete(name);
        }
    }
}

fn unique(provider: CredentialProvider, label: &str) -> CredentialName {
    CredentialName::new(provider, &format!("it-{}-{label}", std::process::id())).unwrap()
}

fn secret(text: &str) -> Secret {
    Secret::new(text.to_owned()).unwrap()
}

#[test]
fn store_and_retrieve_a_credential() {
    let name = unique(CredentialProvider::GitHub, "store");
    let _cleanup = Cleanup(vec![name.clone()]);
    let mut store = WindowsCredentialStore::new();
    store
        .put(&name, Some("me"), &secret("ghp_IntegrationStore0001"))
        .unwrap();
    let read = store.get(&name).unwrap().unwrap();
    assert_eq!(read.expose(), "ghp_IntegrationStore0001");
    assert!(store.list().unwrap().contains(&name));
}

#[test]
fn update_an_existing_credential() {
    let name = unique(CredentialProvider::GitLab, "update.example.com");
    let _cleanup = Cleanup(vec![name.clone()]);
    let mut store = WindowsCredentialStore::new();
    store.put(&name, None, &secret("glpat-First")).unwrap();
    store
        .put(&name, Some("me"), &secret("glpat-Second-Longer"))
        .unwrap();
    assert_eq!(
        store.get(&name).unwrap().unwrap().expose(),
        "glpat-Second-Longer"
    );
    let matching = store
        .list()
        .unwrap()
        .into_iter()
        .filter(|listed| listed == &name)
        .count();
    assert_eq!(matching, 1, "updated in place, not duplicated");
}

#[test]
fn delete_a_credential() {
    let name = unique(CredentialProvider::GitHub, "delete");
    let _cleanup = Cleanup(vec![name.clone()]);
    let mut store = WindowsCredentialStore::new();
    store.put(&name, None, &secret("ghp_ToDelete")).unwrap();
    assert!(store.delete(&name).unwrap());
    assert!(store.get(&name).unwrap().is_none());
    assert!(!store.delete(&name).unwrap(), "second delete finds nothing");
    assert!(!store.list().unwrap().contains(&name));
}

#[test]
fn retrieve_a_missing_credential() {
    let name = unique(CredentialProvider::GitLab, "never-stored.example.com");
    let store = WindowsCredentialStore::new();
    assert!(store.get(&name).unwrap().is_none());
}

#[test]
fn providers_and_gitlab_instances_never_collide() {
    let names = vec![
        unique(CredentialProvider::GitHub, "multi"),
        unique(CredentialProvider::GitHub, "multi-2"),
        unique(CredentialProvider::GitLab, "multi"),
        unique(CredentialProvider::GitLab, "multi.example.com"),
        unique(CredentialProvider::GitLab, "multi.example.com:8443"),
        unique(CredentialProvider::GitLab, "multi.example.com:9443"),
        unique(CredentialProvider::Jira, "multi.atlassian.net"),
    ];
    let _cleanup = Cleanup(names.clone());
    let mut store = WindowsCredentialStore::new();
    for (i, name) in names.iter().enumerate() {
        store
            .put(name, None, &secret(&format!("token-{i}-of-multi")))
            .unwrap();
    }
    for (i, name) in names.iter().enumerate() {
        assert_eq!(
            store.get(name).unwrap().unwrap().expose(),
            format!("token-{i}-of-multi")
        );
    }
    let listed = store.list().unwrap();
    assert!(names.iter().all(|name| listed.contains(name)));
}
