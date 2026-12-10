//! Project associations (ADR-0008): interpretations computed when read, never written
//! into source evidence. Changing a mapping applies to past evidence without touching it.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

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

/// Repository → project links plus your manual overrides.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectMap {
    repositories: BTreeMap<RepositoryRef, BTreeSet<ProjectId>>,
    overrides: BTreeMap<EvidenceUid, ProjectId>,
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

    /// Resolves a revision's project.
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
            None => ProjectResolution::Unresolved,
        }
    }
}
