//! Repository identity (ADR-0008): remote repositories, local clones, forks, and
//! GitLab instances.
//!
//! - A **remote repository** is identified by its normalised remote URL (`host/path`).
//! - A **local clone** is identified by its working-tree path and points at every remote
//!   it has.
//! - **Root commits** only ever produce a [`CodebaseSuggestion`]; they never make two
//!   repositories the same, because a fork shares its parent's root commits.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::EvidenceError;
use crate::git::CommitSha;

/// Identity of a remote repository: lowercase host, the port when it is not the scheme's
/// default, and lowercase path. Credentials, `.git` suffix, query and fragment are
/// dropped; GitLab subgroups are kept.
///
/// A non-default port is part of the identity, so two services on one host with
/// different ports never collide. The same repository reached over SSH on a non-default
/// port therefore has a different key from its HTTPS URL; the two are tied together by
/// the provider's repository id once synced ([`RemoteRepository::relation_to`]).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteRepositoryKey {
    host: String,
    port: Option<u16>,
    path: String,
}

/// Host aliases that reach the same service on its default port. GitHub serves SSH on
/// port 443 under `ssh.github.com`.
const HOST_ALIASES: &[(&str, Option<u16>, &str)] = &[
    ("ssh.github.com", None, "github.com"),
    ("ssh.github.com", Some(443), "github.com"),
];

fn invalid_remote(reason: &'static str) -> EvidenceError {
    EvidenceError::InvalidRemoteUrl { reason }
}

/// Default port of a remote URL scheme; scp-like syntax has no port.
fn default_port(scheme: &str) -> Option<u16> {
    match scheme {
        "https" => Some(443),
        "http" => Some(80),
        "git" => Some(9418),
        _ => Some(22),
    }
}

impl RemoteRepositoryKey {
    /// Normalises a Git remote URL.
    ///
    /// Accepts `https://`, `http://`, `ssh://`, `git://`, `git+ssh://` and scp-like
    /// `user@host:path` forms. Usernames and passwords are dropped and never appear in the
    /// result or the error. The scheme's default port (443, 80, 22, 9418) is dropped;
    /// any other port is kept.
    ///
    /// # Errors
    /// [`EvidenceError::InvalidRemoteUrl`] for local paths, `file://`, other schemes, an
    /// invalid port, or a path with fewer than two segments.
    pub fn from_remote_url(url: &str) -> Result<Self, EvidenceError> {
        let url = url.trim();
        if url.is_empty() {
            return Err(invalid_remote("empty"));
        }
        let (authority, path, default) = if let Some((scheme, rest)) = url.split_once("://") {
            let scheme = scheme.to_ascii_lowercase();
            if !matches!(
                scheme.as_str(),
                "https" | "http" | "ssh" | "git" | "git+ssh" | "ssh+git"
            ) {
                return Err(invalid_remote("unsupported scheme or local path"));
            }
            let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
            (authority, path, default_port(&scheme))
        } else {
            let (authority, path) =
                scp_like(url).ok_or_else(|| invalid_remote("not a network remote"))?;
            (authority, path, None)
        };
        let (host, port) = normalise_authority(authority, default)?;
        Ok(Self {
            host,
            port,
            path: normalise_path(path)?,
        })
    }

    /// Rebuilds a key from its stored parts.
    ///
    /// # Errors
    /// [`EvidenceError::InvalidRemoteUrl`] unless the parts are already normalised (as
    /// produced by [`Self::from_remote_url`]).
    pub fn from_parts(host: &str, port: Option<u16>, path: &str) -> Result<Self, EvidenceError> {
        let (normalised_host, no_port) = normalise_authority(host, None)?;
        if normalised_host != host || no_port.is_some() || port == Some(0) {
            return Err(invalid_remote("host is not normalised"));
        }
        if normalise_path(path)? != path {
            return Err(invalid_remote("path is not normalised"));
        }
        Ok(Self {
            host: host.to_owned(),
            port,
            path: path.to_owned(),
        })
    }

    /// Lowercase host, without port.
    #[must_use]
    pub fn host(&self) -> &str {
        &self.host
    }

    /// Port, when it is not the scheme's default.
    #[must_use]
    pub fn port(&self) -> Option<u16> {
        self.port
    }

