//! A repository whose configuration tries to make Git run programs, and checks that the
//! collector leaves repositories untouched and keeps secrets and content out of storage.
#![expect(clippy::unwrap_used, reason = "test helpers fail loudly")]

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use common::{COLLEAGUE, Fixture, ME, snapshot};
use worklog_evidence::SyncRunStatus;

/// Writes a script that records its first argument as a marker file, and returns its
/// path in the form Git's shell understands.
fn evil_script(dir: &Path, markers: &Path) -> String {
    let script = dir.join("evil.sh");
    let markers = markers.to_string_lossy().replace('\\', "/");
    fs::write(
        &script,
        format!("#!/bin/sh\necho ran > \"{markers}/$1\"\nexit 0\n"),
    )
    .unwrap();
    script.to_string_lossy().replace('\\', "/")
}

fn markers(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

const HOOKS: &[&str] = &[
    "pre-commit",
    "post-commit",
    "post-checkout",
    "post-merge",
    "pre-push",
    "post-rewrite",
    "reference-transaction",
    "post-index-change",
    "fsmonitor-watchman",
    "pre-auto-gc",
];

/// Makes `repo` hostile: every configuration key that can run a program points at the
/// marker script. Done after the commits, so setting the repository up runs nothing.
fn make_hostile(fx: &Fixture, repo: &Path, evil: &str, scripts: &Path) {
    let run = |name: &str| format!("'{evil}' {name}");
    let hooks = scripts.join("hooks");
    fs::create_dir_all(&hooks).unwrap();
    for hook in HOOKS {
        fs::write(
            hooks.join(hook),
            format!("#!/bin/sh\n'{evil}' hook-{hook}\n"),
        )
        .unwrap();
    }
    let settings: Vec<(String, String)> = vec![
        ("core.fsmonitor".into(), run("fsmonitor")),
        ("core.pager".into(), run("pager")),
        ("pager.log".into(), run("pager-log")),
        ("pager.rev-list".into(), run("pager-rev-list")),
        ("diff.external".into(), run("diff-external")),
        ("diff.evil.textconv".into(), run("textconv")),
        ("diff.evil.command".into(), run("diff-command")),
        ("filter.evil.clean".into(), run("filter-clean")),
        ("filter.evil.smudge".into(), run("filter-smudge")),
        ("filter.evil.process".into(), run("filter-process")),
        ("log.showSignature".into(), "true".into()),
        ("gpg.program".into(), evil.to_owned()),
        ("core.sshCommand".into(), run("ssh")),
        ("core.askPass".into(), evil.to_owned()),
        (
            "credential.helper".into(),
            format!("!{}", run("credential")),
        ),
        ("core.alternateRefsCommand".into(), run("alternate-refs")),
        ("core.editor".into(), run("editor")),
        (
            "core.hooksPath".into(),
            hooks.to_string_lossy().replace('\\', "/"),
        ),
        (
            "remote.origin.url".into(),
            "ssh://git@scm.example.com:2222/team/app.git".into(),
        ),
        ("remote.origin.uploadpack".into(), run("uploadpack")),
        ("protocol.allow".into(), "always".into()),
        ("core.untrackedCache".into(), "true".into()),
        ("gc.auto".into(), "1".into()),
        ("log.mailmap".into(), "true".into()),
        ("mailmap.file".into(), "does-not-exist".into()),
    ];
    for (key, value) in &settings {
        fx.git_cmd(repo, &["config", key, value]);
    }
    fs::write(repo.join(".gitattributes"), "* diff=evil filter=evil\n").unwrap();
}

#[test]
fn hostile_repository_configuration_never_runs_a_program_and_nothing_changes() {
    let mut fx = Fixture::new();
    let scripts = fx.path("scripts");
    let marker_dir = fx.path("markers");
    fs::create_dir_all(&scripts).unwrap();
    fs::create_dir_all(&marker_dir).unwrap();
    let evil = evil_script(&scripts, &marker_dir);

    let repo = fx.init("roots/hostile");
    fx.commit(&repo, ME, "First");
    let second = fx.commit_as(&repo, ME, ME, "Second", &[("code.rs", b"fn main() {}\n")]);
    make_hostile(&fx, &repo, &evil, &scripts);

    // Control: the configuration is effective when Git is run normally, so the check
    // below is meaningful.
    fx.git_unchecked(&repo, &["diff", "--ext-diff", "HEAD~1", "HEAD"]);
    fx.git_unchecked(&repo, &["log", "-p", "-1", "--no-ext-diff"]);
    fx.git_unchecked(&repo, &["status"]);
    let no_filter = [
        "-c",
        "filter.evil.process=",
        "-c",
        "filter.evil.clean=",
        "-c",
        "filter.evil.smudge=",
    ];
    let with = |extra: &[&'static str]| -> Vec<&'static str> {
        let mut args = no_filter.to_vec();
        args.extend_from_slice(extra);
        args
    };
    fx.git_unchecked(&repo, &with(&["diff", "--ext-diff", "HEAD~1", "HEAD"]));
    fx.git_unchecked(&repo, &with(&["log", "-p", "-1", "--no-ext-diff"]));
    fx.git_unchecked(
        &repo,
        &with(&["commit", "-q", "--allow-empty", "-m", "Control"]),
    );
    let triggered = markers(&marker_dir);
    // The per-driver diff command wins over diff.external for attributed files.
    for expected in [
        "diff-command",
        "filter-process",
        "fsmonitor",
        "hook-pre-commit",
        "textconv",
    ] {
        assert!(
            triggered.iter().any(|m| m == expected),
            "control {expected}: {triggered:?}"
        );
    }
    for marker in &triggered {
        fs::remove_file(marker_dir.join(marker)).unwrap();
    }

    let before = snapshot(&repo);
    fx.add_root("roots");
    let report = fx.sync(1);
    assert_eq!(report.status, SyncRunStatus::Ok, "{report:?}");
    assert!(fx.commit_revision(&second).is_some(), "still collected");

    assert_eq!(markers(&marker_dir), Vec::<String>::new(), "no program ran");
    let after = snapshot(&repo);
    assert_eq!(
        before.keys().collect::<Vec<_>>(),
        after.keys().collect::<Vec<_>>(),
        "no file created or deleted, including in .git"
    );
    for (path, bytes) in &before {
        assert!(after[path] == *bytes, "{} changed", path.display());
    }

    // A second, incremental sync is just as inert.
    fx.sync(2);
    assert_eq!(markers(&marker_dir), Vec::<String>::new());
    assert_eq!(snapshot(&repo), after);
}

#[test]
fn collecting_leaves_ordinary_repositories_and_global_config_byte_for_byte_unchanged() {
    let mut fx = Fixture::new();
    let repo = fx.init("roots/app");
    fx.commit(&repo, ME, "One");
    fx.git_cmd(&repo, &["checkout", "-q", "-b", "topic"]);
    fx.commit(&repo, COLLEAGUE, "Two");
    let worktree = fx.path("roots/app-wt");
    let worktree_text = worktree.to_string_lossy().into_owned();
    fx.git_cmd(
        &repo,
        &["worktree", "add", "-q", "--detach", &worktree_text, "main"],
    );
    fs::write(repo.join("untracked.txt"), "local edit").unwrap();
    fs::write(repo.join("One.txt"), "modified, not staged").unwrap();
    let global_before = fs::read(&fx.global_config).unwrap();
    let repo_before = snapshot(&repo);
    let worktree_before = snapshot(&worktree);

    fx.add_root("roots");
    fx.sync(1);
    fx.sync(2);

    assert_eq!(snapshot(&repo), repo_before);
    assert_eq!(snapshot(&worktree), worktree_before);
    assert_eq!(fs::read(&fx.global_config).unwrap(), global_before);
}

fn database_bytes(db: &Path) -> Vec<u8> {
    let mut bytes = Vec::new();
    for suffix in ["", "-wal"] {
        let path = PathBuf::from(format!("{}{suffix}", db.display()));
        if let Ok(data) = fs::read(&path) {
            bytes.extend(data);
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
fn credentials_source_code_bodies_and_other_people_never_reach_the_database() {
    let mut fx = Fixture::new();
    let db = fx.path("worklog.db");
    fx.store = worklog_storage::SqliteStore::open(
        &db,
        worklog_storage::OpenMode::ReadWriteMigrate,
        worklog_storage::StoreOptions::default(),
    )
    .unwrap();
    let repo = fx.init("roots/app");
    fx.git_cmd(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "https://me:PasswordInRemoteUrl@scm.example.com:8443/team/app.git",
        ],
    );
    fx.git_cmd(&repo, &["config", "user.name", "Me"]);
    fs::write(repo.join("lib.rs"), "const SOURCE_CODE_MARKER: u8 = 1;\n").unwrap();
    fx.git_cmd(&repo, &["add", "-A"]);
    fx.git_cmd(
        &repo,
        &[
            "commit",
            "-q",
            "-m",
            "Visible subject",
            "-m",
            "BODY_TEXT_MARKER",
        ],
    );
    fx.commit_as(
        &repo,
        "secret.colleague@work.test",
        ME,
        "COLLEAGUE_SUBJECT_MARKER",
        &[("theirs.rs", b"THEIR_CODE_MARKER")],
    );
    fx.add_root("roots");
    fx.sync(1);
    drop(std::mem::replace(
        &mut fx.store,
        worklog_storage::SqliteStore::open_in_memory().unwrap(),
    ));

    let bytes = database_bytes(&db);
    assert!(
        contains(&bytes, "Visible subject"),
        "sanity: the commit is stored"
    );
    for forbidden in [
        "PasswordInRemoteUrl",
        "SOURCE_CODE_MARKER",
        "THEIR_CODE_MARKER",
        "BODY_TEXT_MARKER",
        "COLLEAGUE_SUBJECT_MARKER",
        "secret.colleague",
    ] {
        assert!(
            !contains(&bytes, forbidden),
            "{forbidden} reached the database"
        );
    }
}
