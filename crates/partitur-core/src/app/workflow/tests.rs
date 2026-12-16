#![allow(clippy::unwrap_used)]

use super::*;
use crate::SuperpowersV7Event;
use crate::app::test_support::{project_at, stored_session};
use crate::ids::SessionId;
use crate::workflow::{WorkflowEvent, apply};

fn design_gate() -> WorkflowEvent {
    WorkflowEvent::from(SuperpowersV7Event::RequestDesignApproval {
        path: "design.md".into(),
    })
}

#[test]
fn updates_without_a_workflow_record_rebuild_no_view() {
    assert_eq!(rebuilt(&[]), None);
    assert_eq!(
        rebuilt(&[
            TranscriptRecord::UserText("hello".into()),
            TranscriptRecord::AgentText("hi".into()),
        ]),
        None
    );
}

#[test]
fn the_workflow_records_among_other_updates_are_folded_in_order_with_their_times() {
    let brainstorming = WorkflowEvent::from(SuperpowersV7Event::StartBrainstorming);
    let updates = [
        TranscriptRecord::UserText("design it".into()),
        TranscriptRecord::Workflow {
            at: 10,
            event: brainstorming.clone(),
        },
        TranscriptRecord::AgentText("writing".into()),
        TranscriptRecord::Workflow {
            at: 20,
            event: design_gate(),
        },
    ];

    let view = rebuilt(&updates).unwrap();

    let expected = apply(apply(None, &brainstorming, 10), &design_gate(), 20).unwrap();
    assert_eq!(view, expected);
    assert_eq!(view.applied, 2);
    assert_eq!(view.updated_at, 20);
    assert_eq!(view.gate.map(|gate| gate.since), Some(20));
}

#[test]
fn a_close_by_the_user_supersedes_the_proposals() {
    for by in [GateCloser::Prompt, GateCloser::Approve] {
        for review in [None, Some(ReviewDecision::Changes)] {
            let user = Closing {
                by,
                decider: Decider::User,
                review,
            };
            assert!(user.supersedes(), "{user:?}");
        }
    }
}

#[test]
fn an_orchestrators_close_answers_the_gate_and_leaves_the_review_open() {
    for by in [GateCloser::Prompt, GateCloser::Approve] {
        assert_eq!(
            Closing::by_orchestrator(by),
            Closing {
                by,
                decider: Decider::Orchestrator,
                review: None,
            }
        );
    }
}

#[test]
fn a_close_by_an_orchestrator_supersedes_nothing() {
    let orchestrator = Closing {
        by: GateCloser::Prompt,
        decider: Decider::Orchestrator,
        review: Some(ReviewDecision::Superseded),
    };

    assert!(!orchestrator.supersedes());
}

/// A transcript that holds the workflow records `events`, recorded at 10, 20, ...
fn transcript_of(events: &[WorkflowEvent]) -> Transcript {
    Transcript::from_updates(&workflow_records(events))
}

/// The workflow records of `events`, recorded at 10, 20, ...
fn workflow_records(events: &[WorkflowEvent]) -> Vec<TranscriptRecord> {
    (10..)
        .step_by(10)
        .zip(events)
        .map(|(at, event)| TranscriptRecord::Workflow {
            at,
            event: event.clone(),
        })
        .collect()
}

/// The superpowers report `event`, as an agent makes it.
fn report(event: SuperpowersV7Event) -> ModuleEvent {
    ModuleEvent::SuperpowersV7(event)
}

#[test]
fn a_view_that_applied_as_many_events_as_the_transcript_holds_is_not_stale() {
    let events = [
        WorkflowEvent::from(SuperpowersV7Event::StartBrainstorming),
        design_gate(),
    ];
    let view = rebuilt(&workflow_records(&events)).unwrap();

    assert!(!is_stale(Some(&view), &transcript_of(&events)));
    assert!(!is_stale(None, &transcript_of(&[])));
}

#[test]
fn a_view_behind_or_ahead_of_its_transcript_is_stale_and_no_view_counts_none_applied() {
    let events = [
        WorkflowEvent::from(SuperpowersV7Event::StartBrainstorming),
        design_gate(),
    ];
    let one = rebuilt(&workflow_records(&events[..1])).unwrap();
    let two = rebuilt(&workflow_records(&events)).unwrap();

    assert!(is_stale(Some(&one), &transcript_of(&events)));
    assert!(is_stale(Some(&two), &transcript_of(&events[..1])));
    assert!(is_stale(Some(&one), &transcript_of(&[])));
    assert!(is_stale(None, &transcript_of(&events[..1])));
}

