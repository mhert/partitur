//! Where a session stands: whether it is in a turn, what it waits for, what a finished turn of
//! it leaves and how a remembered status reads now, whether an agent's update is ignored,
//! whether its orchestrator decides for it, whether it takes a generated prompt now, what the
//! end of its turn reports and whether it can be resumed, which sessions were interrupted,
//! which gate the user is taken to next and which one can be approved, which orchestrator
//! hears of a finished task, where a child stands, which question is open, which sessions wait
//! only at a review, whether a session is archived, whether it is idle after a proposal was
//! decided (it waits for you, and no gate, undecided proposal or permission request waits),
//! and whether a session waited only for a stale gate. Each is a pure query over shared
//! references to the sessions, their permission requests, their undecided proposals and the
//! state of their turns, and the stale-gate rule and `child_state` are also handed a loaded
//! transcript; the router builds a [`Standing`] where it asks one of them.

use std::collections::HashSet;

use crate::app::AppError;
use crate::app::generated::is_wait_of;
use crate::app::permissions::Permissions;
use crate::app::reviews;
use crate::app::sessions::Sessions;
use crate::app::turns::Turns;
use crate::app::undecided::Undecided;
use crate::backend::{AgentUpdate, ChildState, ChildWait};
use crate::ids::{ProjectId, QuestionId, RepositoryId, SessionId};
use crate::project::Project;
use crate::review::OpenReview;
use crate::session::{Scope, Session, Status, WaitMark};
use crate::transcript::Transcript;
use crate::workflow::{self, GateKind, ModuleId, WorkflowStatus};

/// The components the rules about where a session stands read.
pub(super) struct Standing<'a> {
    sessions: &'a Sessions,
    permissions: &'a Permissions,
    undecided: &'a Undecided,
    turns: &'a Turns,
}

/// What of a session waits, a field for each thing a session can wait for: each is `true` while
/// that thing of the session waits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each thing a session can wait for is a field of its own, read by name"
)]
pub(super) struct Waits {
    /// A permission request of the session waits for an answer.
    pub permission: bool,
    /// A proposal of the session is undecided.
    pub proposal: bool,
    /// A gate of the session's workflow is open.
    pub gate: bool,
    /// A question of the session is open.
    pub question: bool,
    /// A review of the session's commits is open.
    pub review: bool,
}

impl<'a> Standing<'a> {
    /// The standing over `sessions`, their `permissions`, their `undecided` proposals and their
    /// `turns`.
    pub(super) fn new(
        sessions: &'a Sessions,
        permissions: &'a Permissions,
        undecided: &'a Undecided,
        turns: &'a Turns,
    ) -> Self {
        Self {
            sessions,
            permissions,
            undecided,
            turns,
        }
    }

