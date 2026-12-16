#![allow(clippy::unwrap_used, clippy::panic)]

use super::*;
use crate::backend::TitleProposal;
use crate::ids::RepositoryId;

/// A wake with `text`.
fn wake(text: &str) -> Generated {
    Generated::Wake(text.into())
}

/// `child`'s proposal of the title `proposed`.
fn proposal(child: &SessionId, proposed: &str) -> Generated {
    Generated::TitleProposal(TitleProposal {
        child: child.clone(),
        repository: RepositoryId::try_from("api").unwrap(),
        title: "untitled".into(),
        proposed: proposed.into(),
        by_user: false,
    })
}

/// The prompts deferred for `session`, oldest first.
fn deferred(turns: &Turns, session: &SessionId) -> Vec<Generated> {
    turns.deferred(session).cloned().collect()
}

#[test]
fn an_unknown_session_reads_as_empty_and_taking_makes_no_entry() {
    let mut turns = Turns::default();
    let session = SessionId::new();
    assert!(!turns.was_stopped(&session));
    assert!(turns.deferred(&session).next().is_none());
    assert!(turns.take_origin(&session).is_none());
    assert!(turns.next(&session).is_none());
    assert!(turns.take_applied(&session).is_none());
    assert!(!turns.holds(&session));
}

#[test]
fn take_origin_gives_the_latest_origin_once() {
    let mut turns = Turns::default();
    let session = SessionId::new();
    turns.started(&session, TurnOrigin::User);
    turns.started(&session, TurnOrigin::Agent);

    assert_eq!(turns.take_origin(&session), Some(TurnOrigin::Agent));
    assert_eq!(turns.take_origin(&session), None);
}

#[test]
fn was_stopped_holds_after_stopped_until_a_turn_ends_otherwise() {
    let mut turns = Turns::default();
    let (session, other) = (SessionId::new(), SessionId::new());
    turns.stopped(&session);
    assert!(turns.was_stopped(&session));
    assert!(!turns.was_stopped(&other));

    turns.ended_otherwise(&session);
    assert!(!turns.was_stopped(&session));
}

#[test]
fn ended_otherwise_makes_an_entry_that_is_not_stopped() {
    let mut turns = Turns::default();
    let session = SessionId::new();
    turns.ended_otherwise(&session);
    assert!(!turns.was_stopped(&session));
    assert!(turns.holds(&session));
}

#[test]
fn defer_appends_in_arrival_order() {
    let mut turns = Turns::default();
    let session = SessionId::new();
    turns.defer(&session, wake("first"));
    turns.defer(&session, wake("second"));

    assert_eq!(
        deferred(&turns, &session),
        vec![wake("first"), wake("second")]
    );
}

#[test]
fn deferred_is_empty_for_a_session_whose_entry_holds_no_prompt() {
    let mut turns = Turns::default();
    let session = SessionId::new();
    turns.started(&session, TurnOrigin::User);

    assert!(turns.holds(&session));
    assert_eq!(turns.deferred(&session).count(), 0);
}

#[test]
fn deferred_reads_the_prompts_of_its_own_session_only_in_arrival_order() {
    let mut turns = Turns::default();
    let (session, other) = (SessionId::new(), SessionId::new());
    turns.defer(&session, wake("first"));
    turns.defer(&other, wake("other"));
    turns.defer(&session, wake("second"));

    assert_eq!(
        turns.deferred(&session).collect::<Vec<_>>(),
        vec![&wake("first"), &wake("second")]
    );
}

#[test]
fn defer_replaces_the_prompt_it_supersedes_in_its_place() {
    let mut turns = Turns::default();
    let (session, child) = (SessionId::new(), SessionId::new());
    turns.defer(&session, proposal(&child, "old"));
    turns.defer(&session, wake("after"));
    turns.defer(&session, proposal(&child, "new"));

    assert_eq!(
        deferred(&turns, &session),
        vec![proposal(&child, "new"), wake("after")]
    );
}

