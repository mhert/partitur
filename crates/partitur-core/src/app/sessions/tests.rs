#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use super::*;
use crate::app::test_support::{project_dir, remote_project, stored_session};
use crate::backend::{StopReason, ToolKind, ToolStatus};
use crate::drawing::{ShownMark, ToShow};
use crate::ids::ToolCallId;
use crate::project::Project;
use crate::session::Role;
use crate::testing::at;
use crate::testing::discovered;

/// A project of its own, in a folder of its own.
fn a_project() -> Project {
    let dir = project_dir(&[]);
    discovered(&at(dir.path()))
}

/// A plain session of `project` titled `title`.
fn plain(project: &Project, title: &str) -> Session {
    stored_session(project, title, 1)
}

/// A child of `parent` in `project`, titled `title`.
fn child_of(project: &Project, parent: &SessionId, title: &str) -> Session {
    let mut child = stored_session(project, title, 1);
    child.role = Role::Child {
        parent: parent.clone(),
    };
    child
}

/// The repository holding `sessions` added in their order.
fn holding(sessions: &[Session]) -> Sessions {
    let mut repository = Sessions::default();
    for session in sessions {
        repository.add(session.clone());
    }
    repository
}

/// The titles of every session the repository holds, in its order.
fn titles(sessions: &Sessions) -> Vec<&str> {
    sessions
        .all()
        .iter()
        .map(|session| session.title.as_str())
        .collect()
}

/// The ids of `sessions`, in their order.
fn ids(sessions: &[&Session]) -> Vec<SessionId> {
    sessions.iter().map(|session| session.id.clone()).collect()
}

#[test]
fn a_session_is_found_by_its_id_and_an_unknown_one_is_not() {
    let project = a_project();
    let (first, second) = (plain(&project, "first"), plain(&project, "second"));
    let sessions = holding(&[first.clone(), second.clone()]);

    assert_eq!(sessions.get(&first.id), Some(&first));
    assert_eq!(sessions.get(&second.id), Some(&second));
    assert_eq!(sessions.get(&SessionId::new()), None);
}

#[test]
fn sessions_keep_the_order_they_were_added_in() {
    let project = a_project();
    let sessions = holding(&[
        plain(&project, "b"),
        plain(&project, "c"),
        plain(&project, "a"),
    ]);

    assert_eq!(titles(&sessions), ["b", "c", "a"]);
}

#[test]
fn the_sessions_of_a_project_come_in_list_order() {
    let (mine, other) = (a_project(), a_project());
    let sessions = holding(&[
        plain(&mine, "one"),
        plain(&other, "stranger"),
        plain(&mine, "two"),
        plain(&other, "another stranger"),
        plain(&mine, "three"),
    ]);

    let of_mine: Vec<&str> = sessions
        .of(&mine.id)
        .map(|session| session.title.as_str())
        .collect();
    assert_eq!(of_mine, ["one", "two", "three"]);
}

#[test]
fn an_update_changes_the_session_in_place_and_names_its_project() {
    let (mine, other) = (a_project(), a_project());
    let (before, changed, after) = (
        plain(&other, "before"),
        plain(&mine, "changed"),
        plain(&other, "after"),
    );
    let mut sessions = holding(&[before, changed.clone(), after]);

    let outcome = sessions.update(&changed.id, |session| {
        session.title = "renamed".into();
        7
    });

    assert_eq!(outcome, Some((mine.id.clone(), 7)));
    assert_eq!(titles(&sessions), ["before", "renamed", "after"]);
    assert_eq!(sessions.get(&changed.id).unwrap().title, "renamed");
}

#[test]
fn an_update_of_an_unknown_session_does_nothing() {
    let project = a_project();
    let kept = plain(&project, "kept");
    let mut sessions = holding(std::slice::from_ref(&kept));
    let mut called = false;

    let outcome = sessions.update(&SessionId::new(), |_| called = true);

    assert_eq!(outcome, None);
    assert!(!called);
    assert_eq!(sessions.all(), [kept]);
}

#[test]
fn a_family_is_the_session_then_each_child_with_its_family_in_list_order() {
    let project = a_project();
    let root = plain(&project, "root");
    let stranger = plain(&project, "stranger");
    let first = child_of(&project, &root.id, "first");
    let other_root = plain(&project, "other root");
    let second = child_of(&project, &root.id, "second");
    let foreign = child_of(&project, &other_root.id, "foreign");
    let grandchild = child_of(&project, &first.id, "grandchild");
    let sessions = holding(&[
        root.clone(),
        stranger,
        first.clone(),
        other_root,
        second.clone(),
        foreign,
        grandchild.clone(),
    ]);

    assert_eq!(
        sessions.family(&root.id),
        ids(&[&root, &first, &grandchild, &second])
    );
}

