//! Project mapping (ADR-0014): projects you manage, one project per repository, explicit
//! aliases, and read-time resolution that never touches source evidence.

use std::collections::{BTreeMap, BTreeSet};

use worklog_evidence::{
    AliasKind, AliasMatch, AssociationBasis, EvidenceRevision, LocalClone, ProjectAlias,
    ProjectAssociation, ProjectId, ProjectResolution, RemoteRepositoryKey, RepositoryRef,
};

use crate::connection::{self, OpenMode, StoreOptions};
use crate::evidence_tests::{
    Fixture, UPSTREAM, at, clone_with, commit, count, fixture, key, pull_request, record, sha,
    sighting,
};
use crate::migrations::{MIGRATIONS, migrate_with};
use crate::projects::{MappingConflict, ProjectDeletion, ProjectError};
use crate::store::SqliteStore;

const GITLAB: &str = "https://gitlab.example.com:8443/team/backend/api";
const FORK: &str = "https://github.com/me/app";

fn remote(url: &str) -> RepositoryRef {
    RepositoryRef::Remote(key(url))
}

fn alias(kind: AliasKind, value: &str) -> ProjectAlias {
    ProjectAlias::new(kind, value).unwrap()
}

/// A clone with root commits, for history-sharing checks.
fn clone_with_roots(path: &str, remotes: &[(&str, &str)], roots: &[char]) -> LocalClone {
    let remotes: BTreeMap<String, RemoteRepositoryKey> = remotes
        .iter()
        .map(|(name, url)| ((*name).to_owned(), key(url)))
        .collect();
    let roots: BTreeSet<_> = roots.iter().map(|c| sha(*c)).collect();
    LocalClone::new(path, &format!("{path}\\.git"), roots, remotes).unwrap()
}

fn add_clone(f: &mut Fixture, clone: &LocalClone) {
    f.store.upsert_local_clone(clone, at(8, 0)).unwrap();
}

fn see(f: &mut Fixture, revision: &EvidenceRevision, c: char, clone: &LocalClone) {
    f.store
        .record_commit(f.git, f.git_run, revision, &sighting(c, clone))
        .unwrap();
}

fn project_of(f: &Fixture, revision: &EvidenceRevision) -> Option<ProjectId> {
    match f.store.resolve_project(revision.item().uid()).unwrap() {
        Some(ProjectResolution::Resolved(association)) => Some(association.project),
        _ => None,
    }
}

fn resolution(f: &Fixture, revision: &EvidenceRevision) -> ProjectResolution {
    f.store
        .resolve_project(revision.item().uid())
        .unwrap()
        .unwrap()
}

/// Everything that is source evidence or provenance, to prove interpretation changes
/// leave it alone.
fn evidence_snapshot(f: &Fixture) -> Vec<i64> {
    [
        "SELECT count(*) FROM evidence_items",
        "SELECT count(*) FROM evidence_revisions",
        "SELECT count(*) FROM evidence_state",
        "SELECT count(*) FROM evidence_observations",
        "SELECT count(*) FROM revision_observations",
        "SELECT count(*) FROM clone_sightings",
        "SELECT count(*) FROM local_clones",
        "SELECT count(*) FROM remote_repositories",
        "SELECT total(length(data)) FROM evidence_revisions",
    ]
    .iter()
    .map(|sql| {
        f.store
            .conn
            .query_row(sql, [], |row| row.get::<_, f64>(0))
            .unwrap() as i64
    })
    .collect()
}

