//! Reading your commits from one repository (ADR-0013).
//!
//! Two passes keep other people's commits out of memory as far as possible:
//!
//! 1. `log --source --format=%H %S %ae` over every ref and worktree HEAD, minus the tips
//!    already collected: hash, ref and author email only. Commits whose **author** email
//!    is not an enabled identity are dropped here; their messages and files are never
//!    read.
//! 2. `log --no-walk --numstat` for your commits only: parents, times, names, subject,
//!    body and per-file line counts. Never a diff or file content.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use chrono::{DateTime, TimeZone, Utc};
use worklog_evidence::{
    Actor, Authorship, CommitFacts, CommitSha, FileChange, IdentitySet, RetentionSettings,
};

use crate::error::GitError;
use crate::runner::{FIELD, Git, GitCommand, RECORD};

/// Commits per details call (hashes go through stdin, so this only bounds output size).
const DETAILS_BATCH: usize = 500;

/// One of your commits as read from Git.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectedCommit {
    /// Its hash.
    pub sha: CommitSha,
    /// The ref it was reached from in this sync (`refs/heads/main`, `HEAD`,
    /// `worktrees/<name>/HEAD` for another worktree's HEAD, `refs/remotes/…`).
    pub reached_from: String,
    /// What Git says about it, before attribution.
    pub facts: CommitFacts,
}

/// The result of collecting one repository.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Collected {
    /// Your new commits, newest first.
    pub commits: Vec<CollectedCommit>,
    /// Commits walked (yours and others').
    pub walked: usize,
    /// Tips at the start of this collection: the next sync starts from them.
    pub tips: BTreeSet<CommitSha>,
}

fn sha(text: &str) -> Result<CommitSha, GitError> {
    CommitSha::parse(text).map_err(|_| GitError::UnexpectedOutput {
        what: "commit hash",
    })
}

/// The commit every ref and worktree HEAD points at, except stash, notes and rewrite
/// backups.
pub(crate) fn tips(git: &Git, folder: &Path) -> Result<BTreeSet<CommitSha>, GitError> {
    String::from_utf8_lossy(&git.run(Some(folder), GitCommand::Tips, None)?)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(sha)
        .collect()
}

/// Collects your commits not reachable from `known_tips`.
///
/// The tips are read **before** the walk. A commit made while the walk runs may be
/// walked now and again next time; storage deduplicates it, so nothing is lost or doubled.
pub(crate) fn collect(
    git: &Git,
    folder: &Path,
    identities: &IdentitySet,
    retention: &RetentionSettings,
    known_tips: &BTreeSet<CommitSha>,
) -> Result<Collected, GitError> {
    let tips = tips(git, folder)?;
    let mut stdin = String::new();
    for tip in known_tips {
        stdin.push('^');
        stdin.push_str(tip.as_str());
        stdin.push('\n');
    }
    let output = git.run(Some(folder), GitCommand::LogAuthors, Some(stdin.as_bytes()))?;
    let mut walked = 0;
    let mut mine: Vec<(CommitSha, String)> = Vec::new();
    for record in output.split(|byte| *byte == 0) {
        let record = String::from_utf8_lossy(record);
        let record = record.trim_start_matches('\n');
        if record.is_empty() {
            continue;
        }
        walked += 1;
        let mut fields = record.splitn(3, char::from(FIELD));
        let (Some(hash), Some(reached_from), Some(author_email)) =
            (fields.next(), fields.next(), fields.next())
        else {
            return Err(GitError::UnexpectedOutput {
                what: "log authors",
            });
        };
        if identities.classify_author(author_email) == Authorship::SelfAuthored {
            mine.push((sha(hash)?, reached_from.to_owned()));
        }
    }

    let mut commits = Vec::with_capacity(mine.len());
    for batch in mine.chunks(DETAILS_BATCH) {
        let stdin: String = batch.iter().map(|(hash, _)| format!("{hash}\n")).collect();
        let output = git.run(Some(folder), GitCommand::LogDetails, Some(stdin.as_bytes()))?;
        let mut details: HashMap<CommitSha, CommitFacts> =
            parse_details(&output, retention)?.into_iter().collect();
        for (hash, reached_from) in batch {
            let facts = details.remove(hash).ok_or(GitError::UnexpectedOutput {
                what: "log details",
            })?;
            commits.push(CollectedCommit {
                sha: hash.clone(),
                reached_from: reached_from.clone(),
                facts,
            });
        }
    }
    Ok(Collected {
        commits,
        walked,
        tips,
    })
}

fn timestamp(text: &str) -> Result<DateTime<Utc>, GitError> {
    text.parse::<i64>()
        .ok()
        .and_then(|seconds| Utc.timestamp_opt(seconds, 0).single())
        .ok_or(GitError::UnexpectedOutput {
            what: "commit time",
        })
}

