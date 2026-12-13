#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::{Path, PathBuf};

use super::*;
use crate::app::test_support::backend_id;
use crate::app::workspace::Make;
use crate::git::{GitAnswer, GitError, GitQuery, GitStep, Head};
use crate::proposal_settings::{Picked, Suggested};
use crate::review::ReviewMode;
use crate::settings::{GlobalSettings, ProjectSettings};
use crate::testing::repo_info;
use crate::view_model::ChildCheck;

fn repository(name: &str) -> Repository {
    Repository {
        id: RepositoryId::try_from(name).unwrap(),
        path: PathBuf::from(format!("/p/{name}")),
        name: name.into(),
        instruction_files: Vec::new(),
        is_root: false,
    }
}

/// A project with the repositories `api`, `web` and `docs` below its root.
fn project() -> Project {
    Project {
        id: ProjectId::new(),
        root: PathBuf::from("/p"),
        name: "p".into(),
        repositories: vec![repository("api"), repository("web"), repository("docs")],
        instruction_files: Vec::new(),
        closed: false,
        fold: crate::Fold::Open,
    }
}

fn path(name: &str) -> PathBuf {
    PathBuf::from(format!("/p/{name}"))
}

/// A child in `name` working in `mode` on the backend `a`.
fn child(name: &str, mode: BranchMode) -> ChildChoice {
    ChildChoice {
        repository: RepositoryId::try_from(name).unwrap(),
        prompt: format!("work on {name}"),
        title: String::new(),
        auto_allow: false,
        review: ReviewMode::default(),
        branch: BranchChoice {
            mode,
            branch: format!("feat/{name}"),
            ..BranchChoice::default()
        },
        backend: backend_id("a"),
        model: None,
        effort: None,
        suggested: Suggested::default(),
        picked: Picked::default(),
    }
}

/// Never: no repository is busy, no folder exists.
fn never(_: &Path) -> bool {
    false
}

/// Always: every repository is busy.
fn always(_: &Path) -> bool {
    true
}

/// The inspects of `names`, in order.
fn inspects(names: &[&str]) -> Vec<GitQuery> {
    names
        .iter()
        .map(|name| GitQuery::Inspect(path(name)))
        .collect()
}

/// What git answers for `name`: `main` checked out, with the branch `main`.
fn read(name: &str) -> GitAnswer {
    GitAnswer::Repo(repo_info(&path(name), "main", &["main"], &[]))
}

fn refused() -> GitError {
    GitError::Unavailable("down".into())
}

/// The card's check of `children` with no sessions, nothing busy and no folders.
fn checks(
    splits: &Splits,
    proposal: &ProposalId,
    project: &Project,
    children: &[ChildChoice],
) -> Vec<ChildCheck> {
    let global = GlobalSettings::default();
    let context = Context {
        sessions: &[],
        global: &global,
        busy: &never,
        exists: &never,
    };
    splits
        .check(
            proposal,
            project,
            &ProjectSettings::default(),
            children,
            &context,
        )
        .into_iter()
        .map(|child| child.check)
        .collect()
}

fn loading(checks: &[ChildCheck]) -> Vec<bool> {
    checks.iter().map(|check| check.loading).collect()
}

/// A card under test: the component, its ids, one proposal of one session in `project()`.
struct Card {
    splits: Splits,
    ids: Ids,
    session: SessionId,
    proposal: ProposalId,
    project: Project,
}

impl Card {
    fn new() -> Self {
        Self {
            splits: Splits::default(),
            ids: Ids::new(),
            session: SessionId::new(),
            proposal: ProposalId::new(),
            project: project(),
        }
    }

    /// The unread call of a check of `children`, with `busy` and `retry` as given.
    fn unread_with(
        &mut self,
        children: &[ChildChoice],
        retry: bool,
        busy: &dyn Fn(&Path) -> bool,
    ) -> Option<GitAsk> {
        self.splits.unread(
            &self.session,
            &self.proposal,
            &self.project,
            children,
            retry,
            busy,
            &mut self.ids,
        )
    }