    /// `host` or `host:port`.
    #[must_use]
    pub fn authority(&self) -> String {
        match self.port {
            Some(port) => format!("{}:{port}", self.host),
            None => self.host.clone(),
        }
    }

    /// Lowercase path, e.g. `group/subgroup/project`.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }
}

impl fmt::Display for RemoteRepositoryKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.authority(), self.path)
    }
}

/// Splits scp-like syntax `[user@]host:path`. A single letter before `:` is a Windows
/// drive, and a `/` or `\` before `:` makes it a local path.
fn scp_like(url: &str) -> Option<(&str, &str)> {
    let (authority, path) = url.split_once(':')?;
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let is_drive = host.len() == 1 && host.bytes().all(|b| b.is_ascii_alphabetic());
    if authority.contains(['/', '\\']) || is_drive || host.is_empty() {
        return None;
    }
    Some((authority, path))
}

fn normalise_authority(
    authority: &str,
    default_port: Option<u16>,
) -> Result<(String, Option<u16>), EvidenceError> {
    // Drop `user[:password]@`; the password must never survive normalisation.
    let host_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let (host, port) = if host_port.starts_with('[') {
        // IPv6 literal: keep the brackets; a port may follow them.
        let end = host_port
            .find(']')
            .ok_or_else(|| invalid_remote("malformed host"))?;
        let rest = &host_port[end + 1..];
        let port = match rest.strip_prefix(':') {
            Some(port) => Some(port),
            None if rest.is_empty() => None,
            None => return Err(invalid_remote("malformed host")),
        };
        (&host_port[..=end], port)
    } else {
        match host_port.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (host_port, None),
        }
    };
    let port = match port {
        Some(text) => match text.parse::<u16>() {
            Ok(port) if port > 0 => Some(port),
            _ => return Err(invalid_remote("invalid port")),
        },
        None => None,
    };
    let port = port.filter(|port| Some(*port) != default_port);
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let valid = !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'[' | b']' | b':'));
    if !valid {
        return Err(invalid_remote("malformed host"));
    }
    if let Some((_, _, canonical)) = HOST_ALIASES
        .iter()
        .find(|(alias, alias_port, _)| *alias == host && *alias_port == port)
    {
        return Ok(((*canonical).to_owned(), None));
    }
    Ok((host, port))
}

fn normalise_path(path: &str) -> Result<String, EvidenceError> {
    let path = path.split(['?', '#']).next().unwrap_or_default();
    let path = path.trim_matches('/').to_lowercase();
    let path = path
        .strip_suffix(".git")
        .unwrap_or(&path)
        .trim_end_matches('/');
    let segments: Vec<&str> = path.split('/').collect();
    if segments.len() < 2 {
        return Err(invalid_remote("path needs an owner and a repository"));
    }
    if segments
        .iter()
        .any(|s| s.is_empty() || *s == "." || *s == ".." || s.contains('\\'))
    {
        return Err(invalid_remote("malformed path"));
    }
    Ok(segments.join("/"))
}

/// A GitLab Self-Managed instance, identified by its base URL's host (lowercase) and its
/// port when that is not 443. Only `https` is accepted (ADR-0009).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitLabInstance {
    key: String,
    base_url: String,
}

fn invalid_instance(reason: &'static str) -> EvidenceError {
    EvidenceError::InvalidInstanceUrl { reason }
}

impl GitLabInstance {
    /// Parses a base URL such as `https://gitlab.example.com/` or
    /// `https://example.com:8443/gitlab`.
    ///
    /// # Errors
    /// [`EvidenceError::InvalidInstanceUrl`] for other schemes, credentials, a query or
    /// fragment, or a malformed host or port.
    pub fn from_base_url(url: &str) -> Result<Self, EvidenceError> {
        let url = url.trim();
        let rest = url
            .get(..8)
            .filter(|scheme| scheme.eq_ignore_ascii_case("https://"))
            .map(|_| &url[8..])
            .ok_or_else(|| invalid_instance("must start with https://"))?;
        if rest.contains(['?', '#']) {
            return Err(invalid_instance("must not have a query or fragment"));
        }
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        if authority.contains('@') {
            return Err(invalid_instance("must not contain credentials"));
        }
        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) => {
                let port: u16 = port.parse().map_err(|_| invalid_instance("bad port"))?;
                (host, Some(port))
            }
            _ => (authority, None),
        };
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        if host.is_empty()
            || !host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
        {
            return Err(invalid_instance("malformed host"));
        }
        let key = match port {
            Some(port) if port != 443 => format!("{host}:{port}"),
            _ => host,
        };
        let path = path.trim_matches('/');
        let base_url = if path.is_empty() {
            format!("https://{key}")
        } else {
            format!("https://{key}/{path}")
        };
        Ok(Self { key, base_url })
    }

    /// Identity used in evidence uids: `host` or `host:port`.
    #[must_use]
    pub fn key(&self) -> &str {
        &self.key
    }

    /// Normalised base URL without a trailing slash.
    #[must_use]
    pub fn base_url(&self) -> &str {
        &self.base_url
    }
}

