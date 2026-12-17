//! Project associations (ADR-0008, ADR-0014): interpretations computed when read, never
//! written into source evidence. Changing a mapping applies to past evidence without
//! touching it.
//!
//! Resolution order: a manual override wins; then the projects linked to the item's
//! repositories; then, for commits only and only when no repository is linked, your
//! folder aliases. Two or more matching projects at any step stay ambiguous: nothing is
//! chosen for you.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::error::EvidenceError;
use crate::evidence::{EvidenceKind, EvidenceRevision, EvidenceUid};
use crate::repository::RepositoryRef;

/// Row id of a project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProjectId(pub i64);

/// How an association was found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "type", content = "value")]
pub enum AssociationBasis {
    /// The item's repository is linked to the project.
    Repository(RepositoryRef),
    /// You assigned the item to the project by hand.
    ManualOverride,
    /// A commit was seen in a clone whose folder path contains one of the project's
    /// folder aliases (the alias as you entered it). Used only when no repository of the
    /// item is linked to a project.
    FolderAlias(String),
}

/// "This evidence belongs to that project", with how it was found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectAssociation {
    /// The evidence item.
    pub evidence: EvidenceUid,
    /// The project.
    pub project: ProjectId,
    /// How it was found.
    pub basis: AssociationBasis,
}

/// Result of resolving an item's project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectResolution {
    /// Exactly one project.
    Resolved(ProjectAssociation),
    /// More than one project matched; nothing is chosen.
    Ambiguous(BTreeSet<ProjectId>),
    /// No project matched.
    Unresolved,
}

/// Repository → project links, your manual overrides and your aliases.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectMap {
    repositories: BTreeMap<RepositoryRef, BTreeSet<ProjectId>>,
    overrides: BTreeMap<EvidenceUid, ProjectId>,
    aliases: AliasIndex,
}

impl ProjectMap {
    /// Links a repository (remote or local-only) to a project.
    pub fn link_repository(&mut self, project: ProjectId, repository: RepositoryRef) {
        self.repositories
            .entry(repository)
            .or_default()
            .insert(project);
    }

    /// Assigns one item to a project by hand. Wins over repository links.
    pub fn set_override(&mut self, evidence: EvidenceUid, project: ProjectId) {
        self.overrides.insert(evidence, project);
    }

    /// Adds one of your aliases for a project.
    pub fn add_alias(&mut self, project: ProjectId, alias: ProjectAlias) {
        self.aliases.add(project, alias);
    }

    /// Resolves a revision's project from overrides and repository links only.
    ///
    /// `sighting_repositories` are the repositories of the clones a commit was seen in
    /// (commits carry no repository); they are ignored for every other kind, which uses
    /// the revision's own repository. For a pull or merge request that is the target
    /// repository, so a request from a fork belongs to the original's project.
    #[must_use]
    pub fn resolve(
        &self,
        revision: &EvidenceRevision,
        sighting_repositories: &[RepositoryRef],
    ) -> ProjectResolution {
        self.resolve_with_folders(revision, sighting_repositories, &[])
    }

