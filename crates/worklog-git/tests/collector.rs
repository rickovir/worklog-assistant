//! Local Git collector against real temporary repositories and the real `git.exe`.
#![expect(clippy::unwrap_used, reason = "test helpers fail loudly")]

mod common;

use std::fs;

use common::{COLLEAGUE, Fixture, ME, at, commit_attributes};
use worklog_evidence::{
    CodebaseSuggestion, Committer, Email, IdentitySource, LocalCloneId, RemoteRepositoryKey,
    SyncRunStatus, github_noreply_emails,
};
use worklog_git::{exclude_repository, forget_repository};
use worklog_storage::{GitRepositoryState, HeadState};

fn clone_id(path: &std::path::Path) -> LocalCloneId {
    LocalCloneId::from_worktree_path(&path.to_string_lossy()).unwrap()
}

fn sighting_refs(fx: &Fixture, sha: &worklog_evidence::CommitSha) -> Vec<String> {
    fx.store
        .clone_sightings(sha)
        .unwrap()
        .into_iter()
        .map(|s| s.ref_name)
        .collect()
}

#[test]
fn only_my_commits_are_collected_with_names_times_and_files() {
    let mut fx = Fixture::new();
    let repo = fx.init("roots/app");
    let mine = fx.commit_as(
        &repo,
        ME,
        ME,
        "Add parser",
        &[("src/lib.rs", b"a\nb\nc\n"), ("README.md", b"x\n")],
    );
    let theirs = fx.commit(&repo, COLLEAGUE, "Their change");
    fx.add_root("roots");

    let report = fx.sync(10);
    assert_eq!(report.status, SyncRunStatus::Ok, "{report:?}");
    assert_eq!(report.commits_walked, 2);
    assert_eq!(report.commits_found, 1);
    assert_eq!(report.revisions_added, 1);
    assert!(
        fx.commit_revision(&theirs).is_none(),
        "other people's commits are never stored"
    );

    let revision = fx.commit_revision(&mine).unwrap();
    let commit = commit_attributes(&revision);
    assert_eq!(commit.author_email().as_str(), ME);
    assert_eq!(commit.author_name(), Some("me"));
    assert!(matches!(commit.committer(), Some(Committer::Me { .. })));
    assert_eq!(commit.subject(), "Add parser");
    assert_eq!(commit.body(), None, "bodies are off by default");
    assert_eq!(revision.occurred_at(), commit.authored_at());
    let mut files: Vec<_> = commit
        .files()
        .iter()
        .map(|f| (f.path.as_str(), f.lines_added, f.lines_removed))
        .collect();
    files.sort_unstable();
    assert_eq!(
        files,
        [
            ("README.md", Some(1), Some(0)),
            ("src/lib.rs", Some(3), Some(0))
        ]
    );
    assert_eq!(sighting_refs(&fx, &mine), ["refs/heads/main"]);

    let status = &fx.store.git_repositories().unwrap()[0];
    assert_eq!(status.state, GitRepositoryState::Ok);
    assert!(
        matches!(&status.head, Some(HeadState::Branch { name, .. }) if name == "refs/heads/main")
    );
}

#[test]
fn a_cherry_pick_i_only_committed_is_not_mine_and_a_maintainer_is_kept_anonymous() {
    let mut fx = Fixture::new();
    let repo = fx.init("roots/app");
    let applied_by_me = fx.commit_as(&repo, COLLEAGUE, ME, "Their work", &[("a", b"1")]);
    let applied_by_them = fx.commit_as(&repo, ME, COLLEAGUE, "My patch", &[("b", b"2")]);
    fx.add_root("roots");
    fx.sync(10);

    assert!(
        fx.commit_revision(&applied_by_me).is_none(),
        "committer never counts"
    );
    let revision = fx.commit_revision(&applied_by_them).unwrap();
    assert_eq!(
        commit_attributes(&revision).committer(),
        Some(&Committer::Other)
    );
    let json = serde_json::to_string(&revision).unwrap();
    assert!(!json.contains("colleague"), "{json}");
}

