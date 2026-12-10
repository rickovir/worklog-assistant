//! Window context resolution (ADR-0017): matching, ambiguity, privacy and re-resolution.
//! Pure and deterministic: no database, no clock.

use chrono::{TimeZone, Utc};
use worklog_core::{
    Activity, ActivityDetails, ActivityId, MatchKind, PrivacyAction, PrivacyPolicy, PrivacyRule,
    SessionId, TitleCaptureMode, TitleState,
};
use worklog_evidence::{
    AliasIndex, AliasKind, AmbiguityReason, ContextBasis, ContextRepository, ContextResolution,
    LocalCloneId, MatchStrength, ProjectAlias, ProjectId, RemoteRepositoryKey, RepositoryRef,
    UnresolvedReason, WindowActivityEvidence, WindowContext, WindowContextResolver,
};

const ALPHA: ProjectId = ProjectId(1);
const BETA: ProjectId = ProjectId(2);

fn remote(url: &str) -> RepositoryRef {
    RepositoryRef::Remote(RemoteRepositoryKey::from_remote_url(url).expect("valid test URL"))
}

fn local(path: &str) -> RepositoryRef {
    RepositoryRef::LocalOnly(LocalCloneId::from_worktree_path(path).expect("valid test path"))
}

fn repo(
    repository: RepositoryRef,
    project: Option<ProjectId>,
    clones: &[&str],
) -> ContextRepository {
    ContextRepository {
        repository,
        project,
        clone_paths: clones.iter().map(|c| (*c).to_owned()).collect(),
    }
}

fn worklog() -> RepositoryRef {
    remote("https://github.com/acme/worklog-assistant.git")
}

fn activity(id: i64, process: &str, title: Option<&str>) -> Activity {
    Activity {
        id: ActivityId(id),
        session_id: SessionId(1),
        started_at: Utc.with_ymd_and_hms(2026, 12, 8, 9, 0, 0).unwrap(),
        ended_at: Utc.with_ymd_and_hms(2026, 12, 8, 9, 5, 0).unwrap(),
        details: ActivityDetails {
            pid: Some(4),
            process_name: Some(process.to_owned()),
            executable_path: Some(format!("C:\\Apps\\{process}")),
            window_title: title.map(str::to_owned),
            title_state: if title.is_some() {
                TitleState::Full
            } else {
                TitleState::Unavailable
            },
        },
    }
}

fn full_policy() -> PrivacyPolicy {
    PrivacyPolicy {
        title_mode: TitleCaptureMode::Full,
        rules: Vec::new(),
    }
}

fn resolve_with(
    resolver: &WindowContextResolver,
    policy: &PrivacyPolicy,
    process: &str,
    title: Option<&str>,
) -> WindowContext {
    let evidence = WindowActivityEvidence::from_stored(policy, activity(7, process, title));
    resolver.resolve(&evidence, ActivityId(7))
}

fn resolve(resolver: &WindowContextResolver, process: &str, title: &str) -> WindowContext {
    resolve_with(resolver, &full_policy(), process, Some(title))
}

fn keywords(entries: &[(ProjectId, &str)]) -> AliasIndex {
    let mut index = AliasIndex::default();
    for (project, value) in entries {
        index.add(
            *project,
            ProjectAlias::new(AliasKind::TitleKeyword, value).expect("valid test keyword"),
        );
    }
    index
}

fn folders(entries: &[(ProjectId, &str)]) -> AliasIndex {
    let mut index = AliasIndex::default();
    for (project, value) in entries {
        index.add(
            *project,
            ProjectAlias::new(AliasKind::Folder, value).expect("valid test folder"),
        );
    }
    index
}

fn basic() -> WindowContextResolver {
    WindowContextResolver::new(
        vec![repo(
            worklog(),
            Some(ALPHA),
            &["C:\\src\\worklog-assistant"],
        )],
        AliasIndex::default(),
        AliasIndex::default(),
    )
}

