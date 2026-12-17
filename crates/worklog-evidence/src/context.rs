//! Window context resolution (ADR-0017): which repository and project a foreground-window
//! activity belongs to, read from its **process name and window title only**, after the
//! current privacy policy was applied ([`WindowActivityEvidence`]).
//!
//! It is an interpretation, computed when read and never stored: changing a repository
//! link, an alias, a privacy rule or a manual assignment changes the next read, including
//! for all past activity. Raw activity rows and evidence are never touched.
//!
//! Order:
//! 1. **Manual assignment** of the activity: always wins.
//! 2. **Privacy:** an excluded activity, or one whose title is redacted or missing, is
//!    unresolved and says why. The process name alone never decides a project.
//! 3. **Repositories named in the title**, as whole words:
//!    - *strong*: `owner/name` (the last two path segments of a remote repository) or its
//!      full path; a repository or clone-folder name of two or more words
//!      (`worklog-assistant`); a single-word name of at least five letters or digits that
//!      is not a generic word (`app`, `api`, `backend`, …) or the application's own name;
//!    - *weak*: every other name match. Weak matches never decide anything; when nothing
//!      strong matched they are reported as the reason.
//!    - A match inside a longer match of another repository (`worklog` inside
//!      `worklog-assistant`) is dropped. Two or more repositories left → ambiguous.
//!    - Excluded repositories and clones are never candidates.
//! 4. **Project** of the one repository: its project link, else (as for commits) the
//!    folder aliases of its clones' paths.
//! 5. **Title keywords** of active projects (`title_keyword` aliases).
//! 6. The projects from steps 4 and 5 together: exactly one → resolved; several →
//!    ambiguous; none → unresolved with the reason.
//!
//! Timing is never used: each activity is resolved on its own, never from its
//! neighbours.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use worklog_core::{ActivityId, TitleState};

use crate::project::{AliasIndex, AliasMatch, ProjectId, folder_names, words};
use crate::repository::RepositoryRef;
use crate::window::WindowActivityEvidence;

/// Shortest single-word repository name that counts as a strong match, in characters.
pub const MIN_STRONG_NAME_CHARS: usize = 5;

/// Single words too common to identify a repository from a title on their own.
const GENERIC_WORDS: &[&str] = &[
    "admin",
    "android",
    "api",
    "apis",
    "app",
    "apps",
    "assets",
    "back",
    "backend",
    "build",
    "chrome",
    "cli",
    "client",
    "code",
    "common",
    "config",
    "core",
    "data",
    "demo",
    "deploy",
    "desktop",
    "dev",
    "develop",
    "docs",
    "documentation",
    "edge",
    "example",
    "examples",
    "explorer",
    "firefox",
    "front",
    "frontend",
    "github",
    "gitlab",
    "google",
    "home",
    "infra",
    "issues",
    "lib",
    "libs",
    "library",
    "main",
    "master",
    "merge",
    "microsoft",
    "mobile",
    "model",
    "models",
    "notes",
    "outlook",
    "packages",
    "platform",
    "plugin",
    "plugins",
    "project",
    "projects",
    "pull",
    "request",
    "requests",
    "scripts",
    "sdk",
    "server",
    "service",
    "services",
    "settings",
    "shared",
    "site",
    "slack",
    "source",
    "src",
    "studio",
    "teams",
    "terminal",
    "test",
    "tests",
    "tool",
    "tools",
    "util",
    "utils",
    "visual",
    "web",
    "website",
    "windows",
    "www",
];

/// A repository the resolver may find in titles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextRepository {
    /// The repository.
    pub repository: RepositoryRef,
    /// Its project, if linked.
    pub project: Option<ProjectId>,
    /// Worktree paths of its non-excluded clones (folder names are matched; folder
    /// aliases are applied to these paths).
    pub clone_paths: Vec<String>,
}

/// How strongly a name identifies a repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MatchStrength {
    /// Too short or too common to decide anything.
    Weak,
    /// Specific enough to identify the repository.
    Strong,
}

/// One repository name found in a title.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryHit {
    /// The repository.
    pub repository: RepositoryRef,
    /// The words that matched, as found in the title (lowercase, space-separated).
    pub matched: String,
    /// Strong or weak.
    pub strength: MatchStrength,
}