    /// The unread call of a check of `children` with nothing busy.
    fn unread(&mut self, children: &[ChildChoice], retry: bool) -> Option<GitAsk> {
        self.unread_with(children, retry, &never)
    }

    fn checks(&self, children: &[ChildChoice]) -> Vec<ChildCheck> {
        checks(&self.splits, &self.proposal, &self.project, children)
    }
}

#[test]
fn a_checked_out_child_needs_no_reading() {
    let mut card = Card::new();
    let children = [child("api", BranchMode::CheckedOut)];

    assert_eq!(card.unread(&children, true), None);

    assert!(card.ids.owns_no_git());
    assert!(card.splits.has(&card.proposal));
    assert!(card.splits.any_of(&card.session));
    assert_eq!(loading(&card.checks(&children)), vec![false]);
}

#[test]
fn the_first_check_asks_for_every_other_repository_once_in_child_order() {
    let mut card = Card::new();
    let children = [
        child("web", BranchMode::NewBranch),
        child("api", BranchMode::Worktree),
        child("web", BranchMode::Worktree),
        child("docs", BranchMode::CheckedOut),
    ];

    let ask = card.unread(&children, true).unwrap();

    assert_eq!(ask.queries, inspects(&["web", "api"]));
    assert_eq!(
        card.ids.git_owner(ask.request),
        Some(GitOwner::SplitInspect)
    );
    assert_eq!(
        loading(&card.checks(&children)),
        vec![true, true, true, false]
    );
}

#[test]
fn a_repository_read_or_loading_is_not_asked_again() {
    let mut card = Card::new();
    let first = [
        child("api", BranchMode::NewBranch),
        child("web", BranchMode::NewBranch),
    ];
    let ask = card.unread(&first, true).unwrap();

    assert_eq!(card.unread(&first, true), None, "loading");
    card.splits
        .inspected(ask.request, vec![Ok(read("api")), Ok(read("web"))]);
    assert_eq!(card.unread(&first, true), None, "read");
    assert_eq!(loading(&card.checks(&first)), vec![false, false]);

    let more = [
        child("api", BranchMode::NewBranch),
        child("docs", BranchMode::NewBranch),
        child("web", BranchMode::NewBranch),
    ];
    let next = card.unread(&more, true).unwrap();
    assert_eq!(next.queries, inspects(&["docs"]));
    assert_ne!(next.request, ask.request);
}

#[test]
fn a_busy_repository_is_not_read_until_it_is_free() {
    let mut card = Card::new();
    let children = [
        child("api", BranchMode::NewBranch),
        child("web", BranchMode::NewBranch),
    ];
    let api_busy = |repository: &Path| repository == path("api");

    let ask = card.unread_with(&children, true, &api_busy).unwrap();
    assert_eq!(ask.queries, inspects(&["web"]));
    assert_eq!(card.unread_with(&children, true, &always), None);
    assert_eq!(loading(&card.checks(&children)), vec![true, true]);

    let freed = card.unread(&children, false).unwrap();
    assert_eq!(freed.queries, inspects(&["api"]));
}

#[test]
fn a_refused_reading_shows_the_failure_and_is_read_again_only_on_retry() {
    let mut card = Card::new();
    let children = [
        child("api", BranchMode::NewBranch),
        child("web", BranchMode::NewBranch),
    ];
    let ask = card.unread(&children, true).unwrap();

    card.splits.inspect_refused(&ask, "git is down");

    let problems: Vec<Option<String>> = card
        .checks(&children)
        .into_iter()
        .map(|check| check.problem)
        .collect();
    assert_eq!(
        problems,
        vec![
            Some("cannot read the git state of api: git is down".to_owned()),
            Some("cannot read the git state of web: git is down".to_owned()),
        ]
    );
    assert_eq!(card.unread(&children, false), None);
    let again = card.unread(&children, true).unwrap();
    assert_eq!(again.queries, inspects(&["api", "web"]));
    // A late answer for the refused request changes nothing.
    card.splits
        .inspected(ask.request, vec![Ok(read("api")), Ok(read("web"))]);
    assert_eq!(loading(&card.checks(&children)), vec![true, true]);
}