fn resolved(context: &WindowContext) -> (ProjectId, ContextBasis) {
    match &context.resolution {
        ContextResolution::Resolved { project, basis } => (*project, basis.clone()),
        other => panic!("expected resolved, got {other:?}"),
    }
}

fn unresolved(context: &WindowContext) -> UnresolvedReason {
    match &context.resolution {
        ContextResolution::Unresolved { reason } => reason.clone(),
        other => panic!("expected unresolved, got {other:?}"),
    }
}

// ----- matching -------------------------------------------------------------------------

#[test]
fn an_ide_title_naming_a_linked_repository_resolves_to_its_project() {
    let context = resolve(
        &basic(),
        "Code.exe",
        "context.rs - worklog-assistant - Visual Studio Code",
    );
    let (project, basis) = resolved(&context);
    assert_eq!(project, ALPHA);
    assert_eq!(
        basis,
        ContextBasis::Repository {
            repository: worklog(),
            matched: "worklog assistant".into()
        }
    );
    assert_eq!(context.repository, Some(worklog()));
}

#[test]
fn owner_slash_name_in_a_browser_title_resolves() {
    let context = resolve(
        &basic(),
        "msedge.exe",
        "Fix export · Pull Request #12 · acme/worklog-assistant - Microsoft Edge",
    );
    assert_eq!(resolved(&context).0, ALPHA);
}

#[test]
fn names_match_whole_words_only() {
    let context = resolve(
        &basic(),
        "Code.exe",
        "worklog-assistant-old - Visual Studio Code",
    );
    // "worklog assistant old" still contains the whole words "worklog assistant".
    assert_eq!(resolved(&context).0, ALPHA);
    let context = resolve(
        &basic(),
        "Code.exe",
        "myworklog-assistants - Visual Studio Code",
    );
    assert_eq!(unresolved(&context), UnresolvedReason::NoMatch);
}

#[test]
fn a_local_only_clone_is_found_by_its_folder_name() {
    let resolver = WindowContextResolver::new(
        vec![repo(
            local("D:\\Work\\billing-engine"),
            Some(BETA),
            &["D:\\Work\\billing-engine"],
        )],
        AliasIndex::default(),
        AliasIndex::default(),
    );
    let context = resolve(&resolver, "idea64.exe", "billing-engine – Invoice.kt");
    assert_eq!(resolved(&context).0, BETA);
}

#[test]
fn a_short_or_generic_single_word_name_is_weak_and_never_decides() {
    let resolver = WindowContextResolver::new(
        vec![
            repo(remote("https://github.com/acme/api.git"), Some(ALPHA), &[]),
            repo(remote("https://github.com/acme/web.git"), Some(BETA), &[]),
        ],
        AliasIndex::default(),
        AliasIndex::default(),
    );
    let context = resolve(&resolver, "chrome.exe", "Web API reference - Google Chrome");
    match unresolved(&context) {
        UnresolvedReason::WeakMatchOnly { hits } => {
            assert_eq!(hits.len(), 2);
            assert!(hits.iter().all(|h| h.strength == MatchStrength::Weak));
        }
        other => panic!("expected weak match only, got {other:?}"),
    }
    // The qualified name is strong.
    let context = resolve(&resolver, "chrome.exe", "acme/api: Issues - Google Chrome");
    assert_eq!(resolved(&context).0, ALPHA);
}

#[test]
fn a_name_equal_to_the_application_is_ignored() {
    let resolver = WindowContextResolver::new(
        vec![repo(
            remote("https://github.com/acme/postman.git"),
            Some(ALPHA),
            &[],
        )],
        AliasIndex::default(),
        AliasIndex::default(),
    );
    let context = resolve(&resolver, "Postman.exe", "Postman");
    assert_eq!(unresolved(&context), UnresolvedReason::NoMatch);
}

