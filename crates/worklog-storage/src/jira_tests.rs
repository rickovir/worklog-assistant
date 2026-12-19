//! The Jira connection and its token (ADR-0022), against the in-memory credential store.

use chrono::{DateTime, TimeZone, Utc};
use worklog_core::StoreError;
use worklog_credentials::{
    CredentialName, CredentialOperation, CredentialProvider, CredentialStore,
    MemoryCredentialStore, Secret,
};

use crate::jira::{
    JiraAuthKind, JiraConnection, JiraConnectionError, JiraConnectionId, JiraToken,
    NewJiraConnection,
};
use crate::store::SqliteStore;

const SITE: &str = "demo.atlassian.net";
const EMAIL: &str = "me@corp.example";
const CLOUD_ID: &str = "11223344-a1b2-3b33-c444-def123456789";
const TOKEN: &str = "ATATT_StorageMustNeverHoldThis_1a2b";
const ROTATED: &str = "ATATT_RotatedTokenAlsoNeverStored_3c4d";
const ACCOUNT: &str = "5b10a2844c20165700ede21g";
const QUERY: &str = "assignee = currentUser()";

fn at() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 19, 8, 0, 0).unwrap()
}

fn secret(text: &str) -> Secret {
    Secret::new(text.to_owned()).unwrap()
}

fn scoped(secret: &Secret) -> JiraToken<'_> {
    JiraToken {
        secret,
        auth_kind: JiraAuthKind::Scoped,
        cloud_id: Some(CLOUD_ID),
        account_id: ACCOUNT,
        account_name: "Mia",
    }
}

fn add_site(
    store: &mut SqliteStore,
    credentials: &mut MemoryCredentialStore,
    site: &str,
    token: &str,
) -> Result<JiraConnectionId, JiraConnectionError> {
    let secret = secret(token);
    let new = NewJiraConnection {
        site,
        email: EMAIL,
        jql: QUERY,
        token: scoped(&secret),
    };
    store.add_jira_connection(credentials, &new, at())
}

fn connected() -> (SqliteStore, MemoryCredentialStore, JiraConnectionId) {
    let mut store = SqliteStore::open_in_memory().unwrap();
    let mut credentials = MemoryCredentialStore::new();
    let id = add_site(&mut store, &mut credentials, SITE, TOKEN).unwrap();
    (store, credentials, id)
}

fn connection(store: &SqliteStore) -> JiraConnection {
    store.jira_connection().unwrap().unwrap()
}

/// The stored token as text.
fn token(store: &SqliteStore, credentials: &MemoryCredentialStore) -> Option<String> {
    store
        .jira_token(credentials, &connection(store))
        .unwrap()
        .map(|secret| secret.expose().to_owned())
}

/// Makes the database refuse `operation` on the connection row.
fn refuse(store: &SqliteStore, operation: &str) {
    store
        .conn
        .execute_batch(&format!(
            "CREATE TEMP TRIGGER refuse BEFORE {operation} ON main.jira_connections
             BEGIN SELECT RAISE(ABORT, 'simulated database failure'); END;"
        ))
        .unwrap();
}

/// Makes the commit itself fail, after everything in the transaction succeeded: a
/// deferred foreign key is checked only then.
fn refuse_commit_after(store: &SqliteStore, operation: &str) {
    store
        .conn
        .execute_batch(&format!(
            "CREATE TABLE commit_parent (id INTEGER PRIMARY KEY);
             CREATE TABLE commit_child (parent INTEGER REFERENCES commit_parent (id)
                 DEFERRABLE INITIALLY DEFERRED);
             CREATE TRIGGER refuse_commit AFTER {operation} ON jira_connections
             BEGIN INSERT INTO commit_child VALUES (1); END;"
        ))
        .unwrap();
}

fn is_backend(err: &JiraConnectionError) -> bool {
    matches!(err, JiraConnectionError::Store(StoreError::Backend(_)))
}

#[test]
fn a_connection_keeps_its_token_only_in_the_credential_store() {
    let (store, credentials, id) = connected();
    let name = CredentialName::parse("WorklogAssistant/jira/demo.atlassian.net").unwrap();
    assert_eq!(credentials.list().unwrap(), std::slice::from_ref(&name));
    assert_eq!(credentials.user_name(&name), Some(EMAIL));
    let stored = connection(&store);
    assert_eq!(
        stored,
        JiraConnection {
            id,
            site: SITE.to_owned(),
            cloud_id: Some(CLOUD_ID.to_owned()),
            auth_kind: JiraAuthKind::Scoped,
            account_id: ACCOUNT.to_owned(),
            account_name: "Mia".to_owned(),
            email: EMAIL.to_owned(),
            credential_name: name,
            jql: QUERY.to_owned(),
            created_at: at(),
        }
    );
    assert_eq!(token(&store, &credentials).as_deref(), Some(TOKEN));

    let secret = secret(TOKEN);
    let new = NewJiraConnection {
        site: SITE,
        email: EMAIL,
        jql: QUERY,
        token: scoped(&secret),
    };
    let debug = format!("{stored:?} {new:?} {:?}", new.token);
    assert!(debug.contains(SITE));
    for hidden in [TOKEN, EMAIL] {
        assert!(!debug.contains(hidden), "{debug}");
    }
}