text_enum!(
    /// A hosting provider that assigns repository ids.
    HostedProvider {
        /// github.com.
        GitHub => "github",
        /// A GitLab Self-Managed instance.
        GitLab => "gitlab",
    }
);

/// What a provider reported about a repository after a sync.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostedRepository {
    /// Which provider.
    pub provider: HostedProvider,
    /// Provider instance: `github.com`, or [`GitLabInstance::key`] (`host` or
    /// `host:port`). Provider ids are only unique within one instance.
    pub instance: String,
    /// The provider's numeric repository (GitHub) or project (GitLab) id.
    pub provider_id: u64,
    /// Fork parent **as reported by the provider** (GitHub `parent`, GitLab
    /// `forked_from_project`). Never inferred from root commits.
    pub fork_parent: Option<RemoteRepositoryKey>,
}

/// A remote repository: identity plus, once synced, what its provider reported.
///
/// Invariant: a repository is never its own fork parent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteRepository {
    key: RemoteRepositoryKey,
    hosted: Option<HostedRepository>,
}

/// How two remote repositories relate, from provider facts only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepositoryRelation {
    /// Same identity: equal keys, or the same provider id on the same provider instance
    /// (a renamed or moved repository, or its SSH and HTTPS URLs).
    Same,
    /// `self` is a fork of the other, as reported by the provider.
    ForkOf,
    /// The other is a fork of `self`, as reported by the provider.
    ParentOf,
    /// No relationship is known. Shared root commits do not change this.
    Unrelated,
}

impl RemoteRepository {
    /// A repository known only from a remote URL.
    #[must_use]
    pub fn new(key: RemoteRepositoryKey) -> Self {
        Self { key, hosted: None }
    }

    /// A repository with provider facts.
    ///
    /// # Errors
    /// [`EvidenceError::InvalidRemoteUrl`] when the reported fork parent is the repository
    /// itself.
    pub fn hosted(
        key: RemoteRepositoryKey,
        hosted: HostedRepository,
    ) -> Result<Self, EvidenceError> {
        if hosted.fork_parent.as_ref() == Some(&key) {
            return Err(invalid_remote("a repository cannot be its own fork parent"));
        }
        Ok(Self {
            key,
            hosted: Some(hosted),
        })
    }

    /// Identity.
    #[must_use]
    pub fn key(&self) -> &RemoteRepositoryKey {
        &self.key
    }

    /// Provider facts, once synced.
    #[must_use]
    pub fn hosting(&self) -> Option<&HostedRepository> {
        self.hosted.as_ref()
    }

    /// Fork parent reported by the provider, if any.
    #[must_use]
    pub fn fork_parent(&self) -> Option<&RemoteRepositoryKey> {
        self.hosted.as_ref().and_then(|h| h.fork_parent.as_ref())
    }

    /// Relationship to another repository, decided only by keys and provider facts.
    #[must_use]
    pub fn relation_to(&self, other: &Self) -> RepositoryRelation {
        if self.key == other.key {
            return RepositoryRelation::Same;
        }
        if let (Some(a), Some(b)) = (&self.hosted, &other.hosted)
            && a.provider == b.provider
            && a.instance == b.instance
            && a.provider_id == b.provider_id
        {
            return RepositoryRelation::Same;
        }
        if self.fork_parent() == Some(&other.key) {
            RepositoryRelation::ForkOf
        } else if other.fork_parent() == Some(&self.key) {
            RepositoryRelation::ParentOf
        } else {
            RepositoryRelation::Unrelated
        }
    }
}