#[test]
fn a_repository_without_a_project_is_reported_not_guessed() {
    let resolver = WindowContextResolver::new(
        vec![repo(worklog(), None, &["C:\\src\\worklog-assistant"])],
        AliasIndex::default(),
        AliasIndex::default(),
    );
    let context = resolve(
        &resolver,
        "Code.exe",
        "worklog-assistant - Visual Studio Code",
    );
    assert_eq!(
        unresolved(&context),
        UnresolvedReason::RepositoryNotInProject {
            repository: worklog(),
            matched: "worklog assistant".into()
        }
    );
    assert_eq!(context.repository, Some(worklog()));
}

#[test]
fn an_unlinked_repository_resolves_through_a_folder_alias_of_its_clone() {
    let resolver = WindowContextResolver::new(
        vec![repo(
            worklog(),
            None,
            &["C:\\Clients\\Acme\\worklog-assistant"],
        )],
        folders(&[(BETA, "acme")]),
        AliasIndex::default(),
    );
    let context = resolve(
        &resolver,
        "Code.exe",
        "worklog-assistant - Visual Studio Code",
    );
    assert_eq!(
        resolved(&context),
        (
            BETA,
            ContextBasis::FolderAlias {
                repository: worklog(),
                alias: "acme".into()
            }
        )
    );
}

#[test]
fn a_title_keyword_resolves_when_no_repository_is_named() {
    let resolver = WindowContextResolver::new(
        Vec::new(),
        AliasIndex::default(),
        keywords(&[(BETA, "Quarterly Planning")]),
    );
    let context = resolve(
        &resolver,
        "EXCEL.EXE",
        "quarterly-planning-2027.xlsx - Excel",
    );
    assert_eq!(
        resolved(&context),
        (
            BETA,
            ContextBasis::TitleKeyword {
                keyword: "Quarterly Planning".into()
            }
        )
    );
    // Not a phrase of whole words.
    let context = resolve(
        &resolver,
        "EXCEL.EXE",
        "quarterly report, planning.xlsx - Excel",
    );
    assert_eq!(unresolved(&context), UnresolvedReason::NoMatch);
}

#[test]
fn a_keyword_agreeing_with_the_repository_keeps_the_repository_basis() {
    let resolver = WindowContextResolver::new(
        vec![repo(worklog(), Some(ALPHA), &[])],
        AliasIndex::default(),
        keywords(&[(ALPHA, "worklog")]),
    );
    let context = resolve(
        &resolver,
        "Code.exe",
        "worklog-assistant - Visual Studio Code",
    );
    assert!(matches!(
        resolved(&context).1,
        ContextBasis::Repository { .. }
    ));
}

// ----- ambiguity ------------------------------------------------------------------------

#[test]
fn two_repositories_in_one_title_are_ambiguous() {
    let resolver = WindowContextResolver::new(
        vec![
            repo(worklog(), Some(ALPHA), &[]),
            repo(
                remote("https://github.com/acme/billing-engine.git"),
                Some(BETA),
                &[],
            ),
        ],
        AliasIndex::default(),
        AliasIndex::default(),
    );
    let context = resolve(
        &resolver,
        "chrome.exe",
        "Compare worklog-assistant and billing-engine",
    );
    match context.resolution {
        ContextResolution::Ambiguous {
            projects,
            reason: AmbiguityReason::SeveralRepositories { repositories },
        } => {
            assert_eq!(projects.into_iter().collect::<Vec<_>>(), vec![ALPHA, BETA]);
            assert_eq!(repositories.len(), 2);
        }
        other => panic!("expected ambiguous, got {other:?}"),
    }
    assert_eq!(context.repository, None);
}

