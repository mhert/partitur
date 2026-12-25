#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use crate::app::test_support::{
    Family, Fixture, attached_session, family_on, fixture, fixture_with, project_dir, saved,
    select, send, settle_store,
};
use crate::backend::{AgentUpdate, ToolKind, ToolStatus};
use crate::ids::{ProjectId, SessionId, ToolCallId};
use crate::session::Scope;
use crate::testing::MemoryStore;
use crate::testing::at;

/// An open project with two attached sessions, `a` and `b`, and `a` selected.
fn two_sessions(
    mut fixture: Fixture,
) -> (tempfile::TempDir, Fixture, ProjectId, SessionId, SessionId) {
    let dir = project_dir(&["api"]);
    let project = fixture.open(&at(dir.path()));
    let a = attached_session(&mut fixture, &project, Scope::Project);
    let b = attached_session(&mut fixture, &project, Scope::Project);
    select(&mut fixture.app, &fixture.store, a.clone());
    (dir, fixture, project, a, b)
}

fn answer(text: &str) -> AgentUpdate {
    AgentUpdate::AgentText(text.into())
}

#[test]
fn an_answer_to_a_session_not_shown_marks_it_unread_and_saves_it() {
    let (_dir, mut fixture, project, a, b) = two_sessions(fixture());

    send(&mut fixture, &b, answer("done"));

    assert!(saved(&fixture.store, &project, &b).unread);
    assert!(!saved(&fixture.store, &project, &a).unread);
}

#[test]
fn an_answer_to_the_shown_session_leaves_it_read() {
    let (_dir, mut fixture, project, a, _b) = two_sessions(fixture());

    send(&mut fixture, &a, answer("done"));

    assert!(!saved(&fixture.store, &project, &a).unread);
}

#[test]
fn tool_calls_thoughts_and_notices_do_not_mark_a_session_unread() {
    let (_dir, mut fixture, project, _a, b) = two_sessions(fixture());

    send(&mut fixture, &b, AgentUpdate::AgentThought("hmm".into()));
    send(
        &mut fixture,
        &b,
        AgentUpdate::ToolCall {
            id: ToolCallId::new("t-1"),
            title: "Read main.rs".into(),
            kind: ToolKind::Read,
            status: ToolStatus::InProgress,
            content: Vec::new(),
            locations: Vec::new(),
            raw_input: None,
            call_result: None,
            widget: None,
        },
    );
    send(
        &mut fixture,
        &b,
        AgentUpdate::ToolCallUpdate {
            id: ToolCallId::new("t-1"),
            title: None,
            kind: None,
            status: Some(ToolStatus::Completed),
            content: None,
            raw_output: None,
            raw_input: None,
            call_result: None,
            widget: None,
        },
    );

    assert!(!saved(&fixture.store, &project, &b).unread);
}

#[test]
fn selecting_a_session_counts_it_read_and_saves_that() {
    let (_dir, mut fixture, project, _a, b) = two_sessions(fixture());
    send(&mut fixture, &b, answer("done"));

    select(&mut fixture.app, &fixture.store, b.clone());

    assert!(!saved(&fixture.store, &project, &b).unread);
    assert!(!fixture.app.session(&b).unwrap().unread);
}

#[test]
fn selecting_a_read_session_saves_nothing() {
    let (_dir, mut fixture, _project, a, _b) = two_sessions(fixture_with(MemoryStore::held()));
    fixture.store.release();
    settle_store(&mut fixture);

    fixture.app.select_session(a).unwrap();

    assert_eq!(fixture.store.held_commands(), 0);
}

#[test]
fn chunks_of_one_answer_save_the_session_list_once() {
    let (_dir, mut fixture, _project, _a, b) = two_sessions(fixture_with(MemoryStore::held()));
    fixture.store.release();
    settle_store(&mut fixture);

    send(&mut fixture, &b, answer("Hel"));
    send(&mut fixture, &b, answer("lo"));
    send(&mut fixture, &b, answer("!"));

    // Three appends and one save of the session list.
    assert_eq!(fixture.store.held_commands(), 4);
    fixture.store.release();
    settle_store(&mut fixture);
}

#[test]
fn an_answer_to_a_session_whose_transcript_is_not_loaded_marks_it_unread() {
    let (_dir, mut fixture, project, a, b) = two_sessions(fixture());
    fixture.app.unload(&b);

    send(&mut fixture, &b, answer("done"));

    assert!(fixture.app.transcript(&b).is_none());
    assert!(saved(&fixture.store, &project, &b).unread);
    assert!(!saved(&fixture.store, &project, &a).unread);
}

#[test]
fn a_childs_answer_marks_the_child_unread_while_its_orchestrator_is_shown() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family_on(MemoryStore::new());
    select(&mut fixture.app, &fixture.store, parent.clone());

    send(&mut fixture, &child, answer("done"));

    assert!(saved(&fixture.store, &project, &child).unread);
    assert!(!saved(&fixture.store, &project, &parent).unread);
}

#[test]
fn an_answer_saves_the_session_list_for_its_flag_when_the_history_marks_stay() {
    let (_dir, mut fixture, project, _a, b) = two_sessions(fixture());
    // The thought sets the history marks; the answer after it leaves them as they are.
    send(&mut fixture, &b, AgentUpdate::AgentThought("hmm".into()));
    assert!(!saved(&fixture.store, &project, &b).unread);

    send(&mut fixture, &b, answer("done"));

    assert!(saved(&fixture.store, &project, &b).unread);
}