#[test]
fn the_token_is_in_no_database_file() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("worklog.db");
    let mut credentials = MemoryCredentialStore::new();
    let mut store = SqliteStore::open(
        &db,
        crate::OpenMode::ReadWriteMigrate,
        crate::StoreOptions::default(),
    )
    .unwrap();
    let id = add_site(&mut store, &mut credentials, SITE, TOKEN).unwrap();
    let rotated = secret(ROTATED);
    store
        .replace_jira_token(&mut credentials, id, &scoped(&rotated))
        .unwrap();
    for entry in std::fs::read_dir(dir.path()).unwrap() {
        let bytes = std::fs::read(entry.unwrap().path()).unwrap_or_default();
        for token in [TOKEN, ROTATED] {
            assert!(!bytes.windows(token.len()).any(|w| w == token.as_bytes()));
        }
    }
}

#[test]
fn a_second_connection_is_refused_and_the_first_token_stays() {
    let (mut store, mut credentials, _) = connected();
    for site in [SITE, "other.atlassian.net"] {
        let err = add_site(&mut store, &mut credentials, site, ROTATED).unwrap_err();
        assert!(matches!(err, JiraConnectionError::AlreadyConnected));
    }
    assert_eq!(credentials.list().unwrap().len(), 1);
    assert_eq!(token(&store, &credentials).as_deref(), Some(TOKEN));
}

#[test]
fn a_failed_add_leaves_neither_a_row_nor_a_token() {
    // The credential store refuses the token.
    let mut store = SqliteStore::open_in_memory().unwrap();
    let mut credentials = MemoryCredentialStore::new();
    credentials.fail(CredentialOperation::Write, 1312);
    let err = add_site(&mut store, &mut credentials, SITE, TOKEN).unwrap_err();
    assert!(is_backend(&err), "{err:?}");
    assert_eq!(store.jira_connection().unwrap(), None);

    // The database refuses the row, or the commit, after the token was written.
    for refuse in [refuse, refuse_commit_after] {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let mut credentials = MemoryCredentialStore::new();
        refuse(&store, "INSERT");
        let err = add_site(&mut store, &mut credentials, SITE, TOKEN).unwrap_err();
        assert!(is_backend(&err), "{err:?}");
        assert_eq!(store.jira_connection().unwrap(), None);
        assert!(credentials.list().unwrap().is_empty(), "token deleted");
    }
}

#[test]
fn replacing_a_token_can_change_its_kind() {
    let (mut store, mut credentials, id) = connected();
    let rotated = secret(ROTATED);
    let classic = JiraToken {
        auth_kind: JiraAuthKind::Classic,
        cloud_id: None,
        account_name: "Mia Renamed",
        ..scoped(&rotated)
    };
    store
        .replace_jira_token(&mut credentials, id, &classic)
        .unwrap();
    let stored = connection(&store);
    assert_eq!(stored.auth_kind, JiraAuthKind::Classic);
    assert_eq!(stored.account_name, "Mia Renamed");
    assert_eq!(
        stored.cloud_id.as_deref(),
        Some(CLOUD_ID),
        "kept once known"
    );
    assert_eq!(stored.jql, QUERY);
    assert_eq!(token(&store, &credentials).as_deref(), Some(ROTATED));
}

#[test]
fn a_token_of_another_account_is_refused() {
    let (mut store, mut credentials, id) = connected();
    let before = connection(&store);
    let rotated = secret(ROTATED);
    let other = JiraToken {
        account_id: "someone-else",
        ..scoped(&rotated)
    };
    let err = store
        .replace_jira_token(&mut credentials, id, &other)
        .unwrap_err();
    assert!(matches!(err, JiraConnectionError::OtherAccount));
    assert_eq!(connection(&store), before);
    assert_eq!(token(&store, &credentials).as_deref(), Some(TOKEN));
}

#[test]
fn a_failed_replacement_keeps_the_earlier_token_and_its_details() {
    let rotated = secret(ROTATED);
    let classic = JiraToken {
        auth_kind: JiraAuthKind::Classic,
        ..scoped(&rotated)
    };
    // The database refuses the row or the commit.
    for refuse in [refuse, refuse_commit_after] {
        let (mut store, mut credentials, id) = connected();
        let before = connection(&store);
        refuse(&store, "UPDATE");
        let err = store
            .replace_jira_token(&mut credentials, id, &classic)
            .unwrap_err();
        assert!(is_backend(&err), "{err:?}");
        assert_eq!(connection(&store), before);
        assert_eq!(token(&store, &credentials).as_deref(), Some(TOKEN));
        assert_eq!(
            credentials.user_name(&before.credential_name),
            Some(EMAIL),
            "the user name is put back too"
        );
    }
    // The credential store refuses the new token.
    let (mut store, mut credentials, id) = connected();
    let before = connection(&store);
    credentials.fail(CredentialOperation::Write, 1312);
    let err = store
        .replace_jira_token(&mut credentials, id, &classic)
        .unwrap_err();
    assert!(is_backend(&err), "{err:?}");
    credentials.clear_failure();
    assert_eq!(connection(&store), before);
    assert_eq!(token(&store, &credentials).as_deref(), Some(TOKEN));
}