    /// Resolves a revision's project (module docs give the order).
    ///
    /// `sighting_folders` are the worktree paths of the clones a commit was seen in; they
    /// are consulted through folder aliases only when no repository link matched, and
    /// only for commits.
    #[must_use]
    pub fn resolve_with_folders(
        &self,
        revision: &EvidenceRevision,
        sighting_repositories: &[RepositoryRef],
        sighting_folders: &[String],
    ) -> ProjectResolution {
        let uid = revision.item().uid();
        if let Some(project) = self.overrides.get(uid) {
            return ProjectResolution::Resolved(ProjectAssociation {
                evidence: uid.clone(),
                project: *project,
                basis: AssociationBasis::ManualOverride,
            });
        }
        let repositories: Vec<&RepositoryRef> = if revision.item().kind() == EvidenceKind::Commit {
            sighting_repositories.iter().collect()
        } else {
            revision.repository().into_iter().collect()
        };
        let mut matched: BTreeMap<ProjectId, &RepositoryRef> = BTreeMap::new();
        for repository in repositories {
            for project in self.repositories.get(repository).into_iter().flatten() {
                matched.entry(*project).or_insert(repository);
            }
        }
        if matched.len() > 1 {
            return ProjectResolution::Ambiguous(matched.into_keys().collect());
        }
        match matched.into_iter().next() {
            Some((project, repository)) => ProjectResolution::Resolved(ProjectAssociation {
                evidence: uid.clone(),
                project,
                basis: AssociationBasis::Repository(repository.clone()),
            }),
            None if revision.item().kind() == EvidenceKind::Commit => {
                match self.aliases.match_folders(sighting_folders) {
                    AliasMatch::One { project, alias } => {
                        ProjectResolution::Resolved(ProjectAssociation {
                            evidence: uid.clone(),
                            project,
                            basis: AssociationBasis::FolderAlias(alias),
                        })
                    }
                    AliasMatch::Ambiguous(projects) => ProjectResolution::Ambiguous(projects),
                    AliasMatch::None => ProjectResolution::Unresolved,
                }
            }
            None => ProjectResolution::Unresolved,
        }
    }
}

text_enum!(
    /// What an alias is matched against.
    AliasKind {
        /// Another name for the project, matched word for word against a whole name
        /// (a repository or folder name). Only ever used to *suggest* a project.
        Name => "name",
        /// A folder name, matched against every folder of a clone's path, ignoring case.
        /// Resolves commits of clones whose repositories are not linked to any project.
        Folder => "folder",
        /// Words matched as a phrase of whole words inside a window title, for active
        /// projects only (window context resolution, ADR-0017).
        TitleKeyword => "title_keyword",
    }
);

/// Longest alias accepted, in characters.
pub const MAX_ALIAS_CHARS: usize = 100;

/// Shortest title keyword accepted, in characters (without spaces), so that one or two
/// letters cannot match most titles.
pub const MIN_TITLE_KEYWORD_CHARS: usize = 3;

/// Lowercase words: runs of letters and digits.
pub(crate) fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// The folder names in a path, lowercase, without the drive or a UNC prefix's empty
/// parts: `C:\Work\Acme\api` → `work`, `acme`, `api`.
#[must_use]
pub fn folder_names(path: &str) -> Vec<String> {
    path.split(['\\', '/'])
        .map(str::trim)
        .filter(|part| !part.is_empty() && !part.contains(':') && *part != "?" && *part != ".")
        .map(str::to_lowercase)
        .collect()
}

/// One explicit alias you gave a project.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectAlias {
    kind: AliasKind,
    value: String,
    key: String,
}

impl ProjectAlias {
    /// Validates an alias and computes its comparison key.
    ///
    /// - [`AliasKind::Name`] and [`AliasKind::TitleKeyword`]: the lowercase words, so
    ///   `Acme API`, `acme-api` and `ACME_API` are the same alias.
    /// - [`AliasKind::Folder`]: one folder name (no `\`, `/` or `:`), compared ignoring
    ///   case.
    ///
    /// # Errors
    /// [`EvidenceError::InvalidAlias`] for an empty or overlong value, a folder alias
    /// that is a path, or a title keyword shorter than [`MIN_TITLE_KEYWORD_CHARS`].
    pub fn new(kind: AliasKind, value: &str) -> Result<Self, EvidenceError> {
        let value = value.trim();
        let invalid = |reason| EvidenceError::InvalidAlias { reason };
        if value.is_empty() {
            return Err(invalid("enter an alias"));
        }
        if value.chars().count() > MAX_ALIAS_CHARS {
            return Err(invalid("an alias can be at most 100 characters"));
        }
        let key = match kind {
            AliasKind::Folder => {
                if value.contains(['\\', '/', ':']) {
                    return Err(invalid("enter one folder name, not a path"));
                }
                if value == "." || value == ".." {
                    return Err(invalid("enter a folder name"));
                }
                value.to_lowercase()
            }
            AliasKind::Name | AliasKind::TitleKeyword => {
                let words = words(value);
                if words.is_empty() {
                    return Err(invalid("an alias needs at least one letter or digit"));
                }
                if kind == AliasKind::TitleKeyword
                    && words.iter().map(|w| w.chars().count()).sum::<usize>()
                        < MIN_TITLE_KEYWORD_CHARS
                {
                    return Err(invalid(
                        "a title keyword needs at least 3 letters or digits",
                    ));
                }
                words.join(" ")
            }
        };
        Ok(Self {
            kind,
            value: value.to_owned(),
            key,
        })
    }