#[test]
fn the_family_of_an_unknown_session_is_only_itself() {
    let project = a_project();
    let sessions = holding(&[plain(&project, "kept")]);
    let unknown = SessionId::new();

    assert_eq!(sessions.family(&unknown), [unknown]);
}

#[test]
fn forgetting_a_family_keeps_the_others_findable_and_in_order() {
    let project = a_project();
    let first = plain(&project, "gone first");
    let kept_a = plain(&project, "kept a");
    let middle = plain(&project, "gone middle");
    let kept_b = plain(&project, "kept b");
    let kept_c = plain(&project, "kept c");
    let last = plain(&project, "gone last");
    let mut sessions = holding(&[
        first.clone(),
        kept_a.clone(),
        middle.clone(),
        kept_b.clone(),
        kept_c.clone(),
        last.clone(),
    ]);

    sessions.forget(&[first.id.clone(), middle.id.clone(), last.id.clone()]);

    assert_eq!(titles(&sessions), ["kept a", "kept b", "kept c"]);
    for gone in [&first, &middle, &last] {
        assert_eq!(sessions.get(&gone.id), None);
    }
    for kept in [&kept_a, &kept_b, &kept_c] {
        assert_eq!(sessions.get(&kept.id), Some(kept));
    }
    let outcome = sessions.update(&kept_c.id, |session| {
        session.title = "kept c, changed".into();
    });
    assert_eq!(outcome, Some((project.id.clone(), ())));
    assert_eq!(sessions.get(&kept_c.id).unwrap().title, "kept c, changed");
    let added = plain(&project, "added");
    sessions.add(added.clone());
    assert_eq!(sessions.get(&added.id), Some(&added));
    assert_eq!(
        titles(&sessions),
        ["kept a", "kept b", "kept c, changed", "added"]
    );
}

#[test]
fn a_forgotten_session_is_remembered_as_deleted_and_a_marked_one_too() {
    let project = a_project();
    let (forgotten, kept) = (plain(&project, "forgotten"), plain(&project, "kept"));
    let mut sessions = holding(&[forgotten.clone(), kept.clone()]);
    let warm = SessionId::new();

    sessions.forget(std::slice::from_ref(&forgotten.id));
    sessions.mark_deleted(warm.clone());

    assert!(sessions.is_deleted(&forgotten.id));
    assert!(sessions.is_deleted(&warm));
    assert!(!sessions.is_deleted(&kept.id));
}

#[test]
fn forgetting_the_current_session_deselects_it_and_another_does_not() {
    let project = a_project();
    let (shown, other) = (plain(&project, "shown"), plain(&project, "other"));
    let mut sessions = holding(&[shown.clone(), other.clone()]);
    sessions.select(Some(shown.id.clone()));

    sessions.forget(std::slice::from_ref(&other.id));
    assert_eq!(sessions.current(), Some(&shown.id));

    sessions.forget(std::slice::from_ref(&shown.id));
    assert_eq!(sessions.current(), None);
}

#[test]
fn archiving_marks_exactly_the_family() {
    let project = a_project();
    let root = plain(&project, "root");
    let child = child_of(&project, &root.id, "child");
    let stranger = plain(&project, "stranger");
    let mut sessions = holding(&[root.clone(), stranger.clone(), child.clone()]);
    let mark = Some(Archived { at: 42 });

    sessions.archive(&[root.id.clone(), child.id.clone()], mark);

    assert_eq!(sessions.get(&root.id).unwrap().archived, mark);
    assert_eq!(sessions.get(&child.id).unwrap().archived, mark);
    assert_eq!(sessions.get(&stranger.id).unwrap().archived, None);

    sessions.archive(&[root.id.clone(), child.id.clone()], None);

    assert_eq!(sessions.get(&root.id).unwrap().archived, None);
    assert_eq!(sessions.get(&child.id).unwrap().archived, None);
}

#[test]
fn loaded_sessions_are_found_and_keep_their_order() {
    let project = a_project();
    let (b, c, a) = (
        plain(&project, "b"),
        plain(&project, "c"),
        plain(&project, "a"),
    );
    let mut sessions = Sessions::default();

    sessions.load(vec![b.clone(), c.clone()]);
    sessions.load(vec![a.clone()]);

    assert_eq!(titles(&sessions), ["b", "c", "a"]);
    for loaded in [&b, &c, &a] {
        assert_eq!(sessions.get(&loaded.id), Some(loaded));
    }
}

#[test]
fn a_duplicate_loaded_session_is_kept_and_the_first_is_found() {
    let project = a_project();
    let first = plain(&project, "first");
    let mut duplicate = plain(&project, "duplicate");
    duplicate.id = first.id.clone();
    let after = plain(&project, "after");
    let mut sessions = Sessions::default();

    sessions.load(vec![first.clone(), duplicate, after.clone()]);

    assert_eq!(titles(&sessions), ["first", "duplicate", "after"]);
    assert_eq!(sessions.get(&first.id), Some(&first));
    assert_eq!(sessions.get(&after.id), Some(&after));
    let outcome = sessions.update(&first.id, |session| {
        session.title = "first, changed".into();
    });
    assert_eq!(outcome, Some((project.id.clone(), ())));
    assert_eq!(titles(&sessions), ["first, changed", "duplicate", "after"]);
}