/// Parses the details format: `\x1e` + header fields separated by `\x1f` + NUL, then
/// optional `added\tremoved\tpath\0` entries (each may be preceded by a newline).
pub(crate) fn parse_details(
    output: &[u8],
    retention: &RetentionSettings,
) -> Result<Vec<(CommitSha, CommitFacts)>, GitError> {
    let unexpected = GitError::UnexpectedOutput {
        what: "log details",
    };
    let mut commits = Vec::new();
    let mut rest = output;
    while !rest.is_empty() {
        let [RECORD, tail @ ..] = rest else {
            return Err(unexpected);
        };
        let header_end = tail
            .iter()
            .position(|b| *b == 0)
            .ok_or(unexpected.clone())?;
        let header = String::from_utf8_lossy(&tail[..header_end]);
        rest = &tail[header_end + 1..];

        let fields: Vec<&str> = header.splitn(10, char::from(FIELD)).collect();
        let [
            hash,
            parents,
            authored,
            committed,
            author_email,
            author_name,
            committer_email,
            committer_name,
            subject,
            body,
        ] = fields.as_slice()
        else {
            return Err(unexpected);
        };
        let mut files = Vec::new();
        loop {
            while let [b'\n', tail @ ..] = rest {
                rest = tail;
            }
            if rest.is_empty() || rest[0] == RECORD {
                break;
            }
            let end = rest
                .iter()
                .position(|b| *b == 0)
                .ok_or(unexpected.clone())?;
            files.push(parse_numstat(&rest[..end]).ok_or(unexpected.clone())?);
            rest = &rest[end + 1..];
        }
        let facts = CommitFacts {
            author_email: (*author_email).to_owned(),
            author_name: (*author_name).to_owned(),
            committer_email: (*committer_email).to_owned(),
            committer_name: (*committer_name).to_owned(),
            parents: parents
                .split_whitespace()
                .map(sha)
                .collect::<Result<_, _>>()?,
            authored_at: timestamp(authored)?,
            committed_at: timestamp(committed)?,
            subject: (*subject).to_owned(),
            // Only your own non-blank bodies, and only when body storage is on.
            body: retention.admit_body(&Actor::Me, body.trim_end()),
            files,
        };
        commits.push((sha(hash)?, facts));
    }
    Ok(commits)
}

/// One `--numstat -z` entry: `added\tremoved\tpath`; binary files show `-` counts.
fn parse_numstat(entry: &[u8]) -> Option<FileChange> {
    let text = String::from_utf8_lossy(entry);
    let mut parts = text.splitn(3, '\t');
    let added = parts.next()?;
    let removed = parts.next()?;
    let path = parts.next()?;
    if path.is_empty() {
        return None;
    }
    let count = |value: &str| -> Option<Option<u32>> {
        if value == "-" {
            Some(None)
        } else {
            value.parse().ok().map(Some)
        }
    };
    Some(FileChange {
        path: path.to_owned(),
        lines_added: count(added)?,
        lines_removed: count(removed)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn details(records: &[(&str, &[&str])]) -> Vec<u8> {
        let mut out = Vec::new();
        for (header, files) in records {
            out.push(RECORD);
            out.extend_from_slice(header.as_bytes());
            out.push(0);
            if !files.is_empty() {
                out.push(b'\n');
            }
            for file in *files {
                out.extend_from_slice(file.as_bytes());
                out.push(0);
            }
        }
        out
    }

    fn header(hash: char, body: &str) -> String {
        let h = hash.to_string().repeat(40);
        let p = "b".repeat(40);
        format!(
            "{h}\x1f{p}\x1f1700000000\x1f1700000060\x1fme@x\x1fMe\x1fme@x\x1fMe\x1fSubject\x1f{body}"
        )
    }

    #[test]
    fn parses_records_files_binary_counts_and_merges() {
        let one = header('a', "Body line\n");
        let merge = header('c', "");
        let output = details(&[
            (&one, &["1\t2\tsrc/ü file.rs", "-\t-\timg.png"]),
            (&merge, &[]),
        ]);
        let parsed = parse_details(&output, &RetentionSettings::default()).unwrap();
        assert_eq!(parsed.len(), 2);
        let facts = &parsed[0].1;
        assert_eq!(facts.files[0].path, "src/ü file.rs");
        assert_eq!(facts.files[0].lines_added, Some(1));
        assert_eq!(facts.files[1].lines_added, None);
        assert_eq!(facts.files[1].lines_removed, None);
        assert_eq!(facts.body, None, "bodies are off by default");
        assert!(parsed[1].1.files.is_empty());
    }

    #[test]
    fn bodies_follow_the_retention_setting() {
        let output = details(&[(&header('a', "Why it changed\n"), &[])]);
        let on = RetentionSettings {
            store_own_bodies: true,
            max_age_days: None,
        };
        let parsed = parse_details(&output, &on).unwrap();
        assert_eq!(
            parsed[0].1.body.as_ref().unwrap().as_str(),
            "Why it changed"
        );
    }

    #[test]
    fn malformed_output_is_an_error_not_a_guess() {
        for bad in [&b"garbage"[..], b"\x1eno-nul", b"\x1ea\x1fb\0"] {
            assert!(parse_details(bad, &RetentionSettings::default()).is_err());
        }
    }
}
