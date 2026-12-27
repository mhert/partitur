use super::*;
use crate::testing::{at, at_host};

/// The repository at `path`.
fn repo(path: &str) -> MachinePath {
    at(path)
}

/// A step that deletes a branch in `repository`.
fn delete_in(repository: &MachinePath) -> GitStep {
    GitStep::DeleteBranch {
        repository: repository.clone(),
        branch: "feat/x".into(),
    }
}

#[test]
fn a_request_nothing_waits_for_frees_nothing() {
    let mut queue = GitQueue::default();

    assert_eq!(queue.finished(GitRequestId(7)), None);
}

#[test]
fn a_request_without_repositories_makes_nothing_busy() {
    let mut queue = GitQueue::default();
    let api = repo("/p/api");

    queue.started(GitRequestId(1), Vec::new());

    assert!(!queue.is_busy(&api));
    assert_eq!(queue.finished(GitRequestId(1)), Some(Vec::new()));
    assert_eq!(queue.finished(GitRequestId(1)), None);
}

#[test]
fn a_repository_stays_busy_until_every_request_changing_it_finishes() {
    for later_first in [true, false] {
        let mut queue = GitQueue::default();
        let (api, web) = (repo("/p/api"), repo("/p/web"));
        queue.started(GitRequestId(1), vec![api.clone()]);
        queue.started(GitRequestId(2), vec![api.clone(), web.clone()]);
        assert!(queue.is_busy(&api));
        assert!(queue.is_busy(&web));

        if later_first {
            assert_eq!(queue.finished(GitRequestId(2)), Some(vec![web.clone()]));
            assert!(queue.is_busy(&api));
            assert!(!queue.is_busy(&web));
            assert_eq!(queue.finished(GitRequestId(1)), Some(vec![api.clone()]));
        } else {
            assert_eq!(queue.finished(GitRequestId(1)), Some(Vec::new()));
            assert!(queue.is_busy(&api));
            assert!(queue.is_busy(&web));
            assert_eq!(
                queue.finished(GitRequestId(2)),
                Some(vec![api.clone(), web.clone()])
            );
        }

        assert!(!queue.is_busy(&api));
        assert!(!queue.is_busy(&web));
    }
}

#[test]
fn a_hold_keeps_its_repositories_busy_until_released() {
    let mut queue = GitQueue::default();
    let mut ids = Ids::new();
    let api = repo("/p/api");
    let drawn = ids.git(GitOwner::EnvCheck);
    queue.started(GitRequestId(99), Vec::new());

    let hold = queue.hold(vec![api.clone()], &mut ids);

    assert_eq!(hold, GitRequestId(drawn.0 + 1));
    assert!(queue.is_busy(&api));
    assert_eq!(queue.holds().collect::<Vec<_>>(), [hold]);
    assert_eq!(queue.finished(hold), Some(vec![api.clone()]));
    assert!(!queue.is_busy(&api));
    assert_eq!(queue.holds().count(), 0);
}

#[test]
fn the_steps_name_the_repositories_they_change() {
    let (api, web) = (repo("/p/api"), repo("/p/web"));

    let changed = GitQueue::changed_by(&[delete_in(&web), delete_in(&api), delete_in(&web)]);

    assert_eq!(changed, [web.clone(), api, web]);
}

#[test]
fn the_same_repository_on_another_machine_is_not_busy() {
    let mut queue = GitQueue::default();

    queue.started(GitRequestId(1), vec![at("/w/api")]);

    assert!(queue.is_busy(&at("/w/api")));
    assert!(!queue.is_busy(&at_host("host", "/w/api")));
}