/// How a resolved activity's project was found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "type")]
pub enum ContextBasis {
    /// You assigned the activity by hand.
    ManualAssignment,
    /// The title names a repository linked to the project.
    Repository {
        /// The repository.
        repository: RepositoryRef,
        /// The words that matched.
        matched: String,
    },
    /// The title names a repository that is not linked to a project, one of whose clones
    /// is inside a folder alias of the project.
    FolderAlias {
        /// The repository.
        repository: RepositoryRef,
        /// The alias, as entered.
        alias: String,
    },
    /// The title contains one of the project's title keywords.
    TitleKeyword {
        /// The keyword, as entered.
        keyword: String,
    },
}

/// Why an activity is ambiguous.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "type")]
pub enum AmbiguityReason {
    /// The title names several repositories.
    SeveralRepositories {
        /// The repositories.
        repositories: Vec<RepositoryRef>,
    },
    /// The repository's folder aliases, or a title keyword, belong to several projects,
    /// or the repository and a keyword point at different projects.
    SeveralProjects,
}

/// Why an activity could not be resolved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "type")]
pub enum UnresolvedReason {
    /// A privacy rule excludes the application; nothing about it is used.
    Excluded,
    /// The title is not kept (title capture off, or a redact rule).
    TitleRedacted,
    /// The window had no title.
    NoTitle,
    /// The title names a repository that is not in a project, and no folder alias or
    /// keyword matched.
    RepositoryNotInProject {
        /// The repository.
        repository: RepositoryRef,
        /// The words that matched.
        matched: String,
    },
    /// Only weak names matched (too short or too common), which never decide.
    WeakMatchOnly {
        /// The weak matches.
        hits: Vec<RepositoryHit>,
    },
    /// No repository name or title keyword was found.
    NoMatch,
}

/// The project interpretation of one activity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "status")]
pub enum ContextResolution {
    /// Exactly one project.
    Resolved {
        /// The project.
        project: ProjectId,
        /// How it was found.
        basis: ContextBasis,
    },
    /// Several repositories or projects matched; nothing is chosen.
    Ambiguous {
        /// The projects involved (may be empty when the repositories have none).
        projects: BTreeSet<ProjectId>,
        /// Why.
        reason: AmbiguityReason,
    },
    /// Nothing decided.
    Unresolved {
        /// Why.
        reason: UnresolvedReason,
    },
}

/// One activity's window context.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowContext {
    /// The activity.
    pub activity: ActivityId,
    /// The one repository the title names, when exactly one strong match remained.
    pub repository: Option<RepositoryRef>,
    /// Every repository name found, strong and weak, for explanation.
    pub hits: Vec<RepositoryHit>,
    /// The project interpretation.
    pub resolution: ContextResolution,
}

/// A name the resolver looks for, and the repositories it stands for.
#[derive(Debug, Clone)]
struct Identifier {
    words: Vec<String>,
    strength: MatchStrength,
    repositories: BTreeSet<usize>,
}

/// Everything the resolver needs, built once and applied to many activities.
#[derive(Debug, Clone, Default)]
pub struct WindowContextResolver {
    repositories: Vec<ContextRepository>,
    identifiers: Vec<Identifier>,
    folder_aliases: AliasIndex,
    title_keywords: AliasIndex,
    manual: BTreeMap<ActivityId, ProjectId>,
}

fn strength_of(name_words: &[String]) -> MatchStrength {
    match name_words {
        [] => MatchStrength::Weak,
        [one] => {
            if one.chars().count() >= MIN_STRONG_NAME_CHARS
                && !GENERIC_WORDS.contains(&one.as_str())
            {
                MatchStrength::Strong
            } else {
                MatchStrength::Weak
            }
        }
        _ => MatchStrength::Strong,
    }
}

