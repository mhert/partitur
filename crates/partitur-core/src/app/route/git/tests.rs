#![allow(clippy::panic)]

use std::path::{Path, PathBuf};

use crate::app::git_work::Work;
use crate::app::test_support::{fixture, next_git_id};
use crate::git::{GitError, GitQuery, GitStep};
use crate::ids::GitRequestId;

/// The id drawn right after `request`.
fn after(request: GitRequestId) -> GitRequestId {
    GitRequestId(request.0 + 1)
}

/// A step that deletes a branch in `repository`.
fn delete_in(repository: &Path) -> GitStep {
    GitStep::DeleteBranch {
        repository: repository.to_path_buf(),
        branch: "feat/x".into(),
    }
}

#[test]
fn a_query_the_port_refuses_is_not_remembered() {
    let mut fixture = fixture();
    let api = PathBuf::from("/p/api");
    let before = next_git_id(&mut fixture.app);
    fixture.git.refuse_next_request();

    let refused = fixture
        .app
        .git_query(Work::DraftInspect, vec![GitQuery::Inspect(api.clone())]);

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

    let refused = fixture.app.git_run(
        Work::Undo {
            repositories: vec!["api".into()],
        },
        vec![delete_in(&api)],
    );

    let Err(GitError::Unavailable(_)) = refused else {
        panic!("expected the port to refuse the run: {refused:?}");
    };
    let refused = after(before);
    assert!(!fixture.app.git_queue.is_busy(&api));
    assert_eq!(fixture.app.git_queue.finished(refused), None);
    assert_eq!(fixture.app.git_work.take(refused), None);
    assert_eq!(fixture.git.waiting(), 0);
}
