#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use crate::app::ids::FilesOwner;
use crate::app::test_support::backend_id;
use crate::app::workspace::Make;
use crate::git::{GitAnswer, GitError, GitQuery, GitStep, Head};
use crate::proposal_settings::{Picked, Suggested};
use crate::record::TranscriptRecord;
use crate::review::ReviewMode;
use crate::settings::{GlobalSettings, ProjectSettings};
use crate::testing::at;
use crate::testing::repo_info;
use crate::transcript::Transcript;
use crate::view_model::{ApprovalView, ChildCheck};

fn repository(name: &str) -> Repository {
    Repository {
        id: RepositoryId::try_from(name).unwrap(),
        path: at(format!("/p/{name}")),
        name: name.into(),
        instruction_files: Vec::new(),
        is_root: false,
    }
}

/// A project with the repositories `api`, `web` and `docs` below its root.
fn project() -> Project {
    Project {
        id: ProjectId::new(),
        root: at("/p"),
        name: "p".into(),
        repositories: vec![repository("api"), repository("web"), repository("docs")],
        instruction_files: Vec::new(),
        closed: false,
        fold: crate::Fold::Open,
    }
}

fn path(name: &str) -> MachinePath {
    at(format!("/p/{name}"))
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
fn never(_: &MachinePath) -> bool {
    false
}

/// Always: every repository is busy.
fn always(_: &MachinePath) -> bool {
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
    GitAnswer::Repo(repo_info(path(name), "main", &["main"], &[]))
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
        global: &global.layer,
        home: &|_| None,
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
        busy: &dyn Fn(&MachinePath) -> bool,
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
    let api_busy = |repository: &MachinePath| *repository == path("api");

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
    assert!(card.splits.is_empty());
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
    let children = [child("api", BranchMode::NewBranch)];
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
    let their_ask = card
        .splits
        .unread(
            &stranger,
            &theirs,
            &card.project,
            &children,
            true,
            &never,
            &mut card.ids,
        )
        .unwrap();

    let mut gone = card.splits.forget_of(std::slice::from_ref(&card.session));
    gone.sort_by_key(|(proposal, _)| proposal.to_string());

    let mut expected = vec![(card.proposal.clone(), None), (sibling.clone(), None)];
    expected.sort_by_key(|(proposal, _)| proposal.to_string());
    assert_eq!(gone, expected);
    assert!(!card.splits.has(&card.proposal));
    assert!(!card.splits.has(&sibling));
    assert!(!card.splits.any_of(&card.session));
    assert!(card.splits.has(&theirs));
    assert!(!card.splits.is_empty(), "their card and its reading stay");
    assert!(card.splits.forget_of(&[card.session.clone()]).is_empty());
    card.splits
        .inspected(their_ask.request, vec![Ok(read("api"))]);
    assert_eq!(
        loading(&checks(&card.splits, &theirs, &card.project, &children)),
        vec![false],
        "their reading still lands on their card"
    );

    card.splits.forget(&theirs);
    assert!(card.splits.is_empty(), "no reading is left out");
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
        &|_: &ProjectId, _: &BackendId| true,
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
        &|_: &ProjectId, backend: &BackendId| *backend == backend_id("a"),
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

// The approval: the press, the fresh reading, the folder answers, the run and its end.

/// `child` on the new branch `branch`.
fn on_branch(name: &str, mode: BranchMode, branch: &str) -> ChildChoice {
    let mut child = child(name, mode);
    child.branch.branch = branch.into();
    child
}

/// What git answers for `name` with `head` checked out, the branches `main` and `dev`, and
/// `origin/main` and `origin/dev` on the remote.
fn read_on(name: &str, head: &str) -> GitAnswer {
    GitAnswer::Repo(repo_info(
        path(name),
        head,
        &["main", "dev"],
        &["origin/main", "origin/dev"],
    ))
}

/// The answers git gives to `ask`, each repository on `main`.
fn answers(ask: &GitAsk) -> Vec<Result<GitAnswer, GitError>> {
    ask.queries
        .iter()
        .map(|query| match query {
            GitQuery::Inspect(repository) => Ok(GitAnswer::Repo(repo_info(
                repository,
                "main",
                &["main", "dev"],
                &["origin/main", "origin/dev"],
            ))),
            other => panic!("not a reading: {other:?}"),
        })
        .collect()
}

impl Card {
    /// The card reads the repositories of `children`, git answering each on `main`.
    fn read(&mut self, children: &[ChildChoice]) {
        if let Some(ask) = self.unread(children, true) {
            let answered = answers(&ask);
            self.splits.inspected(ask.request, answered);
        }
    }

    /// The card's check of `children` with no sessions, nothing busy and no folders.
    fn checked(&self, children: &[ChildChoice]) -> Vec<CheckedChild> {
        let global = GlobalSettings::default();
        let context = Context {
            sessions: &[],
            global: &global.layer,
            home: &|_| None,
            busy: &never,
            exists: &never,
        };
        self.splits.check(
            &self.proposal,
            &self.project,
            &ProjectSettings::default(),
            children,
            &context,
        )
    }

    /// Presses Approve on `children` as the card checks them now.
    fn approve(&mut self, children: &[ChildChoice]) -> Result<Approve, AppError> {
        let checked = self.checked(children);
        self.splits.approve(
            self.session.clone(),
            self.proposal.clone(),
            children.to_vec(),
            vec![TitleSource::Derived; children.len()],
            checked,
            &mut self.ids,
        )
    }

    /// Reads `children` and presses Approve; the fresh reading it asks for.
    fn press(&mut self, children: &[ChildChoice]) -> ApprovalAsk {
        self.read(children);
        match self.approve(children) {
            Ok(Approve::Check(ask)) => ask,
            other => panic!("no reading asked: {other:?}"),
        }
    }

    /// A question about a folder, drawn from the card's ids.
    fn folder_question(&mut self) -> FilesRequestId {
        self.ids.files(FilesOwner::Folders)
    }

    /// Presses Approve on `children`, git takes the fresh reading, waiting for `checking`, and
    /// answers it on `main`; what came of the answer.
    fn answered(
        &mut self,
        children: &[ChildChoice],
        checking: Vec<FilesRequestId>,
    ) -> (GitRequestId, CheckAnswered) {
        let ask = self.press(children);
        self.splits.check_accepted(&ask.ask, checking);
        let answered = answers(&ask.ask);
        (
            ask.ask.request,
            self.splits.check_answered(ask.ask.request, answered),
        )
    }

    /// Plans the approval again against the card's reading, with no sessions, nothing busy and
    /// no folders.
    fn replan(&mut self) -> Replanned {
        let global = GlobalSettings::default();
        let context = Context {
            sessions: &[],
            global: &global.layer,
            home: &|_| None,
            busy: &never,
            exists: &never,
        };
        self.splits.replan(
            &self.proposal,
            &self.project,
            &ProjectSettings::default(),
            &context,
            &mut self.ids,
        )
    }

    /// Presses Approve on `children`, has the fresh reading answered on `main` with no folder
    /// question, plans the run and has git take it.
    fn running(&mut self, children: &[ChildChoice]) -> SplitRun {
        let (_, answered) = self.answered(children, Vec::new());
        assert_eq!(
            answered,
            CheckAnswered::Read {
                proposal: self.proposal.clone()
            }
        );
        let Replanned::Run(run) = self.replan() else {
            panic!("no run");
        };
        run
    }

    /// Where the card's approval stands.
    fn view(&self) -> Option<ApprovalView> {
        self.splits.approval_view(&self.session)
    }
}

#[test]
fn a_child_with_a_problem_refuses_the_approval() {
    let mut card = Card::new();
    let children = [
        child("api", BranchMode::NewBranch),
        child("web", BranchMode::NewBranch),
    ];
    let ask = card.unread(&children, true).unwrap();
    card.splits.inspected(
        ask.request,
        vec![Ok(read_on("api", "main")), Err(refused())],
    );

    let approved = card.approve(&children).map(drop);

    assert_eq!(
        approved.map_err(|error| error.to_string()),
        Err(AppError::InvalidChildren(
            "cannot read the git state of web: git is unavailable: down".to_owned()
        )
        .to_string())
    );
    assert!(!card.splits.is_approving(&card.proposal));
}

#[test]
fn a_child_still_loading_refuses_the_approval() {
    let mut card = Card::new();
    let children = [child("api", BranchMode::NewBranch)];
    card.unread(&children, true).unwrap();

    let approved = card.approve(&children).map(drop);

    assert_eq!(
        approved.map_err(|error| error.to_string()),
        Err(AppError::InvalidChildren("the branches are still loading".to_owned()).to_string())
    );
    assert!(!card.splits.is_approving(&card.proposal));
}

#[test]
fn children_that_need_nothing_of_git_start_at_once() {
    let mut card = Card::new();
    let children = [
        child("api", BranchMode::CheckedOut),
        child("web", BranchMode::CheckedOut),
    ];
    card.read(&children);

    let Ok(Approve::Start(approving)) = card.approve(&children) else {
        panic!("not started at once");
    };

    assert_eq!(approving.session, card.session);
    assert_eq!(approving.proposal, card.proposal);
    assert_eq!(approving.children, children);
    assert_eq!(approving.titles, vec![TitleSource::Derived; 2]);
    assert_eq!(approving.plans, vec![None, None]);
    assert!(card.ids.owns_no_git());
    assert!(!card.splits.is_approving(&card.proposal));
}

#[test]
fn an_approval_reads_each_repository_once_in_child_order_and_names_the_new_worktrees() {
    let mut card = Card::new();
    let children = [
        on_branch("web", BranchMode::NewBranch, "feat/one"),
        on_branch("api", BranchMode::Worktree, "feat/two"),
        on_branch("web", BranchMode::Worktree, "feat/three"),
        child("docs", BranchMode::CheckedOut),
    ];
    card.read(&children);
    let shown: Vec<MachinePath> = card
        .checked(&children)
        .into_iter()
        .filter_map(|child| child.check.worktree)
        .collect();
    assert_eq!(shown.len(), 2);

    let Ok(Approve::Check(ask)) = card.approve(&children) else {
        panic!("no reading asked");
    };

    assert_eq!(ask.ask.queries, inspects(&["web", "api"]));
    assert_eq!(ask.held, vec![path("web"), path("api")]);
    assert_eq!(ask.worktrees, shown);
    assert_eq!(
        card.ids.git_owner(ask.ask.request),
        Some(GitOwner::ApprovalCheck)
    );
    assert!(
        !card.splits.is_approving(&card.proposal),
        "approving only once git took the reading"
    );
}

#[test]
fn a_refused_reading_leaves_the_proposal_approvable() {
    let mut card = Card::new();
    let children = [child("api", BranchMode::NewBranch)];
    let ask = card.press(&children);

    card.splits.check_refused(&ask.ask);

    assert!(!card.splits.is_approving(&card.proposal));
    assert_eq!(card.splits.approvals_out(), 0, "the asked approval is gone");
    assert_eq!(card.view(), None);
    let Ok(Approve::Check(again)) = card.approve(&children) else {
        panic!("not approvable again");
    };
    assert_ne!(again.ask.request, ask.ask.request);
    assert_eq!(
        card.splits
            .check_answered(ask.ask.request, answers(&ask.ask)),
        CheckAnswered::Nothing
    );
}

#[test]
fn an_accepted_reading_makes_the_card_approving_and_clears_the_error() {
    let mut card = Card::new();
    let children = [child("api", BranchMode::NewBranch)];
    let first = card.press(&children);
    card.splits.check_accepted(&first.ask, Vec::new());
    card.splits.end(&card.proposal, Some("boom".into()));
    assert_eq!(
        card.view().and_then(|view| view.error),
        Some("boom".to_owned())
    );

    let ask = card.press(&children);
    assert_eq!(
        card.view().and_then(|view| view.error),
        Some("boom".to_owned()),
        "the error stays until git took the reading"
    );
    card.splits.check_accepted(&ask.ask, Vec::new());

    assert!(card.splits.is_approving(&card.proposal));
    assert_eq!(
        card.view(),
        Some(ApprovalView {
            proposal: card.proposal.clone(),
            pending: true,
            error: None,
        })
    );
}

#[test]
fn a_reading_nobody_waits_for_gives_nothing() {
    let mut card = Card::new();
    let children = [child("api", BranchMode::NewBranch)];
    let stranger = card.ids.git(GitOwner::ApprovalCheck);
    assert_eq!(
        card.splits
            .check_answered(stranger, vec![Ok(read_on("api", "main"))]),
        CheckAnswered::Nothing
    );

    let (request, answered) = card.answered(&children, Vec::new());
    assert_eq!(
        answered,
        CheckAnswered::Read {
            proposal: card.proposal.clone()
        }
    );

    assert_eq!(
        card.splits
            .check_answered(request, vec![Ok(read_on("api", "main"))]),
        CheckAnswered::Nothing,
        "the same answer twice"
    );
}

#[test]
fn a_reading_for_a_forgotten_card_is_dropped() {
    let mut card = Card::new();
    let children = [child("api", BranchMode::NewBranch)];
    let ask = card.press(&children);
    card.splits.check_accepted(&ask.ask, Vec::new());

    assert_eq!(card.splits.forget(&card.proposal), None);

    assert_eq!(
        card.splits
            .check_answered(ask.ask.request, answers(&ask.ask)),
        CheckAnswered::Nothing
    );
    assert!(!card.splits.has(&card.proposal));
    assert!(card.splits.holds().is_empty());
    assert!(card.splits.is_empty());
}

#[test]
fn a_reading_is_parked_until_the_last_folder_answer() {
    let mut card = Card::new();
    let children = [
        on_branch("api", BranchMode::Worktree, "feat/a"),
        on_branch("web", BranchMode::Worktree, "feat/w"),
    ];
    let (first, second) = (card.folder_question(), card.folder_question());

    let (request, answered) = card.answered(&children, vec![first, second]);

    assert_eq!(
        answered,
        CheckAnswered::Park {
            request,
            repositories: vec![path("api"), path("web")],
        }
    );
    let hold = card.ids.git(GitOwner::Hold);
    card.splits.parked(request, hold);
    assert_eq!(card.splits.holds(), vec![hold]);
    assert_eq!(card.splits.folder_answered(first), Vec::new());
    assert_eq!(card.splits.holds(), vec![hold]);

    assert_eq!(
        card.splits.folder_answered(second),
        vec![Ready {
            proposal: card.proposal.clone(),
            hold: Some(hold),
        }]
    );
    assert!(card.splits.holds().is_empty());
    assert!(card.splits.is_approving(&card.proposal));
    assert!(matches!(card.replan(), Replanned::Run(_)));
    assert_eq!(card.splits.folder_answered(second), Vec::new());
}

#[test]
fn folder_answers_before_the_reading_park_nothing() {
    let mut card = Card::new();
    let children = [on_branch("api", BranchMode::Worktree, "feat/a")];
    let question = card.folder_question();
    let ask = card.press(&children);
    card.splits.check_accepted(&ask.ask, vec![question]);

    assert_eq!(card.splits.folder_answered(question), Vec::new());

    assert_eq!(
        card.splits
            .check_answered(ask.ask.request, answers(&ask.ask)),
        CheckAnswered::Read {
            proposal: card.proposal.clone()
        }
    );
    assert!(card.splits.holds().is_empty());
}

#[test]
fn a_folder_answer_readies_every_approval_that_waited_for_it() {
    let mut card = Card::new();
    let children = [on_branch("api", BranchMode::Worktree, "feat/a")];
    let question = card.folder_question();
    let (mine, answered) = card.answered(&children, vec![question]);
    assert!(matches!(answered, CheckAnswered::Park { .. }));
    let mut other = Card {
        proposal: ProposalId::new(),
        ..Card::new()
    };
    std::mem::swap(&mut other.splits, &mut card.splits);
    std::mem::swap(&mut other.ids, &mut card.ids);
    let (theirs, answered) = other.answered(&children, vec![question]);
    assert!(matches!(answered, CheckAnswered::Park { .. }));
    let my_hold = other.ids.git(GitOwner::Hold);
    let their_hold = other.ids.git(GitOwner::Hold);
    other.splits.parked(mine, my_hold);
    other.splits.parked(theirs, their_hold);

    let mut ready = other.splits.folder_answered(question);
    ready.sort_by_key(|ready| ready.proposal.to_string());

    let mut expected = vec![
        Ready {
            proposal: card.proposal.clone(),
            hold: Some(my_hold),
        },
        Ready {
            proposal: other.proposal.clone(),
            hold: Some(their_hold),
        },
    ];
    expected.sort_by_key(|ready| ready.proposal.to_string());
    assert_eq!(ready, expected);
}

#[test]
fn the_same_work_is_queued_with_its_fetches_first() {
    let mut card = Card::new();
    let children = [
        on_branch("api", BranchMode::NewBranch, "feat/a"),
        on_branch("web", BranchMode::NewBranch, "feat/w"),
        on_branch("api", BranchMode::Worktree, "feat/b"),
    ];
    let (_, answered) = card.answered(&children, Vec::new());
    assert!(matches!(answered, CheckAnswered::Read { .. }));

    let Replanned::Run(run) = card.replan() else {
        panic!("no run");
    };

    let fetch = |name: &str| GitStep::Fetch {
        repository: path(name),
        remote: "origin".into(),
    };
    assert_eq!(run.steps.get(..2), Some(&[fetch("api"), fetch("web")][..]));
    assert_eq!(run.steps.len(), 5);
    assert!(
        run.steps
            .iter()
            .skip(2)
            .all(|step| !matches!(step, GitStep::Fetch { .. }))
    );
    assert_eq!(card.ids.git_owner(run.request), Some(GitOwner::Approve));
    assert!(card.splits.is_approving(&card.proposal));
    let ran = card.splits.ran(run.request, 3, Err(refused())).unwrap();
    assert_eq!(ran.made.len(), 1, "two fetches came first");
}

#[test]
fn a_problem_of_the_fresh_reading_ends_the_approval_with_it() {
    let mut card = Card::new();
    let children = [child("api", BranchMode::NewBranch)];
    let ask = card.press(&children);
    card.splits.check_accepted(&ask.ask, Vec::new());
    assert!(matches!(
        card.splits
            .check_answered(ask.ask.request, vec![Err(refused())]),
        CheckAnswered::Read { .. }
    ));

    assert_eq!(card.replan(), Replanned::Ended);

    assert!(!card.splits.is_approving(&card.proposal));
    assert_eq!(
        card.view().and_then(|view| view.error),
        Some("cannot read the git state of api: git is unavailable: down".to_owned())
    );
}

#[test]
fn work_that_changed_meanwhile_ends_the_approval_naming_the_repository() {
    let mut card = Card::new();
    let children = [child("api", BranchMode::NewBranch)];
    let ask = card.press(&children);
    card.splits.check_accepted(&ask.ask, Vec::new());
    assert!(matches!(
        card.splits
            .check_answered(ask.ask.request, vec![Ok(read_on("api", "dev"))]),
        CheckAnswered::Read { .. }
    ));

    assert_eq!(card.replan(), Replanned::Ended);

    assert_eq!(
        card.view().and_then(|view| view.error),
        Some("api changed meanwhile; check the branch settings and approve again".to_owned())
    );
    assert!(!card.splits.is_approving(&card.proposal));
}

#[test]
fn a_refused_run_ends_the_approval_with_the_reason() {
    let mut card = Card::new();
    let children = [child("api", BranchMode::NewBranch)];
    let (_, answered) = card.answered(&children, Vec::new());
    assert!(matches!(answered, CheckAnswered::Read { .. }));
    let Replanned::Run(run) = card.replan() else {
        panic!("no run");
    };

    card.splits.run_refused(&run, "git is down");

    assert!(!card.splits.is_approving(&card.proposal));
    assert_eq!(
        card.view().and_then(|view| view.error),
        Some("git is down".to_owned())
    );
    assert_eq!(card.splits.ran(run.request, 1, Ok(())), None);
}

#[test]
fn replanning_an_approval_that_is_not_read_changes_nothing() {
    let mut card = Card::new();
    let children = [child("api", BranchMode::NewBranch)];
    let ask = card.press(&children);
    card.splits.check_accepted(&ask.ask, Vec::new());

    assert_eq!(card.replan(), Replanned::Ended);

    assert!(card.splits.is_approving(&card.proposal), "still approving");
    assert_eq!(card.splits.approvals_out(), 1, "the reading is still out");
    assert_eq!(
        card.splits
            .check_answered(ask.ask.request, vec![Ok(read_on("api", "main"))]),
        CheckAnswered::Read {
            proposal: card.proposal.clone()
        },
        "its answer still reaches the approval"
    );
    assert!(matches!(card.replan(), Replanned::Run(_)));
}

#[test]
fn an_ended_approval_reads_its_repositories_again() {
    let mut card = Card::new();
    let children = [
        child("api", BranchMode::NewBranch),
        child("web", BranchMode::NewBranch),
    ];
    let run = card.running(&children);
    assert_eq!(card.unread(&children, false), None, "read while it runs");

    assert!(card.splits.ran(run.request, 0, Err(refused())).is_some());

    let again = card.unread(&children, false).unwrap();
    assert_eq!(again.queries, inspects(&["api", "web"]));
}

#[test]
fn a_run_that_worked_hands_out_the_approval_to_start() {
    let mut card = Card::new();
    let children = [
        child("api", BranchMode::NewBranch),
        child("docs", BranchMode::CheckedOut),
    ];
    let run = card.running(&children);

    let ran = card
        .splits
        .ran(run.request, run.steps.len(), Ok(()))
        .unwrap();

    assert!(!ran.failed);
    assert_eq!(ran.approving.proposal, card.proposal);
    assert_eq!(ran.approving.children, children);
    let planned = ran.approving.plans[0].clone().unwrap();
    assert_eq!(ran.approving.plans[1], None);
    assert_eq!(ran.made, vec![planned]);
    assert!(!card.splits.is_approving(&card.proposal));
    assert_eq!(card.view(), None);
}

#[test]
fn a_failed_step_names_only_what_was_made_before_it() {
    let mut card = Card::new();
    let children = [
        on_branch("api", BranchMode::NewBranch, "feat/a"),
        on_branch("web", BranchMode::NewBranch, "feat/w"),
    ];
    let run = card.running(&children);
    let fetches = run
        .steps
        .iter()
        .filter(|step| matches!(step, GitStep::Fetch { .. }))
        .count();
    assert_eq!(fetches, 2);

    let ran = card
        .splits
        .ran(run.request, fetches + 1, Err(refused()))
        .unwrap();

    assert!(ran.failed);
    let api = ran.approving.plans[0].clone().unwrap();
    assert_eq!(ran.made, vec![api]);
    assert_eq!(
        card.view().and_then(|view| view.error),
        Some(refused().to_string())
    );
    let nothing = card.running(&children);
    let ran = card.splits.ran(nothing.request, 1, Err(refused())).unwrap();
    assert!(ran.made.is_empty(), "a fetch makes nothing");
}

#[test]
fn a_run_whose_card_is_gone_still_hands_out_what_it_made() {
    let mut card = Card::new();
    let children = [child("api", BranchMode::NewBranch)];
    let run = card.running(&children);

    assert_eq!(card.splits.forget(&card.proposal), None);
    let ran = card
        .splits
        .ran(run.request, run.steps.len(), Ok(()))
        .unwrap();

    assert!(!ran.failed);
    assert_eq!(ran.made.len(), 1);
    assert!(!card.splits.has(&card.proposal));
}

#[test]
fn a_run_nobody_waits_for_gives_nothing() {
    let mut card = Card::new();
    let children = [child("api", BranchMode::NewBranch)];
    let stranger = card.ids.git(GitOwner::Approve);
    assert_eq!(card.splits.ran(stranger, 0, Ok(())), None);
    let run = card.running(&children);

    assert!(
        card.splits
            .ran(run.request, run.steps.len(), Ok(()))
            .is_some()
    );

    assert_eq!(
        card.splits.ran(run.request, run.steps.len(), Ok(())),
        None,
        "the same outcome twice"
    );
    assert_eq!(card.splits.approvals_out(), 0);
}

#[test]
fn forgetting_a_card_hands_out_the_hold_of_its_parked_reading() {
    let mut card = Card::new();
    let children = [on_branch("api", BranchMode::Worktree, "feat/a")];
    let question = card.folder_question();
    let (request, answered) = card.answered(&children, vec![question]);
    assert!(matches!(answered, CheckAnswered::Park { .. }));
    let hold = card.ids.git(GitOwner::Hold);
    card.splits.parked(request, hold);

    assert_eq!(card.splits.forget(&card.proposal), Some(hold));

    assert!(card.splits.holds().is_empty());
    assert_eq!(card.splits.folder_answered(question), Vec::new());
    assert_eq!(
        card.splits
            .check_answered(request, vec![Ok(read_on("api", "main"))]),
        CheckAnswered::Nothing
    );
}

#[test]
fn a_parked_reading_lands_on_the_card_only_once_its_hold_is_released() {
    let mut card = Card::new();
    let children = [on_branch("api", BranchMode::Worktree, "feat/a")];
    let question = card.folder_question();
    let ask = card.press(&children);
    card.splits.check_accepted(&ask.ask, vec![question]);
    let parked = card
        .splits
        .check_answered(ask.ask.request, vec![Err(refused())]);
    assert!(matches!(parked, CheckAnswered::Park { .. }));
    let hold = card.ids.git(GitOwner::Hold);
    card.splits.parked(ask.ask.request, hold);
    assert_eq!(card.splits.folder_answered(question).len(), 1);

    // Releasing the hold frees the repository, which forgets its failed readings.
    card.splits.forget_failed_reads(&[path("api")]);

    assert_eq!(card.replan(), Replanned::Ended);
    assert_eq!(
        card.view().and_then(|view| view.error),
        Some("cannot read the git state of api: git is unavailable: down".to_owned())
    );
}

#[test]
fn the_proposals_not_being_approved_keep_their_order_and_leave_out_the_one_in_flight() {
    let mut card = Card::new();
    let children = [child("api", BranchMode::NewBranch)];
    let ask = card.press(&children);
    card.splits.check_accepted(&ask.ask, Vec::new());
    let (before, after) = (ProposalId::new(), ProposalId::new());

    assert_eq!(
        card.splits
            .not_approving(vec![before.clone(), card.proposal.clone(), after.clone()]),
        [before.clone(), after.clone()]
    );

    card.splits.end(&card.proposal, None);
    assert_eq!(
        card.splits
            .not_approving(vec![after.clone(), card.proposal.clone(), before.clone()]),
        [after, card.proposal.clone(), before]
    );
}

/// The sessions holding `orchestrator`, archived when `archived` is set.
fn holding_orchestrator(card: &Card, archived: bool) -> Sessions {
    let mut orchestrator = crate::app::test_support::stored_session(&card.project, "plan", 1);
    orchestrator.id = card.session.clone();
    orchestrator.role = crate::session::Role::Orchestrator;
    if archived {
        orchestrator.archived = Some(crate::archive::Archived { at: 5 });
    }
    let mut sessions = Sessions::default();
    sessions.add(orchestrator);
    sessions
}

/// The approval of `children` on `card` after its git work ran, `failed` or not.
fn ran(card: &mut Card, children: &[ChildChoice], failed: bool) -> Ran {
    let run = card.running(children);
    let result = if failed { Err(refused()) } else { Ok(()) };
    card.splits
        .ran(run.request, run.steps.len(), result)
        .unwrap()
}

#[test]
fn a_run_that_succeeded_for_a_live_orchestrator_starts_the_children() {
    let mut card = Card::new();
    let ran = ran(&mut card, &[child("api", BranchMode::NewBranch)], false);
    let live = holding_orchestrator(&card, false);

    assert_eq!(ran.clone().follow_up(&live), AfterRun::Start(ran.approving));
}

#[test]
fn a_failed_run_or_one_whose_orchestrator_is_archived_or_gone_undoes_what_it_made() {
    for (failed, sessions) in [
        (true, Some(false)),
        (false, Some(true)),
        (false, None),
        (true, Some(true)),
        (true, None),
    ] {
        let mut card = Card::new();
        let ran = ran(&mut card, &[child("api", BranchMode::NewBranch)], failed);
        let sessions = sessions.map_or_else(Sessions::default, |archived| {
            holding_orchestrator(&card, archived)
        });
        assert!(!ran.made.is_empty() || failed);

        assert_eq!(
            ran.clone().follow_up(&sessions),
            AfterRun::Undo(ran.made),
            "failed {failed}"
        );
    }
}

#[test]
fn the_card_demand_asks_the_sessions_the_shown_transcript_and_the_backends() {
    let mut card = Card::new();
    let mut closed = project();
    closed.closed = true;
    let mut shown = crate::app::test_support::stored_session(&card.project, "shown", 1);
    shown.id = SessionId::new();
    let mut other = crate::app::test_support::stored_session(&card.project, "other", 2);
    other.id = card.session.clone();
    let in_closed = crate::app::test_support::stored_session(&closed, "closed", 3);
    let (first, second, third) = (ProposalId::new(), ProposalId::new(), ProposalId::new());
    let mut on_b = child("docs", BranchMode::CheckedOut);
    on_b.backend = backend_id("b");
    for (session, proposal, rows) in [
        (
            &other.id,
            &card.proposal,
            vec![child("docs", BranchMode::CheckedOut)],
        ),
        (
            &shown.id,
            &first,
            vec![child("api", BranchMode::CheckedOut)],
        ),
        (
            &shown.id,
            &second,
            vec![child("web", BranchMode::CheckedOut), on_b],
        ),
        (
            &in_closed.id,
            &third,
            vec![child("api", BranchMode::CheckedOut)],
        ),
    ] {
        card.splits.unread(
            session,
            proposal,
            &card.project,
            &rows,
            true,
            &never,
            &mut card.ids,
        );
        card.splits.keep_rows(proposal, &rows);
    }
    let mut sessions = Sessions::default();
    sessions.add_project(card.project.clone());
    sessions.add_project(closed);
    for session in [&shown, &other, &in_closed] {
        sessions.add(session.clone());
    }
    sessions.select(Some(shown.id.clone()));
    let proposed = |id: &ProposalId| TranscriptRecord::ChildrenProposed {
        id: id.clone(),
        children: Vec::new(),
    };
    let mut transcripts = Transcripts::default();
    transcripts.loaded(
        &shown.id,
        Transcript::from_updates(&[proposed(&second), proposed(&first)]),
    );
    let mut first_then_second = Transcripts::default();
    first_then_second.loaded(
        &shown.id,
        Transcript::from_updates(&[proposed(&first), proposed(&second)]),
    );
    let settings = Settings::new(
        GlobalSettings::default(),
        vec![crate::ids::BackendInfo {
            id: backend_id("a"),
            name: "a".into(),
            command: "agent-a".into(),
        }],
        backend_id("a"),
    );

    let demand = card.splits.card_demand(&sessions, &transcripts, &settings);

    assert_eq!(repositories(&demand), ["web", "api", "docs"]);
    assert!(
        demand
            .iter()
            .all(|wanted| wanted.project == card.project.id)
    );
    let demand = card
        .splits
        .card_demand(&sessions, &first_then_second, &settings);
    assert_eq!(repositories(&demand), ["api", "web", "docs"]);

    sessions.select(None);
    let demand = card.splits.card_demand(&sessions, &transcripts, &settings);
    assert_eq!(repositories(&demand).len(), 3);
}