    /// What it is matched against.
    #[must_use]
    pub fn kind(&self) -> AliasKind {
        self.kind
    }

    /// The alias as you entered it (trimmed).
    #[must_use]
    pub fn value(&self) -> &str {
        &self.value
    }

    /// The comparison key: two aliases of one kind with the same key are the same alias.
    #[must_use]
    pub fn key(&self) -> &str {
        &self.key
    }

    fn matches_name(&self, name_words: &[String]) -> bool {
        self.kind == AliasKind::Name && !name_words.is_empty() && self.key == name_words.join(" ")
    }

    fn matches_title(&self, title_words: &[String]) -> bool {
        if self.kind != AliasKind::TitleKeyword {
            return false;
        }
        let keyword: Vec<&str> = self.key.split(' ').collect();
        title_words.windows(keyword.len()).any(|window| {
            window
                .iter()
                .map(String::as_str)
                .eq(keyword.iter().copied())
        })
    }

    fn matches_folder(&self, folders: &[String]) -> bool {
        self.kind == AliasKind::Folder && folders.contains(&self.key)
    }
}

/// Which project an alias lookup found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AliasMatch {
    /// No alias matched.
    None,
    /// Aliases of exactly one project matched; `alias` is the first one, as entered.
    One {
        /// The project.
        project: ProjectId,
        /// The alias that matched.
        alias: String,
    },
    /// Aliases of two or more projects matched; nothing is chosen.
    Ambiguous(BTreeSet<ProjectId>),
}

/// Your aliases, for matching names, folders and titles. An alias never wins over a
/// repository link or a manual assignment, and two projects matching is never decided
/// for you.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AliasIndex {
    entries: Vec<(ProjectId, ProjectAlias)>,
}

impl AliasIndex {
    /// Adds an alias.
    pub fn add(&mut self, project: ProjectId, alias: ProjectAlias) {
        self.entries.push((project, alias));
    }

    fn find(&self, matches: impl Fn(&ProjectAlias) -> bool) -> AliasMatch {
        let mut found: BTreeMap<ProjectId, &str> = BTreeMap::new();
        for (project, alias) in &self.entries {
            if matches(alias) {
                found.entry(*project).or_insert(alias.value());
            }
        }
        if found.len() > 1 {
            return AliasMatch::Ambiguous(found.into_keys().collect());
        }
        found
            .into_iter()
            .next()
            .map_or(AliasMatch::None, |(project, alias)| AliasMatch::One {
                project,
                alias: alias.to_owned(),
            })
    }

    /// Name aliases equal (word for word) to `name`.
    #[must_use]
    pub fn match_name(&self, name: &str) -> AliasMatch {
        let name_words = words(name);
        self.find(|alias| alias.matches_name(&name_words))
    }

    /// Title keywords found as a phrase in `title`.
    #[must_use]
    pub fn match_title(&self, title: &str) -> AliasMatch {
        let title_words = words(title);
        self.find(|alias| alias.matches_title(&title_words))
    }

    /// Folder aliases equal to any folder of any of `paths`.
    #[must_use]
    pub fn match_folders(&self, paths: &[String]) -> AliasMatch {
        let folders: Vec<String> = paths.iter().flat_map(|path| folder_names(path)).collect();
        self.find(|alias| alias.matches_folder(&folders))
    }
}