/// A project of its own named `name`.
fn named(name: &str) -> Project {
    let mut project = a_project();
    project.name = name.into();
    project
}

/// The names of every project the repository holds, in its order.
fn names(sessions: &Sessions) -> Vec<&str> {
    sessions
        .projects()
        .iter()
        .map(|project| project.name.as_str())
        .collect()
}

#[test]
fn a_project_is_found_by_its_id_and_an_unknown_one_is_not() {
    let (first, second) = (named("first"), named("second"));
    let mut sessions = Sessions::default();
    sessions.add_project(first.clone());
    sessions.add_project(second.clone());

    assert_eq!(sessions.project(&first.id), Some(&first));
    assert_eq!(sessions.project(&second.id), Some(&second));
    assert_eq!(sessions.project(&ProjectId::new()), None);
}

#[test]
fn projects_keep_the_order_they_were_added_in() {
    let mut sessions = Sessions::default();
    sessions.load_projects(vec![named("b"), named("c")]);
    sessions.add_project(named("a"));

    assert_eq!(names(&sessions), ["b", "c", "a"]);
}

#[test]
fn an_update_changes_the_project_in_place_and_an_unknown_one_does_nothing() {
    let (before, changed, after) = (named("before"), named("changed"), named("after"));
    let mut sessions = Sessions::default();
    sessions.load_projects(vec![before, changed.clone(), after]);

    let outcome = sessions.update_project(&changed.id, |project| {
        project.name = "renamed".into();
        7
    });

    assert_eq!(outcome, Some(7));
    assert_eq!(names(&sessions), ["before", "renamed", "after"]);
    assert_eq!(sessions.project(&changed.id).unwrap().name, "renamed");

    let mut called = false;
    let outcome = sessions.update_project(&ProjectId::new(), |_| called = true);

    assert_eq!(outcome, None);
    assert!(!called);
    assert_eq!(names(&sessions), ["before", "renamed", "after"]);
}

#[test]
fn replaced_projects_are_found_by_their_ids() {
    let (gone, first, second) = (named("gone"), named("first"), named("second"));
    let mut sessions = Sessions::default();
    sessions.load_projects(vec![gone.clone(), first.clone()]);

    sessions.replace_projects(vec![second.clone(), first.clone()]);

    assert_eq!(names(&sessions), ["second", "first"]);
    assert_eq!(sessions.project(&gone.id), None);
    assert_eq!(sessions.project(&first.id), Some(&first));
    assert_eq!(sessions.project(&second.id), Some(&second));
    let outcome = sessions.update_project(&first.id, |project| {
        project.name = "first, changed".into();
    });
    assert_eq!(outcome, Some(()));
    assert_eq!(names(&sessions), ["second", "first, changed"]);
    let added = named("added");
    sessions.add_project(added.clone());
    assert_eq!(sessions.project(&added.id), Some(&added));
}

#[test]
fn a_duplicate_loaded_project_is_kept_and_the_first_is_found() {
    let first = named("first");
    let mut duplicate = named("duplicate");
    duplicate.id = first.id.clone();
    let after = named("after");
    let mut sessions = Sessions::default();

    sessions.load_projects(vec![first.clone(), duplicate, after.clone()]);

    assert_eq!(names(&sessions), ["first", "duplicate", "after"]);
    assert_eq!(sessions.project(&first.id), Some(&first));
    assert_eq!(sessions.project(&after.id), Some(&after));
    sessions.update_project(&first.id, |project| project.name = "first, changed".into());
    assert_eq!(names(&sessions), ["first, changed", "duplicate", "after"]);
}

#[test]
fn forgetting_a_family_keeps_the_first_of_a_duplicate_id_that_stays() {
    let project = a_project();
    let first = plain(&project, "first");
    let mut duplicate = plain(&project, "duplicate");
    duplicate.id = first.id.clone();
    let other = plain(&project, "other");
    let mut sessions = Sessions::default();
    sessions.load(vec![other.clone(), first.clone(), duplicate]);

    sessions.forget(std::slice::from_ref(&other.id));

    assert_eq!(titles(&sessions), ["first", "duplicate"]);
    assert_eq!(sessions.get(&first.id), Some(&first));
    let outcome = sessions.update(&first.id, |session| {
        session.title = "first, changed".into();
    });
    assert_eq!(outcome, Some((project.id.clone(), ())));
    assert_eq!(titles(&sessions), ["first, changed", "duplicate"]);
}