#[test]
fn projects_are_created_renamed_described_archived_and_restored() {
    let mut f = fixture();
    let app = f
        .store
        .create_project_with("  App ", Some("  Customer portal "), at(8, 0))
        .unwrap();
    let stored = f.store.project(app).unwrap().unwrap();
    assert_eq!(stored.name, "App");
    assert_eq!(stored.description.as_deref(), Some("Customer portal"));
    assert!(!stored.is_archived());

    // Names are required, bounded and unique ignoring case, non-ASCII letters included.
    assert!(matches!(
        f.store.create_project("   ", at(8, 0)),
        Err(ProjectError::InvalidName)
    ));
    assert!(matches!(
        f.store.create_project(&"x".repeat(101), at(8, 0)),
        Err(ProjectError::InvalidName)
    ));
    assert!(matches!(
        f.store.create_project("APP", at(8, 0)),
        Err(ProjectError::NameTaken(name)) if name == "App"
    ));
    let cafe = f.store.create_project("Café", at(8, 0)).unwrap();
    assert!(matches!(
        f.store.create_project("CAFÉ", at(8, 0)),
        Err(ProjectError::NameTaken(_))
    ));
    assert!(matches!(
        f.store
            .create_project_with("Long", Some(&"x".repeat(2001)), at(8, 0)),
        Err(ProjectError::DescriptionTooLong)
    ));

    // Renaming: to its own name in another case is fine; to another project's is not.
    f.store
        .update_project(app, "APP", Some(""), at(9, 0))
        .unwrap();
    let stored = f.store.project(app).unwrap().unwrap();
    assert_eq!(stored.name, "APP");
    assert_eq!(stored.description, None, "a blank description clears it");
    assert_eq!(stored.updated_at, at(9, 0));
    assert!(matches!(
        f.store.update_project(cafe, "app", None, at(9, 0)),
        Err(ProjectError::NameTaken(_))
    ));
    assert!(matches!(
        f.store
            .update_project(ProjectId(999), "Gone", None, at(9, 0)),
        Err(ProjectError::ProjectNotFound)
    ));

    f.store.set_project_archived(app, true, at(10, 0)).unwrap();
    assert_eq!(
        f.store.project(app).unwrap().unwrap().archived_at,
        Some(at(10, 0))
    );
    // Archiving twice keeps the first time.
    f.store.set_project_archived(app, true, at(11, 0)).unwrap();
    assert_eq!(
        f.store.project(app).unwrap().unwrap().archived_at,
        Some(at(10, 0))
    );
    f.store.set_project_archived(app, false, at(12, 0)).unwrap();
    assert!(!f.store.project(app).unwrap().unwrap().is_archived());

    let names: Vec<String> = f
        .store
        .projects()
        .unwrap()
        .into_iter()
        .map(|p| p.name)
        .collect();
    assert_eq!(names, ["APP", "Café"]);
}

#[test]
fn one_project_spans_github_gitlab_and_local_only_repositories() {
    let mut f = fixture();
    let github = clone_with("C:\\src\\app", &[("origin", UPSTREAM)]);
    let gitlab = clone_with("C:\\src\\api", &[("origin", GITLAB)]);
    let local = clone_with("C:\\src\\notes", &[]);
    for clone in [&github, &gitlab, &local] {
        add_clone(&mut f, clone);
    }
    let (a, b, c) = (commit('a', 0), commit('b', 1), commit('c', 2));
    see(&mut f, &a, 'a', &github);
    see(&mut f, &b, 'b', &gitlab);
    see(&mut f, &c, 'c', &local);
    let pr = pull_request(1001, "Fix overflow");
    record(&mut f, &pr, at(12, 0));

    let product = f.store.create_project("Product", at(8, 0)).unwrap();
    for repository in [
        remote(UPSTREAM),
        remote(GITLAB),
        RepositoryRef::LocalOnly(local.id().clone()),
    ] {
        f.store
            .link_project_repository(product, &repository, at(8, 0))
            .unwrap();
    }
    for revision in [&a, &b, &c, &pr] {
        assert_eq!(project_of(&f, revision), Some(product), "{revision:?}");
    }
    let counts = f.store.project_evidence_counts().unwrap();
    assert_eq!(counts.by_project.get(&product), Some(&4));
    assert_eq!((counts.ambiguous, counts.unresolved), (0, 0));

    // The non-default GitLab port is part of the repository identity.
    assert_eq!(
        f.store
            .repository_project(&remote("https://gitlab.example.com/team/backend/api"))
            .unwrap(),
        None
    );
    // A clone with remotes is assigned through its remote repository.
    assert!(matches!(
        f.store.link_project_repository(
            product,
            &RepositoryRef::LocalOnly(github.id().clone()),
            at(8, 0)
        ),
        Err(ProjectError::CloneHasRemotes)
    ));
}

