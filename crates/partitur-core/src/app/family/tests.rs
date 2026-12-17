#![allow(clippy::unwrap_used)]

use std::collections::HashMap;

use super::*;
use crate::app::test_support::{project_dir, stored_session};
use crate::archive::Archived;
use crate::project::Project;
use crate::session::Role;
use crate::testing::discovered;

const STATUSES: [Status; 6] = [
    Status::Idle,
    Status::Running,
    Status::WaitingForYou,
    Status::Interrupted,
    Status::Done,
    Status::Failed,
];

const ACTIONS: [FamilyAction; 3] = [
    FamilyAction::Archive,
    FamilyAction::Restore,
    FamilyAction::Delete,
];

/// A project of its own, in a folder of its own.
fn a_project() -> Project {
    let dir = project_dir(&[]);
    discovered(dir.path())
}

/// A plain idle session of `project`.
fn plain(project: &Project) -> Session {
    stored_session(project, "family", 1)
}

/// An idle child of `parent` in `project`.
fn child_of(project: &Project, parent: &SessionId) -> Session {
    let mut child = plain(project);
    child.role = Role::Child {
        parent: parent.clone(),
    };
    child
}

/// `session` archived.
fn archived(mut session: Session) -> Session {
    session.archived = Some(Archived { at: 5 });
    session
}

/// `session` at `status`.
fn at(mut session: Session, status: Status) -> Session {
    session.status = status;
    session
}

/// The repository holding `sessions` added in their order.
fn holding(sessions: &[Session]) -> Sessions {
    let mut repository = Sessions::default();
    for session in sessions {
        repository.add(session.clone());
    }
    repository
}

/// The background tasks each session in `counts` runs; 0 for any other.
fn background(counts: &[(&SessionId, usize)]) -> impl Fn(&SessionId) -> usize {
    let counts: HashMap<SessionId, usize> = counts
        .iter()
        .map(|(session, count)| ((*session).clone(), *count))
        .collect();
    move |session| counts.get(session).copied().unwrap_or(0)
}

/// No session runs background tasks.
fn none(_: &SessionId) -> usize {
    0
}

#[test]
fn a_top_level_live_session_allows_every_action() {
    let session = plain(&a_project());

    for action in ACTIONS {
        assert!(check_family(&session, action).is_ok(), "{action:?}");
    }
}

#[test]
fn a_child_is_refused_every_action_alone() {
    let project = a_project();
    let child = child_of(&project, &plain(&project).id);

    assert!(matches!(
        check_family(&child, FamilyAction::Archive),
        Err(AppError::ArchiveChild(id)) if id == child.id
    ));
    assert!(matches!(
        check_family(&child, FamilyAction::Restore),
        Err(AppError::ArchiveChild(id)) if id == child.id
    ));
    assert!(matches!(
        check_family(&child, FamilyAction::Delete),
        Err(AppError::DeleteChild(id)) if id == child.id
    ));
}

#[test]
fn an_archived_family_is_refused_archiving_and_nothing_else() {
    let session = archived(plain(&a_project()));

    assert!(matches!(
        check_family(&session, FamilyAction::Archive),
        Err(AppError::Archived(id)) if id == session.id
    ));
    assert!(check_family(&session, FamilyAction::Restore).is_ok());
    assert!(check_family(&session, FamilyAction::Delete).is_ok());
}

#[test]
fn an_archived_child_is_refused_as_a_child_before_its_archive_mark_is_looked_at() {
    let project = a_project();
    let child = archived(child_of(&project, &plain(&project).id));

    assert!(matches!(
        check_family(&child, FamilyAction::Archive),
        Err(AppError::ArchiveChild(id)) if id == child.id
    ));
    assert!(matches!(
        check_family(&child, FamilyAction::Restore),
        Err(AppError::ArchiveChild(id)) if id == child.id
    ));
}

#[test]
fn only_an_archived_family_has_anything_to_restore() {
    let session = plain(&a_project());

    assert!(!restores_anything(&session));
    assert!(restores_anything(&archived(session)));
}

