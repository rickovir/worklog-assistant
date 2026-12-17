//! Reading what a repository is: where it lives, its worktrees and HEADs, remotes, root
//! commits and Git identities. Read-only Git calls only.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use worklog_evidence::{
    CommitSha, Email, IdentitySource, LocalClone, LocalCloneId, RemoteRepositoryKey,
};
use worklog_storage::HeadState;

use crate::error::GitError;
use crate::runner::{Git, GitCommand};

/// Where a candidate folder's repository lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Location {
    /// The worktree the folder is the top level of.
    pub toplevel: PathBuf,
    /// This worktree's own Git directory.
    pub git_dir: PathBuf,
    /// The shared Git directory (the same for every worktree of a repository).
    pub common_dir: PathBuf,
}

/// One worktree of a repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    /// Its folder (`None` for a bare main repository).
    pub path: Option<PathBuf>,
    /// What its HEAD points at.
    pub head: HeadState,
}

/// A readable repository: one clone with all its worktrees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repository {
    /// The clone as stored (identity: main worktree path).
    pub clone: LocalClone,
    /// Main worktree first, then linked worktrees.
    pub worktrees: Vec<Worktree>,
    /// Remotes whose URL is not a remote repository (local paths, `file://`) or could
    /// not be parsed. Names only.
    pub ignored_remotes: Vec<String>,
}

impl Location {
    /// Whether this is the repository's main worktree (not a linked one).
    pub(crate) fn is_main(&self) -> bool {
        same_path(&self.git_dir, &self.common_dir)
    }
}

impl Repository {
    /// The main worktree's folder, or the Git directory of a bare repository.
    #[must_use]
    pub fn path(&self) -> &str {
        self.clone.worktree_path()
    }

    /// The main worktree's HEAD.
    #[must_use]
    pub fn head(&self) -> Option<&HeadState> {
        self.worktrees.first().map(|worktree| &worktree.head)
    }
}

/// Converts Git's forward-slash Windows paths to the usual form.
pub(crate) fn native_path(text: &str) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(text.replace('/', "\\"))
    } else {
        PathBuf::from(text)
    }
}

