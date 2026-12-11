#![allow(
    clippy::disallowed_methods,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::PathBuf;

use crate::app::test_support::fixture;
use crate::files::{FilesAnswer, FilesEvent, FilesQuery, FilesRequestId};

#[test]
fn a_question_of_the_caller_goes_to_the_port_and_its_answer_waits_to_be_taken() {
    let mut fixture = fixture();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("plan.md"), "# Plan\n").unwrap();

    let request = fixture.app.ask_files(vec![
        FilesQuery::Read(dir.path().join("plan.md")),
        FilesQuery::Read(dir.path().join("none.md")),
    ]);
    assert!(fixture.app.take_files_answers().is_empty());

    for event in fixture.files.answer() {
        assert!(matches!(fixture.app.apply_files_event(event), Ok(None)));
    }

    assert_eq!(
        fixture.app.take_files_answers(),
        [(
            request,
            vec![
                Ok(FilesAnswer::Read(Some("# Plan\n".into()))),
                Ok(FilesAnswer::Read(None))
            ]
        )]
    );
    assert!(fixture.app.take_files_answers().is_empty());
}

#[test]
fn answers_are_taken_in_the_order_they_arrived() {
    let mut fixture = fixture();
    let first = fixture
        .app
        .ask_files(vec![FilesQuery::Resolve(vec![PathBuf::from("/a")])]);
    let second = fixture
        .app
        .ask_files(vec![FilesQuery::Resolve(vec![PathBuf::from("/b")])]);
    assert_ne!(first, second);

    let mut events = fixture.files.answer();
    events.reverse();
    for event in events {
        fixture.app.apply_files_event(event).unwrap();
    }

    let taken: Vec<FilesRequestId> = fixture
        .app
        .take_files_answers()
        .into_iter()
        .map(|(request, _)| request)
        .collect();
    assert_eq!(taken, [second, first]);
}

#[test]
fn an_answer_nobody_asked_for_is_not_kept() {
    let mut fixture = fixture();

    let applied = fixture.app.apply_files_event(FilesEvent::Answered {
        request: FilesRequestId(99),
        answers: vec![Ok(FilesAnswer::Read(None))],
    });

    assert!(matches!(applied, Ok(None)));
    assert!(fixture.app.take_files_answers().is_empty());
}
