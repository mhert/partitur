#![allow(clippy::unwrap_used)]

use std::path::PathBuf;

use super::*;
use crate::app::test_support::stored_session;
use crate::ids::{PermissionId, ProjectId, ProposalId, QuestionId, ReviewId};
use crate::project::Project;
use crate::review::ReviewState;
use crate::session::Fold;
use crate::workflow::{WorkflowEvent, apply};

/// Everything a session can wait for, one at a time.
#[derive(Clone, Copy, Debug)]
enum Hold {
    Permission,
    Proposal,
    Gate,
    Question,
    Review,
}

const HOLDS: [Hold; 5] = [
    Hold::Permission,
    Hold::Proposal,
    Hold::Gate,
    Hold::Question,
    Hold::Review,
];

/// The components a [`Standing`] reads, built with their own methods.
#[derive(Default)]
struct World {
    sessions: Sessions,
    permissions: Permissions,
    undecided: Undecided,
    turns: Turns,
}

impl World {
    /// The standing over this world.
    fn standing(&self) -> Standing<'_> {
        Standing::new(
            &self.sessions,
            &self.permissions,
            &self.undecided,
            &self.turns,
        )
    }

    /// Adds a plain session with `status` and returns its id.
    fn add(&mut self, status: Status) -> SessionId {
        let project = Project {
            id: ProjectId::new(),
            root: PathBuf::from("/work/shop"),
            name: "shop".into(),
            repositories: Vec::new(),
            instruction_files: Vec::new(),
            closed: false,
            fold: Fold::Open,
        };
        let mut session = stored_session(&project, "standing", 1);
        session.status = status;
        let id = session.id.clone();
        self.sessions.add(session);
        id
    }

    /// Makes `hold` of `session` wait.
    fn hold(&mut self, session: &SessionId, hold: Hold) {
        match hold {
            Hold::Permission => {
                self.permissions
                    .asked(session, PermissionId(1), Vec::new(), "Edit a.rs".into());
            }
            Hold::Proposal => self
                .undecided
                .proposed(session, ProposalId::new(), Vec::new()),
            Hold::Gate => self.change(session, |changed| {
                changed.workflow = apply(
                    None,
                    &WorkflowEvent::from(crate::SuperpowersV7Event::RequestDesignApproval {
                        path: "design.md".into(),
                    }),
                    100,
                );
            }),
            Hold::Question => self.change(session, |changed| {
                changed.question = Some(QuestionId::new());
            }),
            Hold::Review => self.change(session, |changed| {
                changed.review_state = Some(ReviewState {
                    open: Some(OpenReview {
                        id: ReviewId::new(),
                        from: "base".into(),
                        to: "c1".into(),
                        summary: "up to c1".into(),
                        requested_at: 10,
                        rewritten: false,
                    }),
                    ..ReviewState::started("base".into())
                });
            }),
        }
    }

    /// Applies `change` to `session` through the repository.
    fn change(&mut self, session: &SessionId, change: impl FnOnce(&mut Session)) {
        self.sessions.update(session, change).unwrap();
    }
}

/// The waits with only `hold` set.
fn only(hold: Hold) -> Waits {
    Waits {
        permission: matches!(hold, Hold::Permission),
        proposal: matches!(hold, Hold::Proposal),
        gate: matches!(hold, Hold::Gate),
        question: matches!(hold, Hold::Question),
        review: matches!(hold, Hold::Review),
    }
}

/// The waits with nothing set.
const NOTHING: Waits = Waits {
    permission: false,
    proposal: false,
    gate: false,
    question: false,
    review: false,
};

const STATUSES: [Status; 6] = [
    Status::Idle,
    Status::Running,
    Status::WaitingForYou,
    Status::Interrupted,
    Status::Done,
    Status::Failed,
];

#[test]
fn only_a_running_session_is_in_a_turn_without_a_permission_request() {
    for status in STATUSES {
        let mut world = World::default();
        let session = world.add(status);

        assert_eq!(
            world.standing().in_turn(&session).unwrap(),
            status == Status::Running,
            "{status:?}"
        );
    }
}

#[test]
fn a_permission_request_puts_a_session_waiting_for_you_in_a_turn_and_no_other_status() {
    for status in STATUSES {
        let mut world = World::default();
        let session = world.add(status);
        world.hold(&session, Hold::Permission);

        assert_eq!(
            world.standing().in_turn(&session).unwrap(),
            matches!(status, Status::Running | Status::WaitingForYou),
            "{status:?}"
        );
    }
}

#[test]
fn in_turn_and_turn_open_answer_unknown_session_for_an_unknown_one() {
    let world = World::default();
    let unknown = SessionId::new();

    assert!(matches!(
        world.standing().in_turn(&unknown),
        Err(AppError::UnknownSession(id)) if id == unknown
    ));
    assert!(matches!(
        world.standing().turn_open(&unknown),
        Err(AppError::UnknownSession(id)) if id == unknown
    ));
}