/// Whether two paths name the same folder. Canonicalising resolves 8.3 short names
/// (`JOHNDO~1`) and case, which Git reports in their long form.
pub(crate) fn same_path(a: &Path, b: &Path) -> bool {
    if let (Ok(a), Ok(b)) = (a.canonicalize(), b.canonicalize()) {
        return a == b;
    }
    match (
        LocalCloneId::from_worktree_path(&a.to_string_lossy()),
        LocalCloneId::from_worktree_path(&b.to_string_lossy()),
    ) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn lines(output: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(output)
        .lines()
        .map(|line| line.trim_end_matches('\r').to_owned())
        .collect()
}

fn nul_fields(output: &[u8]) -> Vec<String> {
    output
        .split(|byte| *byte == 0)
        .map(|field| String::from_utf8_lossy(field).into_owned())
        .collect()
}

/// Locates the repository of a candidate folder. The folder must be the top level of a
/// worktree: a `.git` file pointing at another repository's worktree, or an enclosing
/// repository found by Git's upward search, is reported as not a repository.
pub(crate) fn locate(git: &Git, folder: &Path) -> Result<Location, GitError> {
    let output = git.run(Some(folder), GitCommand::RevParseLocation, None)?;
    let lines = lines(&output);
    let [toplevel, git_dir, common_dir, bare] = lines.as_slice() else {
        return Err(GitError::UnexpectedOutput { what: "rev-parse" });
    };
    if bare != "false" {
        return Err(GitError::UnexpectedOutput { what: "rev-parse" });
    }
    let toplevel = native_path(toplevel);
    if !same_path(&toplevel, folder) {
        return Err(GitError::Refused {
            code: None,
            refusal: crate::error::GitRefusal::NotARepository,
        });
    }
    Ok(Location {
        toplevel,
        git_dir: native_path(git_dir),
        common_dir: native_path(common_dir),
    })
}

/// Parses `worktree list --porcelain -z`.
pub(crate) fn parse_worktrees(output: &[u8]) -> Result<Vec<Worktree>, GitError> {
    let unexpected = GitError::UnexpectedOutput {
        what: "worktree list",
    };
    let mut worktrees = Vec::new();
    let mut path: Option<Option<PathBuf>> = None;
    let mut sha: Option<String> = None;
    let mut branch: Option<String> = None;
    let mut detached = false;
    let mut bare = false;
    for field in nul_fields(output) {
        if field.is_empty() {
            // End of one worktree's record.
            if let Some(worktree_path) = path.take() {
                let head = head_state(sha.take(), branch.take(), detached);
                worktrees.push(Worktree {
                    path: if bare { None } else { worktree_path },
                    head,
                });
            }
            detached = false;
            bare = false;
            continue;
        }
        if let Some(rest) = field.strip_prefix("worktree ") {
            path = Some(Some(native_path(rest)));
        } else if let Some(rest) = field.strip_prefix("HEAD ") {
            sha = Some(rest.to_owned());
        } else if let Some(rest) = field.strip_prefix("branch ") {
            branch = Some(rest.to_owned());
        } else if field == "detached" {
            detached = true;
        } else if field == "bare" {
            bare = true;
        }
        // `locked`, `prunable` and their reasons are not needed.
    }
    if worktrees.is_empty() {
        return Err(unexpected);
    }
    Ok(worktrees)
}

fn head_state(sha: Option<String>, branch: Option<String>, detached: bool) -> HeadState {
    let sha = sha.filter(|sha| !sha.is_empty() && !sha.bytes().all(|b| b == b'0'));
    match (branch, sha) {
        (Some(name), sha) if !detached => {
            if sha.is_none() {
                HeadState::Unborn
            } else {
                HeadState::Branch { name, sha }
            }
        }
        (_, Some(sha)) => HeadState::Detached { sha },
        (_, None) => HeadState::Unborn,
    }
}

/// Parses `config -z --get-regexp ^remote\..*\.url$`: `remote.<name>.url\n<url>\0`. The
/// first URL of each remote is used. Remote names can contain dots.
pub(crate) fn parse_remote_urls(output: &[u8]) -> Vec<(String, String)> {
    let mut seen = BTreeSet::new();
    let mut remotes = Vec::new();
    for entry in nul_fields(output) {
        let Some((key, url)) = entry.split_once('\n') else {
            continue;
        };
        let Some(name) = key
            .strip_prefix("remote.")
            .and_then(|rest| rest.strip_suffix(".url"))
        else {
            continue;
        };
        if !name.is_empty() && seen.insert(name.to_owned()) {
            remotes.push((name.to_owned(), url.to_owned()));
        }
    }
    remotes
}

/// Parses `config -z --show-scope --get-all user.email`: `scope\0value\0` pairs.
pub(crate) fn parse_scoped_emails(output: &[u8]) -> Vec<(String, String)> {
    let fields = nul_fields(output);
    fields
        .chunks(2)
        .filter_map(|pair| match pair {
            [scope, value] if !scope.is_empty() => Some((scope.clone(), value.clone())),
            _ => None,
        })
        .collect()
}

/// Your addresses from the global configuration (`git config --global`).
pub(crate) fn global_identities(git: &Git) -> Result<Vec<(Email, IdentitySource)>, GitError> {
    let output = git.run(None, GitCommand::GlobalEmails, None)?;
    Ok(nul_fields(&output)
        .iter()
        .filter_map(|value| Email::parse(value).ok())
        .map(|email| (email, IdentitySource::GlobalGitConfig))
        .collect())
}

/// Your addresses from one repository's configuration: local and worktree scope
/// (including `includeIf` files they pull in) become repository identities; global
/// scope (including global `includeIf`) is the global identity. System and
/// command-line scope are not identities.
pub(crate) fn repository_identities(
    git: &Git,
    folder: &Path,
    clone: &LocalCloneId,
) -> Result<Vec<(Email, IdentitySource)>, GitError> {
    let output = git.run(Some(folder), GitCommand::ScopedEmails, None)?;
    Ok(parse_scoped_emails(&output)
        .into_iter()
        .filter_map(|(scope, value)| {
            let email = Email::parse(&value).ok()?;
            let source = match scope.as_str() {
                "local" | "worktree" => IdentitySource::RepositoryGitConfig {
                    clone: clone.clone(),
                },
                "global" => IdentitySource::GlobalGitConfig,
                _ => return None,
            };
            Some((email, source))
        })
        .collect())
}

/// Reads a repository given the folder of any of its worktrees.
pub(crate) fn inspect(git: &Git, location: &Location) -> Result<Repository, GitError> {
    let folder = location.toplevel.as_path();
    let worktrees = parse_worktrees(&git.run(Some(folder), GitCommand::WorktreeList, None)?)?;
    // For the main worktree its own folder is authoritative: inside a submodule, Git
    // lists the module's Git directory (`.git/modules/…`) as the main worktree.
    let main_path = if location.is_main() {
        location.toplevel.clone()
    } else {
        worktrees
            .first()
            .and_then(|worktree| worktree.path.clone())
            .unwrap_or_else(|| location.common_dir.clone())
    };

    let mut remotes = BTreeMap::new();
    let mut ignored_remotes = Vec::new();
    for (name, url) in parse_remote_urls(&git.run(Some(folder), GitCommand::RemoteUrls, None)?) {
        // Credentials in the URL are dropped by the parser and never logged.
        match RemoteRepositoryKey::from_remote_url(&url) {
            Ok(key) => {
                remotes.insert(name, key);
            }
            Err(_) => ignored_remotes.push(name),
        }
    }

    let roots: BTreeSet<CommitSha> =
        lines(&git.run(Some(folder), GitCommand::RootCommits, None)?)
            .iter()
            .filter(|line| !line.is_empty())
            .map(|line| CommitSha::parse(line))
            .collect::<Result<_, _>>()
            .map_err(|_| GitError::UnexpectedOutput {
                what: "root commits",
            })?;

    let clone = LocalClone::new(
        &main_path.to_string_lossy(),
        &location.common_dir.to_string_lossy(),
        roots,
        remotes,
    )
    .map_err(|_| GitError::UnexpectedOutput {
        what: "repository paths",
    })?;
    Ok(Repository {
        clone,
        worktrees,
        ignored_remotes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worktree_records_give_branch_detached_unborn_and_bare_heads() {
        let sha = "a".repeat(40);
        let zero = "0".repeat(40);
        let output = format!(
            "worktree C:/r\0HEAD {sha}\0branch refs/heads/main\0\0\
             worktree C:/wt\0HEAD {sha}\0detached\0\0\
             worktree C:/new\0HEAD {zero}\0branch refs/heads/fresh\0\0"
        );
        let worktrees = parse_worktrees(output.as_bytes()).unwrap();
        assert_eq!(
            worktrees[0].head,
            HeadState::Branch {
                name: "refs/heads/main".to_owned(),
                sha: Some(sha.clone())
            }
        );
        assert_eq!(worktrees[1].head, HeadState::Detached { sha });
        assert_eq!(worktrees[2].head, HeadState::Unborn);

        let bare = parse_worktrees(b"worktree C:/r.git\0bare\0\0").unwrap();
        assert_eq!(bare[0].path, None);
    }

    #[test]
    fn remote_names_may_contain_dots_and_only_the_first_url_counts() {
        let output = b"remote.origin.url\nhttps://a/x\0remote.my.fork.url\ngit@h:me/x\0\
                       remote.origin.url\nhttps://b/x\0";
        assert_eq!(
            parse_remote_urls(output),
            [
                ("origin".to_owned(), "https://a/x".to_owned()),
                ("my.fork".to_owned(), "git@h:me/x".to_owned()),
            ]
        );
    }

    #[test]
    fn scoped_emails_pair_scope_and_value() {
        assert_eq!(
            parse_scoped_emails(b"global\0me@home\0local\0me@work\0"),
            [
                ("global".to_owned(), "me@home".to_owned()),
                ("local".to_owned(), "me@work".to_owned())
            ]
        );
    }
}