#[test]
fn global_local_noreply_and_manual_identities_all_count() {
    let mut fx = Fixture::with_global_email(Some("global@me.test"));
    let repo = fx.init("roots/app");
    fx.git_cmd(&repo, &["config", "user.email", "Local@Me.test"]);
    let global = fx.commit(&repo, "global@me.test", "From global");
    let local = fx.commit(&repo, "local@me.test", "From local");
    let noreply = fx.commit(&repo, "123+octo@users.noreply.github.com", "From noreply");
    let manual = fx.commit(&repo, "old@me.test", "From manual");
    let other = fx.commit(&repo, COLLEAGUE, "Not mine");
    let [id_form, _] = github_noreply_emails(123, "octo").unwrap();
    fx.store
        .add_git_identities(
            &[
                (id_form, IdentitySource::GitHubNoReply),
                (Email::parse("old@me.test").unwrap(), IdentitySource::Manual),
            ],
            at(1),
        )
        .unwrap();
    fx.add_root("roots");
    fx.sync(10);

    // A repository-config address starts switched off: it may be a placeholder or
    // someone else's, carried in a copied `.git/config`.
    assert!(fx.commit_revision(&local).is_none());
    let local_email = Email::parse("local@me.test").unwrap();
    assert!(
        !fx.store
            .git_identities()
            .unwrap()
            .iter()
            .any(|i| i.email == local_email && i.enabled)
    );
    fx.store
        .set_git_identity_enabled(&local_email, true, at(11))
        .unwrap();
    let report = fx.sync(12);
    assert_eq!(report.revisions_added, 1, "switching it on rescans");

    for sha in [&global, &local, &noreply, &manual] {
        assert!(fx.commit_revision(sha).is_some(), "{sha}");
    }
    assert!(fx.commit_revision(&other).is_none());

    let identities = fx.store.git_identities().unwrap();
    let local_identity = identities
        .iter()
        .find(|i| i.email.as_str() == "local@me.test")
        .unwrap();
    assert!(matches!(
        local_identity.sources[0],
        IdentitySource::RepositoryGitConfig { .. }
    ));
    let global_identity = identities
        .iter()
        .find(|i| i.email.as_str() == "global@me.test")
        .unwrap();
    assert_eq!(global_identity.sources, [IdentitySource::GlobalGitConfig]);
}

#[test]
fn switching_an_identity_off_stops_collection_and_switching_it_on_rescans() {
    let mut fx = Fixture::new();
    let repo = fx.init("roots/app");
    fx.add_root("roots");
    let me = Email::parse(ME).unwrap();
    fx.sync(1);
    fx.store
        .set_git_identity_enabled(&me, false, at(2))
        .unwrap();
    let first = fx.commit(&repo, ME, "While off");
    fx.sync(3);
    assert!(fx.commit_revision(&first).is_none());

    // Switching it back on changes the fingerprint: the clone is collected from scratch,
    // so the commit made while it was off is found.
    fx.store.set_git_identity_enabled(&me, true, at(4)).unwrap();
    let report = fx.sync(5);
    assert_eq!(report.revisions_added, 1);
    assert!(fx.commit_revision(&first).is_some());
}

#[test]
fn repeated_and_restarted_syncs_are_incremental_and_never_duplicate() {
    let mut fx = Fixture::new();
    let repo = fx.init("roots/app");
    let first = fx.commit(&repo, ME, "First");
    fx.add_root("roots");
    let db = fx.path("worklog.db");
    let options = worklog_storage::StoreOptions::default();
    let mode = worklog_storage::OpenMode::ReadWriteMigrate;
    fx.store = worklog_storage::SqliteStore::open(&db, mode, options).unwrap();
    fx.add_root("roots");

    let one = fx.sync(1);
    assert_eq!((one.commits_walked, one.revisions_added), (1, 1));
    let again = fx.sync(2);
    assert_eq!(
        (again.commits_walked, again.revisions_added),
        (0, 0),
        "nothing new"
    );

    // Restart: a new connection to the same database resumes from the stored cursor.
    let second = fx.commit(&repo, ME, "Second");
    fx.store = worklog_storage::SqliteStore::open(&db, mode, options).unwrap();
    let restarted = fx.sync(3);
    assert_eq!(restarted.commits_walked, 1, "only the new commit is walked");
    assert_eq!(restarted.revisions_added, 1);
    assert_eq!(
        fx.store
            .evidence_history(&worklog_evidence::EvidenceItem::commit(&first).uid().clone())
            .unwrap()
            .len(),
        1
    );
    assert!(fx.commit_revision(&second).is_some());

    let run = fx.store.sync_run(restarted.run).unwrap();
    assert_eq!(run.status, SyncRunStatus::Ok);
    assert_eq!(run.revisions_added, 1);
}