#[test]
fn a_token_that_is_missing_can_be_entered_again() {
    let (mut store, mut credentials, id) = connected();
    let name = connection(&store).credential_name;
    assert!(credentials.delete(&name).unwrap());
    assert_eq!(token(&store, &credentials), None);
    let rotated = secret(ROTATED);
    store
        .replace_jira_token(&mut credentials, id, &scoped(&rotated))
        .unwrap();
    assert_eq!(token(&store, &credentials).as_deref(), Some(ROTATED));
}

#[test]
fn the_query_can_be_changed() {
    let (mut store, _, id) = connected();
    store.set_jira_query(id, "project = DEMO").unwrap();
    assert_eq!(connection(&store).jql, "project = DEMO");
    for unusable in [String::new(), "x".repeat(2001)] {
        assert!(store.set_jira_query(id, &unusable).is_err());
    }
    assert_eq!(connection(&store).jql, "project = DEMO");
    assert!(matches!(
        store.set_jira_query(JiraConnectionId(id.0 + 1), "project = DEMO"),
        Err(JiraConnectionError::NotFound)
    ));
}

#[test]
fn removing_deletes_the_token_and_keeps_the_worklogs() {
    let (mut store, mut credentials, id) = connected();
    store
        .conn
        .execute_batch(&format!(
            "INSERT INTO jira_worklogs (id, connection_id, site, post_id, issue_key, local_date,
                 started, seconds, comment, state, worklog_id, http_status, created_at, updated_at)
                 VALUES (1, {}, '{SITE}', 'post-1', 'DEMO-12', '2026-12-18',
                         '2026-12-18T09:02:00.000+0700', 3600, 'Fixed it', 'posted', '10100',
                         201, 0, 0);
             INSERT INTO jira_worklog_entries VALUES (1, 18, 5), (1, 19, 5);",
            id.0
        ))
        .unwrap();
    store.remove_jira_connection(&mut credentials, id).unwrap();
    assert_eq!(store.jira_connection().unwrap(), None);
    assert!(credentials.list().unwrap().is_empty());
    let kept: (Option<i64>, String, String) = store
        .conn
        .query_row(
            "SELECT connection_id, site, worklog_id FROM jira_worklogs",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(kept, (None, SITE.to_owned(), "10100".to_owned()));
    let entries: i64 = store
        .conn
        .query_row("SELECT count(*) FROM jira_worklog_entries", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(entries, 2);

    assert!(matches!(
        store.remove_jira_connection(&mut credentials, id),
        Err(JiraConnectionError::NotFound)
    ));
    add_site(&mut store, &mut credentials, SITE, TOKEN).unwrap();
}

#[test]
fn a_token_that_cannot_be_deleted_keeps_the_connection() {
    let (mut store, mut credentials, id) = connected();
    credentials.fail(CredentialOperation::Delete, 5);
    let err = store
        .remove_jira_connection(&mut credentials, id)
        .unwrap_err();
    assert!(is_backend(&err), "{err:?}");
    credentials.clear_failure();
    assert_eq!(token(&store, &credentials).as_deref(), Some(TOKEN));
}

#[test]
fn a_database_failure_after_the_token_was_deleted_can_be_retried() {
    let (mut store, mut credentials, id) = connected();
    refuse(&store, "DELETE");
    let err = store
        .remove_jira_connection(&mut credentials, id)
        .unwrap_err();
    assert!(is_backend(&err), "{err:?}");
    assert_eq!(token(&store, &credentials), None, "listed without a token");
    store.conn.execute_batch("DROP TRIGGER refuse;").unwrap();
    store.remove_jira_connection(&mut credentials, id).unwrap();
    assert_eq!(store.jira_connection().unwrap(), None);
}

#[test]
fn leftover_jira_tokens_are_deleted_and_nothing_else() {
    let (mut store, mut credentials, _) = connected();
    assert_eq!(
        store.delete_leftover_jira_tokens(&mut credentials).unwrap(),
        0
    );
    let leftover = CredentialName::new(CredentialProvider::Jira, "gone.atlassian.net").unwrap();
    let github = CredentialName::new(CredentialProvider::GitHub, "github.com").unwrap();
    for name in [&leftover, &github] {
        credentials.put(name, None, &secret("x")).unwrap();
    }
    assert_eq!(
        store.delete_leftover_jira_tokens(&mut credentials).unwrap(),
        1
    );
    assert!(credentials.get(&leftover).unwrap().is_none());
    assert!(credentials.get(&github).unwrap().is_some());
    assert_eq!(token(&store, &credentials).as_deref(), Some(TOKEN));
}