#[test]
fn a_refresh_asks_whether_the_session_waited_only_for_the_gate_with_the_rebuilt_gate() {
    let open = workflow_records(&[design_gate()]);
    let none = workflow_records(&[WorkflowEvent::from(SuperpowersV7Event::StartBrainstorming)]);

    for (updates, has_gate) in [(&open, true), (&none, false), (&Vec::new(), false)] {
        let mut asked = None;
        let refresh = Refresh::of(updates, |rebuilt_has_gate| {
            asked = Some(rebuilt_has_gate);
            Ok(false)
        })
        .unwrap();

        assert_eq!(asked, Some(has_gate), "{updates:?}");
        assert_eq!(refresh.view, rebuilt(updates));
        assert_eq!(refresh.status, None);
    }
}

#[test]
fn a_session_that_waited_only_for_the_gate_becomes_idle() {
    let updates = workflow_records(&[WorkflowEvent::from(SuperpowersV7Event::StartBrainstorming)]);

    let refresh = Refresh::of(&updates, |_| Ok(true)).unwrap();

    assert_eq!(refresh.view, rebuilt(&updates));
    assert_eq!(refresh.status, Some(Status::Idle));
}

#[test]
fn a_refresh_fails_with_the_error_of_the_question_it_asks() {
    let unknown = SessionId::new();

    let refused = Refresh::of(&[], |_| Err(AppError::UnknownSession(unknown.clone())));

    assert!(matches!(refused, Err(AppError::UnknownSession(id)) if id == unknown));
}

#[test]
fn a_refresh_writes_the_view_and_the_status_and_leaves_the_last_activity() {
    let project = project_at("/work/shop", "shop");
    let updates = workflow_records(&[design_gate()]);
    let mut session = stored_session(&project, "stale", 1);
    session.status = Status::WaitingForYou;
    session.last_activity = 424_242;

    Refresh::of(&updates, |_| Ok(true))
        .unwrap()
        .apply(&mut session);

    assert_eq!(session.workflow, rebuilt(&updates));
    assert_eq!(session.status, Status::Idle);
    assert_eq!(session.last_activity, 424_242);

    let kept = workflow_records(&[]);
    session.status = Status::WaitingForYou;
    Refresh::of(&kept, |_| Ok(false))
        .unwrap()
        .apply(&mut session);

    assert_eq!(session.workflow, None);
    assert_eq!(session.status, Status::WaitingForYou);
    assert_eq!(session.last_activity, 424_242);
}

#[test]
fn a_task_a_child_finishes_is_what_reaches_its_orchestrator() {
    let finished = SuperpowersV7Event::FinishTask {
        n: 3,
        note: Some("done".into()),
    };

    assert_eq!(
        orchestrator_record(report(finished.clone())),
        Some(WorkflowEvent::from(finished))
    );
}

#[test]
fn no_other_report_of_a_child_reaches_its_orchestrator() {
    for event in [
        SuperpowersV7Event::StartBrainstorming,
        SuperpowersV7Event::ReachCheckpoint { after_task: 3 },
        SuperpowersV7Event::StartRefactoring { n: 3, note: None },
    ] {
        assert_eq!(
            orchestrator_record(report(event.clone())),
            None,
            "{event:?}"
        );
    }
}

#[test]
fn the_users_close_with_a_decision_closes_by_the_user() {
    for by in [GateCloser::Prompt, GateCloser::Approve] {
        for review in [
            ReviewDecision::Superseded,
            ReviewDecision::Changes,
            ReviewDecision::Approved,
        ] {
            assert_eq!(
                Closing::by_user(by, review),
                Closing {
                    by,
                    decider: Decider::User,
                    review: Some(review),
                }
            );
        }
    }
}

#[test]
fn the_users_answer_closes_an_open_review_as_superseded_whatever_it_closes_the_gate_by() {
    for by in [GateCloser::Prompt, GateCloser::Approve] {
        assert_eq!(
            Closing::answer(by),
            Closing {
                by,
                decider: Decider::User,
                review: Some(ReviewDecision::Superseded),
            }
        );
    }
}