#[test]
fn closing_stops_the_running_and_waiting_sessions_of_the_project_in_list_order() {
    let (project, other) = (a_project(), a_project());
    let waiting = at(plain(&project), Status::WaitingForYou);
    let running = at(plain(&project), Status::Running);
    let elsewhere = at(plain(&other), Status::Running);
    let sessions = holding(&[waiting.clone(), elsewhere, running.clone()]);

    assert_eq!(
        closing_stops(&sessions, &project.id, none),
        [waiting.id, running.id]
    );
}

#[test]
fn closing_stops_no_session_of_another_status_without_background_tasks() {
    let project = a_project();
    for status in [
        Status::Idle,
        Status::Interrupted,
        Status::Done,
        Status::Failed,
    ] {
        let sessions = holding(&[at(plain(&project), status)]);

        assert!(
            closing_stops(&sessions, &project.id, none).is_empty(),
            "{status:?}"
        );
    }
}

#[test]
fn closing_stops_a_done_or_idle_session_whose_background_tasks_run() {
    let project = a_project();
    for status in STATUSES {
        let member = at(plain(&project), status);
        let sessions = holding(std::slice::from_ref(&member));

        let stopped = closing_stops(&sessions, &project.id, background(&[(&member.id, 1)]));

        assert_eq!(stopped == [member.id], at_work(status, 1), "{status:?}");
    }
    let done = at(plain(&project), Status::Done);
    let idle = at(plain(&project), Status::Idle);
    let quiet = at(plain(&project), Status::Done);
    let sessions = holding(&[done.clone(), quiet, idle.clone()]);
    let stopped = closing_stops(
        &sessions,
        &project.id,
        background(&[(&done.id, 2), (&idle.id, 1)]),
    );

    assert_eq!(stopped, [done.id, idle.id]);
}

#[test]
fn a_member_is_at_work_by_its_status_or_by_background_tasks_its_turn_shows() {
    let project = a_project();
    for status in STATUSES {
        for count in [0, 2] {
            let member = at(plain(&project), status);
            let sessions = holding(std::slice::from_ref(&member));
            let family = [member.id.clone()];

            let found = members_at_work(&sessions, &family, background(&[(&member.id, count)]));

            let expected = matches!(status, Status::Running | Status::WaitingForYou)
                || (count > 0 && matches!(status, Status::Done | Status::Idle));
            assert_eq!(found == [member.id], expected, "{status:?} {count}");
        }
    }
}

#[test]
fn members_at_work_leave_out_sessions_outside_the_family() {
    let project = a_project();
    let top = at(plain(&project), Status::Running);
    let child = at(child_of(&project, &top.id), Status::Running);
    let stranger = at(plain(&project), Status::Running);
    let sessions = holding(&[top.clone(), stranger.clone(), child.clone()]);
    let family = sessions.family(&top.id);

    let found = members_at_work(&sessions, &family, background(&[(&stranger.id, 1)]));

    assert_eq!(found, [top.id, child.id]);
}

#[test]
fn members_at_work_come_in_the_order_of_the_list_not_of_the_family() {
    let project = a_project();
    let top = at(plain(&project), Status::Running);
    let child = at(child_of(&project, &top.id), Status::Running);
    let sessions = holding(&[child.clone(), top.clone()]);
    let family = sessions.family(&top.id);
    assert_eq!(family, [top.id.clone(), child.id.clone()]);

    assert_eq!(
        members_at_work(&sessions, &family, none),
        [child.id, top.id]
    );
}

#[test]
fn only_a_done_top_shows_running_for_a_member_below_at_work() {
    let project = a_project();
    for status in STATUSES {
        let top = at(plain(&project), status);
        let child = at(child_of(&project, &top.id), Status::Running);
        let sessions = holding(&[top.clone(), child]);

        let work = summary_work(&sessions, &top, none);

        let shown = if status == Status::Done {
            Status::Running
        } else {
            status
        };
        assert_eq!(work.status, shown, "{status:?}");
        assert!(work.stops, "{status:?}");
    }
}

