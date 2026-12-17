//! Shared fixtures: temporary repositories built with the real `git.exe`, an isolated
//! Git configuration (never the user's `~/.gitconfig` or system config), and a store.
#![allow(dead_code, reason = "each test binary uses a subset")]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use chrono::{DateTime, TimeZone, Utc};
use tempfile::TempDir;
use worklog_evidence::{CommitSha, EvidenceAttributes, EvidenceItem, EvidenceRevision};
use worklog_git::{Git, GitSyncReport, ScanOptions, sync_local_git};
use worklog_storage::SqliteStore;

pub const ME: &str = "me@home.test";
pub const COLLEAGUE: &str = "colleague@work.test";

pub struct Fixture {
    pub dir: TempDir,
    /// The temporary folder's long, canonical path (no 8.3 short names).
    pub base: PathBuf,
    pub global_config: PathBuf,
    pub git: Git,
    pub store: SqliteStore,
    clock: i64,
}

pub fn at(minute: i64) -> DateTime<Utc> {
    Utc.timestamp_opt(1_765_000_000 + minute * 60, 0)
        .single()
        .unwrap()
}

impl Fixture {
    /// A fixture whose global Git configuration has `user.email = ME`.
    pub fn new() -> Self {
        Self::with_global_email(Some(ME))
    }

    pub fn with_global_email(email: Option<&str>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = long_path(dir.path());
        let global_config = base.join("global.gitconfig");
        let mut text = String::new();
        if let Some(email) = email {
            text.push_str(&format!("[user]\n\temail = {email}\n\tname = Me\n"));
        }
        fs::write(&global_config, text).unwrap();
        let git = Git::locate(None)
            .unwrap()
            .with_isolated_config(&global_config);
        Self {
            dir,
            base,
            global_config,
            git,
            store: SqliteStore::open_in_memory().unwrap(),
            clock: 0,
        }
    }

    pub fn path(&self, relative: &str) -> PathBuf {
        self.base.join(relative)
    }

    /// Runs a test-setup Git command (never used by the collector).
    pub fn git_cmd(&self, dir: &Path, args: &[&str]) -> String {
        self.git_env(dir, args, &[])
    }

    /// Runs plain Git and ignores its exit status (for control runs that may fail).
    pub fn git_unchecked(&self, dir: &Path, args: &[&str]) {
        let _ = Command::new(self.git.path())
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", &self.global_config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
    }

    pub fn git_env(&self, dir: &Path, args: &[&str], env: &[(&str, String)]) -> String {
        let mut command = Command::new(self.git.path());
        command
            .args([
                "-c",
                "core.autocrlf=false",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "init.defaultBranch=main",
                "-c",
                "protocol.file.allow=always",
            ])
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", &self.global_config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE");
        for (key, value) in env {
            command.env(key, value);
        }
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    pub fn init(&self, relative: &str) -> PathBuf {
        let path = self.path(relative);
        fs::create_dir_all(&path).unwrap();
        self.git_cmd(&path, &["init", "-q"]);
        path
    }

    /// Writes `files` and commits them with the given author and committer.
    pub fn commit_as(
        &mut self,
        repo: &Path,
        author: &str,
        committer: &str,
        message: &str,
        files: &[(&str, &[u8])],
    ) -> CommitSha {
        for (name, content) in files {
            let file = repo.join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, content).unwrap();
        }
        self.git_cmd(repo, &["add", "-A"]);
        self.clock += 1;
        let date = format!("{} +0000", 1_765_000_000 + self.clock * 60);
        let name = |email: &str| email.split('@').next().unwrap().to_owned();
        self.git_env(
            repo,
            &["commit", "-q", "--allow-empty", "-m", message],
            &[
                ("GIT_AUTHOR_NAME", name(author)),
                ("GIT_AUTHOR_EMAIL", author.to_owned()),
                ("GIT_AUTHOR_DATE", date.clone()),
                ("GIT_COMMITTER_NAME", name(committer)),
                ("GIT_COMMITTER_EMAIL", committer.to_owned()),
                ("GIT_COMMITTER_DATE", date),
            ],
        );
        CommitSha::parse(&self.git_cmd(repo, &["rev-parse", "HEAD"])).unwrap()
    }

    pub fn commit(&mut self, repo: &Path, author: &str, message: &str) -> CommitSha {
        let file = format!("{}.txt", message.replace(' ', "_"));
        self.commit_as(
            repo,
            author,
            author,
            message,
            &[(&file, message.as_bytes())],
        )
    }

    pub fn add_root(&mut self, relative: &str) {
        let root = self.path(relative);
        self.store
            .add_git_scan_root(&root.to_string_lossy(), at(0))
            .unwrap();
    }

    pub fn sync(&mut self, minute: i64) -> GitSyncReport {
        sync_local_git(
            &mut self.store,
            &self.git,
            &ScanOptions::default(),
            at(minute),
        )
        .unwrap()
    }

    pub fn commit_revision(&self, sha: &CommitSha) -> Option<EvidenceRevision> {
        let uid = EvidenceItem::commit(sha).uid().clone();
        self.store
            .evidence_history(&uid)
            .unwrap()
            .into_iter()
            .last()
    }
}

/// The canonical form of an existing path without the `\\?\` prefix.
pub fn long_path(path: &Path) -> PathBuf {
    let canonical = path.canonicalize().unwrap();
    let text = canonical.to_string_lossy();
    PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text).to_owned())
}

/// Unwraps a commit revision's attributes.
pub fn commit_attributes(revision: &EvidenceRevision) -> &worklog_evidence::CommitAttributes {
    match revision.attributes() {
        EvidenceAttributes::Commit(commit) => commit,
        other => panic!("not a commit: {other:?}"),
    }
}

/// Every file under `root` (links not followed) with its bytes.
pub fn snapshot(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let entry = entry.unwrap();
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                stack.push(entry.path());
            } else if kind.is_file() {
                files.insert(
                    entry.path().strip_prefix(root).unwrap().to_path_buf(),
                    fs::read(entry.path()).unwrap(),
                );
            }
        }
    }
    files
}