impl WindowContextResolver {
    /// A resolver for these repositories. `folder_aliases` are applied to the clone
    /// paths of a repository without a project (as for commits); `title_keywords` should
    /// hold active projects' keywords only (archived projects are not matched).
    #[must_use]
    pub fn new(
        mut repositories: Vec<ContextRepository>,
        folder_aliases: AliasIndex,
        title_keywords: AliasIndex,
    ) -> Self {
        // A fixed order, so results never depend on the order repositories were listed.
        repositories.sort_by(|a, b| a.repository.cmp(&b.repository));
        let mut by_words: BTreeMap<Vec<String>, Identifier> = BTreeMap::new();
        let mut add = |name_words: Vec<String>, strength: MatchStrength, index: usize| {
            if name_words.is_empty() {
                return;
            }
            let entry = by_words.entry(name_words.clone()).or_insert(Identifier {
                words: name_words,
                strength,
                repositories: BTreeSet::new(),
            });
            entry.strength = entry.strength.max(strength);
            entry.repositories.insert(index);
        };
        for (index, repo) in repositories.iter().enumerate() {
            if let RepositoryRef::Remote(key) = &repo.repository {
                let segments: Vec<&str> = key.path().split('/').collect();
                add(words(key.path()), MatchStrength::Strong, index);
                if segments.len() >= 2 {
                    let pair = segments[segments.len() - 2..].join("/");
                    add(words(&pair), MatchStrength::Strong, index);
                }
                if let Some(name) = segments.last() {
                    let name_words = words(name);
                    let strength = strength_of(&name_words);
                    add(name_words, strength, index);
                }
            }
            for path in &repo.clone_paths {
                if let Some(folder) = folder_names(path).last() {
                    let name_words = words(folder);
                    let strength = strength_of(&name_words);
                    add(name_words, strength, index);
                }
            }
        }
        Self {
            repositories,
            identifiers: by_words.into_values().collect(),
            folder_aliases,
            title_keywords,
            manual: BTreeMap::new(),
        }
    }

    /// Adds your manual assignment of an activity. It wins over everything.
    pub fn set_manual(&mut self, activity: ActivityId, project: ProjectId) {
        self.manual.insert(activity, project);
    }

    /// Repository names found in a title. A match inside a longer match that names other
    /// repositories is dropped (`worklog` inside `worklog-assistant`, `worklog` of a fork
    /// inside `alice/worklog`), and so is a single word that is the application's name.
    fn hits(&self, title: &str, process: Option<&str>) -> Vec<(usize, RepositoryHit)> {
        let title_words = words(title);
        let process_words: Vec<String> = process
            .map(|p| words(p.trim_end_matches(".exe").trim_end_matches(".EXE")))
            .unwrap_or_default();
        // (start, end, identifier index)
        let mut spans: Vec<(usize, usize, usize)> = Vec::new();
        for (id, identifier) in self.identifiers.iter().enumerate() {
            let n = identifier.words.len();
            if n > title_words.len() {
                continue;
            }
            if n == 1 && process_words.contains(&identifier.words[0]) {
                continue;
            }
            for start in 0..=title_words.len() - n {
                if title_words[start..start + n] == identifier.words[..] {
                    spans.push((start, start + n, id));
                }
            }
        }
        let contained = |&(s, e, id): &(usize, usize, usize)| {
            spans.iter().any(|&(s2, e2, id2)| {
                id2 != id
                    && s2 <= s
                    && e <= e2
                    && (e2 - s2) > (e - s)
                    && self.identifiers[id2].repositories != self.identifiers[id].repositories
            })
        };
        let kept: BTreeSet<usize> = spans
            .iter()
            .filter(|span| !contained(span))
            .map(|&(_, _, id)| id)
            .collect();
        // Strongest hit per repository.
        let mut best: BTreeMap<usize, RepositoryHit> = BTreeMap::new();
        for id in kept {
            let identifier = &self.identifiers[id];
            for &index in &identifier.repositories {
                let hit = RepositoryHit {
                    repository: self.repositories[index].repository.clone(),
                    matched: identifier.words.join(" "),
                    strength: identifier.strength,
                };
                let replace = best.get(&index).is_none_or(|old| {
                    (hit.strength, hit.matched.len()) > (old.strength, old.matched.len())
                });
                if replace {
                    best.insert(index, hit);
                }
            }
        }
        best.into_iter().collect()
    }