#[test]
fn a_member_further_below_at_work_shows_a_done_top_running_too() {
    let project = a_project();
    let top = at(plain(&project), Status::Done);
    let child = child_of(&project, &top.id);
    let grandchild = at(child_of(&project, &child.id), Status::WaitingForYou);
    let sessions = holding(&[top.clone(), child, grandchild]);

    let work = summary_work(&sessions, &top, none);

    assert_eq!(work.status, Status::Running);
    assert!(work.stops);
}

#[test]
fn a_member_below_whose_background_tasks_run_shows_a_done_top_running() {
    let project = a_project();
    let top = at(plain(&project), Status::Done);
    let child = at(child_of(&project, &top.id), Status::Done);
    let sessions = holding(&[top.clone(), child.clone()]);

    let work = summary_work(&sessions, &top, background(&[(&child.id, 1)]));

    assert_eq!(work.status, Status::Running);
    assert!(work.stops);
}

#[test]
fn a_done_top_with_background_tasks_of_its_own_shows_done_and_stops() {
    let project = a_project();
    let top = at(plain(&project), Status::Done);
    let child = at(child_of(&project, &top.id), Status::Idle);
    let sessions = holding(&[top.clone(), child]);

    let work = summary_work(&sessions, &top, background(&[(&top.id, 1)]));

    assert_eq!(work.status, Status::Done);
    assert!(work.stops);
}

#[test]
fn a_top_at_work_by_its_status_alone_stops() {
    let project = a_project();
    let top = at(plain(&project), Status::WaitingForYou);
    let child = at(child_of(&project, &top.id), Status::Idle);
    let sessions = holding(&[top.clone(), child]);

    let work = summary_work(&sessions, &top, none);

    assert_eq!(work.status, Status::WaitingForYou);
    assert!(work.stops);
}

#[test]
fn a_family_with_no_member_at_work_shows_its_top_as_it_is_and_stops_nothing() {
    let project = a_project();
    let top = at(plain(&project), Status::Done);
    let child = at(child_of(&project, &top.id), Status::Failed);
    let sessions = holding(&[top.clone(), child.clone()]);

    let work = summary_work(&sessions, &top, background(&[(&child.id, 3)]));

    assert_eq!(work.status, Status::Done);
    assert!(!work.stops);
}

#[test]
fn the_children_count_what_is_below_the_top_at_any_depth() {
    let project = a_project();
    let top = plain(&project);
    let alone = holding(std::slice::from_ref(&top));
    assert_eq!(summary_work(&alone, &top, none).children, 0);

    let child = child_of(&project, &top.id);
    let grandchild = child_of(&project, &child.id);
    let sessions = holding(&[top.clone(), child, grandchild]);
    assert_eq!(summary_work(&sessions, &top, none).children, 2);

    let sibling = child_of(&project, &top.id);
    let child = child_of(&project, &top.id);
    let stranger = plain(&project);
    let sessions = holding(&[top.clone(), stranger, child, sibling]);
    assert_eq!(summary_work(&sessions, &top, none).children, 2);
}

#[test]
fn a_summary_tells_the_top_its_project_its_role_and_what_its_family_does() {
    let project = a_project();
    let mut top = at(plain(&project), Status::Done);
    top.role = Role::Orchestrator;
    let child = at(child_of(&project, &top.id), Status::Running);
    let sessions = holding(&[top.clone(), child]);

    let shown = summary(&sessions, &top, &project, background(&[(&top.id, 2)]));

    assert_eq!(
        shown,
        SessionSummary {
            id: top.id.clone(),
            title: top.title.clone(),
            project: project.name.clone(),
            orchestrator: true,
            children: 1,
            status: Status::Running,
            background: 2,
            stops: true,
            cleanup: Vec::new(),
        }
    );
}

#[test]
fn a_summary_of_a_plain_session_alone_is_its_own() {
    let project = a_project();
    let top = at(plain(&project), Status::Idle);
    let sessions = holding(std::slice::from_ref(&top));

    let shown = summary(&sessions, &top, &project, none);

    assert_eq!(
        shown,
        SessionSummary {
            id: top.id.clone(),
            title: top.title.clone(),
            project: project.name.clone(),
            orchestrator: false,
            children: 0,
            status: Status::Idle,
            background: 0,
            stops: false,
            cleanup: Vec::new(),
        }
    );
}
