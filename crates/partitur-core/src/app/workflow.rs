//! The plain values and the pure rules of the workflow reports: [`Closing`], how a prompt
//! that starts a turn closes a gate and an open review; [`rebuilt`], the view a session's
//! workflow records fold into; [`is_stale`], whether a session's view fell behind its
//! history, and [`Refresh`], what a stale view and the session's status become; and
//! [`orchestrator_record`], which report of a child its orchestrator's history records. The
//! handlers that record reports, close gates and refresh a stale view are in
//! `app/route/workflow.rs`; the rules about which gate the user is taken to, which one can be
//! approved, which orchestrator hears of a finished task and whether a session waited only for
//! a stale gate are queries of [`Standing`](crate::app::Standing).

use super::AppError;
use crate::record::TranscriptRecord;
use crate::review::ReviewDecision;
use crate::session::{Session, Status};
use crate::transcript::Transcript;
use crate::workflow::superpowers_v7::Event as SuperpowersV7Event;
use crate::workflow::{self, Decider, GateCloser, ModuleEvent, WorkflowEvent, WorkflowStatus};

/// How and by whom a gate, and an open review, are closed by the prompt that starts a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Closing {
    /// How the gate is answered.
    pub by: GateCloser,
    /// Who answers it.
    pub decider: Decider,
    /// How the session's open review closes; `None` leaves it open.
    pub review: Option<ReviewDecision>,
}

impl Closing {
    /// The close of the user's prompt: the gate answered `by` the user, and the open review
    /// closed as `review`.
    pub(super) fn by_user(by: GateCloser, review: ReviewDecision) -> Self {
        Self {
            by,
            decider: Decider::User,
            review: Some(review),
        }
    }

    /// The close of the user's approval of a gate or answer to a question: the gate answered
    /// `by` the user, and the open review closed as [superseded](ReviewDecision::Superseded),
    /// whatever the prompt says.
    pub(super) fn answer(by: GateCloser) -> Self {
        Self::by_user(by, ReviewDecision::Superseded)
    }

    /// The close of an orchestrator's prompt to its child: the gate answered `by` the
    /// orchestrator, and the open review left open, as only the user closes a review.
    pub(super) fn by_orchestrator(by: GateCloser) -> Self {
        Self {
            by,
            decider: Decider::Orchestrator,
            review: None,
        }
    }

    /// Whether the close supersedes the session's undecided proposals: it does when the user
    /// closes, not when an orchestrator does.
    pub(super) fn supersedes(self) -> bool {
        self.decider == Decider::User
    }
}

/// The workflow view rebuilt from the workflow records among `updates`, each folded in, in
/// order, with the time it was recorded; `None` when `updates` hold no workflow record.
pub(super) fn rebuilt(updates: &[TranscriptRecord]) -> Option<WorkflowStatus> {
    workflow::rebuild(updates.iter().filter_map(|update| match update {
        TranscriptRecord::Workflow { at, event } => Some((*at, event)),
        _ => None,
    }))
}

/// Whether `view`, a session's stored workflow view, is stale against `transcript`, its
/// loaded history: it has applied a different number of workflow events than `transcript`
/// holds, no view counting as none applied.
pub(super) fn is_stale(view: Option<&WorkflowStatus>, transcript: &Transcript) -> bool {
    transcript.workflow_events() != view.map_or(0, |view| view.applied)
}

/// What a stale workflow view and the session's status become: the view rebuilt from the
/// history, and the status the session takes, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Refresh {
    /// The view [`rebuilt`] from the history.
    view: Option<WorkflowStatus>,
    /// [`Idle`](Status::Idle) for a session that waited only for the stale gate, else `None`,
    /// which leaves the status as it is.
    status: Option<Status>,
}

impl Refresh {
    /// The refresh of a view from `updates`, the history's records: the view is
    /// [`rebuilt`] from them, and the session becomes [`Idle`](Status::Idle) when
    /// `waited_only_for_gate`, asked whether the rebuilt view has a gate open, answers that the
    /// session waited only for the stale gate.
    ///
    /// # Errors
    ///
    /// Returns the error `waited_only_for_gate` returns.
    pub(super) fn of(
        updates: &[TranscriptRecord],
        waited_only_for_gate: impl FnOnce(bool) -> Result<bool, AppError>,
    ) -> Result<Self, AppError> {
        let view = rebuilt(updates);
        let has_gate = view.as_ref().is_some_and(|view| view.gate.is_some());
        let status = waited_only_for_gate(has_gate)?.then_some(Status::Idle);
        Ok(Self { view, status })
    }

    /// Writes the refresh into `session`: its workflow view, and its status when it takes
    /// one. Nothing else changes, not even its last activity.
    pub(super) fn apply(self, session: &mut Session) {
        session.workflow = self.view;
        if let Some(status) = self.status {
            session.status = status;
        }
    }
}

/// The event a report `event` of a child records in its orchestrator's history: a
/// superpowers task the child finished; `None` for every other report.
pub(super) fn orchestrator_record(event: ModuleEvent) -> Option<WorkflowEvent> {
    match event {
        ModuleEvent::SuperpowersV7(finished @ SuperpowersV7Event::FinishTask { .. }) => {
            Some(finished.into())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests;
