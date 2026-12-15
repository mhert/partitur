#![allow(clippy::unwrap_used)]

use super::*;
use crate::files::{FilesAnswer, FilesQuery};
use crate::instructions::InstructionScope;

/// The root `AGENTS.md` of `/work`, read for the instructions.
fn reads() -> Vec<(PathBuf, Wanted)> {
    vec![(
        PathBuf::from("/work/AGENTS.md"),
        Wanted::Instructions(InstructionScope::Global),
    )]
}

/// The answers to [`reads`] finding `text`.
fn answers(text: &str) -> FilesAnswers {
    vec![Ok(FilesAnswer::Read(Some(text.into())))]
}

/// The context [`reads`] make with the answers finding `text`.
fn context(text: &str) -> SessionContext {
    context_from(reads(), answers(text))
}

#[test]
fn a_read_draws_one_files_id_and_asks_for_its_files() {
    let mut contexts = Contexts::default();
    let mut ids = Ids::new();
    let session = SessionId::new();

    let ask = contexts.read(&session, reads(), &mut ids);

    assert_eq!(ask.request, FilesRequestId(1));
    assert_eq!(
        ask.queries,
        [FilesQuery::Read(PathBuf::from("/work/AGENTS.md"))]
    );
    assert_eq!(ids.files_owner(ask.request), Some(FilesOwner::Context));
    assert!(contexts.reading(&session));
}

#[test]
fn a_second_read_supersedes_the_first() {
    let mut contexts = Contexts::default();
    let mut ids = Ids::new();
    let session = SessionId::new();
    let first = contexts.read(&session, reads(), &mut ids);
    let second = contexts.read(&session, reads(), &mut ids);

    assert_eq!(
        contexts.answered(first.request, answers("old")),
        Err(answers("old"))
    );
    assert!(contexts.reading(&session));
    assert_eq!(contexts.of(&session), None);

    assert_eq!(
        contexts.answered(second.request, answers("new")),
        Ok(session.clone())
    );
    assert_eq!(contexts.of(&session), Some(&context("new")));
}

#[test]
fn an_answer_keeps_the_context_ends_the_read_and_names_the_session() {
    let mut contexts = Contexts::default();
    let mut ids = Ids::new();
    let session = SessionId::new();
    let ask = contexts.read(&session, reads(), &mut ids);

    let answered = contexts.answered(ask.request, answers("rules"));

    assert_eq!(answered, Ok(session.clone()));
    assert!(!contexts.reading(&session));
    assert_eq!(contexts.of(&session), Some(&context("rules")));
}

#[test]
fn a_foreign_answer_is_handed_back_and_changes_nothing() {
    let mut contexts = Contexts::default();
    let mut ids = Ids::new();
    let session = SessionId::new();
    let ask = contexts.read(&session, reads(), &mut ids);

    let handed = contexts.answered(FilesRequestId(ask.request.0 + 1), answers("rules"));

    assert_eq!(handed, Err(answers("rules")));
    assert!(contexts.reading(&session));
    assert_eq!(contexts.of(&session), None);
    assert_eq!(
        contexts.answered(ask.request, answers("rules")),
        Ok(session)
    );
}

#[test]
fn a_context_is_awaited_until_one_arrived_and_no_read_is_on_its_way() {
    let mut contexts = Contexts::default();
    let mut ids = Ids::new();
    let session = SessionId::new();
    assert!(contexts.awaited(&session));

    let first = contexts.read(&session, reads(), &mut ids);
    assert!(contexts.awaited(&session));

    contexts.answered(first.request, answers("rules")).unwrap();
    assert!(!contexts.awaited(&session));

    let second = contexts.read(&session, reads(), &mut ids);
    assert!(contexts.awaited(&session));

    contexts.answered(second.request, answers("rules")).unwrap();
    assert!(!contexts.awaited(&session));
}

#[test]
fn the_latest_context_that_arrived_is_given() {
    let mut contexts = Contexts::default();
    let mut ids = Ids::new();
    let session = SessionId::new();
    let first = contexts.read(&session, reads(), &mut ids);
    contexts.answered(first.request, answers("old")).unwrap();
    let second = contexts.read(&session, reads(), &mut ids);

    assert_eq!(contexts.of(&session), Some(&context("old")));

    contexts.answered(second.request, answers("new")).unwrap();

    assert_eq!(contexts.of(&session), Some(&context("new")));
    assert_eq!(contexts.of(&SessionId::new()), None);
}

#[test]
fn forgetting_a_session_leaves_nothing_and_hands_its_late_answer_back() {
    let mut contexts = Contexts::default();
    let mut ids = Ids::new();
    let session = SessionId::new();
    let first = contexts.read(&session, reads(), &mut ids);
    contexts.answered(first.request, answers("rules")).unwrap();
    let second = contexts.read(&session, reads(), &mut ids);
    assert!(contexts.holds(&session));

    contexts.forget(&session);

    assert!(!contexts.holds(&session));
    assert!(!contexts.reading(&session));
    assert_eq!(contexts.of(&session), None);
    assert!(contexts.awaited(&session));
    assert_eq!(
        contexts.answered(second.request, answers("late")),
        Err(answers("late"))
    );
    assert!(!contexts.holds(&session));
}

#[test]
fn a_session_is_held_by_a_read_on_its_way_or_by_an_arrived_context() {
    let mut contexts = Contexts::default();
    let mut ids = Ids::new();
    let session = SessionId::new();
    assert!(!contexts.holds(&session));

    let ask = contexts.read(&session, reads(), &mut ids);
    assert!(contexts.holds(&session));

    contexts.answered(ask.request, answers("text")).unwrap();
    assert!(!contexts.reading(&session));
    assert!(contexts.holds(&session));
}