#[test]
fn replaced_sessions_find_the_first_of_a_duplicate_id() {
    let project = a_project();
    let first = plain(&project, "first");
    let mut duplicate = plain(&project, "duplicate");
    duplicate.id = first.id.clone();
    let after = plain(&project, "after");
    let mut sessions = holding(&[plain(&project, "gone")]);

    sessions.replace(vec![first.clone(), duplicate, after.clone()]);

    assert_eq!(titles(&sessions), ["first", "duplicate", "after"]);
    assert_eq!(sessions.get(&first.id), Some(&first));
    assert_eq!(sessions.get(&after.id), Some(&after));
    let outcome = sessions.update(&first.id, |session| {
        session.title = "first, changed".into();
    });
    assert_eq!(outcome, Some((project.id.clone(), ())));
    assert_eq!(titles(&sessions), ["first, changed", "duplicate", "after"]);
}

#[test]
fn replaced_projects_find_the_first_of_a_duplicate_id() {
    let first = named("first");
    let mut duplicate = named("duplicate");
    duplicate.id = first.id.clone();
    let after = named("after");
    let mut sessions = Sessions::default();
    sessions.load_projects(vec![named("gone")]);

    sessions.replace_projects(vec![first.clone(), duplicate, after.clone()]);

    assert_eq!(names(&sessions), ["first", "duplicate", "after"]);
    assert_eq!(sessions.project(&first.id), Some(&first));
    assert_eq!(sessions.project(&after.id), Some(&after));
    sessions.update_project(&first.id, |project| project.name = "first, changed".into());
    assert_eq!(names(&sessions), ["first, changed", "duplicate", "after"]);
}

#[test]
fn a_family_is_shown_when_the_current_session_is_one_of_it() {
    let (mut sessions, shown, other) = shown_and_other();

    assert!(sessions.shows_any(&[other.clone(), shown.clone()]));
    assert!(!sessions.shows_any(std::slice::from_ref(&other)));
    assert!(!sessions.shows_any(&[]));

    sessions.select(None);
    assert!(!sessions.shows_any(&[shown, other]));
}

/// Two sessions of one project, `shown` selected and `other` not.
fn shown_and_other() -> (Sessions, SessionId, SessionId) {
    let project = a_project();
    let (shown, other) = (plain(&project, "shown"), plain(&project, "other"));
    let mut sessions = holding(&[shown.clone(), other.clone()]);
    sessions.select(Some(shown.id.clone()));
    (sessions, shown.id, other.id)
}

/// Whether the session `id` is unread.
fn unread(sessions: &Sessions, id: &SessionId) -> bool {
    sessions.get(id).unwrap().unread
}

/// An answer of the agent.
fn answer() -> TranscriptRecord {
    TranscriptRecord::AgentText("done".into())
}

#[test]
fn an_answer_marks_a_session_not_selected_unread_once() {
    let (mut sessions, shown, other) = shown_and_other();

    assert!(sessions.agent_recorded(&other, &answer()));
    assert!(unread(&sessions, &other));
    assert!(!sessions.agent_recorded(&other, &answer()));
    assert!(unread(&sessions, &other));
    assert!(!unread(&sessions, &shown));
}

#[test]
fn an_answer_leaves_the_selected_session_read() {
    let (mut sessions, shown, _) = shown_and_other();

    assert!(!sessions.agent_recorded(&shown, &answer()));
    assert!(!unread(&sessions, &shown));
}

/// The mark of the picture whose copy is `name`.
fn mark(name: &str) -> ShownMark {
    ToShow::Image(name.into()).mark()
}

#[test]
fn something_shown_unseen_is_saved_once() {
    let (mut sessions, _, other) = shown_and_other();
    let project = sessions.get(&other).unwrap().project.clone();
    // An unread session gets the mark all the same.
    sessions.agent_recorded(&other, &answer());

    assert_eq!(
        sessions.shown_unseen(&other, mark("1")),
        Some(project.clone())
    );
    assert_eq!(sessions.get(&other).unwrap().shown_waiting, [mark("1")]);
    assert!(unread(&sessions, &other));
    assert_eq!(sessions.shown_unseen(&other, mark("1")), None);

    // A session read meanwhile is unread again.
    sessions.read(&other);
    assert_eq!(sessions.shown_unseen(&other, mark("1")), Some(project));
    assert!(unread(&sessions, &other));
}

#[test]
fn what_is_shown_again_waits_once_as_the_newest() {
    let (mut sessions, _, other) = shown_and_other();
    for name in ["1", "2", "1"] {
        assert!(sessions.shown_unseen(&other, mark(name)).is_some());
    }

    assert_eq!(
        sessions.get(&other).unwrap().shown_waiting,
        [mark("2"), mark("1")]
    );
}