#[test]
fn a_repository_belongs_to_exactly_one_project() {
    let mut f = fixture();
    let app = f.store.create_project("App", at(8, 0)).unwrap();
    let other = f.store.create_project("Other", at(8, 0)).unwrap();
    let repo = remote(UPSTREAM);
    f.store
        .link_project_repository(app, &repo, at(8, 0))
        .unwrap();
    // Again to the same project: nothing changes.
    f.store
        .link_project_repository(app, &repo, at(9, 0))
        .unwrap();
    assert!(matches!(
        f.store.link_project_repository(other, &repo, at(8, 0)),
        Err(ProjectError::RepositoryAssigned { project }) if project == "App"
    ));
    assert_eq!(
        count(&f.store, "SELECT count(*) FROM project_repositories"),
        1
    );
    assert_eq!(f.store.repository_project(&repo).unwrap(), Some(app));

    // The database enforces it too.
    let direct = f.store.conn.execute(
        "INSERT INTO project_repositories (project_id, remote_repository_id)
         SELECT ?1, remote_repository_id FROM project_repositories",
        [other.0],
    );
    assert!(direct.is_err());

    // Moving means removing it first.
    f.store.unlink_project_repository(app, &repo).unwrap();
    f.store
        .link_project_repository(other, &repo, at(9, 0))
        .unwrap();
    assert_eq!(f.store.repository_project(&repo).unwrap(), Some(other));
    assert!(matches!(
        f.store
            .link_project_repository(ProjectId(999), &repo, at(9, 0)),
        Err(ProjectError::ProjectNotFound)
    ));
}

#[test]
fn several_clones_of_one_remote_share_its_project_without_duplicating_evidence() {
    let mut f = fixture();
    let laptop = clone_with("C:\\src\\app", &[("origin", UPSTREAM)]);
    let second = clone_with("D:\\work\\app-copy", &[("upstream", UPSTREAM)]);
    add_clone(&mut f, &laptop);
    add_clone(&mut f, &second);
    let a = commit('a', 0);
    see(&mut f, &a, 'a', &laptop);
    see(&mut f, &a, 'a', &second);
    let b = commit('b', 1);
    see(&mut f, &b, 'b', &second);

    let app = f.store.create_project("App", at(8, 0)).unwrap();
    f.store
        .link_project_repository(app, &remote(UPSTREAM), at(8, 0))
        .unwrap();
    assert_eq!(project_of(&f, &a), Some(app));
    assert_eq!(project_of(&f, &b), Some(app));
    assert_eq!(
        f.store.project_evidence_counts().unwrap().by_project[&app],
        2,
        "a commit seen in two clones counts once"
    );
    assert_eq!(count(&f.store, "SELECT count(*) FROM evidence_items"), 2);

    let known = f.store.known_repositories().unwrap();
    let upstream = known
        .iter()
        .find(|r| r.repository == remote(UPSTREAM))
        .unwrap();
    assert_eq!(upstream.project, Some(app));
    assert_eq!(upstream.clones.len(), 2);
    assert_eq!(upstream.commits, 2);
}