#[test]
fn next_takes_the_oldest_and_after_the_last_none_is_deferred_but_the_entry_stays() {
    let mut turns = Turns::default();
    let session = SessionId::new();
    turns.defer(&session, wake("first"));
    turns.defer(&session, wake("second"));

    assert_eq!(turns.next(&session), Some(wake("first")));
    assert_eq!(turns.next(&session), Some(wake("second")));
    assert!(turns.deferred(&session).next().is_none());
    assert_eq!(turns.next(&session), None);
    assert!(turns.holds(&session));
}

#[test]
fn drop_deferred_drops_only_what_matches() {
    let mut turns = Turns::default();
    let session = SessionId::new();
    turns.defer(&session, wake("keep"));
    turns.defer(&session, wake("drop"));
    turns.defer(&session, wake("also kept"));

    turns.drop_deferred(&session, |generated| *generated == wake("drop"));

    assert_eq!(
        deferred(&turns, &session),
        vec![wake("keep"), wake("also kept")]
    );
}

#[test]
fn drop_deferred_does_nothing_for_an_unknown_session() {
    let mut turns = Turns::default();
    let session = SessionId::new();
    turns.drop_deferred(&session, |_| true);
    assert!(!turns.holds(&session));
}

#[test]
fn settings_applied_replaces_the_line_and_take_applied_gives_it_once() {
    let mut turns = Turns::default();
    let session = SessionId::new();
    turns.settings_applied(&session, "old".into());
    turns.settings_applied(&session, "new".into());

    assert_eq!(turns.take_applied(&session), Some("new".to_owned()));
    assert_eq!(turns.take_applied(&session), None);
}

#[test]
fn keep_applied_keeps_a_line_only_when_none_is_kept() {
    let mut turns = Turns::default();
    let (session, other) = (SessionId::new(), SessionId::new());
    turns.settings_applied(&session, "newer".into());
    turns.keep_applied(&session, "older".into());
    turns.keep_applied(&other, "kept".into());

    assert_eq!(turns.take_applied(&session), Some("newer".to_owned()));
    assert_eq!(turns.take_applied(&other), Some("kept".to_owned()));
}

#[test]
fn forget_of_an_unknown_session_changes_nothing_of_another() {
    let mut turns = Turns::default();
    let (known, unknown) = (SessionId::new(), SessionId::new());
    turns.started(&known, TurnOrigin::User);
    turns.stopped(&known);
    turns.defer(&known, wake("waits"));
    turns.settings_applied(&known, "line".into());

    turns.forget(&unknown);

    assert!(!turns.holds(&unknown));
    assert!(turns.holds(&known));
    assert!(turns.was_stopped(&known));
    assert_eq!(deferred(&turns, &known), vec![wake("waits")]);
    assert_eq!(turns.take_applied(&known), Some("line".to_owned()));
    assert_eq!(turns.take_origin(&known), Some(TurnOrigin::User));
}

#[test]
fn forget_leaves_nothing_of_the_session_and_all_of_another() {
    let mut turns = Turns::default();
    let (session, other) = (SessionId::new(), SessionId::new());
    for held in [&session, &other] {
        turns.started(held, TurnOrigin::User);
        turns.stopped(held);
        turns.defer(held, wake("waits"));
        turns.settings_applied(held, "line".into());
    }

    turns.forget(&session);

    assert!(!turns.holds(&session));
    assert!(!turns.was_stopped(&session));
    assert!(turns.deferred(&session).next().is_none());
    assert!(turns.take_applied(&session).is_none());
    assert!(turns.take_origin(&session).is_none());
    assert!(turns.holds(&other));
    assert!(turns.was_stopped(&other));
    assert_eq!(deferred(&turns, &other), vec![wake("waits")]);
    assert_eq!(turns.take_applied(&other), Some("line".to_owned()));
    assert_eq!(turns.take_origin(&other), Some(TurnOrigin::User));
}