#[test]
fn a_fork_and_its_original_with_the_same_name_are_ambiguous_unless_qualified() {
    let resolver = WindowContextResolver::new(
        vec![
            repo(
                remote("https://github.com/alice/tracker-core.git"),
                Some(ALPHA),
                &[],
            ),
            repo(
                remote("https://github.com/bob/tracker-core.git"),
                Some(BETA),
                &[],
            ),
        ],
        AliasIndex::default(),
        AliasIndex::default(),
    );
    let context = resolve(&resolver, "Code.exe", "tracker-core - Visual Studio Code");
    assert!(matches!(
        context.resolution,
        ContextResolution::Ambiguous { .. }
    ));
    let context = resolve(&resolver, "msedge.exe", "bob/tracker-core: Pull requests");
    assert_eq!(resolved(&context).0, BETA);
}

#[test]
fn a_shorter_name_inside_a_longer_one_is_not_a_second_match() {
    let resolver = WindowContextResolver::new(
        vec![
            repo(worklog(), Some(ALPHA), &[]),
            repo(
                remote("https://github.com/acme/worklog.git"),
                Some(BETA),
                &[],
            ),
        ],
        AliasIndex::default(),
        AliasIndex::default(),
    );
    let context = resolve(
        &resolver,
        "Code.exe",
        "worklog-assistant - Visual Studio Code",
    );
    assert_eq!(resolved(&context).0, ALPHA);
}

#[test]
fn a_keyword_shared_by_two_projects_is_ambiguous() {
    let resolver = WindowContextResolver::new(
        Vec::new(),
        AliasIndex::default(),
        keywords(&[(ALPHA, "onboarding"), (BETA, "Onboarding")]),
    );
    let context = resolve(&resolver, "WINWORD.EXE", "Onboarding checklist.docx - Word");
    assert!(matches!(
        context.resolution,
        ContextResolution::Ambiguous {
            reason: AmbiguityReason::SeveralProjects,
            ..
        }
    ));
}

#[test]
fn a_repository_and_a_keyword_of_different_projects_are_ambiguous() {
    let resolver = WindowContextResolver::new(
        vec![repo(worklog(), Some(ALPHA), &[])],
        AliasIndex::default(),
        keywords(&[(BETA, "invoice export")]),
    );
    let context = resolve(
        &resolver,
        "Code.exe",
        "invoice export notes - worklog-assistant",
    );
    match context.resolution {
        ContextResolution::Ambiguous {
            projects,
            reason: AmbiguityReason::SeveralProjects,
        } => {
            assert_eq!(projects.into_iter().collect::<Vec<_>>(), vec![ALPHA, BETA]);
        }
        other => panic!("expected ambiguous, got {other:?}"),
    }
}

#[test]
fn folder_aliases_of_two_projects_on_one_clone_are_ambiguous() {
    let resolver = WindowContextResolver::new(
        vec![repo(
            worklog(),
            None,
            &["C:\\Acme\\Internal\\worklog-assistant"],
        )],
        folders(&[(ALPHA, "acme"), (BETA, "internal")]),
        AliasIndex::default(),
    );
    let context = resolve(&resolver, "Code.exe", "worklog-assistant");
    assert!(matches!(
        context.resolution,
        ContextResolution::Ambiguous { .. }
    ));
}

// ----- privacy --------------------------------------------------------------------------

#[test]
fn an_excluded_application_is_never_resolved() {
    let policy = PrivacyPolicy {
        title_mode: TitleCaptureMode::Full,
        rules: vec![
            PrivacyRule::new(MatchKind::ProcessName, "Code", PrivacyAction::Exclude).unwrap(),
        ],
    };
    let context = resolve_with(
        &basic(),
        &policy,
        "Code.exe",
        Some("worklog-assistant - Visual Studio Code"),
    );
    assert_eq!(unresolved(&context), UnresolvedReason::Excluded);
    assert!(context.hits.is_empty());
}

