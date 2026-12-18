#![allow(clippy::unwrap_used)]

use std::path::PathBuf;

use super::*;
use crate::app::generated::Generated;
use crate::app::test_support::stored_session;
use crate::archive::Archived;
use crate::backend::{ChildOutcome, StopReason, TurnOrigin};
use crate::ids::{PermissionId, ProjectId, ProposalId, QuestionId, RepositoryId, ReviewId};
use crate::project::Project;
use crate::question::Question;
use crate::record::TranscriptRecord;
use crate::review::ReviewState;
use crate::session::{Fold, Role, Scope};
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
        self.sessions.add_project(project);
        self.sessions.add(session);
        id
    }

    /// Adds an orchestrator that is idle and a child of it in `api` that waits for you at a
    /// gate, a wait its orchestrator heard of; returns the orchestrator and the child.
    fn family(&mut self) -> (SessionId, SessionId) {
        let parent = self.add(Status::Idle);
        self.change(&parent, |orchestrator| {
            orchestrator.role = Role::Orchestrator;
        });
        let child = self.add(Status::WaitingForYou);
        self.change(&child, |spawned| {
            spawned.role = Role::Child {
                parent: parent.clone(),
            };
            spawned.scope = Scope::Repository(RepositoryId::try_from("api").unwrap());
        });
        self.hold(&child, Hold::Gate);
        self.mark_reported(&child);
        (parent, child)
    }

    /// Marks the wait `session` waits for now as the one its orchestrator heard of.
    fn mark_reported(&mut self, session: &SessionId) {
        let mark = self.standing().wait_mark(session);
        self.change(session, |reported| reported.wait_reported = mark);
    }

    /// Queues for `parent` the `child waits` prompt of `child`.
    fn queue_wait(&mut self, parent: &SessionId, child: &SessionId) {
        self.turns.defer(parent, child_result(child, true));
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

/// A result of `child`'s turn, a `child waits` when `waits` is set.
fn child_result(child: &SessionId, waits: bool) -> Generated {
    Generated::ChildResult {
        child: child.clone(),
        repository: RepositoryId::try_from("api").unwrap(),
        title: "standing".into(),
        origin: TurnOrigin::Orchestrator,
        outcome: ChildOutcome::Ended(StopReason::EndTurn),
        text: "done".into(),
        state: ChildState {
            step: None,
            waits: waits.then(|| ChildWait::Gate {
                word: "checkpoint".into(),
            }),
        },
        settings: None,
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

const STATUSES: [Status; 5] = [
    Status::Idle,
    Status::Running,
    Status::WaitingForYou,
    Status::Interrupted,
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

    world.permissions.outlast(&session, Status::Idle);

    assert!(world.standing().in_turn(&session).unwrap());
    assert!(!world.standing().turn_open(&session).unwrap());
}

#[test]
fn a_session_not_in_a_turn_has_no_open_turn() {
    let mut world = World::default();
    let session = world.add(Status::Idle);

    assert!(!world.standing().turn_open(&session).unwrap());
}

#[test]
fn a_session_holding_nothing_waits_for_nothing() {
    let mut world = World::default();
    let session = world.add(Status::WaitingForYou);

    assert_eq!(world.standing().waits(&session), Waits::default());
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

    assert_eq!(world.standing().waits(&unknown), Waits::default());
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
fn the_question_of_a_session_is_its_open_one_and_none_without_one_or_unknown() {
    let mut world = World::default();
    let session = world.add(Status::WaitingForYou);
    assert_eq!(world.standing().question_of(&session), None);

    world.hold(&session, Hold::Question);

    let open = world.sessions.get(&session).unwrap().question.clone();
    assert!(open.is_some());
    assert_eq!(world.standing().question_of(&session), open.as_ref());
    assert_eq!(world.standing().question_of(&SessionId::new()), None);
}

#[test]
fn only_a_session_waiting_for_you_waits_only_for_a_question_or_a_review() {
    for status in STATUSES {
        let mut world = World::default();
        let session = world.add(status);

        assert_eq!(
            world
                .standing()
                .waits_only_for_question_or_review(&session)
                .unwrap(),
            status == Status::WaitingForYou,
            "{status:?}"
        );
    }
}

#[test]
fn a_gate_a_proposal_or_a_permission_request_alone_is_more_than_a_question_or_a_review() {
    for hold in HOLDS {
        let mut world = World::default();
        let session = world.add(Status::WaitingForYou);
        world.hold(&session, hold);

        assert_eq!(
            world
                .standing()
                .waits_only_for_question_or_review(&session)
                .unwrap(),
            matches!(hold, Hold::Question | Hold::Review),
            "{hold:?}"
        );
    }
}

#[test]
fn waits_only_for_question_or_review_answers_unknown_session_for_an_unknown_one() {
    let world = World::default();
    let unknown = SessionId::new();

    assert!(matches!(
        world.standing().waits_only_for_question_or_review(&unknown),
        Err(AppError::UnknownSession(id)) if id == unknown
    ));
}

#[test]
fn only_a_session_waiting_for_you_waits_only_for_its_review() {
    for status in STATUSES {
        let mut world = World::default();
        let session = world.add(status);

        assert_eq!(
            world.standing().waits_only_for_review(&session).unwrap(),
            status == Status::WaitingForYou,
            "{status:?}"
        );
    }
}

#[test]
fn a_gate_a_question_a_proposal_or_a_permission_request_alone_is_more_than_the_review() {
    for hold in HOLDS {
        let mut world = World::default();
        let session = world.add(Status::WaitingForYou);
        world.hold(&session, hold);

        assert_eq!(
            world.standing().waits_only_for_review(&session).unwrap(),
            matches!(hold, Hold::Review),
            "{hold:?}"
        );
    }
}

#[test]
fn waits_only_for_review_answers_unknown_session_for_an_unknown_one() {
    let world = World::default();
    let unknown = SessionId::new();

    assert!(matches!(
        world.standing().waits_only_for_review(&unknown),
        Err(AppError::UnknownSession(id)) if id == unknown
    ));
}

#[test]
fn a_finished_turn_waits_for_you_for_each_hold_but_a_permission_request() {
    for hold in HOLDS {
        let mut world = World::default();
        let session = world.add(Status::Idle);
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

#[test]
fn a_child_of_a_live_orchestrator_is_delegated() {
    let mut world = World::default();
    let (_, child) = world.family();

    assert!(world.standing().delegates(&child));
}

#[test]
fn a_child_of_a_session_that_does_not_orchestrate_is_not_delegated() {
    let mut world = World::default();
    let (parent, child) = world.family();
    world.change(&parent, |plain| plain.role = Role::Plain);

    assert!(!world.standing().delegates(&child));
}

#[test]
fn a_child_of_an_archived_orchestrator_is_not_delegated() {
    let mut world = World::default();
    let (parent, child) = world.family();
    world.change(&parent, |archived| {
        archived.archived = Some(Archived { at: 5 });
    });

    assert!(!world.standing().delegates(&child));
}

#[test]
fn a_child_whose_orchestrator_is_gone_is_not_delegated() {
    let mut world = World::default();
    let (_, child) = world.family();
    world.change(&child, |orphan| {
        orphan.role = Role::Child {
            parent: SessionId::new(),
        };
    });

    assert!(!world.standing().delegates(&child));
}

#[test]
fn a_session_without_a_parent_or_unknown_is_not_delegated() {
    let mut world = World::default();
    let (parent, _) = world.family();

    assert!(!world.standing().delegates(&parent));
    assert!(!world.standing().delegates(&SessionId::new()));
}

#[test]
fn a_wait_whose_mark_was_reported_is_heard() {
    let mut world = World::default();
    let (_, child) = world.family();

    assert!(world.standing().wait_heard(&child));
}

#[test]
fn a_wait_queued_for_the_parent_is_heard() {
    let mut world = World::default();
    let (parent, child) = world.family();
    world.change(&child, |unreported| unreported.wait_reported = None);
    assert!(!world.standing().wait_heard(&child));

    world.queue_wait(&parent, &child);

    assert!(world.standing().wait_heard(&child));
}

#[test]
fn a_queued_result_without_a_wait_or_a_wait_of_another_child_is_not_heard() {
    let mut world = World::default();
    let (parent, child) = world.family();
    world.change(&child, |unreported| unreported.wait_reported = None);

    world.turns.defer(&parent, child_result(&child, false));
    world.queue_wait(&parent, &SessionId::new());

    assert!(!world.standing().wait_heard(&child));
}

#[test]
fn a_wait_whose_reported_mark_is_an_older_one_is_not_heard() {
    let mut world = World::default();
    let (_, child) = world.family();
    world.change(&child, |older| {
        older.wait_reported = Some(WaitMark::Gate { since: 1 });
    });

    assert!(!world.standing().wait_heard(&child));
}

#[test]
fn an_unknown_session_hears_of_no_wait() {
    let world = World::default();

    assert!(!world.standing().wait_heard(&SessionId::new()));
}

#[test]
fn a_wait_is_reported_when_its_mark_is_the_one_told() {
    let mut world = World::default();
    let (_, child) = world.family();

    assert!(matches!(world.standing().wait_reported(&child), Ok(true)));
}

#[test]
fn a_newer_wait_than_the_one_told_is_not_reported() {
    let mut world = World::default();
    let (_, child) = world.family();
    world.change(&child, |older| {
        older.wait_reported = Some(WaitMark::Gate { since: 1 });
    });
    assert!(matches!(world.standing().wait_reported(&child), Ok(false)));

    world.change(&child, |unreported| unreported.wait_reported = None);

    assert!(matches!(world.standing().wait_reported(&child), Ok(false)));
}

#[test]
fn no_wait_and_nothing_told_is_reported() {
    let mut world = World::default();
    let session = world.add(Status::Idle);

    assert!(matches!(world.standing().wait_reported(&session), Ok(true)));
}

#[test]
fn wait_reported_answers_unknown_session_for_an_unknown_one() {
    let world = World::default();
    let unknown = SessionId::new();

    assert!(matches!(
        world.standing().wait_reported(&unknown),
        Err(AppError::UnknownSession(id)) if id == unknown
    ));
}

#[test]
fn a_child_at_a_gate_or_with_a_question_open_waits_for_its_orchestrator() {
    let mut world = World::default();
    let (_, child) = world.family();
    assert!(world.standing().waits_for_orchestrator(&child));

    world.change(&child, |asked| {
        asked.workflow = None;
        asked.question = Some(QuestionId::new());
    });
    world.mark_reported(&child);

    assert!(world.standing().waits_for_orchestrator(&child));
}

#[test]
fn a_child_not_waiting_for_you_does_not_wait_for_its_orchestrator() {
    for status in STATUSES
        .into_iter()
        .filter(|status| *status != Status::WaitingForYou)
    {
        let mut world = World::default();
        let (_, child) = world.family();
        world.change(&child, |changed| changed.status = status);

        assert!(
            !world.standing().waits_for_orchestrator(&child),
            "{status:?}"
        );
    }
}

#[test]
fn a_child_with_neither_a_gate_nor_a_question_open_does_not_wait_for_its_orchestrator() {
    let mut world = World::default();
    let (_, child) = world.family();
    world.change(&child, |free| free.workflow = None);
    world.mark_reported(&child);

    assert!(!world.standing().waits_for_orchestrator(&child));
}

#[test]
fn a_child_with_a_review_open_does_not_wait_for_its_orchestrator() {
    let mut world = World::default();
    let (_, child) = world.family();
    world.hold(&child, Hold::Review);

    assert!(!world.standing().waits_for_orchestrator(&child));
}

#[test]
fn a_child_its_parent_does_not_decide_for_does_not_wait_for_it() {
    let mut world = World::default();
    let (parent, child) = world.family();
    world.change(&parent, |archived| {
        archived.archived = Some(Archived { at: 5 });
    });

    assert!(!world.standing().waits_for_orchestrator(&child));
}

#[test]
fn a_child_whose_wait_was_not_heard_does_not_wait_for_its_orchestrator() {
    let mut world = World::default();
    let (_, child) = world.family();
    world.change(&child, |unreported| unreported.wait_reported = None);

    assert!(!world.standing().waits_for_orchestrator(&child));
}

#[test]
fn a_child_with_a_permission_request_waiting_does_not_wait_for_its_orchestrator() {
    let mut world = World::default();
    let (_, child) = world.family();
    world.hold(&child, Hold::Permission);

    assert!(!world.standing().waits_for_orchestrator(&child));
}

#[test]
fn an_unknown_session_does_not_wait_for_an_orchestrator() {
    let world = World::default();

    assert!(!world.standing().waits_for_orchestrator(&SessionId::new()));
}

#[test]
fn the_delegated_sessions_are_those_that_wait_for_their_orchestrator() {
    let mut world = World::default();
    let (parent, child) = world.family();
    let other = world.add(Status::WaitingForYou);
    world.change(&other, |sibling| {
        sibling.role = Role::Child {
            parent: parent.clone(),
        };
    });
    world.hold(&other, Hold::Gate);

    assert_eq!(world.standing().delegated(), HashSet::from([child]));
}

#[test]
fn the_reviewing_sessions_are_those_that_await_only_a_review() {
    let mut world = World::default();
    let reviewing = world.add(Status::WaitingForYou);
    world.hold(&reviewing, Hold::Review);
    let also_at_gate = world.add(Status::WaitingForYou);
    world.hold(&also_at_gate, Hold::Review);
    world.hold(&also_at_gate, Hold::Gate);
    let running = world.add(Status::Running);
    world.hold(&running, Hold::Review);
    world.add(Status::WaitingForYou);

    assert_eq!(world.standing().reviewing(), HashSet::from([reviewing]));
}

#[test]
fn no_session_is_reviewing_when_none_awaits_a_review() {
    let mut world = World::default();
    world.add(Status::WaitingForYou);

    assert!(world.standing().reviewing().is_empty());
}

#[test]
fn a_session_is_archived_by_its_archive_mark_and_an_unknown_one_is_an_error() {
    let mut world = World::default();
    let session = world.add(Status::Idle);
    assert!(!world.standing().is_archived(&session).unwrap());

    world.change(&session, |marked| {
        marked.archived = Some(Archived { at: 5 });
    });
    assert!(world.standing().is_archived(&session).unwrap());

    let unknown = SessionId::new();
    assert!(matches!(
        world.standing().is_archived(&unknown),
        Err(AppError::UnknownSession(id)) if id == unknown
    ));
}

#[test]
fn the_wait_mark_is_the_open_question_before_the_open_gate() {
    let mut world = World::default();
    let session = world.add(Status::WaitingForYou);
    assert_eq!(world.standing().wait_mark(&session), None);

    world.hold(&session, Hold::Gate);
    assert_eq!(
        world.standing().wait_mark(&session),
        Some(WaitMark::Gate { since: 100 })
    );

    let question = QuestionId::new();
    world.change(&session, |asked| asked.question = Some(question.clone()));
    assert_eq!(
        world.standing().wait_mark(&session),
        Some(WaitMark::Question(question))
    );
    assert_eq!(world.standing().wait_mark(&SessionId::new()), None);
}

#[test]
fn a_session_holding_nothing_in_an_open_project_is_not_parked() {
    let mut world = World::default();
    let session = world.add(Status::Idle);

    assert!(!world.standing().parked(&session).unwrap());
}

#[test]
fn a_closed_project_or_an_archive_mark_alone_parks_a_session() {
    let mut world = World::default();
    let closed = world.add(Status::Idle);
    let project = world.sessions.get(&closed).unwrap().project.clone();
    world
        .sessions
        .update_project(&project, |shut| shut.closed = true);
    let archived = world.add(Status::Idle);
    world.change(&archived, |marked| {
        marked.archived = Some(Archived { at: 5 });
    });

    assert!(world.standing().parked(&closed).unwrap());
    assert!(world.standing().parked(&archived).unwrap());
}

#[test]
fn a_gate_a_question_or_a_review_alone_parks_a_session_and_no_other_hold() {
    for hold in HOLDS {
        let mut world = World::default();
        let session = world.add(Status::Idle);
        world.hold(&session, hold);

        assert_eq!(
            world.standing().parked(&session).unwrap(),
            matches!(hold, Hold::Gate | Hold::Question | Hold::Review),
            "{hold:?}"
        );
    }
}

#[test]
fn parked_answers_unknown_session_for_an_unknown_one() {
    let world = World::default();
    let unknown = SessionId::new();

    assert!(matches!(
        world.standing().parked(&unknown),
        Err(AppError::UnknownSession(id)) if id == unknown
    ));
}

#[test]
fn parked_answers_unknown_project_for_a_session_whose_project_is_gone() {
    let mut world = World::default();
    let orphan = stored_session(
        &Project {
            id: ProjectId::new(),
            root: PathBuf::from("/work/gone"),
            name: "gone".into(),
            repositories: Vec::new(),
            instruction_files: Vec::new(),
            closed: false,
            fold: Fold::Open,
        },
        "orphan",
        1,
    );
    let (session, project) = (orphan.id.clone(), orphan.project.clone());
    world.sessions.add(orphan);

    assert!(matches!(
        world.standing().parked(&session),
        Err(AppError::UnknownProject(id)) if id == project
    ));
    assert!(matches!(
        world.standing().may_start_generated(&session),
        Err(AppError::UnknownProject(id)) if id == project
    ));
    world.change(&session, |running| running.status = Status::Running);
    assert!(!world.standing().may_start_generated(&session).unwrap());
}

/// A world with an idle session whose turn was stopped and that holds `deferred` prompts.
fn stopped_holding(deferred: usize) -> (World, SessionId) {
    let mut world = World::default();
    let session = world.add(Status::Idle);
    world.turns.stopped(&session);
    for n in 0..deferred {
        world
            .turns
            .defer(&session, Generated::FromOrchestrator(format!("prompt {n}")));
    }
    (world, session)
}

#[test]
fn a_stopped_idle_session_holds_its_deferred_prompts_after_the_stop() {
    let (world, session) = stopped_holding(2);

    assert_eq!(world.standing().held_after_stop(&session).unwrap(), Some(2));
}

#[test]
fn a_stopped_session_with_nothing_deferred_holds_nothing() {
    let (world, session) = stopped_holding(0);

    assert_eq!(world.standing().held_after_stop(&session).unwrap(), None);
}

#[test]
fn deferred_prompts_of_a_session_whose_turn_ended_otherwise_are_not_held_by_a_stop() {
    let (mut world, session) = stopped_holding(1);
    world.turns.ended_otherwise(&session);

    assert_eq!(world.standing().held_after_stop(&session).unwrap(), None);
}

#[test]
fn a_stopped_session_still_in_its_turn_holds_nothing_after_the_stop() {
    let (mut world, session) = stopped_holding(1);
    world.change(&session, |running| running.status = Status::Running);

    assert_eq!(world.standing().held_after_stop(&session).unwrap(), None);
}

#[test]
fn a_parked_stopped_session_holds_nothing_after_the_stop() {
    let (mut world, session) = stopped_holding(1);
    world.hold(&session, Hold::Review);

    assert_eq!(world.standing().held_after_stop(&session).unwrap(), None);
}

#[test]
fn a_generated_prompt_starts_a_turn_of_a_free_session_with_nothing_deferred() {
    let mut world = World::default();
    let session = world.add(Status::Idle);

    assert!(world.standing().may_start_generated(&session).unwrap());
}

#[test]
fn a_session_in_a_turn_parked_or_with_a_prompt_deferred_takes_no_generated_prompt() {
    let mut world = World::default();
    let running = world.add(Status::Running);
    let parked = world.add(Status::Idle);
    world.hold(&parked, Hold::Question);
    let queued = world.add(Status::Idle);
    world.turns.defer(&queued, Generated::Wake("first".into()));

    for session in [running, parked, queued] {
        assert!(!world.standing().may_start_generated(&session).unwrap());
    }
}

#[test]
fn may_start_generated_answers_unknown_session_for_an_unknown_one() {
    let world = World::default();
    let unknown = SessionId::new();

    assert!(matches!(
        world.standing().may_start_generated(&unknown),
        Err(AppError::UnknownSession(id)) if id == unknown
    ));
}

#[test]
fn a_waiting_child_whose_wait_was_not_reported_is_an_unreported_wait() {
    let mut world = World::default();
    let (parent, child) = world.family();
    world.change(&child, |unreported| unreported.wait_reported = None);

    assert_eq!(world.standing().unreported_waits(&parent), vec![child]);
}

#[test]
fn each_filter_alone_keeps_a_child_from_the_unreported_waits() {
    type Change = fn(&mut World, &SessionId, &SessionId);
    let changes: [(&str, Change); 6] = [
        ("another parent", |world, _, child| {
            world.change(child, |moved| {
                moved.role = Role::Child {
                    parent: SessionId::new(),
                };
            });
        }),
        ("not waiting for you", |world, _, child| {
            world.change(child, |done| done.status = Status::Idle);
        }),
        ("in a turn", |world, _, child| {
            world.hold(child, Hold::Permission);
        }),
        ("no wait", |world, _, child| {
            world.change(child, |free| free.workflow = None);
        }),
        ("reported", |world, _, child| world.mark_reported(child)),
        ("queued", |world, parent, child| {
            world.queue_wait(parent, child);
        }),
    ];
    for (name, change) in changes {
        let mut world = World::default();
        let (parent, child) = world.family();
        world.change(&child, |unreported| unreported.wait_reported = None);

        change(&mut world, &parent, &child);

        assert!(
            world.standing().unreported_waits(&parent).is_empty(),
            "{name}"
        );
    }
}

#[test]
fn a_turn_that_ended_with_nothing_open_reports() {
    let mut world = World::default();
    let (_, child) = world.family();
    world.change(&child, |free| free.workflow = None);

    assert!(!world.standing().reports_nothing(&child, true));
}

#[test]
fn a_turn_that_ended_at_a_gate_or_with_a_question_reports_only_to_an_orchestrator() {
    for hold in [Hold::Gate, Hold::Question] {
        let mut world = World::default();
        let (parent, child) = world.family();
        world.change(&child, |free| free.workflow = None);
        world.hold(&child, hold);
        assert!(!world.standing().reports_nothing(&child, true), "{hold:?}");

        world.change(&parent, |plain| plain.role = Role::Plain);

        assert!(world.standing().reports_nothing(&child, true), "{hold:?}");
    }
}

#[test]
fn a_turn_that_ended_with_a_review_open_reports_nothing_even_to_an_orchestrator() {
    let mut world = World::default();
    let (_, child) = world.family();
    world.hold(&child, Hold::Review);

    assert!(world.standing().reports_nothing(&child, true));
}

#[test]
fn a_failed_turn_reports_whatever_is_open() {
    let mut world = World::default();
    let (parent, child) = world.family();
    world.hold(&child, Hold::Question);
    world.hold(&child, Hold::Review);
    world.change(&parent, |plain| plain.role = Role::Plain);

    assert!(!world.standing().reports_nothing(&child, false));
}

#[test]
fn the_state_of_a_child_names_its_step_and_its_open_gate() {
    let mut world = World::default();
    let (_, child) = world.family();

    let state = world.standing().child_state(&child, None).unwrap();

    assert!(state.step.is_some());
    assert!(matches!(state.waits, Some(ChildWait::Gate { .. })));
}

#[test]
fn the_state_of_a_child_without_a_workflow_and_with_a_question_but_no_transcript_is_empty() {
    let mut world = World::default();
    let (_, child) = world.family();
    world.change(&child, |asked| {
        asked.workflow = None;
        asked.question = Some(QuestionId::new());
    });

    assert_eq!(
        world.standing().child_state(&child, None).unwrap(),
        ChildState::default()
    );
    assert!(matches!(
        world.standing().child_state(&SessionId::new(), None),
        Err(AppError::UnknownSession(_))
    ));
}

/// A question to ask.
fn question() -> Question {
    Question {
        text: "Which?".into(),
        options: Vec::new(),
    }
}

/// A transcript in which the question `id` is open.
fn asking(id: &QuestionId) -> Transcript {
    Transcript::from_updates(&[TranscriptRecord::QuestionAsked {
        id: id.clone(),
        question: question(),
    }])
}

#[test]
fn the_state_of_a_child_with_the_open_question_of_its_transcript_names_the_question() {
    let mut world = World::default();
    let (_, child) = world.family();
    world.hold(&child, Hold::Question);
    let open = world
        .sessions
        .get(&child)
        .unwrap()
        .question
        .clone()
        .unwrap();

    let state = world
        .standing()
        .child_state(&child, Some(&asking(&open)))
        .unwrap();

    assert_eq!(state.waits, Some(ChildWait::Question(question())));
}

#[test]
fn the_state_of_a_child_whose_open_question_is_not_the_transcripts_falls_to_its_gate() {
    let mut world = World::default();
    let (_, child) = world.family();
    world.hold(&child, Hold::Question);
    let other = asking(&QuestionId::new());

    let state = world.standing().child_state(&child, Some(&other)).unwrap();
    assert!(matches!(state.waits, Some(ChildWait::Gate { .. })));

    world.change(&child, |free| free.workflow = None);
    let state = world.standing().child_state(&child, Some(&other)).unwrap();
    assert_eq!(state.waits, None);
}

#[test]
fn gate_open_is_none_for_a_session_with_a_workflow_and_no_gate() {
    let mut world = World::default();
    let session = world.add(Status::WaitingForYou);
    world.hold(&session, Hold::Gate);
    world.change(&session, |closed| {
        closed.workflow.as_mut().unwrap().gate = None;
    });

    assert_eq!(world.standing().gate_open(&session), None);
    assert!(!world.standing().waits(&session).gate);
}

#[test]
fn a_wait_whose_reported_mark_is_an_older_one_is_still_unreported() {
    let mut world = World::default();
    let (parent, child) = world.family();
    world.change(&child, |older| {
        older.wait_reported = Some(WaitMark::Gate { since: 1 });
    });

    assert_eq!(world.standing().unreported_waits(&parent), vec![child]);
}

#[test]
fn a_child_of_a_parent_in_a_repository_reports_to_the_parent_and_the_repository() {
    let mut world = World::default();
    let (parent, child) = world.family();

    assert_eq!(
        world.standing().reports_to(&child),
        Some((&parent, &RepositoryId::try_from("api").unwrap()))
    );
}

#[test]
fn a_session_without_a_parent_reports_to_nobody_also_in_a_repository() {
    let mut world = World::default();
    let session = world.add(Status::Idle);
    world.change(&session, |plain| {
        plain.scope = Scope::Repository(RepositoryId::try_from("api").unwrap());
    });

    assert_eq!(world.standing().reports_to(&session), None);
}

#[test]
fn a_project_scoped_session_with_a_parent_reports_to_nobody() {
    let mut world = World::default();
    let (_, child) = world.family();
    world.change(&child, |wide| wide.scope = Scope::Project);

    assert_eq!(world.standing().reports_to(&child), None);
}

#[test]
fn a_session_that_does_not_exist_reports_to_nobody() {
    let world = World::default();

    assert_eq!(world.standing().reports_to(&SessionId::new()), None);
}

#[test]
fn only_an_interrupted_session_holding_nothing_is_resumable() {
    for status in STATUSES {
        let mut world = World::default();
        let session = world.add(status);

        assert_eq!(
            world.standing().resumable(&session),
            status == Status::Interrupted,
            "{status:?}"
        );
    }
}

#[test]
fn a_proposal_a_gate_a_question_or_a_review_alone_keeps_a_session_from_resuming() {
    for hold in HOLDS {
        let mut world = World::default();
        let session = world.add(Status::Interrupted);
        world.hold(&session, hold);

        assert_eq!(
            world.standing().resumable(&session),
            matches!(hold, Hold::Permission),
            "{hold:?}"
        );
    }
}

#[test]
fn an_unknown_session_is_not_resumable() {
    let world = World::default();

    assert!(!world.standing().resumable(&SessionId::new()));
}

#[test]
fn the_interrupted_sessions_come_in_the_order_they_were_added() {
    let mut world = World::default();
    let mut added = Vec::new();
    for _ in 0..4 {
        added.push(world.add(Status::Interrupted));
        world.add(Status::Idle);
        added.push(world.add(Status::Interrupted));
    }

    assert_eq!(world.standing().interrupted(), added);
}

#[test]
fn each_filter_alone_keeps_a_session_from_the_interrupted_ones() {
    type Change = fn(&mut World, &SessionId);
    let changes: [(&str, Change); 3] = [
        ("not interrupted", |world, session| {
            world.change(session, |done| done.status = Status::Idle);
        }),
        ("archived", |world, session| {
            world.change(session, |marked| {
                marked.archived = Some(Archived { at: 5 });
            });
        }),
        ("project closed", |world, session| {
            let project = world.sessions.get(session).unwrap().project.clone();
            world
                .sessions
                .update_project(&project, |shut| shut.closed = true);
        }),
    ];
    for (name, change) in changes {
        let mut world = World::default();
        let session = world.add(Status::Interrupted);
        assert_eq!(world.standing().interrupted(), vec![session.clone()]);

        change(&mut world, &session);

        assert!(world.standing().interrupted().is_empty(), "{name}");
    }
}

#[test]
fn a_session_whose_project_is_unknown_is_not_among_the_interrupted_ones() {
    let mut world = World::default();
    let mut orphan = stored_session(
        &Project {
            id: ProjectId::new(),
            root: PathBuf::from("/work/gone"),
            name: "gone".into(),
            repositories: Vec::new(),
            instruction_files: Vec::new(),
            closed: false,
            fold: Fold::Open,
        },
        "orphan",
        1,
    );
    orphan.status = Status::Interrupted;
    world.sessions.add(orphan);

    assert!(world.standing().interrupted().is_empty());
}

/// Opens the design gate of `session` at `since`.
fn gate_at(world: &mut World, session: &SessionId, since: u64) {
    world.change(session, |gated| {
        gated.workflow = apply(
            None,
            &WorkflowEvent::from(crate::SuperpowersV7Event::RequestDesignApproval {
                path: "design.md".into(),
            }),
            since,
        );
    });
}

/// Opens a review of `session` requested at `requested_at`.
fn review_at(world: &mut World, session: &SessionId, requested_at: u64) {
    world.hold(session, Hold::Review);
    world.change(session, |reviewed| {
        reviewed
            .review_state
            .as_mut()
            .unwrap()
            .open
            .as_mut()
            .unwrap()
            .requested_at = requested_at;
    });
}

/// A session of a project the repository does not know, waiting for you at a gate.
fn orphan_at_a_gate(world: &mut World) -> SessionId {
    let mut orphan = stored_session(
        &Project {
            id: ProjectId::new(),
            root: PathBuf::from("/work/gone"),
            name: "gone".into(),
            repositories: Vec::new(),
            instruction_files: Vec::new(),
            closed: false,
            fold: Fold::Open,
        },
        "orphan",
        1,
    );
    orphan.status = Status::WaitingForYou;
    let id = orphan.id.clone();
    world.sessions.add(orphan);
    gate_at(world, &id, 5);
    id
}

#[test]
fn no_session_waiting_at_a_gate_or_a_review_means_no_next_gate() {
    let mut world = World::default();
    assert_eq!(world.standing().next_gate(), None);

    world.add(Status::WaitingForYou);
    let asking = world.add(Status::WaitingForYou);
    world.hold(&asking, Hold::Question);

    assert_eq!(world.standing().next_gate(), None);
}

#[test]
fn each_filter_alone_keeps_a_session_from_being_the_next_gate() {
    type Change = fn(&mut World, &SessionId);
    let changes: [(&str, Change); 3] = [
        ("archived", |world, session| {
            world.change(session, |marked| {
                marked.archived = Some(Archived { at: 5 });
            });
        }),
        ("waits for its orchestrator", |world, session| {
            let parent = world.add(Status::Idle);
            world.change(&parent, |orchestrator| {
                orchestrator.role = Role::Orchestrator;
            });
            world.change(session, |child| {
                child.role = Role::Child {
                    parent: parent.clone(),
                };
            });
            world.mark_reported(session);
            assert!(world.standing().waits_for_orchestrator(session));
        }),
        ("project closed", |world, session| {
            let project = world.sessions.get(session).unwrap().project.clone();
            world
                .sessions
                .update_project(&project, |shut| shut.closed = true);
        }),
    ];
    for (name, change) in changes {
        let mut world = World::default();
        let session = world.add(Status::WaitingForYou);
        gate_at(&mut world, &session, 5);
        assert_eq!(world.standing().next_gate(), Some(session.clone()));

        change(&mut world, &session);

        assert_eq!(world.standing().next_gate(), None, "{name}");
    }
}

#[test]
fn a_session_whose_project_is_unknown_is_never_the_next_gate() {
    let mut world = World::default();
    orphan_at_a_gate(&mut world);

    assert_eq!(world.standing().next_gate(), None);

    let known = world.add(Status::WaitingForYou);
    gate_at(&mut world, &known, 50);

    assert_eq!(world.standing().next_gate(), Some(known));
}

#[test]
fn of_a_gate_and_a_review_the_earlier_is_the_next_gate() {
    for (gate_since, review_at_time, gated_first) in [(20, 30, true), (50, 30, false)] {
        let mut world = World::default();
        let gated = world.add(Status::WaitingForYou);
        gate_at(&mut world, &gated, gate_since);
        let reviewed = world.add(Status::WaitingForYou);
        review_at(&mut world, &reviewed, review_at_time);

        let expected = if gated_first { gated } else { reviewed };
        assert_eq!(world.standing().next_gate(), Some(expected));
    }
}

#[test]
fn a_session_with_both_a_gate_and_a_review_counts_the_earlier_of_the_two() {
    for (gate_since, review_at_time) in [(50, 10), (10, 50)] {
        let mut world = World::default();
        let both = world.add(Status::WaitingForYou);
        gate_at(&mut world, &both, gate_since);
        review_at(&mut world, &both, review_at_time);
        let other = world.add(Status::WaitingForYou);
        gate_at(&mut world, &other, 30);

        assert_eq!(
            world.standing().next_gate(),
            Some(both),
            "gate at {gate_since}, review at {review_at_time}"
        );
    }
}

#[test]
fn of_two_gates_opened_at_once_the_older_session_is_the_next_gate() {
    let mut world = World::default();
    let newer = world.add(Status::WaitingForYou);
    world.change(&newer, |created| created.created_at = 9);
    gate_at(&mut world, &newer, 30);
    let older = world.add(Status::WaitingForYou);
    world.change(&older, |created| created.created_at = 2);
    gate_at(&mut world, &older, 30);

    assert_eq!(world.standing().next_gate(), Some(older));
}

#[test]
fn the_workflow_of_a_session_is_its_view_and_none_without_one_or_unknown() {
    let mut world = World::default();
    let session = world.add(Status::Idle);
    assert_eq!(world.standing().workflow_of(&session), None);

    gate_at(&mut world, &session, 7);

    let view = world.sessions.get(&session).unwrap().workflow.clone();
    assert!(view.is_some());
    assert_eq!(world.standing().workflow_of(&session), view.as_ref());
    assert_eq!(world.standing().workflow_of(&SessionId::new()), None);
}

#[test]
fn a_gate_of_a_free_session_can_be_approved() {
    let mut world = World::default();
    let session = world.add(Status::WaitingForYou);
    gate_at(&mut world, &session, 7);

    let kind = world.standing().gate_open(&session).map(|(_, kind)| kind);
    assert!(kind.is_some());
    assert_eq!(world.standing().approvable_gate(&session), kind);
}

#[test]
fn a_request_that_outlasted_the_turn_keeps_the_session_in_a_turn_for_gate_and_stale_gate() {
    let mut world = World::default();
    let session = world.add(Status::WaitingForYou);
    world.hold(&session, Hold::Gate);
    world.hold(&session, Hold::Permission);
    world.permissions.outlast(&session, Status::Idle);

    assert_eq!(world.standing().approvable_gate(&session), None);
    assert!(
        !world
            .standing()
            .waits_only_for_stale_gate(&session, false, &quiet())
            .unwrap()
    );
}

#[test]
fn an_archived_session_or_one_in_a_turn_has_no_approvable_gate() {
    type Change = fn(&mut World, &SessionId);
    let changes: [(&str, Change); 3] = [
        ("archived", |world, session| {
            world.change(session, |marked| {
                marked.archived = Some(Archived { at: 5 });
            });
        }),
        ("running", |world, session| {
            world.change(session, |running| running.status = Status::Running);
        }),
        ("permission request waiting", |world, session| {
            world.hold(session, Hold::Permission);
        }),
    ];
    for (name, change) in changes {
        let mut world = World::default();
        let session = world.add(Status::WaitingForYou);
        gate_at(&mut world, &session, 7);
        assert!(world.standing().approvable_gate(&session).is_some());

        change(&mut world, &session);

        assert_eq!(world.standing().approvable_gate(&session), None, "{name}");
    }
}

#[test]
fn a_session_without_a_gate_or_unknown_has_no_approvable_gate() {
    let mut world = World::default();
    let session = world.add(Status::WaitingForYou);
    assert_eq!(world.standing().approvable_gate(&session), None);

    gate_at(&mut world, &session, 7);
    world.change(&session, |closed| {
        closed.workflow.as_mut().unwrap().gate = None;
    });

    assert_eq!(world.standing().approvable_gate(&session), None);
    assert_eq!(world.standing().approvable_gate(&SessionId::new()), None);
}

/// An orchestrator whose workflow follows `event`'s module, when given, and a child of it;
/// returns the orchestrator and the child.
fn orchestrated(world: &mut World, event: Option<WorkflowEvent>) -> (SessionId, SessionId) {
    let parent = world.add(Status::Idle);
    world.change(&parent, |orchestrator| {
        orchestrator.role = Role::Orchestrator;
        orchestrator.workflow = event.and_then(|event| apply(None, &event, 3));
    });
    let child = world.add(Status::Running);
    world.change(&child, |spawned| {
        spawned.role = Role::Child {
            parent: parent.clone(),
        };
    });
    (parent, child)
}

#[test]
fn a_parent_that_follows_superpowers_is_the_orchestrator_of_a_finished_task() {
    let mut world = World::default();
    let (parent, child) = orchestrated(
        &mut world,
        Some(WorkflowEvent::from(
            crate::SuperpowersV7Event::StartBrainstorming,
        )),
    );

    assert_eq!(
        world.standing().superpowers_orchestrator(&child).unwrap(),
        Some(&parent)
    );
}

#[test]
fn a_parent_without_a_workflow_or_on_another_module_hears_of_no_finished_task() {
    let bmad = WorkflowEvent::from(crate::app::test_support::build_plan_gate());
    for event in [None, Some(bmad)] {
        let mut world = World::default();
        let (_, child) = orchestrated(&mut world, event.clone());

        assert_eq!(
            world.standing().superpowers_orchestrator(&child).unwrap(),
            None,
            "{event:?}"
        );
    }
}

#[test]
fn a_child_without_a_parent_or_with_an_unknown_one_has_no_orchestrator_to_tell() {
    let mut world = World::default();
    let plain = world.add(Status::Running);
    assert_eq!(
        world.standing().superpowers_orchestrator(&plain).unwrap(),
        None
    );

    world.change(&plain, |orphan| {
        orphan.role = Role::Child {
            parent: SessionId::new(),
        };
    });

    assert_eq!(
        world.standing().superpowers_orchestrator(&plain).unwrap(),
        None
    );
}

#[test]
fn superpowers_orchestrator_answers_unknown_session_for_an_unknown_child() {
    let world = World::default();
    let unknown = SessionId::new();

    assert!(matches!(
        world.standing().superpowers_orchestrator(&unknown),
        Err(AppError::UnknownSession(id)) if id == unknown
    ));
}

/// A transcript with nothing pending.
fn quiet() -> Transcript {
    Transcript::from_updates(&[TranscriptRecord::UserText("go on".into())])
}

#[test]
fn a_session_waiting_for_you_with_nothing_else_open_waited_only_for_the_stale_gate() {
    let mut world = World::default();
    let session = world.add(Status::WaitingForYou);

    assert!(
        world
            .standing()
            .waits_only_for_stale_gate(&session, false, &quiet())
            .unwrap()
    );
}

#[test]
fn each_condition_alone_keeps_a_session_from_waiting_only_for_the_stale_gate() {
    type Change = fn(&mut World, &SessionId);
    let children_proposed = Transcript::from_updates(&[TranscriptRecord::ChildrenProposed {
        id: ProposalId::new(),
        children: Vec::new(),
    }]);
    let settings_proposed = Transcript::from_updates(&[TranscriptRecord::SettingsProposed {
        id: ProposalId::new(),
        children: Vec::new(),
    }]);
    let quiet = quiet();
    let cases: [(&str, bool, &Transcript, Change); 6] = [
        ("rebuilt view has a gate", true, &quiet, |_, _| {}),
        ("not waiting for you", false, &quiet, |world, session| {
            world.change(session, |idle| idle.status = Status::Idle);
        }),
        ("pending proposal", false, &children_proposed, |_, _| {}),
        (
            "pending settings proposal",
            false,
            &settings_proposed,
            |_, _| {},
        ),
        ("question open", false, &quiet, |world, session| {
            world.hold(session, Hold::Question);
        }),
        ("in a turn", false, &quiet, |world, session| {
            world.hold(session, Hold::Permission);
            assert!(world.standing().in_turn(session).unwrap());
        }),
    ];
    for (name, rebuilt_has_gate, transcript, change) in cases {
        let mut world = World::default();
        let session = world.add(Status::WaitingForYou);
        change(&mut world, &session);

        assert!(
            !world
                .standing()
                .waits_only_for_stale_gate(&session, rebuilt_has_gate, transcript)
                .unwrap(),
            "{name}"
        );
    }
}

#[test]
fn a_proposal_only_the_undecided_component_holds_is_not_asked_for_a_stale_gate() {
    let mut world = World::default();
    let session = world.add(Status::WaitingForYou);
    world.hold(&session, Hold::Proposal);

    assert!(
        world
            .standing()
            .waits_only_for_stale_gate(&session, false, &quiet())
            .unwrap()
    );
}

#[test]
fn a_stale_gate_does_not_idle_a_session_with_a_review_open() {
    let mut world = World::default();
    let session = world.add(Status::WaitingForYou);
    world.hold(&session, Hold::Review);

    assert!(
        !world
            .standing()
            .waits_only_for_stale_gate(&session, false, &quiet())
            .unwrap()
    );
}

#[test]
fn waits_only_for_stale_gate_answers_unknown_session_only_when_the_rebuilt_view_has_no_gate() {
    let world = World::default();
    let unknown = SessionId::new();

    assert!(matches!(
        world.standing().waits_only_for_stale_gate(&unknown, false, &quiet()),
        Err(AppError::UnknownSession(id)) if id == unknown
    ));
    assert!(
        !world
            .standing()
            .waits_only_for_stale_gate(&unknown, true, &quiet())
            .unwrap()
    );
}

#[test]
fn an_idle_or_waiting_status_is_reread_as_waiting_while_anything_but_a_request_waits() {
    for status in [Status::Idle, Status::WaitingForYou] {
        for hold in HOLDS {
            let mut world = World::default();
            let session = world.add(Status::Idle);
            world.hold(&session, hold);

            let expected = if matches!(hold, Hold::Permission) {
                Status::Idle
            } else {
                Status::WaitingForYou
            };
            assert_eq!(
                world.standing().reread(&session, status).unwrap(),
                expected,
                "{status:?} {hold:?}"
            );
        }
    }
}

#[test]
fn an_idle_or_waiting_status_is_reread_as_idle_when_nothing_waits() {
    for status in [Status::Idle, Status::WaitingForYou] {
        let mut world = World::default();
        let session = world.add(Status::Idle);

        assert_eq!(
            world.standing().reread(&session, status).unwrap(),
            Status::Idle,
            "{status:?}"
        );
    }
}

#[test]
fn any_other_status_is_reread_as_itself_whatever_waits() {
    for status in [Status::Running, Status::Interrupted, Status::Failed] {
        for hold in HOLDS {
            let mut world = World::default();
            let session = world.add(Status::Idle);
            world.hold(&session, hold);

            assert_eq!(
                world.standing().reread(&session, status).unwrap(),
                status,
                "{status:?} {hold:?}"
            );
        }
    }
}

#[test]
fn reread_asks_about_an_unknown_session_only_for_an_idle_or_waiting_status() {
    let world = World::default();
    let unknown = SessionId::new();

    for status in [Status::Idle, Status::WaitingForYou] {
        assert!(matches!(
            world.standing().reread(&unknown, status),
            Err(AppError::UnknownSession(id)) if id == unknown
        ));
    }
    assert_eq!(
        world.standing().reread(&unknown, Status::Failed).unwrap(),
        Status::Failed
    );
}

#[test]
fn a_turn_started_signal_inside_an_open_turn_is_ignored() {
    let mut world = World::default();
    let session = world.add(Status::Running);

    assert!(
        world
            .standing()
            .ignores(&session, &AgentUpdate::TurnStarted)
            .unwrap()
    );
}

#[test]
fn a_turn_started_signal_outside_an_open_turn_is_taken() {
    let mut world = World::default();
    let done = world.add(Status::Idle);
    let outlasted = world.add(Status::WaitingForYou);
    world.hold(&outlasted, Hold::Permission);
    world.permissions.outlast(&outlasted, Status::Idle);

    for session in [done, outlasted] {
        assert!(
            !world
                .standing()
                .ignores(&session, &AgentUpdate::TurnStarted)
                .unwrap()
        );
    }
}

#[test]
fn any_other_update_inside_an_open_turn_is_taken() {
    let mut world = World::default();
    let session = world.add(Status::Running);

    assert!(
        !world
            .standing()
            .ignores(&session, &AgentUpdate::AgentText("hi".into()))
            .unwrap()
    );
}

#[test]
fn ignores_asks_about_an_unknown_session_only_for_a_turn_started_signal() {
    let world = World::default();
    let unknown = SessionId::new();

    assert!(matches!(
        world.standing().ignores(&unknown, &AgentUpdate::TurnStarted),
        Err(AppError::UnknownSession(id)) if id == unknown
    ));
    assert!(
        !world
            .standing()
            .ignores(&unknown, &AgentUpdate::AgentText("hi".into()))
            .unwrap()
    );
}

#[test]
fn only_a_session_waiting_for_you_is_idle_after_decision() {
    for status in STATUSES {
        let mut world = World::default();
        let session = world.add(status);

        assert_eq!(
            world.standing().idle_after_decision(&session).unwrap(),
            status == Status::WaitingForYou,
            "{status:?}"
        );
    }
}

#[test]
fn anything_left_open_is_more_than_the_decided_proposals() {
    for hold in HOLDS {
        let mut world = World::default();
        let session = world.add(Status::WaitingForYou);
        world.hold(&session, hold);

        assert!(
            !world.standing().idle_after_decision(&session).unwrap(),
            "{hold:?}"
        );
    }
}

#[test]
fn a_session_waiting_for_you_for_nothing_else_is_idle_after_a_decision() {
    for status in STATUSES {
        let mut world = World::default();
        let session = world.add(status);

        assert_eq!(
            world.standing().status_after_decision(&session).unwrap(),
            (status == Status::WaitingForYou).then_some(Status::Idle),
            "{status:?}"
        );
    }
    for hold in HOLDS {
        let mut world = World::default();
        let session = world.add(Status::WaitingForYou);
        world.hold(&session, hold);

        assert_eq!(
            world.standing().status_after_decision(&session).unwrap(),
            None,
            "{hold:?}"
        );
    }
}

#[test]
fn a_session_waiting_for_you_with_a_review_open_keeps_its_status_once_its_question_is_dismissed() {
    let mut world = World::default();
    let session = world.add(Status::WaitingForYou);
    world.hold(&session, Hold::Review);

    assert_eq!(
        world
            .standing()
            .status_after_dismissed_question(&session)
            .unwrap(),
        None
    );
}

#[test]
fn a_session_waiting_for_you_for_nothing_else_is_idle_once_its_question_is_dismissed() {
    for status in STATUSES {
        let mut world = World::default();
        let session = world.add(status);

        assert_eq!(
            world
                .standing()
                .status_after_dismissed_question(&session)
                .unwrap(),
            (status == Status::WaitingForYou).then_some(Status::Idle),
            "{status:?}"
        );
    }
    // `Hold::Question` is not reachable through `cancel_question`: the router closes the
    // question before it asks.
    for hold in HOLDS {
        let mut world = World::default();
        let session = world.add(Status::WaitingForYou);
        world.hold(&session, hold);

        assert_eq!(
            world
                .standing()
                .status_after_dismissed_question(&session)
                .unwrap(),
            None,
            "{hold:?}"
        );
    }
}

#[test]
fn a_session_waiting_for_you_only_for_its_review_is_idle_once_it_is_superseded() {
    for status in STATUSES {
        let mut world = World::default();
        let session = world.add(status);

        assert_eq!(
            world
                .standing()
                .status_after_superseded_review(&session)
                .unwrap(),
            (status == Status::WaitingForYou).then_some(Status::Idle),
            "{status:?}"
        );
    }
    for hold in HOLDS {
        let mut world = World::default();
        let session = world.add(Status::WaitingForYou);
        world.hold(&session, hold);

        assert_eq!(
            world
                .standing()
                .status_after_superseded_review(&session)
                .unwrap(),
            matches!(hold, Hold::Review).then_some(Status::Idle),
            "{hold:?}"
        );
    }
}

#[test]
fn the_status_queries_answer_unknown_session_for_an_unknown_one() {
    let world = World::default();
    let unknown = SessionId::new();
    let standing = world.standing();

    for answer in [
        standing.status_after_decision(&unknown),
        standing.status_after_dismissed_question(&unknown),
        standing.status_after_superseded_review(&unknown),
    ] {
        assert!(matches!(answer, Err(AppError::UnknownSession(id)) if id == unknown));
    }
}

#[test]
fn idle_after_decision_answers_unknown_session_for_an_unknown_one() {
    let world = World::default();
    let unknown = SessionId::new();

    assert!(matches!(
        world.standing().idle_after_decision(&unknown),
        Err(AppError::UnknownSession(id)) if id == unknown
    ));
}
