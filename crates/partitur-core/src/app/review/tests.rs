#![allow(clippy::disallowed_methods)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use crate::app::test_support::{
    Family, answer_files, call_propose, choice, family, proposal_id, proposed, select,
};
use crate::git::GitAnswer;
use crate::review::ReviewMode;
use crate::store::Store as _;
use crate::testing::{GitCall, settle};

fn api_folder(family: &Family) -> std::path::PathBuf {
    crate::canonical(family.dir.path().join("api")).unwrap()
}

/// Approves a child in `api` that reviews as `mode`, and lets git answer.
fn approve_child(family: &mut Family, mode: ReviewMode) -> SessionId {
    let parent = family.parent.clone();
    call_propose(
        &mut family.fixture,
        &parent,
        vec![proposed("api", "Add the endpoint", "Endpoint")],
    )
    .unwrap();
    let proposal = proposal_id(&family.fixture.app, &parent);
    let mut child = choice("api", "Add the endpoint", "Endpoint", false);
    child.review = mode;
    let crate::app::Approval::Started(started) = family
        .fixture
        .app
        .approve_proposal(parent, proposal, vec![child])
        .unwrap()
    else {
        panic!("the split waits for git");
    };
    answer_files(&mut family.fixture);
    started[0].clone()
}

fn heads(family: &Family) -> Vec<GitCall> {
    family
        .fixture
        .git
        .calls()
        .into_iter()
        .filter(|call| matches!(call, GitCall::Head(_)))
        .collect()
}

#[test]
fn split_children_inherit_the_orchestrators_review_mode() {
    let mut family = family();
    let parent = family.parent.clone();
    family
        .fixture
        .app
        .change_session(parent.clone(), |orchestrator| {
            orchestrator.review = ReviewMode::AtEnd;
        })
        .unwrap();
    select(
        &mut family.fixture.app,
        &family.fixture.store,
        parent.clone(),
    );
    assert_eq!(
        family.fixture.app.session_view().unwrap().review,
        ReviewMode::AtEnd
    );
    family.fixture.git.set_head(&api_folder(&family), "x");

    let child = approve_child(&mut family, ReviewMode::AtEnd);

    let child = family.fixture.app.session(&child).unwrap();
    assert_eq!(child.review, ReviewMode::AtEnd);
    assert_eq!(
        family.fixture.app.session(&parent).unwrap().review,
        ReviewMode::AtEnd
    );
    assert!(settle(&mut family.fixture.app, &family.fixture.git).is_empty());
}

#[test]
fn start_commit_is_recorded_once_the_child_launches() {
    let mut family = family();
    family.fixture.git.set_head(&api_folder(&family), "abc123");

    let child = approve_child(&mut family, ReviewMode::EachUnit);
    assert_eq!(
        family.fixture.app.session(&child).unwrap().review_state,
        None
    );
    assert!(settle(&mut family.fixture.app, &family.fixture.git).is_empty());

    let child = family.fixture.app.session(&child).unwrap();
    assert_eq!(child.review_state.as_ref().unwrap().round_start, "abc123");
    let records = family
        .fixture
        .store
        .load_records(child.project.clone(), child.id.clone())
        .unwrap();
    assert!(records.contains(&TranscriptRecord::StartCommit {
        sha: "abc123".into()
    }));
    assert_eq!(heads(&family), [GitCall::Head(child.cwd.clone())]);
}

#[test]
fn failed_start_commit_leaves_no_state() {
    let mut family = family();
    // The memory git knows no head for the folder, so the reading fails.

    let child = approve_child(&mut family, ReviewMode::AtEnd);
    let errors = settle(&mut family.fixture.app, &family.fixture.git);

    assert!(
        matches!(errors.as_slice(), [AppError::Git(_)]),
        "{errors:?}"
    );
    assert_eq!(
        family.fixture.app.session(&child).unwrap().review_state,
        None
    );
}

#[test]
fn a_session_without_review_reads_no_start_commit() {
    let mut family = family();

    let child = approve_child(&mut family, ReviewMode::None);

    assert!(settle(&mut family.fixture.app, &family.fixture.git).is_empty());
    assert_eq!(heads(&family), []);
    assert_eq!(
        family.fixture.app.session(&child).unwrap().review_state,
        None
    );
}