#[test]
fn forks_stay_separate_projects_and_are_never_merged_for_you() {
    let mut f = fixture();
    // Same root commit: a fork, or a copy. Different remotes: different repositories.
    let original = clone_with_roots("C:\\src\\app", &[("origin", UPSTREAM)], &['f']);
    let fork = clone_with_roots("C:\\src\\app-fork", &[("origin", FORK)], &['f']);
    add_clone(&mut f, &original);
    add_clone(&mut f, &fork);
    let (a, b) = (commit('a', 0), commit('b', 1));
    see(&mut f, &a, 'a', &original);
    see(&mut f, &b, 'b', &fork);

    let app = f.store.create_project("App", at(8, 0)).unwrap();
    f.store
        .link_project_repository(app, &remote(UPSTREAM), at(8, 0))
        .unwrap();
    // A shared root commit links nothing: the fork's commit is unresolved.
    assert_eq!(project_of(&f, &a), Some(app));
    assert_eq!(resolution(&f, &b), ProjectResolution::Unresolved);
    let known = f.store.known_repositories().unwrap();
    let fork_entry = known.iter().find(|r| r.repository == remote(FORK)).unwrap();
    assert_eq!(fork_entry.project, None);
    assert_eq!(fork_entry.shares_history_with, [remote(UPSTREAM)]);
    // Its name ("app") matches the project "App", but a repository sharing history with
    // an assigned one is never offered that project: forks are not merged by a click.
    assert_eq!(fork_entry.suggestion, AliasMatch::None);
    // Without shared history, the same name would be a suggestion.
    let unrelated = clone_with(
        "C:\\elsewhere\\app",
        &[("origin", "https://example.com/x/app")],
    );
    add_clone(&mut f, &unrelated);
    let known = f.store.known_repositories().unwrap();
    assert!(matches!(
        known
            .iter()
            .find(|r| r.repository == remote("https://example.com/x/app"))
            .unwrap()
            .suggestion,
        AliasMatch::One { project, .. } if project == app
    ));

    // The fork gets its own project.
    let experiment = f.store.create_project("Experiment", at(8, 0)).unwrap();
    f.store
        .link_project_repository(experiment, &remote(FORK), at(8, 0))
        .unwrap();
    assert_eq!(project_of(&f, &a), Some(app));
    assert_eq!(project_of(&f, &b), Some(experiment));
    assert!(f.store.project_mapping_conflicts().unwrap().is_empty());

    // A clone with both remotes: its commits match two projects and stay ambiguous,
    // and the conflict is reported for you to resolve.
    let both = clone_with(
        "C:\\src\\app-both",
        &[("origin", FORK), ("upstream", UPSTREAM)],
    );
    add_clone(&mut f, &both);
    let c = commit('c', 2);
    see(&mut f, &c, 'c', &both);
    assert_eq!(
        resolution(&f, &c),
        ProjectResolution::Ambiguous([app, experiment].into())
    );
    assert_eq!(
        f.store.project_mapping_conflicts().unwrap(),
        [MappingConflict::CloneInSeveralProjects {
            clone: both.id().clone(),
            path: "C:\\src\\app-both".to_owned(),
            projects: [app, experiment].into(),
        }]
    );
    // A pull request from the fork belongs to its target's project.
    let pr = pull_request(1001, "From my fork");
    record(&mut f, &pr, at(12, 0));
    assert_eq!(project_of(&f, &pr), Some(app));
}

#[test]
fn a_manual_assignment_wins_over_repository_links_and_aliases() {
    let mut f = fixture();
    let clone = clone_with("C:\\work\\acme\\app", &[("origin", UPSTREAM)]);
    let unlinked = clone_with("C:\\work\\acme\\tools", &[]);
    add_clone(&mut f, &clone);
    add_clone(&mut f, &unlinked);
    let (a, b) = (commit('a', 0), commit('b', 1));
    see(&mut f, &a, 'a', &clone);
    see(&mut f, &b, 'b', &unlinked);

    let app = f.store.create_project("App", at(8, 0)).unwrap();
    let acme = f.store.create_project("Acme", at(8, 0)).unwrap();
    let chosen = f.store.create_project("Chosen", at(8, 0)).unwrap();
    f.store
        .link_project_repository(app, &remote(UPSTREAM), at(8, 0))
        .unwrap();
    f.store
        .add_project_alias(acme, &alias(AliasKind::Folder, "acme"), at(8, 0))
        .unwrap();

    // The repository link wins over the folder alias; the alias resolves the other.
    assert_eq!(project_of(&f, &a), Some(app));
    assert!(matches!(
        resolution(&f, &b),
        ProjectResolution::Resolved(ProjectAssociation {
            project,
            basis: AssociationBasis::FolderAlias(alias),
            ..
        }) if project == acme && alias == "acme"
    ));

    let before = evidence_snapshot(&f);
    for revision in [&a, &b] {
        f.store
            .set_project_override(revision.item().uid(), chosen, at(9, 0))
            .unwrap();
        assert!(matches!(
            resolution(&f, revision),
            ProjectResolution::Resolved(ProjectAssociation {
                project,
                basis: AssociationBasis::ManualOverride,
                ..
            }) if project == chosen
        ));
    }
    // An archived project's manual assignment still holds.
    f.store
        .set_project_archived(chosen, true, at(10, 0))
        .unwrap();
    assert_eq!(project_of(&f, &a), Some(chosen));
    f.store.clear_project_override(a.item().uid()).unwrap();
    assert_eq!(project_of(&f, &a), Some(app));
    assert_eq!(evidence_snapshot(&f), before, "evidence untouched");
}