#[test]
fn what_is_seen_waits_no_longer_nor_does_anything_older() {
    let (mut sessions, _, other) = shown_and_other();
    let project = sessions.get(&other).unwrap().project.clone();
    for name in ["1", "2", "3"] {
        sessions.shown_unseen(&other, mark(name));
    }

    assert_eq!(sessions.shown_at_last(&other, &mark("9")), None);
    assert_eq!(sessions.get(&other).unwrap().shown_waiting.len(), 3);
    assert_eq!(
        sessions.shown_at_last(&other, &mark("2")),
        Some(project.clone())
    );
    assert_eq!(sessions.get(&other).unwrap().shown_waiting, [mark("3")]);

    assert_eq!(sessions.nothing_waits(&other), Some(project));
    assert_eq!(sessions.get(&other).unwrap().shown_waiting, []);
    assert_eq!(sessions.nothing_waits(&other), None);
}

#[test]
fn no_record_but_an_answer_marks_a_session_unread() {
    let others = [
        TranscriptRecord::UserText("go".into()),
        TranscriptRecord::UserAttachments(Vec::new()),
        TranscriptRecord::AgentThought("hmm".into()),
        TranscriptRecord::ToolCall {
            id: ToolCallId::new("call"),
            title: "Read".into(),
            kind: ToolKind::Read,
            status: ToolStatus::Pending,
            content: Vec::new(),
            locations: Vec::new(),
            raw_input: None,
            call_result: None,
            widget: None,
        },
        TranscriptRecord::Title("a title".into()),
        TranscriptRecord::RunningBackground(1),
        TranscriptRecord::ConfigOptions(Vec::new()),
        TranscriptRecord::Notice("note".into()),
        TranscriptRecord::TurnStarted,
        TranscriptRecord::TurnEnded(StopReason::EndTurn),
    ];
    for record in others {
        let (mut sessions, _, other) = shown_and_other();

        assert!(!sessions.agent_recorded(&other, &record), "{record:?}");
        assert!(!unread(&sessions, &other), "{record:?}");
    }
}

#[test]
fn an_answer_for_an_unknown_session_changes_nothing() {
    let (mut sessions, shown, other) = shown_and_other();

    assert!(!sessions.agent_recorded(&SessionId::new(), &answer()));
    assert!(!unread(&sessions, &shown));
    assert!(!unread(&sessions, &other));
}

#[test]
fn reading_an_unread_session_marks_it_read_once() {
    let (mut sessions, _, other) = shown_and_other();
    sessions.agent_recorded(&other, &answer());

    assert!(sessions.read(&other));
    assert!(!unread(&sessions, &other));
    assert!(!sessions.read(&other));
    assert!(!sessions.read(&SessionId::new()));
}

#[test]
fn the_parent_of_a_child_is_the_session_that_spawned_it() {
    let project = a_project();
    let mut root = plain(&project, "root");
    root.role = Role::Orchestrator;
    let child = child_of(&project, &root.id, "child");
    let sessions = holding(&[root.clone(), child.clone()]);

    assert_eq!(sessions.parent_of(&child.id), Some(&root.id));
}

#[test]
fn an_unknown_session_a_plain_one_and_an_orchestrator_have_no_parent() {
    let project = a_project();
    let lone = plain(&project, "lone");
    let mut orchestrator = plain(&project, "orchestrator");
    orchestrator.role = Role::Orchestrator;
    let sessions = holding(&[lone.clone(), orchestrator.clone()]);

    assert_eq!(sessions.parent_of(&SessionId::new()), None);
    assert_eq!(sessions.parent_of(&lone.id), None);
    assert_eq!(sessions.parent_of(&orchestrator.id), None);
}

#[test]
fn a_child_names_the_title_of_its_parent_while_the_parent_is_held() {
    let project = a_project();
    let mut root = plain(&project, "root");
    root.role = Role::Orchestrator;
    let child = child_of(&project, &root.id, "child");
    let orphan = child_of(&project, &SessionId::new(), "orphan");
    let sessions = holding(&[root.clone(), child.clone()]);

    assert_eq!(sessions.parent_title(&child), Some("root"));
    assert_eq!(sessions.parent_title(&orphan), None);
    assert_eq!(sessions.parent_title(&root), None);
    assert_eq!(sessions.parent_title(&plain(&project, "lone")), None);
}

#[test]
fn the_children_of_a_session_are_those_it_spawned_in_list_order_without_grandchildren() {
    let project = a_project();
    let root = plain(&project, "root");
    let first = child_of(&project, &root.id, "first");
    let other_root = plain(&project, "other root");
    let foreign = child_of(&project, &other_root.id, "foreign");
    let second = child_of(&project, &root.id, "second");
    let grandchild = child_of(&project, &first.id, "grandchild");
    let sessions = holding(&[
        root.clone(),
        first.clone(),
        other_root,
        foreign,
        second.clone(),
        grandchild,
    ]);

    let children: Vec<&Session> = sessions.children(&root.id).collect();
    assert_eq!(ids(&children), [first.id, second.id]);
}