#[test]
fn an_answer_fills_only_the_repositories_that_wait_for_its_request() {
    let mut card = Card::new();
    let other = ProposalId::new();
    let children = [
        child("api", BranchMode::NewBranch),
        child("web", BranchMode::NewBranch),
    ];
    let first = card.unread(&children, true).unwrap();
    card.splits
        .inspected(first.request, vec![Ok(read("api")), Err(refused())]);
    let second = card.unread(&children, true).unwrap();
    assert_eq!(second.queries, inspects(&["web"]));
    let theirs = card
        .splits
        .unread(
            &card.session,
            &other,
            &card.project,
            &children[..1],
            true,
            &never,
            &mut card.ids,
        )
        .unwrap();

    card.splits.inspected(second.request, vec![Ok(read("web"))]);

    assert_eq!(loading(&card.checks(&children)), vec![false, false]);
    assert_eq!(
        loading(&checks(&card.splits, &other, &card.project, &children[..1])),
        vec![true],
        "the other card waits for its own request"
    );
    card.splits.inspected(theirs.request, vec![Ok(read("api"))]);
    assert_eq!(
        loading(&checks(&card.splits, &other, &card.project, &children[..1])),
        vec![false]
    );
}

#[test]
fn an_answer_for_a_forgotten_card_changes_nothing() {
    let mut card = Card::new();
    let children = [child("api", BranchMode::NewBranch)];
    let ask = card.unread(&children, true).unwrap();

    assert_eq!(card.splits.forget(&card.proposal), None);
    card.splits.inspected(ask.request, vec![Ok(read("api"))]);

    assert!(!card.splits.has(&card.proposal));
    assert!(!card.splits.any_of(&card.session));
    assert_eq!(loading(&card.checks(&children)), vec![true]);
    let again = card.unread(&children, false).unwrap();
    assert_eq!(again.queries, inspects(&["api"]));
}

#[test]
fn failed_readings_of_freed_repositories_are_forgotten() {
    let mut card = Card::new();
    let children = [
        child("api", BranchMode::NewBranch),
        child("web", BranchMode::NewBranch),
        child("docs", BranchMode::NewBranch),
    ];
    let ask = card.unread(&children, true).unwrap();
    card.splits.inspected(
        ask.request,
        vec![Err(refused()), Err(refused()), Ok(read("docs"))],
    );

    card.splits
        .forget_failed_reads(&[path("api"), path("docs")]);

    let again = card.unread(&children, false).unwrap();
    assert_eq!(again.queries, inspects(&["api"]));
}

#[test]
fn forgetting_a_family_hands_out_its_cards() {
    let mut card = Card::new();
    let children = [child("api", BranchMode::CheckedOut)];
    let sibling = ProposalId::new();
    let stranger = SessionId::new();
    let theirs = ProposalId::new();
    card.unread(&children, true);
    card.splits.unread(
        &card.session,
        &sibling,
        &card.project,
        &children,
        true,
        &never,
        &mut card.ids,
    );
    card.splits.unread(
        &stranger,
        &theirs,
        &card.project,
        &children,
        true,
        &never,
        &mut card.ids,
    );

    let mut gone = card.splits.forget_of(std::slice::from_ref(&card.session));
    gone.sort_by_key(|(proposal, _)| proposal.to_string());

    let mut expected = vec![(card.proposal.clone(), None), (sibling.clone(), None)];
    expected.sort_by_key(|(proposal, _)| proposal.to_string());
    assert_eq!(gone, expected);
    assert!(!card.splits.has(&card.proposal));
    assert!(!card.splits.has(&sibling));
    assert!(!card.splits.any_of(&card.session));
    assert!(card.splits.has(&theirs));
    assert!(card.splits.forget_of(&[card.session.clone()]).is_empty());
}

