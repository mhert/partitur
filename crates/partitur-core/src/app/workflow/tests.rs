#![allow(clippy::unwrap_used)]

use super::*;
use crate::SuperpowersV7Event;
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
fn a_close_by_an_orchestrator_supersedes_nothing() {
    let orchestrator = Closing {
        by: GateCloser::Prompt,
        decider: Decider::Orchestrator,
        review: Some(ReviewDecision::Superseded),
    };

    assert!(!orchestrator.supersedes());
}