#[test]
fn ambiguous_alias_matches_stay_unresolved() {
    let mut f = fixture();
    let clone = clone_with("C:\\clients\\shared\\site", &[]);
    add_clone(&mut f, &clone);
    let a = commit('a', 0);
    see(&mut f, &a, 'a', &clone);

    let one = f.store.create_project("Site", at(8, 0)).unwrap();
    let two = f.store.create_project("Clients", at(8, 0)).unwrap();
    f.store
        .add_project_alias(one, &alias(AliasKind::Folder, "site"), at(8, 0))
        .unwrap();
    assert_eq!(project_of(&f, &a), Some(one));
    // A second project's folder alias also matches the same path: nothing is chosen.
    f.store
        .add_project_alias(two, &alias(AliasKind::Folder, "Clients"), at(8, 0))
        .unwrap();
    assert_eq!(
        resolution(&f, &a),
        ProjectResolution::Ambiguous([one, two].into())
    );
    let counts = f.store.project_evidence_counts().unwrap();
    assert_eq!((counts.ambiguous, counts.by_project.len()), (1, 0));

    // The same alias on two projects never decides, and is reported.
    let shared = alias(AliasKind::TitleKeyword, "Billing");
    f.store.add_project_alias(one, &shared, at(8, 0)).unwrap();
    f.store.add_project_alias(two, &shared, at(8, 0)).unwrap();
    assert!(matches!(
        f.store
            .add_project_alias(one, &alias(AliasKind::TitleKeyword, "billing"), at(8, 0)),
        Err(ProjectError::DuplicateAlias)
    ));
    assert_eq!(
        f.store.match_title_keywords("Billing – Excel").unwrap(),
        AliasMatch::Ambiguous([one, two].into())
    );
    assert!(
        f.store
            .project_mapping_conflicts()
            .unwrap()
            .contains(&MappingConflict::SharedAlias {
                kind: AliasKind::TitleKeyword,
                value: "Billing".to_owned(),
                projects: [one, two].into(),
            })
    );
    // The unassigned clone's suggestion is ambiguous too (folder aliases and the
    // project name "Site" all match): nothing is assigned.
    let known = f.store.known_repositories().unwrap();
    let entry = known
        .iter()
        .find(|r| r.repository == RepositoryRef::LocalOnly(clone.id().clone()))
        .unwrap();
    assert_eq!(entry.project, None);
    assert_eq!(entry.suggestion, AliasMatch::Ambiguous([one, two].into()));

    // Removing an alias resolves it again.
    let folder_alias = f
        .store
        .project_aliases()
        .unwrap()
        .into_iter()
        .find(|a| a.project == two && a.alias.kind() == AliasKind::Folder)
        .unwrap();
    f.store.remove_project_alias(folder_alias.id).unwrap();
    assert_eq!(project_of(&f, &a), Some(one));
}

#[test]
fn name_aliases_and_project_names_only_suggest() {
    let mut f = fixture();
    let clone = clone_with(
        "C:\\src\\acme-api",
        &[("origin", "https://github.com/acme/acme-api")],
    );
    add_clone(&mut f, &clone);
    let a = commit('a', 0);
    see(&mut f, &a, 'a', &clone);
    let acme = f.store.create_project("Acme", at(8, 0)).unwrap();
    f.store
        .add_project_alias(acme, &alias(AliasKind::Name, "Acme API"), at(8, 0))
        .unwrap();

    let known = f.store.known_repositories().unwrap();
    let entry = &known[0];
    assert_eq!(
        entry.suggestion,
        AliasMatch::One {
            project: acme,
            alias: "Acme API".to_owned()
        }
    );
    // A suggestion assigns nothing.
    assert_eq!(entry.project, None);
    assert_eq!(resolution(&f, &a), ProjectResolution::Unresolved);
    // Archived projects are not suggested.
    f.store.set_project_archived(acme, true, at(9, 0)).unwrap();
    assert_eq!(
        f.store.known_repositories().unwrap()[0].suggestion,
        AliasMatch::None
    );
}