/// The demand of `splits` with everything configured and every proposer in `project`.
fn demand_of(
    splits: &Splits,
    shown: Option<&SessionId>,
    order: &[&ProposalId],
) -> Vec<ModelDemand> {
    let project = Some(ProjectId::new());
    splits.demand(
        shown,
        order,
        &|_: &SessionId| project.clone(),
        &|_: &BackendId| true,
    )
}

fn repositories(demand: &[ModelDemand]) -> Vec<String> {
    demand
        .iter()
        .map(|wanted| wanted.repository.to_string())
        .collect()
}

#[test]
fn the_rows_of_the_last_check_are_kept() {
    let mut card = Card::new();
    let unknown = ProposalId::new();
    card.splits
        .keep_rows(&unknown, &[child("api", BranchMode::CheckedOut)]);
    assert!(demand_of(&card.splits, None, &[]).is_empty(), "no card");

    let first = [child("api", BranchMode::CheckedOut)];
    card.unread(&first, true);
    assert!(
        demand_of(&card.splits, None, &[]).is_empty(),
        "a card no check kept rows for wants nothing"
    );
    card.splits.keep_rows(&card.proposal, &first);
    assert_eq!(repositories(&demand_of(&card.splits, None, &[])), ["api"]);

    let second = [
        child("web", BranchMode::CheckedOut),
        child("docs", BranchMode::CheckedOut),
    ];
    card.splits.keep_rows(&card.proposal, &second);
    assert_eq!(
        repositories(&demand_of(&card.splits, None, &[])),
        ["web", "docs"]
    );
}

#[test]
fn demand_lists_the_current_sessions_cards_first_in_proposal_order() {
    let mut card = Card::new();
    let current = SessionId::new();
    let (first, second) = (ProposalId::new(), ProposalId::new());
    for (session, proposal, name) in [
        (card.session.clone(), card.proposal.clone(), "docs"),
        (current.clone(), first.clone(), "api"),
        (current.clone(), second.clone(), "web"),
    ] {
        let rows = [child(name, BranchMode::CheckedOut)];
        card.splits.unread(
            &session,
            &proposal,
            &card.project,
            &rows,
            true,
            &never,
            &mut card.ids,
        );
        card.splits.keep_rows(&proposal, &rows);
    }

    let demand = demand_of(&card.splits, Some(&current), &[&second, &first]);

    assert_eq!(repositories(&demand), ["web", "api", "docs"]);
    assert_eq!(demand[0].backend, backend_id("a"));
    assert_eq!(demand[0].model, None);
}

#[test]
fn demand_skips_rows_on_an_unconfigured_backend_and_cards_whose_proposer_is_gone() {
    let mut card = Card::new();
    let gone = SessionId::new();
    let theirs = ProposalId::new();
    let mut on_b = child("web", BranchMode::CheckedOut);
    on_b.backend = backend_id("b");
    let rows = [child("api", BranchMode::CheckedOut), on_b];
    card.unread(&rows, true);
    card.splits.keep_rows(&card.proposal, &rows);
    card.splits.unread(
        &gone,
        &theirs,
        &card.project,
        &rows[..1],
        true,
        &never,
        &mut card.ids,
    );
    card.splits.keep_rows(&theirs, &rows[..1]);
    let project = card.project.id.clone();
    let proposer = card.session.clone();

    let demand = card.splits.demand(
        None,
        &[],
        &|session: &SessionId| (*session == proposer).then(|| project.clone()),
        &|backend: &BackendId| *backend == backend_id("a"),
    );

    assert_eq!(repositories(&demand), ["api"]);
    assert_eq!(demand[0].project, project);
}