#[test]
fn turning_bodies_on_adds_a_revision_and_off_keeps_history() {
    let mut fx = Fixture::new();
    let repo = fx.init("roots/app");
    fx.add_root("roots");
    fx.git_cmd(&repo, &["config", "user.name", "Me"]);
    let sha = {
        fs::write(repo.join("f"), "x").unwrap();
        fx.git_cmd(&repo, &["add", "-A"]);
        fx.git_cmd(
            &repo,
            &["commit", "-q", "-m", "Subject", "-m", "Why it changed"],
        );
        worklog_evidence::CommitSha::parse(&fx.git_cmd(&repo, &["rev-parse", "HEAD"])).unwrap()
    };
    fx.sync(1);
    assert_eq!(
        commit_attributes(&fx.commit_revision(&sha).unwrap()).body(),
        None
    );
    fx.store
        .set_retention_settings(worklog_evidence::RetentionSettings {
            store_own_bodies: true,
            max_age_days: None,
        })
        .unwrap();
    let report = fx.sync(2);
    assert_eq!(report.revisions_added, 1, "new content, new revision");
    let body = commit_attributes(&fx.commit_revision(&sha).unwrap())
        .body()
        .unwrap()
        .as_str()
        .to_owned();
    assert_eq!(body, "Why it changed");
}

#[test]
fn detached_head_commits_are_collected_and_abandoned_ones_are_a_known_limit() {
    let mut fx = Fixture::new();
    let repo = fx.init("roots/app");
    fx.commit(&repo, ME, "Base");
    fx.git_cmd(&repo, &["checkout", "-q", "--detach"]);
    let detached = fx.commit(&repo, ME, "On detached head");
    fx.add_root("roots");
    fx.sync(1);
    assert!(fx.commit_revision(&detached).is_some());
    assert_eq!(sighting_refs(&fx, &detached), ["HEAD"]);
    let status = &fx.store.git_repositories().unwrap()[0];
    assert_eq!(
        status.head,
        Some(HeadState::Detached {
            sha: detached.to_string()
        })
    );

    // Documented limitation (ADR-0009): a detached commit abandoned before a sync is
    // unreachable, and the reflog is not read.
    let abandoned = fx.commit(&repo, ME, "Abandoned");
    fx.git_cmd(&repo, &["checkout", "-q", "main"]);
    fx.sync(2);
    assert!(fx.commit_revision(&abandoned).is_none());
}

#[test]
fn worktrees_are_one_repository_and_their_heads_are_collected() {
    let mut fx = Fixture::new();
    let repo = fx.init("roots/app");
    fx.commit(&repo, ME, "Base");
    let wt = fx.path("roots/app-wt");
    let wt_text = wt.to_string_lossy().into_owned();
    fx.git_cmd(&repo, &["worktree", "add", "-q", "--detach", &wt_text]);
    let in_worktree = fx.commit(&wt, ME, "In worktree");
    let branch_wt = fx.path("roots/app-feature");
    let branch_text = branch_wt.to_string_lossy().into_owned();
    fx.git_cmd(
        &repo,
        &["worktree", "add", "-q", "-b", "feature", &branch_text],
    );
    let on_feature = fx.commit(&branch_wt, ME, "On feature");
    fx.add_root("roots");

    let report = fx.sync(1);
    assert_eq!(report.status, SyncRunStatus::Ok, "{report:?}");
    assert_eq!(
        report.repositories.len(),
        1,
        "three folders, one repository"
    );
    let status = &report.repositories[0];
    assert_eq!(status.worktree_count, 3);
    assert_eq!(status.clone, Some(clone_id(&repo)));

    assert!(sighting_refs(&fx, &in_worktree)[0].ends_with("/HEAD"));
    assert_eq!(sighting_refs(&fx, &on_feature), ["refs/heads/feature"]);
    let second = fx.sync(2);
    assert_eq!(second.revisions_added, 0);
}