#[test]
fn changing_a_mapping_changes_how_history_resolves_without_touching_evidence() {
    let mut f = fixture();
    let clone = clone_with("C:\\src\\app", &[("origin", UPSTREAM)]);
    add_clone(&mut f, &clone);
    let a = commit('a', 0);
    see(&mut f, &a, 'a', &clone);
    let pr = pull_request(1001, "Fix overflow");
    record(&mut f, &pr, at(12, 0));
    let hash = f
        .store
        .current_evidence(a.item().uid())
        .unwrap()
        .unwrap()
        .revision
        .content_hash()
        .clone();
    let before = evidence_snapshot(&f);

    let old = f.store.create_project("Old", at(8, 0)).unwrap();
    let new = f.store.create_project("New", at(8, 0)).unwrap();
    f.store
        .link_project_repository(old, &remote(UPSTREAM), at(8, 0))
        .unwrap();
    assert_eq!(project_of(&f, &a), Some(old));
    assert_eq!(project_of(&f, &pr), Some(old));

    f.store
        .unlink_project_repository(old, &remote(UPSTREAM))
        .unwrap();
    assert_eq!(resolution(&f, &a), ProjectResolution::Unresolved);
    f.store
        .link_project_repository(new, &remote(UPSTREAM), at(9, 0))
        .unwrap();
    assert_eq!(project_of(&f, &a), Some(new));
    assert_eq!(project_of(&f, &pr), Some(new));

    assert_eq!(evidence_snapshot(&f), before);
    let stored = f.store.current_evidence(a.item().uid()).unwrap().unwrap();
    assert_eq!(stored.revision.content_hash(), &hash);
    assert_eq!(f.store.evidence_history(a.item().uid()).unwrap().len(), 1);
}

#[test]
fn archived_projects_keep_their_history_but_take_no_new_repositories() {
    let mut f = fixture();
    let clone = clone_with("C:\\src\\app", &[("origin", UPSTREAM)]);
    add_clone(&mut f, &clone);
    let a = commit('a', 0);
    see(&mut f, &a, 'a', &clone);
    let app = f.store.create_project("App", at(8, 0)).unwrap();
    f.store
        .link_project_repository(app, &remote(UPSTREAM), at(8, 0))
        .unwrap();
    f.store
        .add_project_alias(app, &alias(AliasKind::TitleKeyword, "portal"), at(8, 0))
        .unwrap();

    f.store.set_project_archived(app, true, at(9, 0)).unwrap();
    assert_eq!(project_of(&f, &a), Some(app), "history still resolves");
    assert!(matches!(
        f.store
            .link_project_repository(app, &remote(GITLAB), at(9, 0)),
        Err(ProjectError::Archived)
    ));
    assert_eq!(
        f.store.match_title_keywords("portal").unwrap(),
        AliasMatch::None,
        "archived aliases are not offered for new matches"
    );

    f.store.set_project_archived(app, false, at(10, 0)).unwrap();
    f.store
        .link_project_repository(app, &remote(GITLAB), at(10, 0))
        .unwrap();
    assert!(matches!(
        f.store.match_title_keywords("Portal settings").unwrap(),
        AliasMatch::One { project, .. } if project == app
    ));
}

#[test]
fn deleting_a_project_removes_only_interpretations() {
    let mut f = fixture();
    let clone = clone_with("C:\\src\\app", &[("origin", UPSTREAM)]);
    add_clone(&mut f, &clone);
    let (a, b) = (commit('a', 0), commit('b', 1));
    see(&mut f, &a, 'a', &clone);
    see(&mut f, &b, 'b', &clone);
    let app = f.store.create_project("App", at(8, 0)).unwrap();
    let keep = f.store.create_project("Keep", at(8, 0)).unwrap();
    f.store
        .link_project_repository(app, &remote(UPSTREAM), at(8, 0))
        .unwrap();
    f.store
        .add_project_alias(app, &alias(AliasKind::Folder, "src"), at(8, 0))
        .unwrap();
    f.store
        .set_project_override(a.item().uid(), app, at(9, 0))
        .unwrap();
    f.store
        .set_project_override(b.item().uid(), keep, at(9, 0))
        .unwrap();
    let before = evidence_snapshot(&f);

    assert_eq!(
        f.store.delete_project(app).unwrap(),
        ProjectDeletion {
            repositories: 1,
            aliases: 1,
            overrides: 1,
        }
    );
    assert_eq!(
        evidence_snapshot(&f),
        before,
        "no evidence or provenance removed"
    );
    assert!(f.store.project(app).unwrap().is_none());
    assert_eq!(resolution(&f, &a), ProjectResolution::Unresolved);
    assert_eq!(project_of(&f, &b), Some(keep), "other projects keep theirs");
    assert_eq!(f.store.repository_project(&remote(UPSTREAM)).unwrap(), None);
    assert!(matches!(
        f.store.delete_project(app),
        Err(ProjectError::ProjectNotFound)
    ));
}