#[test]
fn a_session_without_children_and_an_unknown_one_have_none() {
    let project = a_project();
    let lone = plain(&project, "lone");
    let sessions = holding(&[lone.clone(), plain(&project, "other")]);

    assert_eq!(sessions.children(&lone.id).count(), 0);
    assert_eq!(sessions.children(&SessionId::new()).count(), 0);
}

#[test]
fn only_a_known_project_that_is_not_closed_is_open() {
    let (open, mut closed) = (named("open"), named("closed"));
    closed.closed = true;
    let mut sessions = Sessions::default();
    sessions.add_project(open.clone());
    sessions.add_project(closed.clone());

    assert_eq!(sessions.open_project(&open.id), Some(&open));
    assert_eq!(sessions.open_project(&closed.id), None);
    assert_eq!(sessions.open_project(&ProjectId::new()), None);
}

#[test]
fn reopening_a_project_rescans_it_and_clears_closed() {
    let dir = project_dir(&["api"]);
    let mut project = discovered(&at(dir.path()));
    project.closed = true;
    let mut sessions = Sessions::default();
    sessions.add_project(project.clone());
    let listing = ProjectListing {
        root: project.root.clone(),
        entries: Vec::new(),
        children: Vec::new(),
    };
    assert!(!project.repositories.is_empty());

    assert!(sessions.reopen(&project.id, &listing));

    let reopened = sessions.project(&project.id).unwrap();
    assert!(!reopened.closed);
    assert!(reopened.repositories.is_empty());
    assert!(!sessions.reopen(&ProjectId::new(), &listing));
}

#[test]
fn the_sessions_of_a_project_without_some_keep_their_order_and_leave_out_other_projects() {
    let (project, other) = (a_project(), a_project());
    let (first, second, third) = (
        plain(&project, "first"),
        plain(&project, "second"),
        plain(&project, "third"),
    );
    let elsewhere = plain(&other, "elsewhere");
    let sessions = holding(&[
        first.clone(),
        elsewhere.clone(),
        second.clone(),
        third.clone(),
    ]);

    let kept = sessions.of_without(&project.id, std::slice::from_ref(&second.id));

    assert_eq!(kept, [first.clone(), third.clone()]);
    assert_eq!(
        sessions.of_without(&project.id, &[]),
        [first, second, third]
    );
}

#[test]
fn all_without_lists_the_sessions_of_every_project_but_those_left_out_in_their_order() {
    let (project, other) = (a_project(), a_project());
    let mut closed = a_project();
    closed.closed = true;
    let first = plain(&project, "first");
    let left_out = plain(&project, "left out");
    let elsewhere = plain(&other, "elsewhere");
    let mut archived = plain(&other, "archived");
    archived.archived = Some(Archived { at: 5 });
    let of_closed = plain(&closed, "of closed");
    let mut sessions = holding(&[
        first.clone(),
        elsewhere.clone(),
        left_out.clone(),
        archived.clone(),
        of_closed.clone(),
    ]);
    sessions.add_project(closed);

    let kept = sessions.all_without(std::slice::from_ref(&left_out.id));

    assert_eq!(kept, [first, elsewhere, archived, of_closed]);
}

#[test]
fn the_live_sessions_are_those_not_archived_in_their_order() {
    let project = a_project();
    let (first, mut archived, last) = (
        plain(&project, "first"),
        plain(&project, "archived"),
        plain(&project, "last"),
    );
    archived.archived = Some(Archived { at: 5 });
    let sessions = holding(&[first.clone(), archived, last.clone()]);

    assert_eq!(
        sessions.live().cloned().collect::<Vec<_>>(),
        [first.id, last.id]
    );
}

#[test]
fn deselecting_in_a_project_deselects_only_a_current_session_of_it() {
    let (project, other) = (a_project(), a_project());
    let (inside, outside) = (plain(&project, "inside"), plain(&other, "outside"));
    let mut sessions = holding(&[inside.clone(), outside.clone()]);

    assert_eq!(sessions.deselect_in(&project.id), Ok(()));
    assert_eq!(sessions.current(), None);

    sessions.select(Some(outside.id.clone()));
    assert_eq!(sessions.deselect_in(&project.id), Ok(()));
    assert_eq!(sessions.current(), Some(&outside.id));

    sessions.select(Some(inside.id.clone()));
    assert_eq!(sessions.deselect_in(&project.id), Ok(()));
    assert_eq!(sessions.current(), None);
}

#[test]
fn deselecting_with_an_unknown_current_session_fails_with_its_id_and_changes_nothing() {
    let project = a_project();
    let mut sessions = holding(&[plain(&project, "known")]);
    let unknown = SessionId::new();
    sessions.select(Some(unknown.clone()));

    assert_eq!(sessions.deselect_in(&project.id), Err(unknown.clone()));
    assert_eq!(sessions.current(), Some(&unknown));
}

