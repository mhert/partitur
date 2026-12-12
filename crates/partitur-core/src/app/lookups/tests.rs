use std::path::PathBuf;

use super::*;
use crate::files::FilesAnswer;

/// A query reading `path`.
fn read(path: &str) -> FilesQuery {
    FilesQuery::Read(PathBuf::from(path))
}

/// The answers of a read that found nothing.
fn nothing() -> FilesAnswers {
    vec![Ok(FilesAnswer::Read(None))]
}

#[test]
fn asking_draws_the_next_files_id_for_the_lookups() {
    let mut lookups = Lookups::default();
    let mut ids = Ids::new();

    let ask = lookups.ask(vec![read("/a"), read("/b")], &mut ids);

    assert_eq!(
        ask,
        FilesAsk {
            request: FilesRequestId(1),
            queries: vec![read("/a"), read("/b")],
        }
    );
    assert_eq!(ids.files_owner(ask.request), Some(FilesOwner::Lookups));
}

#[test]
fn answers_wait_in_arrival_order_until_taken() {
    let mut lookups = Lookups::default();
    let mut ids = Ids::new();
    let first = lookups.ask(vec![read("/a")], &mut ids).request;
    let second = lookups.ask(vec![read("/b")], &mut ids).request;

    lookups.answered(second, nothing());
    lookups.answered(first, vec![Ok(FilesAnswer::Read(Some("a".into())))]);

    assert_eq!(
        lookups.take(),
        [
            (second, nothing()),
            (first, vec![Ok(FilesAnswer::Read(Some("a".into())))]),
        ]
    );
    assert!(lookups.take().is_empty());
}

#[test]
fn an_answer_to_no_question_is_not_kept() {
    let mut lookups = Lookups::default();
    let mut ids = Ids::new();
    let asked = lookups.ask(vec![read("/a")], &mut ids).request;

    lookups.answered(FilesRequestId(99), nothing());
    lookups.answered(asked, nothing());
    lookups.answered(asked, nothing());

    assert_eq!(lookups.take(), [(asked, nothing())]);
}