#[test]
fn exclusion_and_provenance_behave_as_before_with_projects() {
    let mut f = fixture();
    let clone = clone_with("C:\\src\\app", &[("origin", UPSTREAM)]);
    let other = clone_with("C:\\src\\other", &[("origin", GITLAB)]);
    add_clone(&mut f, &clone);
    add_clone(&mut f, &other);
    let a = commit('a', 0);
    see(&mut f, &a, 'a', &clone);
    see(&mut f, &a, 'a', &other);
    let app = f.store.create_project("App", at(8, 0)).unwrap();
    let api = f.store.create_project("Api", at(8, 0)).unwrap();
    f.store
        .link_project_repository(app, &remote(UPSTREAM), at(8, 0))
        .unwrap();
    f.store
        .link_project_repository(api, &remote(GITLAB), at(8, 0))
        .unwrap();
    assert!(matches!(
        resolution(&f, &a),
        ProjectResolution::Ambiguous(_)
    ));
    let observations_before = f.store.evidence_observations(a.item().uid()).unwrap();

    // Excluding a clone removes its sighting from resolution; the link stays.
    f.store.exclude_local_clone(other.id()).unwrap();
    assert_eq!(project_of(&f, &a), Some(app));
    assert_eq!(
        f.store.repository_project(&remote(GITLAB)).unwrap(),
        Some(api)
    );
    assert_eq!(
        f.store.evidence_observations(a.item().uid()).unwrap(),
        observations_before,
        "provenance unchanged"
    );
    let known = f.store.known_repositories().unwrap();
    assert!(known.iter().any(|r| r.repository == remote(GITLAB)));

    // Forgetting a remote repository purges its evidence and its project link.
    f.store.forget_remote_repository(&key(UPSTREAM)).unwrap();
    assert!(f.store.current_evidence(a.item().uid()).unwrap().is_none());
    assert_eq!(f.store.repository_project(&remote(UPSTREAM)).unwrap(), None);
    assert!(f.store.project(app).unwrap().is_some(), "the project stays");
}

#[test]
fn migration_0005_keeps_projects_and_the_oldest_link_per_repository() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("worklog.db");
    {
        let options = StoreOptions::default();
        let mut conn = connection::open(&db, OpenMode::ReadWriteMigrate, options).unwrap();
        migrate_with(&mut conn, options, &MIGRATIONS[..4]).unwrap();
        conn.execute_batch(
            "
            INSERT INTO projects (id, name, created_at) VALUES (1, 'App', 100), (2, 'Client', 200);
            INSERT INTO remote_repositories (id, host, path, created_at, updated_at)
                VALUES (1, 'github.com', 'upstream/app', 1, 1), (2, 'github.com', 'me/app', 1, 1);
            INSERT INTO project_repositories (id, project_id, remote_repository_id)
                VALUES (1, 2, 1), (2, 1, 1), (3, 1, 2);
            ",
        )
        .unwrap();
    }
    let store =
        SqliteStore::open(&db, OpenMode::ReadWriteMigrate, StoreOptions::default()).unwrap();
    assert!(store.pre_migration_backup().is_some());
    let projects = store.projects().unwrap();
    assert_eq!(projects.len(), 2);
    assert_eq!(projects[0].updated_at, projects[0].created_at);
    assert_eq!(projects[0].description, None);
    assert!(!projects[0].is_archived());
    assert_eq!(
        store.project_repository_links().unwrap(),
        [
            (ProjectId(2), remote(UPSTREAM)),
            (ProjectId(1), remote(FORK)),
        ]
    );
}