/// The ends of a turn other than a cancel.
fn other_ends() -> Vec<ChildOutcome> {
    vec![
        ChildOutcome::Ended(StopReason::EndTurn),
        ChildOutcome::Ended(StopReason::MaxTokens),
        ChildOutcome::Ended(StopReason::MaxTurnRequests),
        ChildOutcome::Ended(StopReason::Refusal),
        ChildOutcome::Failed("boom".into()),
    ]
}

#[test]
fn a_cancelled_turn_cancels_its_requests_with_the_agent() {
    assert_eq!(
        requests_at_end(&ChildOutcome::Ended(StopReason::Cancelled)),
        RequestsAtEnd::CancelWithAgent
    );
}

#[test]
fn a_failed_turn_lapses_its_requests() {
    assert_eq!(
        requests_at_end(&ChildOutcome::Failed("boom".into())),
        RequestsAtEnd::Lapse
    );
}

#[test]
fn a_turn_that_ended_for_any_other_reason_keeps_its_requests() {
    for stop in [
        StopReason::EndTurn,
        StopReason::MaxTokens,
        StopReason::MaxTurnRequests,
        StopReason::Refusal,
    ] {
        assert_eq!(
            requests_at_end(&ChildOutcome::Ended(stop)),
            RequestsAtEnd::Keep
        );
    }
}

#[test]
fn a_turn_the_agent_starts_runs_unless_a_request_waits() {
    assert_eq!(started_status(false), Status::Running);
    assert_eq!(started_status(true), Status::WaitingForYou);
}

#[test]
fn a_turn_that_ends_with_a_request_waiting_shows_waiting_and_outlasts_with_its_status() {
    for status in [Status::Done, Status::Failed, Status::WaitingForYou] {
        let end = turn_end(status, &ChildOutcome::Ended(StopReason::EndTurn), true);

        assert_eq!(end.shown, Status::WaitingForYou, "{status:?}");
        assert_eq!(end.outlast, Some(status), "{status:?}");
        assert!(!end.drain, "{status:?}");
    }
}

#[test]
fn a_turn_that_ends_with_no_request_waiting_shows_its_status_and_outlasts_nothing() {
    for status in [Status::Done, Status::Failed, Status::WaitingForYou] {
        let end = turn_end(status, &ChildOutcome::Ended(StopReason::EndTurn), false);

        assert_eq!(end.shown, status, "{status:?}");
        assert_eq!(end.outlast, None, "{status:?}");
    }
}

#[test]
fn only_a_cancelled_end_counts_as_stopped() {
    for waiting in [false, true] {
        let cancelled = ChildOutcome::Ended(StopReason::Cancelled);
        assert!(turn_end(Status::Done, &cancelled, waiting).stopped);
        for outcome in other_ends() {
            assert!(
                !turn_end(Status::Done, &outcome, waiting).stopped,
                "{outcome:?}"
            );
        }
    }
}

#[test]
fn the_queue_moves_on_only_when_no_request_waits_and_the_turn_was_not_stopped() {
    let cancelled = ChildOutcome::Ended(StopReason::Cancelled);
    for outcome in other_ends() {
        assert!(turn_end(Status::Done, &outcome, false).drain, "{outcome:?}");
        assert!(!turn_end(Status::Done, &outcome, true).drain, "{outcome:?}");
    }
    assert!(!turn_end(Status::Done, &cancelled, false).drain);
    assert!(!turn_end(Status::Done, &cancelled, true).drain);
}

#[test]
fn a_cancelled_end_with_a_request_waiting_still_shows_waiting_and_outlasts() {
    let end = turn_end(
        Status::Done,
        &ChildOutcome::Ended(StopReason::Cancelled),
        true,
    );

    assert_eq!(
        end,
        TurnEnd {
            shown: Status::WaitingForYou,
            outlast: Some(Status::Done),
            stopped: true,
            drain: false,
        }
    );
}