#[test]
fn a_proposal_without_children_an_unknown_repository_or_a_blank_prompt_is_refused() {
    let project = project();
    let proposed = |repository: &str, prompt: &str| ProposedChild {
        repository: RepositoryId::try_from(repository).unwrap(),
        prompt: prompt.into(),
        title: "t".into(),
        title_source: TitleSource::Given,
        base: None,
        suggested: Suggested::default(),
    };

    assert_eq!(
        checked_children(&project, Vec::new()),
        Err("propose_children needs at least one child".to_owned())
    );
    assert_eq!(
        checked_children(&project, vec![proposed("nope", "go")]),
        Err("unknown repository \"nope\"; the repositories are: api, web, docs".to_owned())
    );
    assert_eq!(
        checked_children(&project, vec![proposed("api", "go"), proposed("web", "  ")]),
        Err("child 2 has an empty prompt".to_owned())
    );
    assert_eq!(
        titled_children(&project, &[], vec![child("nope", BranchMode::CheckedOut)])
            .map(drop)
            .map_err(|error| error.to_string()),
        Err(AppError::InvalidChildren(
            "unknown repository \"nope\"; the repositories are: api, web, docs".to_owned()
        )
        .to_string())
    );
}

#[test]
fn a_blank_title_is_derived_and_its_source_remembered() {
    let project = project();
    let proposed = |title: &str| ProposedChild {
        repository: RepositoryId::try_from("api").unwrap(),
        prompt: "fix the login".into(),
        title: title.into(),
        title_source: TitleSource::Given,
        base: None,
        suggested: Suggested::default(),
    };

    let checked = checked_children(&project, vec![proposed(" "), proposed("Login")]).unwrap();
    assert_eq!(checked[0].title, title_from_prompt("fix the login"));
    assert_eq!(checked[0].title_source, TitleSource::Derived);
    assert_eq!(checked[1].title, "Login");
    assert_eq!(checked[1].title_source, TitleSource::Given);

    let titled = |title: &str| ChildChoice {
        title: title.into(),
        prompt: "fix the login".into(),
        ..child("api", BranchMode::CheckedOut)
    };
    let derived = title_from_prompt("fix the login");
    let (children, sources) = titled_children(
        &project,
        &checked,
        vec![
            titled(&derived),
            titled("Login"),
            titled(""),
            titled("Mine"),
        ],
    )
    .unwrap();
    assert_eq!(
        sources,
        vec![
            TitleSource::Derived,
            TitleSource::Chosen,
            TitleSource::Derived,
            TitleSource::Given,
        ]
    );
    let kept: Vec<&str> = children.iter().map(|child| child.title.as_str()).collect();
    assert_eq!(kept, [derived.as_str(), "Login", derived.as_str(), "Mine"]);
}

#[test]
fn the_fetches_of_a_split_come_first_each_once() {
    let planned = |name: &str, branch: &str, fetch: Option<&str>| Planned {
        repository: repository(name),
        branch: branch.into(),
        make: Make::NewBranch {
            base: "main".into(),
            fetch: fetch.map(str::to_owned),
        },
        before: Head::Branch("main".into()),
    };
    let plans = vec![
        Some(planned("api", "a", Some("origin"))),
        None,
        Some(planned("web", "b", None)),
        Some(planned("api", "c", Some("origin"))),
    ];

    let (steps, fetches) = split_steps(&plans);

    assert_eq!(fetches, 1);
    assert_eq!(
        steps,
        vec![
            GitStep::Fetch {
                repository: path("api"),
                remote: "origin".into(),
            },
            GitStep::CreateBranch {
                repository: path("api"),
                branch: "a".into(),
                start: "refs/remotes/origin/main".into(),
            },
            GitStep::CreateBranch {
                repository: path("web"),
                branch: "b".into(),
                start: "refs/heads/main".into(),
            },
            GitStep::CreateBranch {
                repository: path("api"),
                branch: "c".into(),
                start: "refs/remotes/origin/main".into(),
            },
        ]
    );
}
