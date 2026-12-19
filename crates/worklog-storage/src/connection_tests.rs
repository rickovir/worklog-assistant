//! Connection lifecycle with credentials (ADR-0012), against the in-memory credential
//! store: no Windows API involved.

use std::path::Path;

use chrono::{DateTime, TimeZone, Utc};
use worklog_core::StoreError;
use worklog_credentials::{
    CredentialName, CredentialOperation, CredentialProvider, CredentialStore,
    MemoryCredentialStore, Secret,
};
use worklog_evidence::{GitLabInstance, ProviderAccount};

use crate::connection::{OpenMode, StoreOptions};
use crate::evidence::NewEvidenceSource;
use crate::store::SqliteStore;

const GITHUB_TOKEN: &str = "ghp_StorageMustNeverHoldThis_1a2b3c";
const GITLAB_TOKEN: &str = "glpat-StorageMustNeverHoldThis_4d5e6f";
const ROTATED_TOKEN: &str = "ghp_RotatedTokenAlsoNeverStored_7a8b";

fn at(hour: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 8, hour, 0, 0)
        .single()
        .unwrap()
}

fn account(user_id: u64, login: &str) -> ProviderAccount {
    ProviderAccount {
        user_id,
        login: login.to_owned(),
    }
}

fn secret(text: &str) -> Secret {
    Secret::new(text.to_owned()).unwrap()
}

fn github(store: &SqliteStore, login: &str) -> NewEvidenceSource {
    let name = store
        .available_credential_name(CredentialProvider::GitHub, "github.com")
        .unwrap();
    NewEvidenceSource::github(account(42, login), name)
}

fn gitlab(store: &SqliteStore, base_url: &str) -> NewEvidenceSource {
    let instance = GitLabInstance::from_base_url(base_url).unwrap();
    let name = store
        .available_credential_name(CredentialProvider::GitLab, instance.key())
        .unwrap();
    NewEvidenceSource::gitlab(&instance, account(7, "me"), name)
}

#[test]
fn a_connection_keeps_its_token_in_the_credential_store_and_only_the_name_in_the_database() {
    let mut store = SqliteStore::open_in_memory().unwrap();
    let mut credentials = MemoryCredentialStore::new();
    let source = github(&store, "me");
    let id = store
        .add_connection(&mut credentials, &source, &secret(GITHUB_TOKEN), at(8))
        .unwrap();

    let name = CredentialName::parse("WorklogAssistant/github/github.com").unwrap();
    assert_eq!(credentials.list().unwrap(), std::slice::from_ref(&name));
    assert_eq!(credentials.user_name(&name), Some("me"));
    let stored = store.evidence_sources().unwrap();
    assert_eq!(stored[0].credential_name, Some(name));
    assert_eq!(
        store
            .connection_secret(&credentials, id)
            .unwrap()
            .unwrap()
            .expose(),
        GITHUB_TOKEN
    );
}

#[test]
fn github_and_several_gitlab_instances_get_independent_credentials() {
    let mut store = SqliteStore::open_in_memory().unwrap();
    let mut credentials = MemoryCredentialStore::new();
    let connections = [
        (github(&store, "me"), "token-github"),
        (gitlab(&store, "https://scm.example.com"), "token-scm"),
        (
            gitlab(&store, "https://scm.example.com:8443"),
            "token-scm-8443",
        ),
        (gitlab(&store, "https://other.example.org"), "token-other"),
    ];
    let mut ids = Vec::new();
    for (source, token) in &connections {
        ids.push(
            store
                .add_connection(&mut credentials, source, &secret(token), at(8))
                .unwrap(),
        );
    }
    // A second account on github.com gets its own name.
    let second = github(&store, "me-work");
    assert_eq!(
        second.credential_name().unwrap().as_str(),
        "WorklogAssistant/github/github.com-2"
    );
    ids.push(
        store
            .add_connection(&mut credentials, &second, &secret("token-github-2"), at(8))
            .unwrap(),
    );

    let names: Vec<String> = credentials
        .list()
        .unwrap()
        .iter()
        .map(|n| n.as_str().to_owned())
        .collect();
    assert_eq!(
        names,
        [
            "WorklogAssistant/github/github.com",
            "WorklogAssistant/github/github.com-2",
            "WorklogAssistant/gitlab/other.example.org",
            "WorklogAssistant/gitlab/scm.example.com",
            "WorklogAssistant/gitlab/scm.example.com:8443",
        ]
    );
    let expected = [
        "token-github",
        "token-scm",
        "token-scm-8443",
        "token-other",
        "token-github-2",
    ];
    for (id, token) in ids.iter().zip(expected) {
        assert_eq!(
            store
                .connection_secret(&credentials, *id)
                .unwrap()
                .unwrap()
                .expose(),
            token
        );
    }
}