#[test]
fn a_redacted_title_is_never_read() {
    let redact = PrivacyPolicy {
        title_mode: TitleCaptureMode::Full,
        rules: vec![
            PrivacyRule::new(
                MatchKind::TitleContains,
                "assistant",
                PrivacyAction::RedactTitle,
            )
            .unwrap(),
        ],
    };
    let context = resolve_with(
        &basic(),
        &redact,
        "Code.exe",
        Some("worklog-assistant - Visual Studio Code"),
    );
    assert_eq!(unresolved(&context), UnresolvedReason::TitleRedacted);
    let off = PrivacyPolicy {
        title_mode: TitleCaptureMode::Redacted,
        rules: Vec::new(),
    };
    let context = resolve_with(
        &basic(),
        &off,
        "Code.exe",
        Some("worklog-assistant - Visual Studio Code"),
    );
    assert_eq!(unresolved(&context), UnresolvedReason::TitleRedacted);
}

#[test]
fn the_process_name_alone_never_decides() {
    let resolver = WindowContextResolver::new(
        vec![repo(
            remote("https://github.com/acme/worklog-desktop.git"),
            Some(ALPHA),
            &[],
        )],
        AliasIndex::default(),
        AliasIndex::default(),
    );
    let context = resolve_with(&resolver, &full_policy(), "worklog-desktop.exe", None);
    assert_eq!(unresolved(&context), UnresolvedReason::NoTitle);
}

// ----- manual assignment and re-resolution ----------------------------------------------

#[test]
fn a_manual_assignment_wins_over_every_match() {
    let mut resolver = basic();
    resolver.set_manual(ActivityId(7), BETA);
    let context = resolve(
        &resolver,
        "Code.exe",
        "worklog-assistant - Visual Studio Code",
    );
    assert_eq!(resolved(&context), (BETA, ContextBasis::ManualAssignment));
}

#[test]
fn a_manual_assignment_applies_only_to_its_own_activity() {
    let mut resolver = basic();
    resolver.set_manual(ActivityId(8), BETA);
    let context = resolve(
        &resolver,
        "Code.exe",
        "worklog-assistant - Visual Studio Code",
    );
    assert_eq!(resolved(&context).0, ALPHA);
}

#[test]
fn the_same_activity_resolves_again_after_the_mapping_changes() {
    let activity = activity(
        7,
        "Code.exe",
        Some("worklog-assistant - Visual Studio Code"),
    );
    let evidence = WindowActivityEvidence::from_stored(&full_policy(), activity.clone());

    let before = WindowContextResolver::new(
        vec![repo(worklog(), None, &[])],
        AliasIndex::default(),
        AliasIndex::default(),
    );
    assert!(matches!(
        before.resolve(&evidence, ActivityId(7)).resolution,
        ContextResolution::Unresolved { .. }
    ));
    let after = WindowContextResolver::new(
        vec![repo(worklog(), Some(BETA), &[])],
        AliasIndex::default(),
        AliasIndex::default(),
    );
    assert_eq!(resolved(&after.resolve(&evidence, ActivityId(7))).0, BETA);
    // Resolution never changes the activity.
    assert_eq!(evidence.into_activity(), activity);
}

#[test]
fn resolution_is_deterministic_and_independent_of_repository_order() {
    let a = repo(worklog(), Some(ALPHA), &[]);
    let b = repo(
        remote("https://github.com/acme/billing-engine.git"),
        Some(BETA),
        &[],
    );
    let one = WindowContextResolver::new(
        vec![a.clone(), b.clone()],
        AliasIndex::default(),
        AliasIndex::default(),
    );
    let two = WindowContextResolver::new(vec![b, a], AliasIndex::default(), AliasIndex::default());
    for title in [
        "worklog-assistant - Visual Studio Code",
        "billing-engine and worklog-assistant",
        "nothing here",
    ] {
        let x = resolve(&one, "Code.exe", title);
        let y = resolve(&two, "Code.exe", title);
        assert_eq!(x.resolution, y.resolution, "{title}");
        let mut hx: Vec<_> = x.hits.iter().map(|h| h.matched.clone()).collect();
        let mut hy: Vec<_> = y.hits.iter().map(|h| h.matched.clone()).collect();
        hx.sort();
        hy.sort();
        assert_eq!(hx, hy);
    }
}