#[test]
fn a_turn_whose_request_outlasted_it_is_in_a_turn_but_not_open() {
    let mut world = World::default();
    let session = world.add(Status::WaitingForYou);
    world.hold(&session, Hold::Permission);
    assert!(world.standing().turn_open(&session).unwrap());

    world.permissions.outlast(&session, Status::Done);

    assert!(world.standing().in_turn(&session).unwrap());
    assert!(!world.standing().turn_open(&session).unwrap());
}

#[test]
fn a_session_not_in_a_turn_has_no_open_turn() {
    let mut world = World::default();
    let session = world.add(Status::Done);

    assert!(!world.standing().turn_open(&session).unwrap());
}

#[test]
fn a_session_holding_nothing_waits_for_nothing() {
    let mut world = World::default();
    let session = world.add(Status::WaitingForYou);

    assert_eq!(world.standing().waits(&session), NOTHING);
}

#[test]
fn each_hold_alone_sets_its_own_field_of_waits_only() {
    for hold in HOLDS {
        let mut world = World::default();
        let session = world.add(Status::WaitingForYou);
        world.hold(&session, hold);

        assert_eq!(world.standing().waits(&session), only(hold), "{hold:?}");
    }
}

#[test]
fn an_unknown_session_waits_for_nothing_even_with_a_request_and_a_proposal_held() {
    let mut world = World::default();
    let unknown = SessionId::new();
    world.hold(&unknown, Hold::Permission);
    world.hold(&unknown, Hold::Proposal);

    assert_eq!(world.standing().waits(&unknown), NOTHING);
}

#[test]
fn the_open_gate_question_and_review_are_read_from_the_session() {
    let mut world = World::default();
    let session = world.add(Status::WaitingForYou);
    let standing = world.standing();
    assert_eq!(standing.gate_open(&session), None);
    assert!(!standing.question_open(&session));
    assert_eq!(standing.review_open(&session), None);

    for hold in [Hold::Gate, Hold::Question, Hold::Review] {
        world.hold(&session, hold);
    }

    let standing = world.standing();
    let workflow = world
        .sessions
        .get(&session)
        .unwrap()
        .workflow
        .as_ref()
        .unwrap();
    let gate = workflow.gate.as_ref().unwrap();
    assert_eq!(
        standing.gate_open(&session),
        Some((workflow.module(), gate.kind.clone()))
    );
    assert!(standing.question_open(&session));
    assert_eq!(standing.review_open(&session).unwrap().to, "c1");
    let unknown = SessionId::new();
    assert_eq!(standing.gate_open(&unknown), None);
    assert!(!standing.question_open(&unknown));
    assert_eq!(standing.review_open(&unknown), None);
}

#[test]
fn a_finished_turn_waits_for_you_for_each_hold_but_a_permission_request() {
    for hold in HOLDS {
        let mut world = World::default();
        let session = world.add(Status::Done);
        world.hold(&session, hold);

        assert_eq!(
            world.standing().waits_for_you(&session).unwrap(),
            !matches!(hold, Hold::Permission),
            "{hold:?}"
        );
    }
}

#[test]
fn a_session_holding_nothing_does_not_wait_for_you() {
    let mut world = World::default();
    let session = world.add(Status::WaitingForYou);

    assert!(!world.standing().waits_for_you(&session).unwrap());
}

#[test]
fn waits_for_you_answers_unknown_session_for_an_unknown_one() {
    let world = World::default();
    let unknown = SessionId::new();

    assert!(matches!(
        world.standing().waits_for_you(&unknown),
        Err(AppError::UnknownSession(id)) if id == unknown
    ));
}

#[test]
fn a_session_waiting_for_you_with_only_a_review_open_awaits_the_review() {
    let mut world = World::default();
    let session = world.add(Status::WaitingForYou);
    world.hold(&session, Hold::Review);

    assert!(world.standing().awaits_review(&session));
}

#[test]
fn any_other_hold_besides_the_review_keeps_a_session_from_awaiting_the_review() {
    for hold in [Hold::Permission, Hold::Proposal, Hold::Gate, Hold::Question] {
        let mut world = World::default();
        let session = world.add(Status::WaitingForYou);
        world.hold(&session, Hold::Review);
        world.hold(&session, hold);

        assert!(!world.standing().awaits_review(&session), "{hold:?}");
    }
}

#[test]
fn a_session_not_waiting_for_you_does_not_await_its_review() {
    for status in STATUSES
        .into_iter()
        .filter(|status| *status != Status::WaitingForYou)
    {
        let mut world = World::default();
        let session = world.add(status);
        world.hold(&session, Hold::Review);

        assert!(!world.standing().awaits_review(&session), "{status:?}");
    }
}

#[test]
fn a_session_without_a_review_or_unknown_does_not_await_a_review() {
    let mut world = World::default();
    let session = world.add(Status::WaitingForYou);

    assert!(!world.standing().awaits_review(&session));
    assert!(!world.standing().awaits_review(&SessionId::new()));
}