#[test]
fn rotating_a_token_replaces_only_that_connection_s_credential() {
    let mut store = SqliteStore::open_in_memory().unwrap();
    let mut credentials = MemoryCredentialStore::new();
    let first = store
        .add_connection(
            &mut credentials,
            &github(&store, "me"),
            &secret("old"),
            at(8),
        )
        .unwrap();
    let other = gitlab(&store, "https://scm.example.com");
    let second = store
        .add_connection(&mut credentials, &other, &secret("gitlab"), at(8))
        .unwrap();
    store
        .replace_connection_secret(&mut credentials, first, &secret(ROTATED_TOKEN))
        .unwrap();
    let read = |id| {
        store
            .connection_secret(&credentials, id)
            .unwrap()
            .unwrap()
            .expose()
            .to_owned()
    };
    assert_eq!(read(first), ROTATED_TOKEN);
    assert_eq!(read(second), "gitlab");
}

#[test]
fn removing_a_connection_deletes_its_credential_and_nothing_else() {
    let mut store = SqliteStore::open_in_memory().unwrap();
    let mut credentials = MemoryCredentialStore::new();
    let github_id = store
        .add_connection(&mut credentials, &github(&store, "me"), &secret("a"), at(8))
        .unwrap();
    let gitlab_source = gitlab(&store, "https://scm.example.com");
    let gitlab_id = store
        .add_connection(&mut credentials, &gitlab_source, &secret("b"), at(8))
        .unwrap();

    store
        .remove_evidence_source(github_id, &mut credentials)
        .unwrap();
    assert_eq!(credentials.list().unwrap().len(), 1);
    assert!(matches!(
        store.connection_secret(&credentials, github_id),
        Err(StoreError::NotFound { .. })
    ));
    assert_eq!(
        store
            .connection_secret(&credentials, gitlab_id)
            .unwrap()
            .unwrap()
            .expose(),
        "b"
    );
    // The freed name is offered again.
    assert_eq!(
        github(&store, "me").credential_name().unwrap().as_str(),
        "WorklogAssistant/github/github.com"
    );
}

#[test]
fn a_credential_that_cannot_be_deleted_keeps_the_connection() {
    let mut store = SqliteStore::open_in_memory().unwrap();
    let mut credentials = MemoryCredentialStore::new();
    let id = store
        .add_connection(&mut credentials, &github(&store, "me"), &secret("a"), at(8))
        .unwrap();
    credentials.fail(CredentialOperation::Delete, 5);
    let err = store
        .remove_evidence_source(id, &mut credentials)
        .unwrap_err();
    assert!(matches!(err, StoreError::Backend(_)));
    assert_eq!(
        store.evidence_sources().unwrap().len(),
        1,
        "nothing removed"
    );
    credentials.clear_failure();
    assert!(store.connection_secret(&credentials, id).unwrap().is_some());
}

#[test]
fn a_failed_add_leaves_neither_a_row_nor_a_credential() {
    let mut store = SqliteStore::open_in_memory().unwrap();
    let mut credentials = MemoryCredentialStore::new();

    // The credential store refuses the token: no row.
    credentials.fail(CredentialOperation::Write, 1312);
    let source = github(&store, "me");
    assert!(
        store
            .add_connection(&mut credentials, &source, &secret("a"), at(8))
            .is_err()
    );
    assert!(store.evidence_sources().unwrap().is_empty());
    credentials.clear_failure();

    // The row is refused after the token was written: the token is deleted again.
    let name = store
        .available_credential_name(CredentialProvider::GitHub, "github.com")
        .unwrap();
    let unstorable = NewEvidenceSource::github(account(u64::MAX, "me"), name);
    assert!(
        store
            .add_connection(&mut credentials, &unstorable, &secret("a"), at(8))
            .is_err()
    );
    assert!(store.evidence_sources().unwrap().is_empty());
    assert!(credentials.list().unwrap().is_empty());
}