#[test]
fn remotes_forks_and_ports_stay_distinct_and_credentials_are_dropped() {
    let mut fx = Fixture::new();
    let fork = fx.init("roots/fork");
    let root = fx.commit(&fork, ME, "Root");
    fx.git_cmd(
        &fork,
        &["remote", "add", "origin", "git@github.com:me/app.git"],
    );
    fx.git_cmd(
        &fork,
        &[
            "remote",
            "add",
            "upstream",
            "https://github.com/Org/App.git",
        ],
    );
    fx.git_cmd(
        &fork,
        &[
            "remote",
            "add",
            "internal",
            "https://me:secret-in-url@scm.example.com:8443/grp/sub/app.git",
        ],
    );
    fx.git_cmd(&fork, &["remote", "add", "local", "../elsewhere"]);
    // A clone of someone else's fork shares the root commit but no remote.
    let original = fx.path("roots/original");
    let fork_text = fork.to_string_lossy().into_owned();
    let original_text = original.to_string_lossy().into_owned();
    fx.git_cmd(
        &fx.base.clone(),
        &["clone", "-q", &fork_text, &original_text],
    );
    fx.git_cmd(
        &original,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/other-fork/app",
        ],
    );
    fx.add_root("roots");
    fx.sync(1);

    let stored = fx.store.local_clone(&clone_id(&fork)).unwrap().unwrap();
    let remotes = stored.clone.remotes();
    assert_eq!(
        remotes.len(),
        3,
        "the local-path remote is not a repository"
    );
    assert_eq!(remotes["origin"].to_string(), "github.com/me/app");
    assert_eq!(remotes["upstream"].to_string(), "github.com/org/app");
    assert_eq!(
        remotes["internal"].to_string(),
        "scm.example.com:8443/grp/sub/app"
    );

    // The fork and the original are different repositories, despite the shared root.
    let me = RemoteRepositoryKey::from_remote_url("https://github.com/me/app").unwrap();
    let org = RemoteRepositoryKey::from_remote_url("https://github.com/org/app").unwrap();
    assert_ne!(
        fx.store.remote_repository(&me).unwrap().unwrap().id,
        fx.store.remote_repository(&org).unwrap().unwrap().id
    );
    let theirs = RemoteRepositoryKey::from_remote_url("https://github.com/other-fork/app").unwrap();
    assert!(
        fx.store
            .remote_repository(&theirs)
            .unwrap()
            .unwrap()
            .repository
            .fork_parent()
            .is_none()
    );
    let other = fx.store.local_clone(&clone_id(&original)).unwrap().unwrap();
    let suggestion = CodebaseSuggestion::between(&stored.clone, &other.clone).unwrap();
    assert!(
        suggestion.shared_roots.contains(&root),
        "only a suggestion, never a merge"
    );
    // The commit is one item seen in both clones.
    assert_eq!(fx.store.clone_sightings(&root).unwrap().len(), 2);
}