    /// The session `id`.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no session has this id.
    fn session(&self, id: &SessionId) -> Result<&'a Session, AppError> {
        self.sessions
            .get(id)
            .ok_or_else(|| AppError::UnknownSession(id.clone()))
    }

    /// The project `id`.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownProject`] when no project has this id.
    fn project(&self, id: &ProjectId) -> Result<&'a Project, AppError> {
        self.sessions
            .project(id)
            .ok_or_else(|| AppError::UnknownProject(id.clone()))
    }

    /// Whether the session is in a turn: [`Running`](Status::Running), or
    /// [`WaitingForYou`](Status::WaitingForYou) with a permission request of its turn waiting
    /// for an answer. An orchestrator that waits for you only for the decision on its proposal
    /// is not in a turn.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no session has this id.
    pub(super) fn in_turn(&self, id: &SessionId) -> Result<bool, AppError> {
        Ok(match self.session(id)?.status {
            Status::Running => true,
            Status::WaitingForYou => self.permissions.any_of(id),
            Status::Idle | Status::Interrupted | Status::Failed => false,
        })
    }

    /// Whether a turn of the session is open: it is [in a turn](Self::in_turn), and its
    /// waiting permission requests, if any, are not ones that outlasted their turn's end or
    /// arrived outside a turn.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no session has this id.
    pub(super) fn turn_open(&self, id: &SessionId) -> Result<bool, AppError> {
        Ok(self.in_turn(id)? && !self.permissions.outlasted(id))
    }

    /// The module and the kind of the gate the session waits at, `None` when no gate is open
    /// or the session does not exist.
    pub(super) fn gate_open(&self, session: &SessionId) -> Option<(ModuleId, GateKind)> {
        let status = self.sessions.get(session)?.workflow.as_ref()?;
        Some((status.module(), status.gate.as_ref()?.kind.clone()))
    }

    /// The workflow view of `session`, `None` when it reports none or the session does not
    /// exist.
    pub(super) fn workflow_of(&self, session: &SessionId) -> Option<&'a WorkflowStatus> {
        self.sessions.get(session)?.workflow.as_ref()
    }

    /// The kind of the gate `session` waits at, when it can be approved now: the session is
    /// not archived and not [in a turn](Self::in_turn). `None` otherwise, and for a session
    /// that does not exist.
    pub(super) fn approvable_gate(&self, session: &SessionId) -> Option<GateKind> {
        let found = self.sessions.get(session)?;
        let kind = &found.workflow.as_ref()?.gate.as_ref()?.kind;
        let free = found.archived.is_none() && !self.in_turn(session).ok()?;
        free.then(|| kind.clone())
    }

    /// The session that has waited longest at a gate or with a review open: of the sessions
    /// that are not archived, do not [wait for their orchestrator](Self::waits_for_orchestrator)
    /// and whose project exists and is open, the one whose gate opened, or whose review was
    /// requested, first, the earlier of the two counting for a session that has both; the
    /// older session on a tie. `None` when no such session waits.
    pub(super) fn next_gate(&self) -> Option<SessionId> {
        self.sessions
            .all()
            .iter()
            .filter(|session| session.archived.is_none())
            .filter(|session| !self.waits_for_orchestrator(&session.id))
            .filter(|session| {
                self.project(&session.project)
                    .is_ok_and(|project| !project.closed)
            })
            .filter_map(|session| {
                let gate = session
                    .workflow
                    .as_ref()
                    .and_then(|view| view.gate.as_ref());
                let review = session
                    .review_state
                    .as_ref()
                    .and_then(|state| state.open.as_ref());
                let since = gate
                    .map(|gate| gate.since)
                    .into_iter()
                    .chain(review.map(|review| review.requested_at))
                    .min()?;
                Some((since, session.created_at, &session.id))
            })
            .min_by_key(|&(since, created_at, _)| (since, created_at))
            .map(|(_, _, id)| id.clone())
    }

    /// The orchestrator that hears of a superpowers task `child` finished: its parent, when the
    /// parent exists and its workflow follows [`SuperpowersV7`](ModuleId::SuperpowersV7).
    /// `None` for a child without a parent, with a parent that does not exist, has no workflow
    /// or follows another one.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when `child` does not exist.
    pub(super) fn superpowers_orchestrator(
        &self,
        child: &SessionId,
    ) -> Result<Option<&'a SessionId>, AppError> {
        let Some(orchestrator) = self.session(child)?.role.parent() else {
            return Ok(None);
        };
        let follows = self
            .sessions
            .get(orchestrator)
            .and_then(|session| session.workflow.as_ref())
            .is_some_and(|status| status.module() == ModuleId::SuperpowersV7);
        Ok(follows.then_some(orchestrator))
    }

    /// Whether `session` waited for you only because its stale workflow view had a gate open.
    /// A session waits for you after a restart because its stale view had a gate open; when the
    /// history closed that gate and nothing else waits for an answer, it has nothing to wait
    /// for. This holds when the view rebuilt from its history has no gate (`rebuilt_has_gate`
    /// is `false`), the session is [`WaitingForYou`](Status::WaitingForYou), `transcript`, its
    /// loaded transcript, holds no pending proposal and no pending settings proposal, no
    /// question and no review of it is open and it is not [in a turn](Self::in_turn), checked
    /// in this order. The proposals are read from `transcript`, as `Undecided` is filled only
    /// after the view is refreshed.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no session has this id and the rebuilt view
    /// has no gate.
    pub(super) fn waits_only_for_stale_gate(
        &self,
        session: &SessionId,
        rebuilt_has_gate: bool,
        transcript: &Transcript,
    ) -> Result<bool, AppError> {
        if rebuilt_has_gate {
            return Ok(false);
        }
        let waiting = self.session(session)?;
        Ok(waiting.status == Status::WaitingForYou
            && transcript.pending_proposals().next().is_none()
            && transcript.pending_settings_proposals().next().is_none()
            && waiting.question.is_none()
            && reviews::open_of(waiting).is_none()
            && !self.in_turn(session)?)
    }

    /// Whether the session has a question the user has not closed yet; `false` when the
    /// session does not exist.
    pub(super) fn question_open(&self, session: &SessionId) -> bool {
        self.sessions
            .get(session)
            .is_some_and(|asked| asked.question.is_some())
    }

    /// The open question of `session`, `None` when none is open or the session does not
    /// exist.
    pub(super) fn question_of(&self, session: &SessionId) -> Option<&'a QuestionId> {
        self.sessions.get(session)?.question.as_ref()
    }

    /// The review `session` waits for, `None` when none is open or the session does not
    /// exist.
    pub(super) fn review_open(&self, session: &SessionId) -> Option<&'a OpenReview> {
        reviews::open_of(self.sessions.get(session)?)
    }

    /// What of the session waits; all `false` for a session that does not exist. A permission
    /// request counts while it waits, also while its paths are being resolved.
    pub(super) fn waits(&self, session: &SessionId) -> Waits {
        let Some(found) = self.sessions.get(session) else {
            return Waits::default();
        };
        Waits {
            permission: self.permissions.any_of(session),
            proposal: self.undecided.any_of(session),
            gate: found
                .workflow
                .as_ref()
                .is_some_and(|status| status.gate.is_some()),
            question: found.question.is_some(),
            review: reviews::open_of(found).is_some(),
        }
    }

    /// Whether a finished turn of the session leaves it waiting for you: a proposal of it is
    /// undecided, or a gate, a question or a review of it is open. A permission request alone
    /// does not count.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no session has this id.
    pub(super) fn waits_for_you(&self, session: &SessionId) -> Result<bool, AppError> {
        self.session(session)?;
        let waits = self.waits(session);
        Ok(waits.proposal || waits.gate || waits.question || waits.review)
    }

    /// The status `status`, one a session returns to or ends its turn with, as it reads now: an
    /// [`Idle`](Status::Idle) or [`WaitingForYou`](Status::WaitingForYou) becomes
    /// [`WaitingForYou`](Status::WaitingForYou) while the session
    /// [waits for you](Self::waits_for_you), else [`Idle`](Status::Idle); any other status
    /// stays as it is, and only then is nothing asked of the session. Its callers pass the
    /// status a turn ended with, and the status a session returns to once its late permission
    /// requests are answered: the one its turn ended with when they outlasted it, or the one it
    /// had when a request arrived outside a turn. That can be an `Idle` of a session that never
    /// ran a turn, so such a session with a proposal, gate, question or review open returns to
    /// `WaitingForYou` once the request is answered.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no session has this id and `status` is
    /// [`Idle`](Status::Idle) or [`WaitingForYou`](Status::WaitingForYou).
    pub(super) fn reread(&self, session: &SessionId, status: Status) -> Result<Status, AppError> {
        Ok(match status {
            Status::Idle | Status::WaitingForYou if self.waits_for_you(session)? => {
                Status::WaitingForYou
            }
            Status::Idle | Status::WaitingForYou => Status::Idle,
            other => other,
        })
    }

    /// Whether `update` of the agent of `session` is ignored: a
    /// [`TurnStarted`](AgentUpdate::TurnStarted) while a [turn is open](Self::turn_open), which
    /// the session is in already. Only for that update is the turn asked.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no session has this id and `update` is a
    /// [`TurnStarted`](AgentUpdate::TurnStarted).
    pub(super) fn ignores(
        &self,
        session: &SessionId,
        update: &AgentUpdate,
    ) -> Result<bool, AppError> {
        Ok(*update == AgentUpdate::TurnStarted && self.turn_open(session)?)
    }

    /// Whether `session`, whose decided proposal was just taken off the undecided ones, becomes
    /// idle: it does when it [waits for nothing else](Self::waits_for_nothing_else), so it is
    /// [`WaitingForYou`](Status::WaitingForYou), and no gate, question, review, undecided
    /// proposal or permission request of it waits.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no session has this id.
    pub(super) fn idle_after_decision(&self, session: &SessionId) -> Result<bool, AppError> {
        self.waits_for_nothing_else(session)
    }

    /// The status `session` takes once its decided proposal was taken off the undecided ones:
    /// [`Idle`](Status::Idle) when it [is idle after the decision](Self::idle_after_decision),
    /// `None` when it keeps the status it has.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no session has this id.
    pub(super) fn status_after_decision(
        &self,
        session: &SessionId,
    ) -> Result<Option<Status>, AppError> {
        Ok(self.idle_after_decision(session)?.then_some(Status::Idle))
    }

    /// Whether the review of its commits is all `session` waits for you for: it waits for
    /// you with a review open, and no gate, question, undecided proposal or permission
    /// request of it waits as well. `false` for a session that does not exist. It differs from
    /// [`waits_only_for_review`](Self::waits_only_for_review) in that it requires a review to
    /// be open and answers `false`, not an error, for an unknown session.
    pub(super) fn awaits_review(&self, session: &SessionId) -> bool {
        let waits = self.waits(session);
        self.sessions
            .get(session)
            .is_some_and(|found| found.status == Status::WaitingForYou)
            && waits.review
            && !waits.gate
            && !waits.question
            && !waits.proposal
            && !waits.permission
    }

    /// The sessions that [wait only at a review](Self::awaits_review).
    pub(super) fn reviewing(&self) -> HashSet<SessionId> {
        self.sessions
            .all()
            .iter()
            .map(|session| &session.id)
            .filter(|session| self.awaits_review(session))
            .cloned()
            .collect()
    }

    /// Whether `session` waits for you only for a question or a review, if for anything: it
    /// is [`WaitingForYou`](Status::WaitingForYou), and no gate, undecided proposal or
    /// permission request of it waits. An open question and an open review are not asked.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no session has this id.
    pub(super) fn waits_only_for_question_or_review(
        &self,
        session: &SessionId,
    ) -> Result<bool, AppError> {
        let waits = self.waits(session);
        Ok(self.session(session)?.status == Status::WaitingForYou
            && !waits.gate
            && !waits.proposal
            && !waits.permission)
    }

    /// Whether `session`, once what it waited for last was closed, has nothing left to wait
    /// for: it is [`WaitingForYou`](Status::WaitingForYou), and no gate, question, review,
    /// undecided proposal or permission request of it waits. A permission request counts here,
    /// unlike in [`waits_for_you`](Self::waits_for_you), as the session stays at it.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no session has this id.
    fn waits_for_nothing_else(&self, session: &SessionId) -> Result<bool, AppError> {
        let waits = self.waits(session);
        Ok(self.waits_only_for_question_or_review(session)? && !waits.question && !waits.review)
    }

    /// The status `session` takes once the user dismissed its question (closed before it is
    /// asked): [`Idle`](Status::Idle) when it
    /// [waits for nothing else](Self::waits_for_nothing_else), `None` when it keeps the status
    /// it has, also while a review of it is open.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no session has this id.
    pub(super) fn status_after_dismissed_question(
        &self,
        session: &SessionId,
    ) -> Result<Option<Status>, AppError> {
        Ok(self
            .waits_for_nothing_else(session)?
            .then_some(Status::Idle))
    }

    /// The status `session` takes once applying settings superseded its open review:
    /// [`Idle`](Status::Idle) when it [waits only for its review](Self::waits_only_for_review),
    /// `None` when it keeps the status it has.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no session has this id.
    pub(super) fn status_after_superseded_review(
        &self,
        session: &SessionId,
    ) -> Result<Option<Status>, AppError> {
        Ok(self.waits_only_for_review(session)?.then_some(Status::Idle))
    }

    /// Whether `session` waits for you only for its review, if for anything: it
    /// [waits only for a question or a review](Self::waits_only_for_question_or_review) and no
    /// question of it is open. An open review is not asked. It differs from
    /// [`awaits_review`](Self::awaits_review) in that it does not require a review to be open,
    /// and answers [`AppError::UnknownSession`] for an unknown session.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no session has this id.
    pub(super) fn waits_only_for_review(&self, session: &SessionId) -> Result<bool, AppError> {
        Ok(self.waits_only_for_question_or_review(session)? && !self.question_open(session))
    }

    /// Where `child` stands in its workflow: the step of its tree cell, `None` without a
    /// workflow, and what it waits for: its open question, taken from `transcript`, the child's
    /// transcript as far as the caller wants it read, or else its open gate, named by the gate's
    /// word; `None` when neither is open.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists.
    pub(super) fn child_state(
        &self,
        child: &SessionId,
        transcript: Option<&Transcript>,
    ) -> Result<ChildState, AppError> {
        let session = self.session(child)?;
        let step = session
            .workflow
            .as_ref()
            .map(|status| workflow::step_cell(status).label);
        let question = match session.question.clone() {
            Some(open) => transcript
                .and_then(Transcript::open_question)
                .filter(|(id, _)| **id == open)
                .map(|(_, question)| ChildWait::Question(question.clone())),
            None => None,
        };
        let waits = question.or_else(|| {
            self.gate_open(child).map(|(module, kind)| ChildWait::Gate {
                word: workflow::gate_texts(module, &kind).word.to_owned(),
            })
        });
        Ok(ChildState { step, waits })
    }

    /// Whether `child` has an orchestrator to decide its gates and answer its questions: its
    /// parent exists, is an orchestrator and is not archived.
    pub(super) fn delegates(&self, child: &SessionId) -> bool {
        self.session(child)
            .ok()
            .and_then(|session| session.role.parent())
            .and_then(|parent| self.session(parent).ok())
            .is_some_and(|parent| parent.role.is_orchestrator() && parent.archived.is_none())
    }

    /// Whether `session` waits for its orchestrator rather than for the user: it waits for
    /// you at a gate or with a question open, its orchestrator
    /// [decides for it](Self::delegates) and [hears of the wait](Self::wait_heard), and no
    /// permission request of it waits, which stays the user's to answer. A session with a
    /// review open waits for the user, whose decision it is.
    pub(super) fn waits_for_orchestrator(&self, session: &SessionId) -> bool {
        self.session(session)
            .is_ok_and(|waiting| waiting.status == Status::WaitingForYou)
            && (self.gate_open(session).is_some() || self.question_open(session))
            && self.review_open(session).is_none()
            && self.delegates(session)
            && self.wait_heard(session)
            && !self.permissions.any_of(session)
    }

    /// Whether the orchestrator of `child` heard, or will hear, of what the child waits for
    /// now: its last `child waits` told of this very wait, or one is queued for it. A child
    /// whose report failed, at start for instance, keeps its wait for the user instead.
    fn wait_heard(&self, child: &SessionId) -> bool {
        self.session(child).is_ok_and(|session| {
            matches!(self.wait_reported(child), Ok(true))
                || session.role.parent().is_some_and(|parent| {
                    self.turns
                        .deferred(parent)
                        .any(|generated| is_wait_of(generated, child))
                })
        })
    }

    /// Whether the wait `child` has now is the one its orchestrator was last told of: its
    /// [mark](Self::wait_mark) equals the one the session reports as told, and both are `None`
    /// when it waits for nothing and nothing was told.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no session has this id.
    pub(super) fn wait_reported(&self, child: &SessionId) -> Result<bool, AppError> {
        let mark = self.wait_mark(child);
        Ok(mark == self.session(child)?.wait_reported)
    }

    /// The sessions that [wait for their orchestrator](Self::waits_for_orchestrator).
    pub(super) fn delegated(&self) -> HashSet<SessionId> {
        self.sessions
            .all()
            .iter()
            .map(|session| &session.id)
            .filter(|session| self.waits_for_orchestrator(session))
            .cloned()
            .collect()
    }

    /// The children of `orchestrator` that wait and were not reported yet: each is not in a
    /// turn, waits for you with a gate or a question open, and its wait is neither the one
    /// whose `child waits` last started a turn of the orchestrator nor already queued for it.
    pub(super) fn unreported_waits(&self, orchestrator: &SessionId) -> Vec<SessionId> {
        self.sessions
            .all()
            .iter()
            .filter(|child| {
                child.role.parent() == Some(orchestrator) && child.status == Status::WaitingForYou
            })
            .filter(|child| self.in_turn(&child.id).is_ok_and(|busy| !busy))
            .filter(|child| {
                self.wait_mark(&child.id).is_some()
                    && matches!(self.wait_reported(&child.id), Ok(false))
            })
            .filter(|child| {
                !self
                    .turns
                    .deferred(orchestrator)
                    .any(|generated| is_wait_of(generated, &child.id))
            })
            .map(|child| child.id.clone())
            .collect()
    }

    /// The mark of what `child` waits for now: its open question, or else its open gate;
    /// `None` when neither is open or the child does not exist.
    pub(super) fn wait_mark(&self, child: &SessionId) -> Option<WaitMark> {
        let session = self.session(child).ok()?;
        if let Some(question) = &session.question {
            return Some(WaitMark::Question(question.clone()));
        }
        let gate = session.workflow.as_ref()?.gate.as_ref()?;
        Some(WaitMark::Gate { since: gate.since })
    }

    /// Whether the session is archived.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no session has this id.
    pub(super) fn is_archived(&self, session: &SessionId) -> Result<bool, AppError> {
        Ok(self.session(session)?.archived.is_some())
    }

    /// Whether the session takes no generated prompt for now: its project is closed, the
    /// session is archived, it waits at a gate of its own, or it has a question or a review
    /// open. Its generated prompts wait until it is reopened or restored, or its gate was
    /// decided, its question answered or dismissed or its review decided: a child result would
    /// otherwise drive an orchestrator past its gate, a follow-up would drive a child past the
    /// gate or question its orchestrator is about to decide, or past the review the user is
    /// about to decide, and a turn either started could supersede the question and lose the
    /// pending answer.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists and
    /// [`AppError::UnknownProject`] when its project does not exist.
    pub(super) fn parked(&self, session: &SessionId) -> Result<bool, AppError> {
        let parked = self.session(session)?;
        Ok(self.project(&parked.project)?.closed
            || parked.archived.is_some()
            || self.gate_open(session).is_some()
            || parked.question.is_some()
            || self.review_open(session).is_some())
    }

    /// Whether a generated prompt may start a turn of the session now: it is not
    /// [in a turn](Self::in_turn), it is not [parked](Self::parked), and no older generated
    /// prompt waits for it.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists and
    /// [`AppError::UnknownProject`] when its project does not exist.
    pub(super) fn may_start_generated(&self, session: &SessionId) -> Result<bool, AppError> {
        let nothing_deferred = self.turns.deferred(session).next().is_none();
        Ok(!self.in_turn(session)? && !self.parked(session)? && nothing_deferred)
    }

    /// How many prompts are deferred for `session` that only its stopped turn holds back: its
    /// latest turn was stopped or ended as cancelled, it is not [in a turn](Self::in_turn) and
    /// not [parked](Self::parked). `None` when it holds none that way.
    ///
    /// # Errors
    ///
    /// For a session that was stopped with prompts deferred, returns
    /// [`AppError::UnknownSession`] when no such session exists and
    /// [`AppError::UnknownProject`] when its project does not exist.
    pub(super) fn held_after_stop(&self, session: &SessionId) -> Result<Option<usize>, AppError> {
        let held = self.turns.deferred(session).count();
        let holds = held > 0
            && self.turns.was_stopped(session)
            && !self.in_turn(session)?
            && !self.parked(session)?;
        Ok(holds.then_some(held))
    }

    /// The parent and the repository of `child` when its turn can report to a parent: it has a
    /// parent and a repository scope. `None` for a session without a parent, for a
    /// project-scoped session, which is never a child, and for one that does not exist.
    pub(super) fn reports_to(
        &self,
        child: &SessionId,
    ) -> Option<(&'a SessionId, &'a RepositoryId)> {
        let session = self.sessions.get(child)?;
        match (session.role.parent(), &session.scope) {
            (Some(parent), Scope::Repository(repository)) => Some((parent, repository)),
            _ => None,
        }
    }

    /// Whether `session` can be resumed: it is [`Interrupted`](Status::Interrupted) and it does
    /// not [wait for you](Self::waits_for_you), so no gate, question, review or proposal of it
    /// waits for the user's answer. `false` for a session that does not exist.
    pub(super) fn resumable(&self, session: &SessionId) -> bool {
        self.sessions
            .get(session)
            .is_some_and(|found| found.status == Status::Interrupted)
            && self.waits_for_you(session).is_ok_and(|waits| !waits)
    }

    /// Every session that is [`Interrupted`](Status::Interrupted), not archived and of a
    /// project that exists and is open, in the order they were added.
    pub(super) fn interrupted(&self) -> Vec<SessionId> {
        self.sessions
            .all()
            .iter()
            .filter(|session| {
                session.status == Status::Interrupted
                    && session.archived.is_none()
                    && self
                        .project(&session.project)
                        .is_ok_and(|project| !project.closed)
            })
            .map(|session| session.id.clone())
            .collect()
    }

    /// Whether the end of a turn of `child`, a session with a parent and a repository scope,
    /// reports nothing to the parent: the turn `ended` (did not fail) with a gate or a question
    /// of the child open and no orchestrator that [decides for it](Self::delegates), or with a
    /// review of the child open.
    pub(super) fn reports_nothing(&self, child: &SessionId, ended: bool) -> bool {
        ended
            && (((self.gate_open(child).is_some() || self.question_open(child))
                && !self.delegates(child))
                || self.review_open(child).is_some())
    }
}

#[cfg(test)]
mod tests;