#[test]
fn healing_marks_replaces_only_marks_that_differ() {
    let project = a_project();
    let (mut stale, mut fresh, unmarked) = (
        plain(&project, "stale"),
        plain(&project, "fresh"),
        plain(&project, "unmarked"),
    );
    stale.history = Some(HistoryMarks::default());
    let healed = HistoryMarks::of(&[answer()]);
    fresh.history = Some(healed.clone());
    let mut sessions = holding(&[stale.clone(), fresh.clone(), unmarked.clone()]);

    assert!(sessions.heal_marks(&stale.id, healed.clone()));
    assert_eq!(
        sessions.get(&stale.id).unwrap().history,
        Some(healed.clone())
    );
    assert!(!sessions.heal_marks(&fresh.id, healed.clone()));
    assert_eq!(
        sessions.get(&fresh.id).unwrap().history,
        Some(healed.clone())
    );
    assert!(sessions.heal_marks(&unmarked.id, healed.clone()));
    assert_eq!(
        sessions.get(&unmarked.id).unwrap().history,
        Some(healed.clone())
    );
    assert!(!sessions.heal_marks(&SessionId::new(), healed));
}

#[test]
fn a_record_that_changes_the_marks_changes_the_session() {
    let (mut sessions, shown, _) = shown_and_other();
    sessions.update(&shown, |session| {
        session.history = Some(HistoryMarks::default());
    });

    assert!(sessions.recorded(&shown, &answer()));
    assert_eq!(
        sessions.get(&shown).unwrap().history,
        Some(HistoryMarks::of(&[answer()]))
    );
    assert!(!sessions.recorded(&shown, &TranscriptRecord::Title("t".into())));
    assert!(!unread(&sessions, &shown));
}

#[test]
fn a_record_that_marks_a_session_unread_changes_it_without_marks() {
    let (mut sessions, _, other) = shown_and_other();

    assert!(sessions.recorded(&other, &answer()));
    assert!(unread(&sessions, &other));
    assert_eq!(sessions.get(&other).unwrap().history, None);
    assert!(!sessions.recorded(&other, &answer()));
}

#[test]
fn a_record_that_changes_the_marks_still_marks_the_session_unread() {
    let (mut sessions, _, other) = shown_and_other();
    sessions.update(&other, |session| {
        session.history = Some(HistoryMarks::default());
    });

    assert!(sessions.recorded(&other, &answer()));
    assert!(unread(&sessions, &other));
    assert_eq!(
        sessions.get(&other).unwrap().history,
        Some(HistoryMarks::of(&[answer()]))
    );
}

#[test]
fn a_record_for_an_unknown_session_changes_nothing() {
    let (mut sessions, _, _) = shown_and_other();

    assert!(!sessions.recorded(&SessionId::new(), &answer()));
}

#[test]
fn a_folder_resolved_to_the_sessions_own_is_not_recorded() {
    let project = a_project();
    let mut session = plain(&project, "own");
    let own = session.cwd.clone();
    let elsewhere = own.join("elsewhere");

    assert!(!resolve_into(&mut session, own.clone()));
    assert_eq!(session.resolved_cwd, None);
    assert!(resolve_into(&mut session, elsewhere.clone()));
    assert_eq!(session.resolved_cwd, Some(elsewhere.clone()));
    assert!(!resolve_into(&mut session, elsewhere));
    assert!(resolve_into(&mut session, own));
    assert_eq!(session.resolved_cwd, None);
}

#[test]
fn a_checked_out_session_remembers_only_the_first_branch_it_saw() {
    let project = a_project();
    let mut session = plain(&project, "checked out");

    assert!(remember_into(&mut session, "main".into()));
    assert_eq!(session.seen_branch.as_deref(), Some("main"));
    assert!(!remember_into(&mut session, "feature".into()));
    assert_eq!(session.seen_branch.as_deref(), Some("main"));
}

#[test]
fn a_session_that_works_elsewhere_remembers_no_branch() {
    let project = a_project();
    let mut session = plain(&project, "worktree");
    session.workspace = Workspace::NewBranch {
        branch: "feature".into(),
        base: "main".into(),
        fetched: false,
    };

    assert!(!remember_into(&mut session, "main".into()));
    assert_eq!(session.seen_branch, None);
}

#[test]
fn the_child_worktrees_are_those_of_the_children_that_work_in_one_in_list_order() {
    let project = a_project();
    let root = plain(&project, "root");
    let worktree = |title: &str, path: &str| {
        let mut child = child_of(&project, &root.id, title);
        child.workspace = Workspace::Worktree {
            branch: title.into(),
            base: "main".into(),
            fetched: false,
            path: at(path),
        };
        child
    };
    let first = worktree("first", "/wt/first");
    let checked_out = child_of(&project, &root.id, "checked out");
    let mut grandchild = worktree("grandchild", "/wt/grandchild");
    grandchild.role = Role::Child {
        parent: first.id.clone(),
    };
    let second = worktree("second", "/wt/second");
    let mut other = worktree("other", "/wt/other");
    other.role = Role::Plain;
    let sessions = holding(&[root.clone(), first, checked_out, grandchild, second, other]);

    assert_eq!(
        sessions.child_worktrees(&root.id),
        [&at("/wt/first"), &at("/wt/second")]
    );
    assert!(sessions.child_worktrees(&SessionId::new()).is_empty());
}