#[test]
fn unicode_unusual_and_binary_paths_and_merges_are_recorded_exactly() {
    let mut fx = Fixture::new();
    let repo = fx.init("roots/app");
    let names = [
        "ünïcødé/naïve file.txt",
        "-leading-dash.md",
        "quote'and;semicolon.txt",
        "emoji 📄.md",
        "日本語/ファイル.rs",
    ];
    let files: Vec<(&str, &[u8])> = names.iter().map(|n| (*n, &b"one\ntwo\n"[..])).collect();
    let text = fx.commit_as(&repo, ME, ME, "Unicode paths", &files);
    let binary = fx.commit_as(
        &repo,
        ME,
        ME,
        "Binary",
        &[("image.bin", &[0_u8, 159, 146, 150, 0, 1, 2][..])],
    );
    fx.git_cmd(&repo, &["checkout", "-q", "-b", "side"]);
    fx.commit(&repo, COLLEAGUE, "Side work");
    fx.git_cmd(&repo, &["checkout", "-q", "main"]);
    fx.commit(&repo, ME, "Main work");
    fx.git_env(
        &repo,
        &["merge", "-q", "--no-ff", "--no-edit", "side"],
        &[
            ("GIT_AUTHOR_NAME", "Me".to_owned()),
            ("GIT_AUTHOR_EMAIL", ME.to_owned()),
            ("GIT_COMMITTER_NAME", "Me".to_owned()),
            ("GIT_COMMITTER_EMAIL", ME.to_owned()),
        ],
    );
    let merge =
        worklog_evidence::CommitSha::parse(&fx.git_cmd(&repo, &["rev-parse", "HEAD"])).unwrap();
    fx.add_root("roots");
    fx.sync(1);

    let revision = fx.commit_revision(&text).unwrap();
    let mut paths: Vec<&str> = commit_attributes(&revision)
        .files()
        .iter()
        .map(|f| f.path.as_str())
        .collect();
    paths.sort_unstable();
    let mut expected = names.to_vec();
    expected.sort_unstable();
    assert_eq!(paths, expected);

    let revision = fx.commit_revision(&binary).unwrap();
    let file = &commit_attributes(&revision).files()[0];
    assert_eq!(
        (file.lines_added, file.lines_removed),
        (None, None),
        "binary"
    );

    let revision = fx.commit_revision(&merge).unwrap();
    let commit = commit_attributes(&revision);
    assert_eq!(commit.parents().len(), 2, "merge commit");
    assert!(
        commit.files().is_empty(),
        "merged-in changes are not attributed to the merge"
    );
}

#[test]
fn excluded_clones_and_remotes_are_never_collected_and_forgotten_ones_return() {
    let mut fx = Fixture::new();
    let repo = fx.init("roots/app");
    let sha = fx.commit(&repo, ME, "Mine");
    let private = fx.init("roots/private");
    fx.git_cmd(
        &private,
        &[
            "remote",
            "add",
            "origin",
            "https://scm.example.com/secret/project",
        ],
    );
    let hidden = fx.commit(&private, ME, "Private");
    fx.store
        .exclude_remote_repository(
            &RemoteRepositoryKey::from_remote_url("https://scm.example.com/secret/project")
                .unwrap(),
            at(0),
        )
        .unwrap();
    fx.add_root("roots");
    fx.sync(1);
    assert!(fx.commit_revision(&sha).is_some());
    assert!(
        fx.commit_revision(&hidden).is_none(),
        "excluded remote: clone excluded"
    );

    let id = clone_id(&repo);
    let summary = exclude_repository(&mut fx.store, &id, at(2)).unwrap();
    assert_eq!(summary.items_deleted, 1);
    assert!(fx.commit_revision(&sha).is_none());
    let report = fx.sync(3);
    let status = report
        .repositories
        .iter()
        .find(|s| s.clone.as_ref() == Some(&id))
        .unwrap();
    assert_eq!(status.state, GitRepositoryState::Excluded);
    assert!(fx.commit_revision(&sha).is_none(), "stays excluded");

    forget_repository(&mut fx.store, &id, at(4)).unwrap();
    fx.sync(5);
    assert!(
        fx.commit_revision(&sha).is_some(),
        "found again after forgetting"
    );
}