#[test]
fn a_name_in_use_is_refused_without_touching_the_existing_credential() {
    let mut store = SqliteStore::open_in_memory().unwrap();
    let mut credentials = MemoryCredentialStore::new();
    let source = github(&store, "me");
    let id = store
        .add_connection(&mut credentials, &source, &secret("original"), at(8))
        .unwrap();
    let err = store
        .add_connection(&mut credentials, &source, &secret("intruder"), at(9))
        .unwrap_err();
    assert!(matches!(err, StoreError::InvalidData(_)));
    assert_eq!(
        store
            .connection_secret(&credentials, id)
            .unwrap()
            .unwrap()
            .expose(),
        "original"
    );
    // Local Git takes no credential.
    let local = store
        .add_evidence_source(&NewEvidenceSource::local_git(), at(8))
        .unwrap();
    assert!(
        store
            .connection_secret(&credentials, local)
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .add_connection(
                &mut credentials,
                &NewEvidenceSource::local_git(),
                &secret("x"),
                at(8)
            )
            .is_err()
    );
}

#[test]
fn orphaned_credentials_are_found() {
    let mut store = SqliteStore::open_in_memory().unwrap();
    let mut credentials = MemoryCredentialStore::new();
    store
        .add_connection(&mut credentials, &github(&store, "me"), &secret("a"), at(8))
        .unwrap();
    let orphan = CredentialName::new(CredentialProvider::GitLab, "gone.example.com").unwrap();
    credentials.put(&orphan, None, &secret("stale")).unwrap();
    // A Jira token is never an evidence source's, so it is not reported for deletion.
    let jira = CredentialName::new(CredentialProvider::Jira, "demo.atlassian.net").unwrap();
    credentials.put(&jira, None, &secret("jira")).unwrap();
    assert_eq!(store.orphaned_credentials(&credentials).unwrap(), [orphan]);
}

/// Every byte of the database file and its WAL.
fn file_bytes(db: &Path) -> Vec<u8> {
    let mut bytes = std::fs::read(db).unwrap();
    for suffix in ["-wal", "-shm"] {
        let side = db.with_file_name(format!("worklog.db{suffix}"));
        if side.exists() {
            bytes.extend(std::fs::read(side).unwrap());
        }
    }
    bytes
}

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle.as_bytes())
}