    /// Resolves one activity (module docs give the order).
    #[must_use]
    pub fn resolve(&self, activity: &WindowActivityEvidence, id: ActivityId) -> WindowContext {
        let context = |repository, hits, resolution| WindowContext {
            activity: id,
            repository,
            hits,
            resolution,
        };
        let unresolved = |reason| ContextResolution::Unresolved { reason };
        if let Some(project) = self.manual.get(&id) {
            return context(
                None,
                Vec::new(),
                ContextResolution::Resolved {
                    project: *project,
                    basis: ContextBasis::ManualAssignment,
                },
            );
        }
        let details = activity.details();
        let title = match details.title_state {
            TitleState::Excluded => {
                return context(None, Vec::new(), unresolved(UnresolvedReason::Excluded));
            }
            TitleState::Redacted => {
                return context(
                    None,
                    Vec::new(),
                    unresolved(UnresolvedReason::TitleRedacted),
                );
            }
            TitleState::Unavailable => None,
            TitleState::Full => details.window_title.as_deref(),
        };
        let Some(title) = title.filter(|t| !t.trim().is_empty()) else {
            return context(None, Vec::new(), unresolved(UnresolvedReason::NoTitle));
        };

        let indexed = self.hits(title, details.process_name.as_deref());
        let hits: Vec<RepositoryHit> = indexed.iter().map(|(_, h)| h.clone()).collect();
        let strong: Vec<&(usize, RepositoryHit)> = indexed
            .iter()
            .filter(|(_, h)| h.strength == MatchStrength::Strong)
            .collect();
        if strong.len() > 1 {
            let projects = strong
                .iter()
                .filter_map(|(i, _)| self.repositories[*i].project)
                .collect();
            return context(
                None,
                hits,
                ContextResolution::Ambiguous {
                    projects,
                    reason: AmbiguityReason::SeveralRepositories {
                        repositories: strong.iter().map(|(_, h)| h.repository.clone()).collect(),
                    },
                },
            );
        }

        // Candidate projects with their basis.
        let mut candidates: BTreeMap<ProjectId, ContextBasis> = BTreeMap::new();
        let mut shared = false;
        let repository = strong.first().map(|(index, hit)| {
            let repo = &self.repositories[*index];
            match repo.project {
                Some(project) => {
                    candidates.insert(
                        project,
                        ContextBasis::Repository {
                            repository: hit.repository.clone(),
                            matched: hit.matched.clone(),
                        },
                    );
                }
                None => match self.folder_aliases.match_folders(&repo.clone_paths) {
                    AliasMatch::One { project, alias } => {
                        candidates.insert(
                            project,
                            ContextBasis::FolderAlias {
                                repository: hit.repository.clone(),
                                alias,
                            },
                        );
                    }
                    AliasMatch::Ambiguous(projects) => {
                        shared = true;
                        for project in projects {
                            candidates
                                .entry(project)
                                .or_insert(ContextBasis::FolderAlias {
                                    repository: hit.repository.clone(),
                                    alias: String::new(),
                                });
                        }
                    }
                    AliasMatch::None => {}
                },
            }
            hit.clone()
        });
        match self.title_keywords.match_title(title) {
            AliasMatch::One { project, alias } => {
                candidates
                    .entry(project)
                    .or_insert(ContextBasis::TitleKeyword { keyword: alias });
            }
            AliasMatch::Ambiguous(projects) => {
                shared = true;
                for project in projects {
                    candidates
                        .entry(project)
                        .or_insert(ContextBasis::TitleKeyword {
                            keyword: String::new(),
                        });
                }
            }
            AliasMatch::None => {}
        }

        let repository_ref = repository.as_ref().map(|h| h.repository.clone());
        if candidates.len() > 1 || shared {
            return context(
                repository_ref,
                hits,
                ContextResolution::Ambiguous {
                    projects: candidates.into_keys().collect(),
                    reason: AmbiguityReason::SeveralProjects,
                },
            );
        }
        if let Some((project, basis)) = candidates.into_iter().next() {
            return context(
                repository_ref,
                hits,
                ContextResolution::Resolved { project, basis },
            );
        }
        let reason = match repository {
            Some(hit) => UnresolvedReason::RepositoryNotInProject {
                repository: hit.repository,
                matched: hit.matched,
            },
            None if !hits.is_empty() => UnresolvedReason::WeakMatchOnly { hits: hits.clone() },
            None => UnresolvedReason::NoMatch,
        };
        context(repository_ref, hits, unresolved(reason))
    }
}