#[test]
fn a_session_is_live_when_it_exists_and_is_not_archived() {
    let project = a_project();
    let (live, mut archived) = (plain(&project, "live"), plain(&project, "archived"));
    archived.archived = Some(crate::archive::Archived { at: 5 });
    let sessions = holding(&[live.clone(), archived.clone()]);

    assert!(sessions.is_live(&live.id));
    assert!(!sessions.is_live(&archived.id));
    assert!(!sessions.is_live(&SessionId::new()));
}

#[test]
fn the_orchestrators_are_every_orchestrator_in_list_order_archived_or_not() {
    let (mine, other) = (a_project(), a_project());
    let mut first = plain(&mine, "first");
    first.role = Role::Orchestrator;
    let mut second = plain(&other, "second");
    second.role = Role::Orchestrator;
    second.archived = Some(crate::archive::Archived { at: 5 });
    let child = child_of(&mine, &first.id, "child");
    let sessions = holding(&[plain(&mine, "plain"), first.clone(), child, second.clone()]);

    let orchestrators: Vec<&SessionId> = sessions.orchestrators().collect();

    assert_eq!(orchestrators, [&first.id, &second.id]);
}

#[test]
fn the_open_project_of_a_session_is_its_project_while_that_exists_and_is_open() {
    let (open, mut closed) = (a_project(), a_project());
    closed.closed = true;
    let gone = a_project();
    let (in_open, in_closed, in_gone) = (
        plain(&open, "open"),
        plain(&closed, "closed"),
        plain(&gone, "gone"),
    );
    let mut sessions = holding(&[in_open.clone(), in_closed.clone(), in_gone.clone()]);
    sessions.add_project(open.clone());
    sessions.add_project(closed);

    assert_eq!(sessions.open_project_of(&in_open.id), Some(&open.id));
    assert_eq!(sessions.open_project_of(&in_closed.id), None);
    assert_eq!(sessions.open_project_of(&in_gone.id), None);
    assert_eq!(sessions.open_project_of(&SessionId::new()), None);
}

#[test]
fn only_the_selected_session_is_current() {
    let project = a_project();
    let (shown, other) = (plain(&project, "shown"), plain(&project, "other"));
    let mut sessions = holding(&[shown.clone(), other.clone()]);
    assert!(!sessions.is_current(&shown.id));

    sessions.select(Some(shown.id.clone()));

    assert!(sessions.is_current(&shown.id));
    assert!(!sessions.is_current(&other.id));
}

#[test]
fn the_pending_settings_are_listed_in_the_order_of_the_session_list() {
    let project = a_project();
    let settings = |backend: &str| crate::child_settings::ChildSettings {
        backend: crate::app::test_support::backend_id(backend),
        model: None,
        effort: None,
        review: crate::review::ReviewMode::None,
    };
    let (mut first, idle, mut last) = (
        plain(&project, "first"),
        plain(&project, "idle"),
        plain(&project, "last"),
    );
    first.pending_settings = Some(settings("a"));
    last.pending_settings = Some(settings("b"));
    let sessions = holding(&[first.clone(), idle, last.clone()]);

    assert_eq!(
        sessions.pending_settings(),
        [(first.id, settings("a")), (last.id, settings("b"))]
    );
}

#[test]
fn a_session_runs_on_the_machine_its_projects_root_is_on() {
    let (local, remote) = (a_project(), remote_project());
    let (here, there) = (plain(&local, "here"), plain(&remote, "there"));
    let mut sessions = holding(&[here.clone(), there.clone()]);
    sessions.load_projects(vec![local.clone(), remote.clone()]);
    let the_host = remote.root.machine();

    assert_eq!(sessions.machine_of(&local.id), &Machine::Local);
    assert_eq!(sessions.machine_of(&remote.id), the_host);
    assert_eq!(sessions.machine_of_session(&here.id), &Machine::Local);
    assert_eq!(sessions.machine_of_session(&there.id), the_host);

    sessions.update_project(&remote.id, |closed| closed.closed = true);
    assert_eq!(sessions.machine_of(&remote.id), the_host);
}

#[test]
fn an_unknown_project_or_session_counts_as_this_computers() {
    let sessions = Sessions::default();

    assert_eq!(sessions.machine_of(&ProjectId::new()), &Machine::Local);
    assert_eq!(
        sessions.machine_of_session(&SessionId::new()),
        &Machine::Local
    );
}
