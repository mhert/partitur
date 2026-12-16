#![allow(clippy::unwrap_used, clippy::panic)]

use std::cell::Cell;

use super::*;
use crate::app::test_support::{backend_id, project_dir, stored_session};
use crate::backend::{PermissionKind, PermissionOption, ToolKind};
use crate::history_marks::HistoryMarks;
use crate::ids::{PermissionId, PermissionOptionId, QuestionId, ReviewId, ToolCallId};
use crate::review::{OpenReview, ReviewState};
use crate::testing::discovered;
use crate::workflow::{WorkflowEvent, apply};

/// A stored session titled "stored" with `status`, without marks.
fn stored(status: Status) -> Session {
    let dir = project_dir(&[]);
    let mut session = stored_session(&discovered(dir.path()), "stored", 1);
    session.status = status;
    session
}

/// The permission request `id` as its record.
fn asked(id: u64) -> TranscriptRecord {
    TranscriptRecord::PermissionRequested {
        id: PermissionId(id),
        tool_call_id: ToolCallId::new("t-1"),
        title: "Run tests".into(),
        kind: ToolKind::Execute,
        options: vec![PermissionOption {
            id: PermissionOptionId::new("allow"),
            name: "Allow".into(),
            kind: PermissionKind::AllowOnce,
        }],
        name: None,
        locations: Vec::new(),
        partitur_tool: false,
    }
}

/// The answer to the permission request `id` as its record.
fn answered(id: u64) -> TranscriptRecord {
    TranscriptRecord::PermissionAnswered {
        id: PermissionId(id),
        option: None,
    }
}

/// The marks of a history holding `records`.
fn marks(records: &[TranscriptRecord]) -> HistoryMarks {
    HistoryMarks::of(records)
}

/// The workflow view of a session at the open design gate.
fn at_gate() -> Option<crate::workflow::WorkflowStatus> {
    apply(
        None,
        &WorkflowEvent::from(crate::SuperpowersV7Event::RequestDesignApproval {
            path: "design.md".into(),
        }),
        100,
    )
}

/// A review state with an open review.
fn open_review() -> ReviewState {
    ReviewState {
        open: Some(OpenReview {
            id: ReviewId::new(),
            from: "base".into(),
            to: "c1".into(),
            summary: "up to c1".into(),
            requested_at: 10,
            rewritten: false,
        }),
        ..ReviewState::started("base".into())
    }
}

/// Records that fail the test when they are read.
fn unread() -> Result<Vec<TranscriptRecord>, &'static str> {
    panic!("the records were read")
}

/// The start of `session` with the default backend "claude", reading no records.
fn start_unread(session: &Session) -> AtLoad {
    start(session, &backend_id("claude"), unread).unwrap()
}

/// `records` as read once, counting the reads in `reads`.
fn counted(
    reads: &Cell<u32>,
    records: Vec<TranscriptRecord>,
) -> impl FnOnce() -> Result<Vec<TranscriptRecord>, &'static str> + '_ {
    move || {
        reads.set(reads.get() + 1);
        Ok(records)
    }
}

#[test]
fn the_notice_of_an_interrupted_turn_says_partitur_closed_before_it_ended() {
    assert_eq!(INTERRUPTED, "Partitur closed before this turn ended");
}

#[test]
fn a_session_without_a_backend_takes_the_default_and_is_changed() {
    let mut legacy = stored(Status::Idle);
    legacy.backend = BackendId::unset();

    let at_load = start_unread(&legacy);

    assert_eq!(at_load.backend, Some(backend_id("claude")));
    assert!(at_load.apply(&mut legacy));
    assert_eq!(legacy.backend, backend_id("claude"));
}

#[test]
fn a_session_with_a_backend_keeps_it_and_is_not_changed() {
    let mut named = stored(Status::Idle);
    named.backend = backend_id("codex");

    let at_load = start_unread(&named);

    assert_eq!(at_load.backend, None);
    assert!(!at_load.apply(&mut named));
    assert_eq!(named.backend, backend_id("codex"));
    assert_eq!(named.status, Status::Idle);
}

#[test]
fn an_interrupted_session_stays_interrupted_without_a_notice_or_a_read() {
    let mut interrupted = stored(Status::Interrupted);
    interrupted.workflow = at_gate();

    let at_load = start_unread(&interrupted);

    assert_eq!(at_load.status, Status::Interrupted);
    assert_eq!(at_load.notice(), None);
    assert!(!at_load.apply(&mut interrupted));
    assert_eq!(interrupted.status, Status::Interrupted);
}

#[test]
fn a_running_session_is_interrupted_with_the_notice_even_at_an_open_gate() {
    let mut running = stored(Status::Running);
    running.workflow = at_gate();

    let at_load = start_unread(&running);

    assert_eq!(at_load.status, Status::Interrupted);
    assert_eq!(
        at_load.notice(),
        Some(&TranscriptRecord::Notice(INTERRUPTED.into()))
    );
}

