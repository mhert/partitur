#![allow(clippy::panic)]

use std::path::{Path, PathBuf};

use crate::app::git_work::Work;
use crate::app::test_support::{fixture, next_git_id};
use crate::app::{App, AppError};
use crate::git::{GitError, GitQuery, Head};
use crate::ids::{GitRequestId, RepositoryId, SessionId};
use crate::project::Repository;
use crate::session::Workspace;

/// The id drawn right after `request`.
fn after(request: GitRequestId) -> GitRequestId {
    GitRequestId(request.0 + 1)
}

/// A reading for the Env tab's Git card of a session. The variant is an arbitrary read-only
/// work, chosen only as an example.
fn reading() -> Work {
    Work::EnvCheck {
        session: SessionId::new(),
        folder: PathBuf::from("/p/api"),
    }
}

/// Queues, through `app`, a changing request in the repository at `repository`: the undo of a
/// worktree made there for an existing branch. The run is an arbitrary changing work, chosen
/// only as an example.
fn run_in(app: &mut App, repository: &Path) -> Result<(), AppError> {
    let api = Repository {
        id: RepositoryId::try_from("api").unwrap_or_else(|error| panic!("{error}")),
        path: repository.to_path_buf(),
        name: "api".into(),
        instruction_files: Vec::new(),
        is_root: false,
    };
    let made = Workspace::WorktreeOnExisting {
        branch: "feat/x".into(),
        path: PathBuf::from("/w/api"),
    };
    app.undo(&api, &made, &Head::Branch("main".into()))
}

#[test]
fn a_query_the_port_refuses_is_not_remembered() {
    let mut fixture = fixture();
    let api = PathBuf::from("/p/api");
    let before = next_git_id(&mut fixture.app);
    fixture.git.refuse_next_request();

    let refused = fixture
        .app
        .git_query(reading(), vec![GitQuery::Inspect(api.clone())]);

    let Err(GitError::Unavailable(_)) = refused else {
        panic!("expected the port to refuse the query: {refused:?}");
    };
    let refused = after(before);
    assert!(!fixture.app.git_queue.is_busy(&api));
    assert_eq!(fixture.app.git_queue.finished(refused), None);
    assert_eq!(fixture.app.git_work.take(refused), None);
    assert_eq!(fixture.git.waiting(), 0);
}

#[test]
fn a_run_the_port_refuses_is_not_remembered() {
    let mut fixture = fixture();
    let api = PathBuf::from("/p/api");
    let before = next_git_id(&mut fixture.app);
    fixture.git.refuse_next_request();

    let refused = run_in(&mut fixture.app, &api);

    let Err(AppError::Undo {
        error: GitError::Unavailable(_),
        ..
    }) = refused
    else {
        panic!("expected the port to refuse the run: {refused:?}");
    };
    let refused = after(before);
    assert!(!fixture.app.git_queue.is_busy(&api));
    assert_eq!(fixture.app.git_queue.finished(refused), None);
    assert_eq!(fixture.app.workspaces.undone(refused, 0), None);
    assert_eq!(fixture.git.waiting(), 0);
}

#[test]
fn a_query_the_port_accepts_is_busy_nowhere_and_remembered() {
    let mut fixture = fixture();
    let api = PathBuf::from("/p/api");

    let work = reading();

    let request = fixture
        .app
        .git_query(work.clone(), vec![GitQuery::Inspect(api.clone())])
        .unwrap_or_else(|error| panic!("expected the port to accept the query: {error}"));

    assert!(!fixture.app.git_queue.is_busy(&api));
    assert_eq!(fixture.git.waiting(), 1);
    assert_eq!(fixture.app.git_work.take(request), Some(work));
}

#[test]
fn a_run_the_port_accepts_keeps_the_repositories_busy_until_its_event() {
    let mut fixture = fixture();
    let api = PathBuf::from("/p/api");

    let before = next_git_id(&mut fixture.app);

    run_in(&mut fixture.app, &api)
        .unwrap_or_else(|error| panic!("expected the port to accept the run: {error}"));

    let request = after(before);

    assert!(fixture.app.git_queue.is_busy(&api));
    assert_eq!(fixture.git.waiting(), 1);
    for event in fixture.git.answer() {
        assert_eq!(event.request(), request);
        let _ = fixture.app.apply_git_event(event);
    }
    assert!(!fixture.app.git_queue.is_busy(&api));
}

#[test]
fn a_refused_request_leaves_no_owner() {
    let mut fixture = fixture();
    let api = PathBuf::from("/p/api");
    fixture.git.refuse_next_request();
    let _ = fixture
        .app
        .git_query(reading(), vec![GitQuery::Inspect(api.clone())]);
    fixture.git.refuse_next_request();
    let _ = run_in(&mut fixture.app, &api);

    assert!(fixture.app.ids.owns_no_git());
}

#[test]
fn a_released_hold_leaves_no_owner() {
    let mut fixture = fixture();
    let hold = fixture.app.git_hold(vec![PathBuf::from("/p/api")]);
    assert!(!fixture.app.ids.owns_no_git());

    fixture.app.release(hold);

    assert!(fixture.app.ids.owns_no_git());
}

#[test]
fn an_answered_request_leaves_no_owner() {
    let mut fixture = fixture();
    let api = PathBuf::from("/p/api");
    fixture
        .app
        .git_query(reading(), vec![GitQuery::Inspect(api)])
        .unwrap_or_else(|error| panic!("expected the port to accept the query: {error}"));
    assert!(!fixture.app.ids.owns_no_git());

    for event in fixture.git.answer() {
        let _ = fixture.app.apply_git_event(event);
    }

    assert!(fixture.app.ids.owns_no_git());
}

#[test]
fn an_answer_that_arrives_twice_changes_nothing_the_second_time() {
    let mut fixture = fixture();
    let api = PathBuf::from("/p/api");
    fixture
        .app
        .git_query(reading(), vec![GitQuery::Inspect(api.clone())])
        .unwrap_or_else(|error| panic!("expected the port to accept the query: {error}"));
    let events = fixture.git.answer();
    let [event] = events.as_slice() else {
        panic!("expected the answer to one request: {events:?}");
    };
    assert!(fixture.app.apply_git_event(event.clone()).is_ok());
    let calls = fixture.git.calls();

    let second = fixture.app.apply_git_event(event.clone());

    assert!(second.is_ok());
    assert!(fixture.app.ids.owns_no_git());
    assert!(!fixture.app.git_queue.is_busy(&api));
    assert_eq!(fixture.git.calls(), calls);
    assert_eq!(fixture.git.waiting(), 0);
}