#[test]
fn tokens_never_reach_sqlite_exports_or_diagnostics() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("worklog.db");
    let mut credentials = MemoryCredentialStore::new();
    let mut diagnostics = String::new();
    {
        let mut store =
            SqliteStore::open(&db, OpenMode::ReadWriteMigrate, StoreOptions::default()).unwrap();
        let source = github(&store, "me");
        let id = store
            .add_connection(&mut credentials, &source, &secret(GITHUB_TOKEN), at(8))
            .unwrap();
        let other = gitlab(&store, "https://scm.example.com:8443");
        store
            .add_connection(&mut credentials, &other, &secret(GITLAB_TOKEN), at(8))
            .unwrap();
        store
            .replace_connection_secret(&mut credentials, id, &secret(ROTATED_TOKEN))
            .unwrap();
        let read = store.connection_secret(&credentials, id).unwrap();
        diagnostics.push_str(&format!(
            "{read:?} {source:?} {other:?} {:?} {credentials:?} {store:?}",
            store.evidence_sources().unwrap()
        ));
        // A failure path, too.
        credentials.fail(CredentialOperation::Read, 1312);
        let err = store.connection_secret(&credentials, id).unwrap_err();
        diagnostics.push_str(&format!("{err} {err:?}"));
        credentials.clear_failure();

        // While open: the database file plus WAL.
        let bytes = file_bytes(&db);
        for token in [GITHUB_TOKEN, GITLAB_TOKEN, ROTATED_TOKEN] {
            assert!(!contains(&bytes, token), "token in the open database files");
        }
        // Every text cell of every table.
        let tables: Vec<String> = store
            .conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        for table in tables {
            let mut stmt = store
                .conn
                .prepare(&format!("SELECT * FROM {table}"))
                .unwrap();
            let columns = stmt.column_count();
            let cells: Vec<String> = stmt
                .query_map([], |row| {
                    Ok((0..columns)
                        .map(|i| format!("{:?}", row.get::<_, rusqlite::types::Value>(i)))
                        .collect::<Vec<_>>()
                        .join("|"))
                })
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            for cell in cells {
                for token in [GITHUB_TOKEN, GITLAB_TOKEN, ROTATED_TOKEN] {
                    assert!(!cell.contains(token), "token in table {table}");
                }
            }
        }
        // The export reads only a snapshot of tracking data.
        let snapshot = store.export_snapshot(at(0), at(23)).unwrap();
        diagnostics.push_str(&format!("{snapshot:?}"));
    }
    // Closed (WAL checkpointed into the file).
    let bytes = file_bytes(&db);
    for token in [GITHUB_TOKEN, GITLAB_TOKEN, ROTATED_TOKEN] {
        assert!(!contains(&bytes, token), "token in the database file");
        assert!(!diagnostics.contains(token), "token in diagnostics");
    }
    assert!(contains(&bytes, "WorklogAssistant/github/github.com"));
    assert!(diagnostics.contains("Secret(<redacted>)"));
}

/// Stage 4 follow-up: the credential is deleted first, so a database failure after it
/// leaves a connection whose token is gone. The connection must stay listed (nothing
/// half-removed), report no token, and a second removal must finish the job. The
/// provider-connection stage must offer exactly this recovery (ADR-0012).
#[test]
fn a_database_failure_after_the_credential_was_deleted_leaves_a_retryable_connection() {
    let mut store = SqliteStore::open_in_memory().unwrap();
    let mut credentials = MemoryCredentialStore::new();
    let id = store
        .add_connection(&mut credentials, &github(&store, "me"), &secret("a"), at(8))
        .unwrap();
    store
        .conn
        .execute_batch(
            "CREATE TEMP TRIGGER refuse_source_delete BEFORE DELETE ON evidence_sources
             BEGIN SELECT RAISE(ABORT, 'simulated database failure'); END;",
        )
        .unwrap();

    let err = store
        .remove_evidence_source(id, &mut credentials)
        .unwrap_err();
    assert!(matches!(err, StoreError::Backend(_)), "{err:?}");
    assert!(
        credentials.list().unwrap().is_empty(),
        "the credential was already deleted"
    );
    let sources = store.evidence_sources().unwrap();
    assert_eq!(sources.len(), 1, "the connection row is still there");
    assert!(sources[0].credential_name.is_some());
    assert!(
        store.connection_secret(&credentials, id).unwrap().is_none(),
        "the connection reports a missing token instead of failing"
    );
    assert!(store.orphaned_credentials(&credentials).unwrap().is_empty());

    // Recovery: retrying the removal once the database works again completes it; the
    // missing credential is not an error.
    store
        .conn
        .execute_batch("DROP TRIGGER refuse_source_delete;")
        .unwrap();
    store.remove_evidence_source(id, &mut credentials).unwrap();
    assert!(store.evidence_sources().unwrap().is_empty());
}

#[test]
fn a_credential_deleted_outside_the_app_does_not_block_removal() {
    let mut store = SqliteStore::open_in_memory().unwrap();
    let mut credentials = MemoryCredentialStore::new();
    let id = store
        .add_connection(&mut credentials, &github(&store, "me"), &secret("a"), at(8))
        .unwrap();
    let name = credentials.list().unwrap().remove(0);
    assert!(credentials.delete(&name).unwrap());
    assert!(store.connection_secret(&credentials, id).unwrap().is_none());
    store.remove_evidence_source(id, &mut credentials).unwrap();
    assert!(store.evidence_sources().unwrap().is_empty());
}