#[test]
fn submodules_and_nested_repositories_are_separate_clones() {
    let mut fx = Fixture::new();
    let library = fx.init("lib-source");
    fx.commit(&library, ME, "Library");
    let app = fx.init("roots/app");
    fx.commit(&app, ME, "App");
    let library_text = library.to_string_lossy().into_owned();
    fx.git_cmd(
        &app,
        &["submodule", "add", "-q", &library_text, "vendor/lib"],
    );
    fx.add_root("roots");
    let report = fx.sync(1);
    assert_eq!(report.status, SyncRunStatus::Ok, "{report:?}");
    let mut found: Vec<_> = report
        .repositories
        .iter()
        .map(|s| s.clone.clone().unwrap())
        .collect();
    found.sort();
    assert_eq!(
        found,
        [clone_id(&app), clone_id(&app.join("vendor").join("lib"))]
    );
}

#[test]
fn unreadable_and_missing_repositories_get_actionable_errors_and_others_continue() {
    let mut fx = Fixture::new();
    let good = fx.init("roots/good");
    let sha = fx.commit(&good, ME, "Fine");
    let broken = fx.path("roots/broken");
    fs::create_dir_all(&broken).unwrap();
    fs::write(broken.join(".git"), "gitdir: C:/does/not/exist").unwrap();
    let gone = fx.path("manual/gone");
    fx.store
        .add_manual_git_repository(&gone.to_string_lossy(), at(0))
        .unwrap();
    fx.add_root("roots");

    let report = fx.sync(1);
    assert_eq!(report.status, SyncRunStatus::Partial);
    assert!(
        fx.commit_revision(&sha).is_some(),
        "the readable repository is collected"
    );
    let by_path = |p: &std::path::Path| {
        report
            .repositories
            .iter()
            .find(|s| clone_id(std::path::Path::new(&s.path)) == clone_id(p))
            .unwrap()
            .clone()
    };
    let broken_status = by_path(&broken);
    assert_eq!(broken_status.state, GitRepositoryState::Unreadable);
    assert_eq!(
        broken_status.error_code.as_deref(),
        Some("not_a_repository")
    );
    assert!(broken_status.error_detail.unwrap().contains(".git"));
    let gone_status = by_path(&gone);
    assert_eq!(gone_status.error_code.as_deref(), Some("path_not_found"));

    // A repository deleted from disk is marked missing; its evidence stays.
    fs::remove_dir_all(&good).unwrap();
    fx.sync(2);
    let statuses = fx.store.git_repositories().unwrap();
    let good_status = statuses
        .iter()
        .find(|s| clone_id(std::path::Path::new(&s.path)) == clone_id(&good))
        .unwrap();
    assert_eq!(good_status.state, GitRepositoryState::Missing);
    assert!(fx.commit_revision(&sha).is_some());
}

#[test]
fn manual_repositories_outside_scan_roots_are_collected() {
    let mut fx = Fixture::new();
    let repo = fx.init("elsewhere/app");
    let sha = fx.commit(&repo, ME, "Mine");
    fx.store
        .add_manual_git_repository(&repo.to_string_lossy(), at(0))
        .unwrap();
    let report = fx.sync(1);
    assert_eq!(report.status, SyncRunStatus::Ok);
    assert!(fx.commit_revision(&sha).is_some());
}

#[test]
fn git_limits_turn_into_explicit_repository_errors() {
    let mut fx = Fixture::with_global_email(None);
    let git = fx.git.clone().with_limits(worklog_git::GitLimits {
        timeout: std::time::Duration::from_secs(30),
        max_output_bytes: 8,
    });
    let repo = fx.init("roots/app");
    fx.commit(&repo, ME, "Mine");
    fx.add_root("roots");
    let report = worklog_git::sync_local_git(
        &mut fx.store,
        &git,
        &worklog_git::ScanOptions::default(),
        at(1),
    );
    // The tiny output cap stops Git while locating the repository: the repository fails
    // with an output-limit error, and the run is partial rather than silently empty.
    let report = report.unwrap();
    assert_eq!(report.status, SyncRunStatus::Partial);
    assert_eq!(
        report.repositories[0].error_code.as_deref(),
        Some("git_output_limit")
    );
}