#[test]
fn the_origin_of_an_ended_turn_is_who_started_it_and_the_user_when_nobody_was_recorded() {
    let mut turns = Turns::default();
    let session = SessionId::new();
    turns.started(&session, TurnOrigin::Agent);

    assert_eq!(turns.take_ended_origin(&session), TurnOrigin::Agent);
    assert_eq!(turns.take_ended_origin(&session), TurnOrigin::User);
    assert_eq!(turns.take_ended_origin(&SessionId::new()), TurnOrigin::User);
    assert!(!turns.holds(&SessionId::new()));
}

#[test]
fn a_wait_reported_later_names_a_turn_the_orchestrator_started_that_ended_normally() {
    assert_eq!(WAIT_OUTCOME, ChildOutcome::Ended(StopReason::EndTurn));
    assert_eq!(WAIT_ORIGIN, TurnOrigin::Orchestrator);
}

#[test]
fn a_generated_turn_counts_as_started_by_the_orchestrator() {
    assert_eq!(GENERATED_ORIGIN, TurnOrigin::Orchestrator);
}

#[test]
fn a_turn_its_agent_ended_leaves_the_session_done_and_reports_the_reason() {
    for reason in [StopReason::EndTurn, StopReason::Cancelled] {
        assert_eq!(
            ended_as(&TranscriptRecord::TurnEnded(reason)),
            Some((Status::Done, ChildOutcome::Ended(reason)))
        );
    }
}

#[test]
fn a_turn_that_failed_leaves_the_session_failed_and_reports_the_error() {
    assert_eq!(
        ended_as(&TranscriptRecord::Failed("crashed".into())),
        Some((Status::Failed, ChildOutcome::Failed("crashed".into())))
    );
}

#[test]
fn a_record_that_ends_no_turn_leaves_nothing() {
    assert_eq!(ended_as(&TranscriptRecord::TurnStarted), None);
    assert_eq!(ended_as(&TranscriptRecord::AgentText("hi".into())), None);
}

#[test]
fn a_stop_before_the_prompts_went_out_leaves_the_session_idle_cancelled_and_drains_nothing() {
    assert_eq!(
        UNSENT_STOP,
        EndWithoutAgent {
            status: Status::Idle,
            outcome: ChildOutcome::Ended(StopReason::Cancelled),
            drain: false,
        }
    );
}

#[test]
fn a_wake_that_went_out_sends_no_deferred_prompt_and_asks_for_no_turn() {
    assert!(!sends_deferred_after_wake(true, || panic!("asked")).unwrap());
}

#[test]
fn a_deferred_wake_sends_the_oldest_deferred_prompt_unless_the_session_is_in_a_turn() {
    assert!(sends_deferred_after_wake(false, || Ok(false)).unwrap());
    assert!(!sends_deferred_after_wake(false, || Ok(true)).unwrap());
}

#[test]
fn a_deferred_wake_of_a_session_whose_turn_cannot_be_told_fails() {
    let gone = SessionId::new();

    let sends = sends_deferred_after_wake(false, || {
        Err(crate::app::AppError::UnknownSession(gone.clone()))
    });

    assert!(matches!(sends, Err(crate::app::AppError::UnknownSession(id)) if id == gone));
}

#[test]
fn a_turn_cut_short_by_a_closed_connection_fails_and_sends_the_next_deferred_prompt() {
    assert_eq!(
        failed_turn(TurnFailure::ConnectionClosed, "closed".into()),
        EndWithoutAgent {
            status: Status::Failed,
            outcome: ChildOutcome::Failed("closed".into()),
            drain: true,
        }
    );
}

#[test]
fn a_turn_whose_backend_session_could_not_be_created_fails_and_keeps_the_deferred_prompts() {
    assert_eq!(
        failed_turn(TurnFailure::NotCreated, "no agent".into()),
        EndWithoutAgent {
            status: Status::Failed,
            outcome: ChildOutcome::Failed("no agent".into()),
            drain: false,
        }
    );
}