#[test]
fn the_notice_of_an_interrupted_turn_is_marked_and_changes_the_session() {
    let mut running = stored(Status::Running);
    running.history = Some(marks(&[]));

    assert!(start_unread(&running).apply(&mut running));

    assert_eq!(running.status, Status::Interrupted);
    let marks = running.history.unwrap();
    assert!(marks.has_entries);
    assert!(!marks.has_history);
}

#[test]
fn the_notice_changes_a_session_without_marks_too() {
    let mut running = stored(Status::Running);

    assert!(start_unread(&running).apply(&mut running));

    assert_eq!(running.history, None);
    assert_eq!(running.status, Status::Interrupted);
}

#[test]
fn a_session_that_waits_at_an_open_gate_with_a_question_or_with_an_open_review_starts_waiting() {
    let mut gate = stored(Status::Idle);
    gate.workflow = at_gate();
    let mut question = stored(Status::Done);
    question.question = Some(QuestionId::new());
    let mut review = stored(Status::Failed);
    review.review_state = Some(open_review());

    for mut waiting in [gate, question, review] {
        let at_load = start_unread(&waiting);
        assert_eq!(at_load.status, Status::WaitingForYou);
        assert_eq!(at_load.notice(), None);
        assert!(!at_load.apply(&mut waiting));
        assert_eq!(waiting.status, Status::WaitingForYou);
    }
}

#[test]
fn a_workflow_without_an_open_gate_or_a_review_state_without_an_open_review_does_not_wait() {
    let mut passed = stored(Status::Idle);
    let mut view = at_gate().unwrap();
    view.gate = None;
    passed.workflow = Some(view);
    let mut reviewed = stored(Status::Idle);
    reviewed.review_state = Some(ReviewState::started("base".into()));

    for session in [&passed, &reviewed] {
        assert!(!waits_at_load(session));
        assert_eq!(start_unread(session).status, Status::Idle);
    }
}

#[test]
fn every_other_session_starts_idle_unchanged() {
    for status in [Status::Idle, Status::Done, Status::Failed] {
        let mut session = stored(status);

        let at_load = start_unread(&session);

        assert_eq!(at_load.status, Status::Idle);
        assert_eq!(at_load.notice(), None);
        assert!(!at_load.apply(&mut session));
        assert_eq!(session.status, Status::Idle);
    }
}

#[test]
fn a_running_session_is_left_in_a_turn_without_a_read() {
    assert!(left_in_turn(&stored(Status::Running), unread).unwrap());
}

#[test]
fn a_session_neither_running_nor_waiting_is_not_left_in_a_turn_and_is_not_read() {
    for status in [
        Status::Idle,
        Status::Interrupted,
        Status::Done,
        Status::Failed,
    ] {
        assert!(!left_in_turn(&stored(status), unread).unwrap());
    }
}

#[test]
fn a_waiting_session_is_left_in_a_turn_by_its_marks_without_a_read() {
    let mut open = stored(Status::WaitingForYou);
    open.history = Some(marks(&[asked(1)]));
    let mut settled = stored(Status::WaitingForYou);
    settled.history = Some(marks(&[asked(1), answered(1)]));

    assert!(left_in_turn(&open, unread).unwrap());
    assert!(!left_in_turn(&settled, unread).unwrap());
}

#[test]
fn a_waiting_session_without_marks_is_left_in_a_turn_by_its_records_read_once() {
    let waiting = stored(Status::WaitingForYou);
    let reads = Cell::new(0);

    assert!(left_in_turn(&waiting, counted(&reads, vec![asked(1)])).unwrap());
    assert!(!left_in_turn(&waiting, counted(&reads, vec![asked(1), answered(1)])).unwrap());
    assert!(!left_in_turn(&waiting, counted(&reads, Vec::new())).unwrap());
    assert_eq!(reads.get(), 3);
}

#[test]
fn a_waiting_session_without_marks_fails_with_the_error_of_its_records() {
    let waiting = stored(Status::WaitingForYou);

    assert_eq!(left_in_turn(&waiting, || Err("corrupt")), Err("corrupt"));
    assert_eq!(
        start(&waiting, &backend_id("claude"), || Err("corrupt")),
        Err("corrupt")
    );
}

#[test]
fn a_waiting_session_left_in_a_turn_by_its_records_is_interrupted() {
    let mut waiting = stored(Status::WaitingForYou);
    waiting.question = Some(QuestionId::new());
    let reads = Cell::new(0);

    let at_load = start(
        &waiting,
        &backend_id("claude"),
        counted(&reads, vec![asked(1)]),
    )
    .unwrap();

    assert_eq!(at_load.status, Status::Interrupted);
    assert_eq!(
        at_load.notice(),
        Some(&TranscriptRecord::Notice(INTERRUPTED.into()))
    );
    assert_eq!(reads.get(), 1);
}