#[test]
fn orchestrator_records_no_start_commit() {
    let mut family = family();
    let parent = family.parent.clone();
    family
        .fixture
        .app
        .change_session(parent.clone(), |orchestrator| {
            orchestrator.review = ReviewMode::EachUnit;
        })
        .unwrap();

    family.fixture.app.queue_start_commit(&parent).unwrap();

    assert_eq!(heads(&family), []);
    assert!(settle(&mut family.fixture.app, &family.fixture.git).is_empty());
    assert_eq!(
        family.fixture.app.session(&parent).unwrap().review_state,
        None
    );
}

#[test]
fn a_git_port_that_cannot_queue_the_reading_is_reported() {
    let mut family = family();
    let child = family.child.clone();
    family
        .fixture
        .app
        .change_session(child.clone(), |reviewed| {
            reviewed.review = ReviewMode::AtEnd;
        })
        .unwrap();
    family.fixture.git.refuse_next_request();

    let refused = family.fixture.app.queue_start_commit(&child);

    assert!(matches!(refused, Err(AppError::Git(_))), "{refused:?}");
}

#[test]
fn an_unknown_session_reads_no_start_commit() {
    let mut family = family();
    let missing = family.fixture.app.queue_start_commit(&SessionId::new());
    assert!(matches!(missing, Err(AppError::UnknownSession(_))));
}

#[test]
fn an_answer_that_is_no_commit_or_for_a_deleted_session_changes_nothing() {
    let mut family = family();
    let child = family.child.clone();

    family
        .fixture
        .app
        .start_commit_read(&child, Ok(GitAnswer::Changes(3)))
        .unwrap();
    family
        .fixture
        .app
        .start_commit_read(&SessionId::new(), Ok(GitAnswer::Commit("abc".into())))
        .unwrap();

    assert_eq!(
        family.fixture.app.session(&child).unwrap().review_state,
        None
    );
    assert!(!family.fixture.store.has_records(&child));
}

#[test]
fn an_answer_that_names_no_answer_is_an_error() {
    let mut family = family();
    let child = family.child.clone();

    let failed = family.fixture.app.start_commit_read(
        &child,
        Err(crate::git::GitError::Unavailable("gone".into())),
    );

    assert!(matches!(failed, Err(AppError::Git(_))));
}

#[test]
fn a_refused_reading_does_not_stop_the_split() {
    let mut family = family();
    let parent = family.parent.clone();
    family.fixture.git.set_head(&api_folder(&family), "abc");
    family.fixture.git.set_head(
        &crate::canonical(family.dir.path().join("web")).unwrap(),
        "def",
    );
    call_propose(
        &mut family.fixture,
        &parent,
        vec![
            proposed("api", "Add the endpoint", "Endpoint"),
            proposed("web", "Add the page", "Page"),
        ],
    )
    .unwrap();
    let proposal = proposal_id(&family.fixture.app, &parent);
    let mut api = choice("api", "Add the endpoint", "Endpoint", false);
    let mut web = choice("web", "Add the page", "Page", false);
    api.review = ReviewMode::EachUnit;
    web.review = ReviewMode::EachUnit;
    family.fixture.git.refuse_next_request();

    let crate::app::Approval::Started(started) = family
        .fixture
        .app
        .approve_proposal(parent, proposal, vec![api, web])
        .unwrap()
    else {
        panic!("the split waits for git");
    };
    answer_files(&mut family.fixture);
    assert!(settle(&mut family.fixture.app, &family.fixture.git).is_empty());

    assert_eq!(started.len(), 2);
    let app = &family.fixture.app;
    // The first child's reading was refused: it says so and has no review state.
    assert_eq!(app.session(&started[0]).unwrap().review_state, None);
    let notice = TranscriptRecord::Notice(
        "could not read the start commit: git is unavailable: memory git refused the request"
            .into(),
    );
    let records = family
        .fixture
        .store
        .load_records(family.project.clone(), started[0].clone())
        .unwrap();
    assert!(records.contains(&notice), "{records:?}");
    // The second child started all the same, with its start commit.
    let second = app.session(&started[1]).unwrap();
    assert_eq!(second.review_state.as_ref().unwrap().round_start, "def");
    assert!(!app.session(&started[0]).unwrap().first_prompt.is_empty());
}
