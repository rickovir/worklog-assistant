# ADR-0012: Credential storage

- Status: Accepted. ADR-0024 adds a second prefix, `WorklogAssistant-dev/`, for the entries of
  debug builds and tests; the names in the database are unchanged
- Date: 2026-12-08
- Implements: ADR-0009 § Credentials

## Context

GitHub and GitLab Self-Managed connections need personal access tokens. ADR-0009 decided
they live in the Windows Credential Manager, never in SQLite, and that the app never
reuses `gh` or `glab` credentials. Phase 3.5 Stage 3 implements that storage. No token is
sent anywhere yet: there are no HTTP clients until the connector stages.

## Decisions

### Crate

`crates/worklog-credentials`:

| Item | Role |
|---|---|
| `CredentialName` | `WorklogAssistant/<provider>/<connection-id>`; the only identifier the database stores |
| `Secret` | A token: redacted `Debug`, no `Display`, `Clone` or `Serialize`; zeroed on drop |
| `CredentialStore` | Port: `put` (store or update), `get` (`None` when missing), `delete` (`false` when missing), `list` (this app's names only) |
| `WindowsCredentialStore` | Win32 implementation (Windows only) |
| `MemoryCredentialStore` | Fake for tests on any platform, with injectable Win32 error codes |

Dependencies: `thiserror`, `tracing`, `zeroize`, and on Windows `windows-sys`
(`Win32_Foundation`, `Win32_Security_Credentials`). No serde, no HTTP, no Git, no
process spawning.

`worklog-storage` depends on it for the connection lifecycle below. This is the second
crate with `unsafe` code (after `worklog-windows-monitor`): the crate denies
`unsafe_code` and allows it only in its `windows` module, where every block has a
`SAFETY` comment.

### Naming

- `<provider>` is `github` or `gitlab`. `<connection-id>` is the provider instance:
  `github.com`, or the GitLab instance key (`scm.example.com`, `scm.example.com:8443`),
  with `-2`, `-3`, … for further connections to the same instance. So
  `WorklogAssistant/github/github.com`, `WorklogAssistant/gitlab/scm.example.com:8443`.
- Connection ids are 1–128 characters of `[a-z0-9._:\[\]-]`. Two GitLab instances on one
  host with different ports therefore have different names (ADR-0008).
- Names are readable in Control Panel › Credential Manager › Windows Credentials, and
  are not secret.
- Only names under `WorklogAssistant/` can be constructed, so other tools' credentials
  (`gh:github.com:`, `git:https://…`, GitLab CLI's) can never be read, overwritten or
  deleted. `list` ignores everything that does not parse as this app's name.
- Validation errors never echo the offered text, in case a token was pasted into the
  wrong field.

### Windows API

- `CredWriteW` with `CRED_TYPE_GENERIC` and `CRED_PERSIST_LOCAL_MACHINE`: visible only to
  the current Windows user, kept across logons, not roamed to other computers.
  `UserName` is the account login, `Comment` "Worklog Assistant connection token".
- The blob is the token's UTF-8 bytes, passed straight from the `Secret`'s own buffer
  (no intermediate copy); at most 2560 bytes (`CRED_MAX_CREDENTIAL_BLOB_SIZE`).
- `CredReadW` result: the blob is copied once into a `Secret`, then zeroed in the
  Windows buffer before `CredFree`. Invalid UTF-8 is zeroed and rejected.
- `CredDeleteW`, and `CredEnumerateW` with filter `WorklogAssistant/*` (blobs zeroed
  before `CredFree`).
- `ERROR_NOT_FOUND` means missing (`None` / `false`); every other failure becomes
  `CredentialError::Platform { operation, code }`, described in words (for example
  `no logon session (error 1312)`), never with a secret or name text from the user.

### Connection lifecycle (`worklog-storage`)

| Operation | Order | On failure |
|---|---|---|
| `add_connection` | name must be unused → write token → insert row | token write fails: no row. Row insert fails: token deleted again. |
| `connection_secret` | read name from row → read token | `None` if missing |
| `replace_connection_secret` | overwrite token under the same name | row untouched |
| `remove_evidence_source` | delete token → remove row and observations (ADR-0011) | token delete fails: nothing removed |
| `orphaned_credentials` | this app's names with no row | for clean-up after a crash between steps |

`remove_evidence_source` now takes the credential store, so a connection can no longer
be removed without its token. Deleting the token first means a failure leaves a
connection without a token (re-enter it) rather than a token without a connection.

**Database failure after the token was deleted** (Stage 4 follow-up, tested): the
connection row stays, `connection_secret` returns `None`, `orphaned_credentials` is
empty, and retrying `remove_evidence_source` completes the removal; a token already
deleted outside the app does not block removal either. The provider-connection stage
must show such a connection as "token missing" with **Remove again** and **Enter a new
token**, without blocking other connections (ADR-0013).

### Secrets in memory, logs and data

- Tokens are never stored in SQLite (`evidence_sources.credential_name` holds only the
  name, checked by `LIKE 'WorklogAssistant/%'`), never logged (logs carry the name and
  the operation), never in errors, `Debug` output, panic messages or exports (the JSON
  export reads only tracking tables).
- `Secret` has no serde dependency, and the orphan rule means no other crate can make it
  serializable; compile-fail doctests check that it is not `Serialize`, `Clone` or
  `Display`.
- Copies: one when the user's input becomes a `Secret` (moved, not copied), none on
  write, one on read. Every buffer holding the token is zeroed when dropped. Memory
  pages are not locked against swapping; that is out of scope for a per-user desktop app.
- Tokens never go back to the webview: the desktop wiring (a later stage) takes the token
  in one command and returns only success or a `CredentialError` message.

## Consequences

- Tests run against the real Credential Manager of the user running them, with names
  unique to the test process (`…/it-<pid>-…`) that are deleted even when a test fails.
- A database copied to another computer or user has connections without tokens; the user
  re-enters them.
- Credential names written before this ADR in tests only used two segments; none exist
  in real databases (migration 0002 was never released with connections).