/// Identity of a local clone: its working-tree path, compared case-insensitively with
/// `\` separators and no trailing separator (Windows paths).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LocalCloneId(String);

impl LocalCloneId {
    /// Normalises a working-tree path.
    ///
    /// # Errors
    /// [`EvidenceError::InvalidClone`] for an empty path.
    pub fn from_worktree_path(path: &str) -> Result<Self, EvidenceError> {
        let normalised = path.trim().replace('/', "\\").to_lowercase();
        let normalised = normalised.trim_end_matches('\\');
        if normalised.is_empty() {
            return Err(EvidenceError::InvalidClone {
                reason: "empty working-tree path",
            });
        }
        Ok(Self(normalised.to_owned()))
    }

    /// The normalised path.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A local clone (or worktree) and every remote it has, by remote name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalClone {
    id: LocalCloneId,
    worktree_path: String,
    git_dir: String,
    root_commits: BTreeSet<CommitSha>,
    remotes: BTreeMap<String, RemoteRepositoryKey>,
}

impl LocalClone {
    /// Builds a clone description.
    ///
    /// # Errors
    /// [`EvidenceError::InvalidClone`] for an empty path, Git directory or remote name.
    pub fn new(
        worktree_path: &str,
        git_dir: &str,
        root_commits: BTreeSet<CommitSha>,
        remotes: BTreeMap<String, RemoteRepositoryKey>,
    ) -> Result<Self, EvidenceError> {
        let id = LocalCloneId::from_worktree_path(worktree_path)?;
        if git_dir.trim().is_empty() {
            return Err(EvidenceError::InvalidClone {
                reason: "empty Git directory",
            });
        }
        if remotes.keys().any(|name| name.trim().is_empty()) {
            return Err(EvidenceError::InvalidClone {
                reason: "empty remote name",
            });
        }
        Ok(Self {
            id,
            worktree_path: worktree_path.trim().to_owned(),
            git_dir: git_dir.trim().to_owned(),
            root_commits,
            remotes,
        })
    }

    /// Identity.
    #[must_use]
    pub fn id(&self) -> &LocalCloneId {
        &self.id
    }

    /// Working-tree path as discovered.
    #[must_use]
    pub fn worktree_path(&self) -> &str {
        &self.worktree_path
    }

    /// Git directory (or `.git` file target for worktrees).
    #[must_use]
    pub fn git_dir(&self) -> &str {
        &self.git_dir
    }

    /// Root commit hashes: a supporting signal only.
    #[must_use]
    pub fn root_commits(&self) -> &BTreeSet<CommitSha> {
        &self.root_commits
    }

    /// Remote name → remote repository.
    #[must_use]
    pub fn remotes(&self) -> &BTreeMap<String, RemoteRepositoryKey> {
        &self.remotes
    }

    /// The repositories this clone stands for: every distinct remote repository, or the
    /// clone itself when it has no remote (local-only).
    #[must_use]
    pub fn repository_refs(&self) -> Vec<RepositoryRef> {
        if self.remotes.is_empty() {
            return vec![RepositoryRef::LocalOnly(self.id.clone())];
        }
        let distinct: BTreeSet<&RemoteRepositoryKey> = self.remotes.values().collect();
        distinct
            .into_iter()
            .map(|key| RepositoryRef::Remote(key.clone()))
            .collect()
    }
}

/// The repository an evidence item belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "type", content = "value")]
pub enum RepositoryRef {
    /// A remote repository.
    Remote(RemoteRepositoryKey),
    /// A clone without remotes, identified by its path until you link it.
    LocalOnly(LocalCloneId),
}

/// "These two clones may be the same codebase" because they share root commits. It is
/// only ever shown to you; nothing applies it automatically, and it never changes a
/// repository's identity or fork relationship.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodebaseSuggestion {
    /// First clone.
    pub first: LocalCloneId,
    /// Second clone.
    pub second: LocalCloneId,
    /// The root commits both have.
    pub shared_roots: BTreeSet<CommitSha>,
}

