//! Versioned schema migrations tracked in `PRAGMA user_version`.
//!
//! Migrations run inside one `BEGIN IMMEDIATE` transaction that re-reads the version
//! first, so two processes starting at the same time cannot both apply them.
//! Never edit a released migration; append a new one.

use rusqlite::{Connection, Transaction};
use worklog_core::StoreError;

use crate::connection::{StoreOptions, map_err, write};

/// Ordered migrations; migration `i` brings the schema to version `i + 1`.
pub(crate) const MIGRATIONS: &[&str] = &[
    // 0001: initial schema (ADR-0004).
    r"
    CREATE TABLE tracking_sessions (
        id                INTEGER PRIMARY KEY,
        started_at        INTEGER NOT NULL,
        ended_at          INTEGER,
        last_heartbeat_at INTEGER NOT NULL,
        status            TEXT    NOT NULL CHECK (status IN ('active', 'stopped', 'interrupted')),
        CHECK (ended_at IS NULL OR ended_at >= started_at),
        CHECK (last_heartbeat_at >= started_at),
        CHECK ((status = 'active') = (ended_at IS NULL))
    );
    -- At most one active session across every process sharing this database.
    CREATE UNIQUE INDEX ux_one_active_session
        ON tracking_sessions (status) WHERE status = 'active';

    CREATE TABLE activities (
        id              INTEGER PRIMARY KEY,
        session_id      INTEGER NOT NULL REFERENCES tracking_sessions (id) ON DELETE CASCADE,
        started_at      INTEGER NOT NULL,
        ended_at        INTEGER NOT NULL,
        pid             INTEGER,
        process_name    TEXT,
        executable_path TEXT,
        window_title    TEXT,
        title_state     TEXT    NOT NULL
            CHECK (title_state IN ('full', 'redacted', 'excluded', 'unavailable')),
        CHECK (ended_at >= started_at),
        CHECK (title_state = 'full' OR window_title IS NULL),
        CHECK (title_state <> 'excluded'
               OR (pid IS NULL AND process_name IS NULL AND executable_path IS NULL))
    );
    CREATE INDEX ix_activities_session_start ON activities (session_id, started_at);

    CREATE TABLE idle_periods (
        id         INTEGER PRIMARY KEY,
        session_id INTEGER NOT NULL REFERENCES tracking_sessions (id) ON DELETE CASCADE,
        started_at INTEGER NOT NULL,
        ended_at   INTEGER NOT NULL,
        reason     TEXT    NOT NULL CHECK (reason IN ('inactivity', 'locked')),
        CHECK (ended_at >= started_at)
    );
    CREATE INDEX ix_idle_periods_session_start ON idle_periods (session_id, started_at);

    CREATE TABLE privacy_rules (
        id         INTEGER PRIMARY KEY,
        match_kind TEXT    NOT NULL
            CHECK (match_kind IN ('process_name', 'executable_path', 'title_contains')),
        pattern    TEXT    NOT NULL CHECK (length(trim(pattern)) > 0),
        action     TEXT    NOT NULL CHECK (action IN ('exclude', 'redact_title')),
        enabled    INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
        created_at INTEGER NOT NULL
    );

    CREATE TABLE settings (
        key   TEXT PRIMARY KEY,
        value TEXT NOT NULL
    ) WITHOUT ROWID;
    ",
    // 0002: development evidence (ADR-0008, ADR-0010). New tables only; the five v1
    // tables are not touched.
    r"
    -- Configuration -------------------------------------------------------------------

    -- One row per connection. Holds the Credential Manager target name, never a secret.
    CREATE TABLE evidence_sources (
        id              INTEGER PRIMARY KEY,
        provider        TEXT    NOT NULL CHECK (provider IN ('local_git', 'github', 'gitlab')),
        instance        TEXT    NOT NULL CHECK (length(instance) > 0),
        base_url        TEXT,
        account_user_id INTEGER,
        account_login   TEXT,
        credential_name TEXT    UNIQUE,
        enabled         INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
        created_at      INTEGER NOT NULL,
        CHECK ((provider = 'gitlab') = (base_url IS NOT NULL)),
        CHECK (base_url IS NULL OR base_url LIKE 'https://%'),
        CHECK (provider <> 'local_git'
               OR (instance = 'local' AND credential_name IS NULL AND account_user_id IS NULL)),
        CHECK (provider <> 'github' OR instance = 'github.com'),
        CHECK (credential_name IS NULL OR credential_name LIKE 'WorklogAssistant/%'),
        CHECK ((account_user_id IS NULL) = (account_login IS NULL))
    );

    -- Remote repository identity: host, non-default port, path (ADR-0008).
    CREATE TABLE remote_repositories (
        id               INTEGER PRIMARY KEY,
        host             TEXT    NOT NULL CHECK (length(host) > 0 AND host = lower(host)),
        port             INTEGER CHECK (port BETWEEN 1 AND 65535),
        path             TEXT    NOT NULL CHECK (length(path) > 0 AND path = lower(path)),
        provider         TEXT    CHECK (provider IN ('github', 'gitlab')),
        instance         TEXT,
        provider_repo_id INTEGER,
        fork_parent_id   INTEGER REFERENCES remote_repositories (id) ON DELETE SET NULL,
        excluded         INTEGER NOT NULL DEFAULT 0 CHECK (excluded IN (0, 1)),
        created_at       INTEGER NOT NULL,
        updated_at       INTEGER NOT NULL,
        CHECK ((provider IS NULL) = (instance IS NULL)),
        CHECK ((provider IS NULL) = (provider_repo_id IS NULL)),
        CHECK (fork_parent_id IS NULL OR fork_parent_id <> id)
    );
    -- NULL ports would be distinct in a plain UNIQUE constraint, so index the key.
    CREATE UNIQUE INDEX ux_remote_repositories_key
        ON remote_repositories (host, ifnull(port, 0), path);
    CREATE INDEX ix_remote_repositories_provider
        ON remote_repositories (provider, instance, provider_repo_id);

    CREATE TABLE local_clones (
        id            INTEGER PRIMARY KEY,
        worktree_key  TEXT    NOT NULL UNIQUE CHECK (length(worktree_key) > 0),
        worktree_path TEXT    NOT NULL,
        git_dir       TEXT    NOT NULL,
        -- Root commit hashes: a supporting signal only, never an identity.
        root_commits  TEXT    NOT NULL DEFAULT '[]'
            CHECK (json_valid(root_commits) AND json_type(root_commits) = 'array'),
        excluded      INTEGER NOT NULL DEFAULT 0 CHECK (excluded IN (0, 1)),
        created_at    INTEGER NOT NULL,
        updated_at    INTEGER NOT NULL
    );

    CREATE TABLE clone_remotes (
        clone_id             INTEGER NOT NULL REFERENCES local_clones (id) ON DELETE CASCADE,
        remote_name          TEXT    NOT NULL CHECK (length(remote_name) > 0),
        remote_repository_id INTEGER NOT NULL
            REFERENCES remote_repositories (id) ON DELETE CASCADE,
        PRIMARY KEY (clone_id, remote_name)
    ) WITHOUT ROWID;
    CREATE INDEX ix_clone_remotes_repository ON clone_remotes (remote_repository_id);

    CREATE TABLE projects (
        id         INTEGER PRIMARY KEY,
        name       TEXT    NOT NULL UNIQUE COLLATE NOCASE CHECK (length(trim(name)) > 0),
        created_at INTEGER NOT NULL
    );

    -- A project links to remote repositories or local-only clones.
    CREATE TABLE project_repositories (
        id                   INTEGER PRIMARY KEY,
        project_id           INTEGER NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
        remote_repository_id INTEGER REFERENCES remote_repositories (id) ON DELETE CASCADE,
        local_clone_id       INTEGER REFERENCES local_clones (id) ON DELETE CASCADE,
        CHECK ((remote_repository_id IS NULL) <> (local_clone_id IS NULL))
    );
    CREATE UNIQUE INDEX ux_project_repositories_remote
        ON project_repositories (project_id, remote_repository_id)
        WHERE remote_repository_id IS NOT NULL;
    CREATE UNIQUE INDEX ux_project_repositories_clone
        ON project_repositories (project_id, local_clone_id)
        WHERE local_clone_id IS NOT NULL;

    -- Source evidence: insert-only. Only retention and purge may DELETE. ---------------

    CREATE TABLE evidence_items (
        id                INTEGER PRIMARY KEY,
        uid               TEXT    NOT NULL UNIQUE,
        kind              TEXT    NOT NULL CHECK (kind IN ('commit', 'pull_request',
                              'merge_request', 'review_request', 'review', 'approval',
                              'unapproval', 'review_comment')),
        provider          TEXT    NOT NULL CHECK (provider IN ('local_git', 'github', 'gitlab')),
        external_id       TEXT    NOT NULL,
        first_recorded_at INTEGER NOT NULL
    );
    CREATE TRIGGER evidence_items_append_only BEFORE UPDATE ON evidence_items
    BEGIN
        SELECT RAISE(ABORT, 'evidence_items is append-only');
    END;

    -- `data` is the domain revision as JSON, including its content hash, and is
    -- re-validated on read. The other columns are copies for querying.
    CREATE TABLE evidence_revisions (
        id                   INTEGER PRIMARY KEY,
        evidence_id          INTEGER NOT NULL REFERENCES evidence_items (id) ON DELETE CASCADE,
        source_id            INTEGER NOT NULL REFERENCES evidence_sources (id),
        recorded_at          INTEGER NOT NULL,
        format_version       INTEGER NOT NULL CHECK (format_version >= 1),
        content_hash         TEXT    NOT NULL CHECK (length(content_hash) = 64),
        occurred_at          INTEGER NOT NULL,
        remote_repository_id INTEGER REFERENCES remote_repositories (id),
        change_request_uid   TEXT,
        actor_is_self        INTEGER NOT NULL CHECK (actor_is_self IN (0, 1)),
        privacy_class        TEXT    NOT NULL
            CHECK (privacy_class IN ('identifier', 'descriptive', 'content')),
        data                 TEXT    NOT NULL CHECK (json_valid(data)),
        UNIQUE (evidence_id, content_hash),
        UNIQUE (evidence_id, id)
    );
    CREATE INDEX ix_evidence_revisions_occurred ON evidence_revisions (occurred_at);
    CREATE INDEX ix_evidence_revisions_repository ON evidence_revisions (remote_repository_id);
    CREATE INDEX ix_evidence_revisions_change_request ON evidence_revisions (change_request_uid);
    CREATE INDEX ix_evidence_revisions_source ON evidence_revisions (source_id);
    CREATE TRIGGER evidence_revisions_append_only BEFORE UPDATE ON evidence_revisions
    BEGIN
        SELECT RAISE(ABORT, 'evidence_revisions is append-only');
    END;

    -- Operational sync metadata: mutable, never part of a revision. ------------------

    CREATE TABLE sync_runs (
        id              INTEGER PRIMARY KEY,
        source_id       INTEGER NOT NULL REFERENCES evidence_sources (id) ON DELETE CASCADE,
        started_at      INTEGER NOT NULL,
        ended_at        INTEGER,
        status          TEXT    NOT NULL CHECK (status IN ('running', 'ok', 'partial', 'failed')),
        items_seen      INTEGER NOT NULL DEFAULT 0 CHECK (items_seen >= 0),
        revisions_added INTEGER NOT NULL DEFAULT 0 CHECK (revisions_added >= 0),
        -- A short code only; never a response body, URL query or token.
        error_code      TEXT,
        CHECK ((status = 'running') = (ended_at IS NULL)),
        CHECK (ended_at IS NULL OR ended_at >= started_at),
        CHECK (error_code IS NULL OR status IN ('partial', 'failed'))
    );
    CREATE INDEX ix_sync_runs_source ON sync_runs (source_id, started_at);

    CREATE TABLE sync_cursors (
        source_id  INTEGER NOT NULL REFERENCES evidence_sources (id) ON DELETE CASCADE,
        scope      TEXT    NOT NULL CHECK (length(scope) > 0),
        value      TEXT    NOT NULL,
        updated_at INTEGER NOT NULL,
        PRIMARY KEY (source_id, scope)
    ) WITHOUT ROWID;

    CREATE TABLE evidence_state (
        evidence_id         INTEGER PRIMARY KEY REFERENCES evidence_items (id) ON DELETE CASCADE,
        current_revision_id INTEGER NOT NULL,
        last_seen_at        INTEGER NOT NULL,
        last_seen_run_id    INTEGER REFERENCES sync_runs (id) ON DELETE SET NULL,
        upstream_status     TEXT    NOT NULL
            CHECK (upstream_status IN ('present', 'not_seen_since')),
        not_seen_since      INTEGER,
        -- The current revision must be one of this item's revisions.
        FOREIGN KEY (evidence_id, current_revision_id)
            REFERENCES evidence_revisions (evidence_id, id),
        CHECK ((upstream_status = 'present') = (not_seen_since IS NULL))
    );

    -- Commit seen in a clone on a ref: sync data, not part of the commit.
    CREATE TABLE clone_sightings (
        evidence_id   INTEGER NOT NULL REFERENCES evidence_items (id) ON DELETE CASCADE,
        clone_id      INTEGER NOT NULL REFERENCES local_clones (id) ON DELETE CASCADE,
        ref_name      TEXT    NOT NULL CHECK (length(ref_name) > 0),
        first_seen_at INTEGER NOT NULL,
        last_seen_at  INTEGER NOT NULL,
        CHECK (last_seen_at >= first_seen_at),
        PRIMARY KEY (evidence_id, clone_id, ref_name)
    ) WITHOUT ROWID;
    CREATE INDEX ix_clone_sightings_clone ON clone_sightings (clone_id);

    -- Interpretation: project assignments you make by hand. -------------------------

    CREATE TABLE evidence_project_overrides (
        evidence_id INTEGER PRIMARY KEY REFERENCES evidence_items (id) ON DELETE CASCADE,
        project_id  INTEGER NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
        created_at  INTEGER NOT NULL
    );
    ",
    // 0003: evidence provenance (ADR-0011). Observations record which sources saw which
    // item and revision; `evidence_revisions.source_id` (first recorder only) is removed.
    // Only 0002 tables change; the v1 tables are not touched.
    r"
    -- 1. Keep provenance derived from 0002 data aside, then detach the only table that
    --    references evidence_revisions so the rebuild never orphans or cascades rows.
    CREATE TABLE m0003_state AS SELECT * FROM evidence_state;
    CREATE TABLE m0003_revision_sources AS
        SELECT id AS revision_id, source_id, recorded_at FROM evidence_revisions;
    CREATE TABLE m0003_observations AS
        SELECT s.evidence_id, r.source_id, s.current_revision_id AS revision_id,
               r.recorded_at AS first_seen_at, s.last_seen_at, s.last_seen_run_id,
               r.remote_repository_id
        FROM evidence_state s JOIN evidence_revisions r ON r.id = s.current_revision_id;
    DELETE FROM evidence_state;

    -- 2. Rebuild evidence_revisions without source_id; ids are kept.
    CREATE TABLE evidence_revisions_0003 (
        id                   INTEGER PRIMARY KEY,
        evidence_id          INTEGER NOT NULL REFERENCES evidence_items (id) ON DELETE CASCADE,
        recorded_at          INTEGER NOT NULL,
        format_version       INTEGER NOT NULL CHECK (format_version >= 1),
        content_hash         TEXT    NOT NULL CHECK (length(content_hash) = 64),
        occurred_at          INTEGER NOT NULL,
        remote_repository_id INTEGER REFERENCES remote_repositories (id),
        change_request_uid   TEXT,
        actor_is_self        INTEGER NOT NULL CHECK (actor_is_self IN (0, 1)),
        privacy_class        TEXT    NOT NULL
            CHECK (privacy_class IN ('identifier', 'descriptive', 'content')),
        data                 TEXT    NOT NULL CHECK (json_valid(data)),
        UNIQUE (evidence_id, content_hash),
        UNIQUE (evidence_id, id)
    );
    INSERT INTO evidence_revisions_0003
        SELECT id, evidence_id, recorded_at, format_version, content_hash, occurred_at,
               remote_repository_id, change_request_uid, actor_is_self, privacy_class, data
        FROM evidence_revisions;
    DROP TABLE evidence_revisions;
    ALTER TABLE evidence_revisions_0003 RENAME TO evidence_revisions;
    CREATE INDEX ix_evidence_revisions_occurred ON evidence_revisions (occurred_at);
    CREATE INDEX ix_evidence_revisions_repository ON evidence_revisions (remote_repository_id);
    CREATE INDEX ix_evidence_revisions_change_request ON evidence_revisions (change_request_uid);
    CREATE TRIGGER evidence_revisions_append_only BEFORE UPDATE ON evidence_revisions
    BEGIN
        SELECT RAISE(ABORT, 'evidence_revisions is append-only');
    END;
    INSERT INTO evidence_state SELECT * FROM m0003_state;

    -- 3. Provenance. Sync metadata: mutable, never part of a revision.
    -- What each source currently observes of an item.
    CREATE TABLE evidence_observations (
        evidence_id          INTEGER NOT NULL REFERENCES evidence_items (id) ON DELETE CASCADE,
        source_id            INTEGER NOT NULL REFERENCES evidence_sources (id) ON DELETE CASCADE,
        revision_id          INTEGER NOT NULL,
        first_seen_at        INTEGER NOT NULL,
        last_seen_at         INTEGER NOT NULL,
        last_seen_run_id     INTEGER REFERENCES sync_runs (id) ON DELETE SET NULL,
        -- Where the source saw it: the provider repository; NULL for local Git, whose
        -- locations are clone_sightings.
        remote_repository_id INTEGER REFERENCES remote_repositories (id),
        PRIMARY KEY (evidence_id, source_id),
        FOREIGN KEY (evidence_id, revision_id) REFERENCES evidence_revisions (evidence_id, id),
        CHECK (last_seen_at >= first_seen_at)
    );
    CREATE INDEX ix_evidence_observations_source ON evidence_observations (source_id);
    CREATE INDEX ix_evidence_observations_repository
        ON evidence_observations (remote_repository_id);

    -- Every revision each source has ever observed. A revision with no row here is
    -- referenced by no source.
    CREATE TABLE revision_observations (
        revision_id   INTEGER NOT NULL REFERENCES evidence_revisions (id) ON DELETE CASCADE,
        source_id     INTEGER NOT NULL REFERENCES evidence_sources (id) ON DELETE CASCADE,
        first_seen_at INTEGER NOT NULL,
        last_seen_at  INTEGER NOT NULL,
        CHECK (last_seen_at >= first_seen_at),
        PRIMARY KEY (revision_id, source_id)
    ) WITHOUT ROWID;
    CREATE INDEX ix_revision_observations_source ON revision_observations (source_id);

    INSERT INTO revision_observations
        SELECT revision_id, source_id, recorded_at, recorded_at FROM m0003_revision_sources;
    INSERT INTO evidence_observations SELECT * FROM m0003_observations;
    DROP TABLE m0003_state;
    DROP TABLE m0003_revision_sources;
    DROP TABLE m0003_observations;

    -- Local Git is one source per machine: its observations are the clone sightings.
    CREATE UNIQUE INDEX ux_evidence_sources_local_git
        ON evidence_sources (provider) WHERE provider = 'local_git';
    ",
    // 0004: local Git collector configuration and repository status (ADR-0013). Adds
    // tables only; no existing table is altered.
    "
    -- Configuration: where to look for repositories.
    CREATE TABLE git_scan_roots (
        path_key   TEXT    PRIMARY KEY CHECK (length(path_key) > 0),
        path       TEXT    NOT NULL CHECK (length(path) > 0),
        created_at INTEGER NOT NULL
    ) WITHOUT ROWID;

    -- Configuration: repositories you registered by hand.
    CREATE TABLE git_manual_repositories (
        path_key   TEXT    PRIMARY KEY CHECK (length(path_key) > 0),
        path       TEXT    NOT NULL CHECK (length(path) > 0),
        created_at INTEGER NOT NULL
    ) WITHOUT ROWID;

    -- Configuration: your Git email identities. One row per address; `sources` lists
    -- where it came from (IdentitySource JSON). A switched-off address never matches.
    CREATE TABLE git_identities (
        email      TEXT    PRIMARY KEY CHECK (length(email) > 2 AND email = lower(email)),
        sources    TEXT    NOT NULL
            CHECK (json_valid(sources) AND json_type(sources) = 'array'),
        enabled    INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
    ) WITHOUT ROWID;

    -- Configuration: evidence content retention (RetentionSettings).
    CREATE TABLE evidence_settings (
        key   TEXT PRIMARY KEY CHECK (length(key) > 0),
        value TEXT NOT NULL
    ) WITHOUT ROWID;

    -- Sync metadata: every repository the collector found, readable or not, and the
    -- outcome of its last sync. Never part of evidence.
    CREATE TABLE git_repositories (
        path_key       TEXT    PRIMARY KEY CHECK (length(path_key) > 0),
        path           TEXT    NOT NULL CHECK (length(path) > 0),
        clone_id       INTEGER REFERENCES local_clones (id) ON DELETE SET NULL,
        status         TEXT    NOT NULL
            CHECK (status IN ('ok', 'unreadable', 'failed', 'excluded', 'missing')),
        error_code     TEXT,
        error_detail   TEXT,
        head_state     TEXT    CHECK (head_state IN ('branch', 'detached', 'unborn')),
        head_ref       TEXT,
        head_sha       TEXT,
        worktree_count INTEGER NOT NULL DEFAULT 0 CHECK (worktree_count >= 0),
        commits_added  INTEGER NOT NULL DEFAULT 0 CHECK (commits_added >= 0),
        last_sync_at   INTEGER NOT NULL,
        last_ok_at     INTEGER,
        CHECK ((status IN ('ok', 'excluded', 'missing')) = (error_code IS NULL))
    ) WITHOUT ROWID;
    CREATE INDEX ix_git_repositories_clone ON git_repositories (clone_id);
    ",
    // 0005: project mapping (ADR-0014). Interpretation tables only: `projects` gains a
    // description and an archive flag, a repository belongs to at most one project, and
    // explicit aliases are added. Evidence and the v1 tables are not touched.
    "
    ALTER TABLE projects ADD COLUMN description TEXT
        CHECK (description IS NULL OR length(trim(description)) BETWEEN 1 AND 2000);
    ALTER TABLE projects ADD COLUMN archived_at INTEGER;
    ALTER TABLE projects ADD COLUMN updated_at INTEGER NOT NULL DEFAULT 0;
    UPDATE projects SET updated_at = created_at;

    -- One project per repository. Links could only be made through the storage API
    -- before this version (there was no UI); should a repository have several, the
    -- oldest link is kept.
    DELETE FROM project_repositories
    WHERE id NOT IN (SELECT min(id) FROM project_repositories
                     GROUP BY remote_repository_id, local_clone_id);
    CREATE UNIQUE INDEX ux_project_repositories_one_project_remote
        ON project_repositories (remote_repository_id) WHERE remote_repository_id IS NOT NULL;
    CREATE UNIQUE INDEX ux_project_repositories_one_project_clone
        ON project_repositories (local_clone_id) WHERE local_clone_id IS NOT NULL;
    CREATE INDEX ix_project_repositories_project ON project_repositories (project_id);

    -- Explicit aliases you give a project. The same alias may belong to two projects;
    -- matching then stays ambiguous.
    CREATE TABLE project_aliases (
        id         INTEGER PRIMARY KEY,
        project_id INTEGER NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
        kind       TEXT    NOT NULL CHECK (kind IN ('name', 'folder', 'title_keyword')),
        value      TEXT    NOT NULL CHECK (length(trim(value)) BETWEEN 1 AND 100),
        match_key  TEXT    NOT NULL CHECK (length(match_key) > 0),
        created_at INTEGER NOT NULL,
        UNIQUE (project_id, kind, match_key)
    );
    CREATE INDEX ix_project_aliases_match ON project_aliases (kind, match_key);
    ",
    // 0006: repositories a provider connection syncs (ADR-0015). Sync configuration and
    // per-repository sync status only; evidence, provenance and the v1 tables are not
    // touched. Removing the connection or forgetting the repository removes the row.
    "
    CREATE TABLE source_repositories (
        source_id            INTEGER NOT NULL REFERENCES evidence_sources (id) ON DELETE CASCADE,
        remote_repository_id INTEGER NOT NULL REFERENCES remote_repositories (id) ON DELETE CASCADE,
        added_at             INTEGER NOT NULL,
        last_sync_at         INTEGER,
        last_ok_at           INTEGER,
        status               TEXT CHECK (status IN ('ok', 'partial', 'failed')),
        error_code           TEXT CHECK (error_code IS NULL OR length(error_code) BETWEEN 1 AND 64),
        error_detail         TEXT CHECK (error_detail IS NULL OR length(error_detail) <= 500),
        pull_requests_seen   INTEGER NOT NULL DEFAULT 0 CHECK (pull_requests_seen >= 0),
        items_recorded       INTEGER NOT NULL DEFAULT 0 CHECK (items_recorded >= 0),
        CHECK ((status IS NULL) = (last_sync_at IS NULL)),
        CHECK (status IS NULL OR status = 'ok' OR error_code IS NOT NULL),
        PRIMARY KEY (source_id, remote_repository_id)
    ) WITHOUT ROWID;
    CREATE INDEX ix_source_repositories_repository
        ON source_repositories (remote_repository_id);
    ",
    // 0007: manual project assignments of window activity (ADR-0017). An interpretation
    // table only: the activity rows (a v1 table) are referenced, never altered; deleting
    // the activity or the project removes the assignment.
    "
    CREATE TABLE activity_project_overrides (
        activity_id INTEGER PRIMARY KEY REFERENCES activities (id) ON DELETE CASCADE,
        project_id  INTEGER NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
        created_at  INTEGER NOT NULL
    );
    CREATE INDEX ix_activity_project_overrides_project
        ON activity_project_overrides (project_id);
    ",
    // 0008: activity category rules (ADR-0018). Configuration only: a rule maps an
    // application or a window-title keyword to a category; categories are computed when
    // read and never stored. Starter rules are added only on request, switched off.
    "
    CREATE TABLE activity_category_rules (
        id         INTEGER PRIMARY KEY,
        match_kind TEXT    NOT NULL CHECK (match_kind IN ('process_name', 'title_keyword')),
        pattern    TEXT    NOT NULL CHECK (length(trim(pattern)) > 0 AND length(pattern) <= 100),
        match_key  TEXT    NOT NULL CHECK (length(match_key) > 0),
        category   TEXT    NOT NULL CHECK (category IN ('development', 'meeting_discussion',
                               'research_documentation', 'review_testing',
                               'planning_coordination', 'other_work')),
        enabled    INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
        origin     TEXT    NOT NULL CHECK (origin IN ('user', 'starter')),
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        UNIQUE (match_kind, match_key)
    );
    ",
    // 0009: your worklog decisions (ADR-0018). Decision and audit tables only: slices
    // reference activity and idle rows by id without a foreign key, so the v1 tables
    // keep their deletion behaviour and orphans are detected when read. A project with
    // allocations cannot be deleted (archive it instead). The event log is append-only.
    "
    CREATE TABLE allocations (
        id                 INTEGER PRIMARY KEY,
        local_date         TEXT    NOT NULL
            CHECK (local_date GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
        time_zone          TEXT    NOT NULL CHECK (length(time_zone) BETWEEN 1 AND 100),
        utc_offset_minutes INTEGER NOT NULL CHECK (utc_offset_minutes BETWEEN -1440 AND 1440),
        project_id         INTEGER REFERENCES projects (id) ON DELETE RESTRICT,
        category           TEXT CHECK (category IS NULL OR category IN ('development',
                               'meeting_discussion', 'research_documentation',
                               'review_testing', 'planning_coordination', 'other_work',
                               'unclassified')),
        note               TEXT CHECK (note IS NULL OR length(note) <= 2000),
        status             TEXT    NOT NULL CHECK (status IN ('draft', 'approved', 'rejected')),
        origin             TEXT    NOT NULL CHECK (origin IN ('suggestion', 'suggestion_edited',
                               'manual', 'unobserved_manual')),
        suggestion_id      TEXT CHECK (suggestion_id IS NULL OR length(suggestion_id) = 64),
        unobserved_start   INTEGER,
        unobserved_end     INTEGER,
        basis              TEXT    NOT NULL CHECK (json_valid(basis)),
        engine_version     INTEGER NOT NULL CHECK (engine_version >= 1),
        created_at         INTEGER NOT NULL,
        updated_at         INTEGER NOT NULL,
        approved_at        INTEGER,
        CHECK ((status = 'approved') = (approved_at IS NOT NULL)),
        CHECK ((origin = 'unobserved_manual') = (unobserved_start IS NOT NULL)),
        CHECK ((unobserved_start IS NULL) = (unobserved_end IS NULL)),
        CHECK (unobserved_end IS NULL OR unobserved_end > unobserved_start),
        CHECK (origin IN ('suggestion', 'suggestion_edited') OR suggestion_id IS NULL)
    );
    CREATE INDEX ix_allocations_date ON allocations (local_date);
    CREATE INDEX ix_allocations_project ON allocations (project_id);
    CREATE TABLE allocation_slices (
        allocation_id INTEGER NOT NULL REFERENCES allocations (id) ON DELETE CASCADE,
        source_kind   TEXT    NOT NULL CHECK (source_kind IN ('activity', 'idle')),
        source_id     INTEGER NOT NULL,
        start_ms      INTEGER NOT NULL,
        end_ms        INTEGER NOT NULL CHECK (end_ms > start_ms),
        PRIMARY KEY (allocation_id, source_kind, source_id, start_ms)
    );
    CREATE INDEX ix_allocation_slices_source ON allocation_slices (source_kind, source_id);
    CREATE TABLE allocation_evidence (
        allocation_id INTEGER NOT NULL REFERENCES allocations (id) ON DELETE CASCADE,
        evidence_uid  TEXT    NOT NULL,
        PRIMARY KEY (allocation_id, evidence_uid)
    );
    CREATE TABLE allocation_events (
        id            INTEGER PRIMARY KEY,
        allocation_id INTEGER NOT NULL,
        related_ids   TEXT    NOT NULL DEFAULT '[]' CHECK (json_valid(related_ids)),
        at            INTEGER NOT NULL,
        action        TEXT    NOT NULL CHECK (action IN ('create', 'edit', 'split', 'merge',
                          'approve', 'reject', 'reopen', 'delete_draft')),
        before        TEXT CHECK (before IS NULL OR json_valid(before)),
        after         TEXT CHECK (after IS NULL OR json_valid(after))
    );
    CREATE INDEX ix_allocation_events_allocation ON allocation_events (allocation_id);
    CREATE TRIGGER allocation_events_no_update BEFORE UPDATE ON allocation_events
    BEGIN SELECT RAISE(ABORT, 'allocation_events is append-only'); END;
    CREATE TRIGGER allocation_events_no_delete BEFORE DELETE ON allocation_events
    BEGIN SELECT RAISE(ABORT, 'allocation_events is append-only'); END;
    ",
    // 0010: the Jira connection and the worklogs posted through it (ADR-0022). New tables
    // only. Worklogs outlive the connection: removing it clears `connection_id`, and
    // `site` still says where they are. Allocation ids have no foreign key, like slices.
    "
    CREATE TABLE jira_connections (
        id              INTEGER PRIMARY KEY,
        site            TEXT    NOT NULL CHECK (length(site) BETWEEN 1 AND 253),
        cloud_id        TEXT CHECK (cloud_id IS NULL OR length(cloud_id) BETWEEN 1 AND 64),
        auth_kind       TEXT    NOT NULL CHECK (auth_kind IN ('scoped', 'classic')),
        account_id      TEXT    NOT NULL CHECK (length(account_id) > 0),
        account_name    TEXT    NOT NULL,
        email           TEXT    NOT NULL CHECK (length(email) BETWEEN 1 AND 254),
        credential_name TEXT    NOT NULL UNIQUE
            CHECK (credential_name LIKE 'WorklogAssistant/jira/%'),
        jql             TEXT    NOT NULL CHECK (length(jql) BETWEEN 1 AND 2000),
        created_at      INTEGER NOT NULL,
        CHECK (auth_kind = 'classic' OR cloud_id IS NOT NULL)
    );
    CREATE TABLE jira_worklogs (
        id            INTEGER PRIMARY KEY,
        connection_id INTEGER REFERENCES jira_connections (id) ON DELETE SET NULL,
        site          TEXT    NOT NULL CHECK (length(site) BETWEEN 1 AND 253),
        post_id       TEXT    NOT NULL UNIQUE CHECK (length(post_id) > 0),
        issue_key     TEXT    NOT NULL CHECK (length(issue_key) > 0),
        local_date    TEXT    NOT NULL
            CHECK (local_date GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
        started       TEXT    NOT NULL CHECK (length(started) > 0),
        seconds       INTEGER NOT NULL CHECK (seconds > 0),
        comment       TEXT    NOT NULL,
        state         TEXT    NOT NULL CHECK (state IN ('pending', 'posted', 'failed',
                          'unknown', 'removed')),
        worklog_id    TEXT,
        http_status   INTEGER,
        created_at    INTEGER NOT NULL,
        updated_at    INTEGER NOT NULL,
        CHECK (state <> 'posted' OR worklog_id IS NOT NULL)
    );
    CREATE INDEX ix_jira_worklogs_connection ON jira_worklogs (connection_id);
    CREATE INDEX ix_jira_worklogs_date ON jira_worklogs (local_date);
    CREATE TABLE jira_worklog_entries (
        jira_worklog_id  INTEGER NOT NULL REFERENCES jira_worklogs (id) ON DELETE CASCADE,
        allocation_id    INTEGER NOT NULL,
        entry_updated_at INTEGER NOT NULL,
        PRIMARY KEY (jira_worklog_id, allocation_id)
    ) WITHOUT ROWID;
    CREATE INDEX ix_jira_worklog_entries_allocation ON jira_worklog_entries (allocation_id);
    ",
];

/// Tables created by migration 0001. Migrations 0002 and later never alter them.
pub const V1_TABLES: &[&str] = &[
    "tracking_sessions",
    "activities",
    "idle_periods",
    "privacy_rules",
    "settings",
];

/// Schema version this build reads and writes.
pub const SCHEMA_VERSION: i64 = MIGRATIONS.len() as i64;

fn version(conn: &Connection) -> Result<i64, StoreError> {
    conn.query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(map_err)
}

/// Applies pending migrations and returns the versions applied (empty when the schema
/// is already current).
pub(crate) fn migrate(
    conn: &mut Connection,
    options: StoreOptions,
) -> Result<Vec<i64>, StoreError> {
    migrate_with(conn, options, MIGRATIONS)
}

/// Applies `migrations` (migration `i` brings the schema to version `i + 1`).
///
/// Every pending migration and the `user_version` update run in **one** `BEGIN IMMEDIATE`
/// transaction. SQLite DDL is transactional, so a failure anywhere rolls back every
/// table, index and trigger created so far and leaves the version unchanged: a database
/// is never left partially migrated.
pub(crate) fn migrate_with(
    conn: &mut Connection,
    options: StoreOptions,
    migrations: &[&str],
) -> Result<Vec<i64>, StoreError> {
    let target = i64::try_from(migrations.len()).unwrap_or(i64::MAX);
    write(conn, options, |tx: &Transaction<'_>| {
        let current = version(tx)?;
        if current > target {
            return Err(StoreError::SchemaVersion {
                found: current,
                expected: target,
            });
        }
        let start = usize::try_from(current).map_err(|_| StoreError::SchemaVersion {
            found: current,
            expected: target,
        })?;
        let mut applied = Vec::new();
        for (index, sql) in migrations.iter().enumerate().skip(start) {
            tx.execute_batch(sql).map_err(map_err)?;
            let version = i64::try_from(index + 1).unwrap_or(i64::MAX);
            tracing::info!(version, "applied schema migration");
            applied.push(version);
        }
        tx.pragma_update(None, "user_version", target)
            .map_err(map_err)?;
        Ok(applied)
    })
}

/// Schema version recorded in the database file.
pub(crate) fn stored_version(conn: &Connection) -> Result<i64, StoreError> {
    version(conn)
}

/// Fails unless the schema is exactly [`SCHEMA_VERSION`].
pub(crate) fn verify(conn: &Connection) -> Result<(), StoreError> {
    let found = version(conn)?;
    if found == SCHEMA_VERSION {
        Ok(())
    } else {
        Err(StoreError::SchemaVersion {
            found,
            expected: SCHEMA_VERSION,
        })
    }
}