impl CodebaseSuggestion {
    /// Suggests a link between two clones that share root commits but no remote
    /// repository. Returns `None` when they already share a remote or share no roots.
    #[must_use]
    pub fn between(a: &LocalClone, b: &LocalClone) -> Option<Self> {
        if a.id == b.id {
            return None;
        }
        let a_repos: BTreeSet<&RemoteRepositoryKey> = a.remotes.values().collect();
        if b.remotes.values().any(|key| a_repos.contains(key)) {
            return None;
        }
        let shared: BTreeSet<CommitSha> = a
            .root_commits
            .intersection(&b.root_commits)
            .cloned()
            .collect();
        (!shared.is_empty()).then(|| Self {
            first: a.id.clone(),
            second: b.id.clone(),
            shared_roots: shared,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(url: &str) -> RemoteRepositoryKey {
        RemoteRepositoryKey::from_remote_url(url).unwrap()
    }

    fn sha(c: char) -> CommitSha {
        CommitSha::parse(&c.to_string().repeat(40)).unwrap()
    }

    #[test]
    fn https_ssh_and_scp_forms_normalise_to_one_identity() {
        let expected = "github.com/owner/repo";
        for url in [
            "https://github.com/Owner/Repo.git",
            "https://github.com/owner/repo/",
            "http://github.com/owner/repo",
            "ssh://git@github.com/owner/repo.git",
            "ssh://git@ssh.github.com:443/owner/repo.git",
            "git@github.com:owner/repo.git",
            "git@GitHub.com:/owner/repo",
            "git+ssh://git@github.com/owner/repo",
            "https://github.com/owner/repo.git?foo=bar#frag",
        ] {
            assert_eq!(key(url).to_string(), expected, "{url}");
        }
    }

    #[test]
    fn default_ports_are_dropped_for_every_scheme() {
        for (url, expected) in [
            ("https://scm.example.com:443/g/p", "scm.example.com/g/p"),
            ("http://scm.example.com:80/g/p", "scm.example.com/g/p"),
            ("ssh://git@scm.example.com:22/g/p", "scm.example.com/g/p"),
            ("git://scm.example.com:9418/g/p", "scm.example.com/g/p"),
            ("git@scm.example.com:g/p.git", "scm.example.com/g/p"),
        ] {
            let k = key(url);
            assert_eq!(k.to_string(), expected, "{url}");
            assert_eq!(k.port(), None, "{url}");
        }
    }

    #[test]
    fn non_default_ports_are_part_of_the_identity() {
        let https = key("https://scm.example.com:8443/group/sub/project");
        assert_eq!(https.to_string(), "scm.example.com:8443/group/sub/project");
        assert_eq!(https.port(), Some(8443));
        assert_eq!(https.authority(), "scm.example.com:8443");
        let ssh = key("ssh://git@scm.example.com:2222/group/sub/project.git");
        assert_eq!(ssh.to_string(), "scm.example.com:2222/group/sub/project");
        // A port that is default for another scheme is not default here.
        assert_eq!(key("http://scm.example.com:443/g/p").port(), Some(443));
        assert_eq!(key("ssh://scm.example.com:443/g/p").port(), Some(443));
    }

    #[test]
    fn two_instances_on_one_host_with_different_ports_never_collide() {
        let a = key("https://scm.example.com:8443/team/app");
        let b = key("https://scm.example.com:9443/team/app");
        let default = key("https://scm.example.com/team/app");
        assert_ne!(a, b);
        assert_ne!(a, default);
        assert_ne!(b, default);
        // Provider ids are only compared within one instance.
        let hosted = |instance: &str| HostedRepository {
            provider: HostedProvider::GitLab,
            instance: instance.to_owned(),
            provider_id: 7,
            fork_parent: None,
        };
        let repo_a = RemoteRepository::hosted(a, hosted("scm.example.com:8443")).unwrap();
        let repo_b = RemoteRepository::hosted(b, hosted("scm.example.com:9443")).unwrap();
        assert_eq!(repo_a.relation_to(&repo_b), RepositoryRelation::Unrelated);
    }

    #[test]
    fn ssh_and_https_urls_of_one_project_are_tied_by_provider_id() {
        let hosted = || HostedRepository {
            provider: HostedProvider::GitLab,
            instance: "scm.example.com".to_owned(),
            provider_id: 42,
            fork_parent: None,
        };
        let https = key("https://scm.example.com/team/app.git");
        let ssh = key("ssh://git@scm.example.com:2222/team/app.git");
        assert_ne!(https, ssh);
        let a = RemoteRepository::hosted(https, hosted()).unwrap();
        let b = RemoteRepository::hosted(ssh, hosted()).unwrap();
        assert_eq!(a.relation_to(&b), RepositoryRelation::Same);
    }

    #[test]
    fn ipv6_hosts_keep_brackets_and_ports() {
        assert_eq!(
            key("ssh://git@[fd00::1]:2222/team/app").to_string(),
            "[fd00::1]:2222/team/app"
        );
        assert_eq!(key("https://[fd00::1]/team/app").port(), None);
    }

    #[test]
    fn keys_rebuild_from_their_stored_parts() {
        for url in [
            "https://github.com/owner/repo",
            "ssh://git@scm.example.com:2222/group/sub/project.git",
        ] {
            let k = key(url);
            assert_eq!(
                RemoteRepositoryKey::from_parts(k.host(), k.port(), k.path()).unwrap(),
                k
            );
        }
        assert!(RemoteRepositoryKey::from_parts("GitHub.com", None, "o/r").is_err());
        assert!(RemoteRepositoryKey::from_parts("github.com", None, "O/r.git").is_err());
        assert!(RemoteRepositoryKey::from_parts("github.com", Some(0), "o/r").is_err());
    }

    #[test]
    fn invalid_ports_are_rejected() {
        for url in [
            "https://scm.example.com:0/g/p",
            "https://scm.example.com:70000/g/p",
            "https://scm.example.com:abc/g/p",
            "https://scm.example.com:/g/p",
        ] {
            assert!(RemoteRepositoryKey::from_remote_url(url).is_err(), "{url}");
        }
    }

    #[test]
    fn local_paths_and_unsupported_forms_are_not_remotes() {
        for url in [
            "",
            "C:\\src\\repo",
            "C:/src/repo",
            "/home/me/repo",
            "../repo",
            "file:///C:/src/repo",
            "ftp://example.com/a/b",
            "https://github.com/onlyowner",
            "https://github.com/a/../b",
        ] {
            assert!(RemoteRepositoryKey::from_remote_url(url).is_err(), "{url}");
        }
    }

    #[test]
    fn gitlab_instance_requires_https_and_keeps_non_default_port() {
        let a = GitLabInstance::from_base_url("https://SCM.Example.com/").unwrap();
        assert_eq!(a.key(), "scm.example.com");
        assert_eq!(a.base_url(), "https://scm.example.com");
        let b = GitLabInstance::from_base_url("https://scm.example.com:443").unwrap();
        assert_eq!(b.key(), "scm.example.com");
        let c = GitLabInstance::from_base_url("https://scm.example.com:8443/gitlab/").unwrap();
        assert_eq!(c.key(), "scm.example.com:8443");
        assert_eq!(c.base_url(), "https://scm.example.com:8443/gitlab");
        for bad in [
            "http://scm.example.com",
            "scm.example.com",
            "https://user:pw@scm.example.com",
            "https://scm.example.com/?x=1",
            "https://scm.example.com:notaport",
            "https://",
        ] {
            assert!(GitLabInstance::from_base_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_fork_sharing_root_commits_is_never_the_same_repository() {
        let original = RemoteRepository::new(key("https://github.com/upstream/app"));
        let fork = RemoteRepository::new(key("https://github.com/me/app"));
        assert_eq!(fork.relation_to(&original), RepositoryRelation::Unrelated);

        let origin_clone = LocalClone::new(
            "C:\\src\\app",
            "C:\\src\\app\\.git",
            BTreeSet::from([sha('a')]),
            BTreeMap::from([("origin".to_owned(), fork.key().clone())]),
        )
        .unwrap();
        let upstream_clone = LocalClone::new(
            "C:\\src\\app-upstream",
            "C:\\src\\app-upstream\\.git",
            BTreeSet::from([sha('a')]),
            BTreeMap::from([("origin".to_owned(), original.key().clone())]),
        )
        .unwrap();
        // Shared roots only produce a suggestion; identities stay distinct.
        let suggestion = CodebaseSuggestion::between(&origin_clone, &upstream_clone).unwrap();
        assert_eq!(suggestion.shared_roots, BTreeSet::from([sha('a')]));
        assert_ne!(
            origin_clone.repository_refs(),
            upstream_clone.repository_refs()
        );
    }

    #[test]
    fn fork_relationship_comes_only_from_the_provider() {
        let original_key = key("https://github.com/upstream/app");
        let original = RemoteRepository::hosted(
            original_key.clone(),
            HostedRepository {
                provider: HostedProvider::GitHub,
                instance: "github.com".to_owned(),
                provider_id: 1,
                fork_parent: None,
            },
        )
        .unwrap();
        let fork = RemoteRepository::hosted(
            key("https://github.com/me/app"),
            HostedRepository {
                provider: HostedProvider::GitHub,
                instance: "github.com".to_owned(),
                provider_id: 2,
                fork_parent: Some(original_key.clone()),
            },
        )
        .unwrap();
        assert_eq!(fork.relation_to(&original), RepositoryRelation::ForkOf);
        assert_eq!(original.relation_to(&fork), RepositoryRelation::ParentOf);
        assert!(
            RemoteRepository::hosted(
                original_key.clone(),
                HostedRepository {
                    provider: HostedProvider::GitHub,
                    instance: "github.com".to_owned(),
                    provider_id: 1,
                    fork_parent: Some(original_key),
                },
            )
            .is_err()
        );
    }

    #[test]
    fn a_renamed_repository_is_the_same_by_provider_id() {
        let hosted = |id| HostedRepository {
            provider: HostedProvider::GitLab,
            instance: "scm.example.com".to_owned(),
            provider_id: id,
            fork_parent: None,
        };
        let old =
            RemoteRepository::hosted(key("https://scm.example.com/team/old"), hosted(7)).unwrap();
        let new =
            RemoteRepository::hosted(key("https://scm.example.com/team/new"), hosted(7)).unwrap();
        assert_eq!(old.relation_to(&new), RepositoryRelation::Same);
        // Same id on another instance is another repository.
        let mut elsewhere = hosted(7);
        elsewhere.instance = "other.example.com".to_owned();
        let other_host =
            RemoteRepository::hosted(key("https://other.example.com/team/new"), elsewhere).unwrap();
        assert_eq!(new.relation_to(&other_host), RepositoryRelation::Unrelated);
    }

    #[test]
    fn a_clone_with_origin_fork_and_upstream_original_points_at_both() {
        let clone = LocalClone::new(
            "C:/src/App/",
            "C:/src/App/.git",
            BTreeSet::new(),
            BTreeMap::from([
                ("origin".to_owned(), key("git@github.com:me/app.git")),
                (
                    "upstream".to_owned(),
                    key("https://github.com/upstream/app"),
                ),
                ("mirror".to_owned(), key("https://github.com/me/app")),
            ]),
        )
        .unwrap();
        assert_eq!(clone.id().as_str(), "c:\\src\\app");
        assert_eq!(
            clone.repository_refs(),
            vec![
                RepositoryRef::Remote(key("https://github.com/me/app")),
                RepositoryRef::Remote(key("https://github.com/upstream/app")),
            ]
        );
    }

    #[test]
    fn a_clone_without_remotes_is_local_only() {
        let clone = LocalClone::new(
            "D:\\scratch",
            "D:\\scratch\\.git",
            BTreeSet::new(),
            BTreeMap::new(),
        )
        .unwrap();
        assert_eq!(
            clone.repository_refs(),
            vec![RepositoryRef::LocalOnly(
                LocalCloneId::from_worktree_path("d:/SCRATCH/").unwrap()
            )]
        );
        assert!(LocalClone::new(" ", "x", BTreeSet::new(), BTreeMap::new()).is_err());
    }

    #[test]
    fn no_suggestion_without_shared_roots_or_with_a_shared_remote() {
        let make = |path: &str, root: char, url: &str| {
            LocalClone::new(
                path,
                "x",
                BTreeSet::from([sha(root)]),
                BTreeMap::from([("origin".to_owned(), key(url))]),
            )
            .unwrap()
        };
        let a = make("C:\\a", 'a', "https://github.com/me/a");
        let b = make("C:\\b", 'b', "https://github.com/me/b");
        let c = make("C:\\c", 'a', "https://github.com/me/a");
        assert!(CodebaseSuggestion::between(&a, &b).is_none());
        assert!(CodebaseSuggestion::between(&a, &c).is_none());
    }
}
