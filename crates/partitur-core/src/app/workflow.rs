//! The plain values and the pure rebuild of the workflow reports: [`Closing`], how a prompt
//! that starts a turn closes a gate and an open review, and [`rebuilt`], the view a session's
//! workflow records fold into. The handlers that record reports, close gates and refresh a
//! stale view are in `app/route/workflow.rs`; the rules about which gate the user is taken to,
//! which one can be approved, which orchestrator hears of a finished task and whether a session
//! waited only for a stale gate are queries of [`Standing`](crate::app::Standing).

use crate::record::TranscriptRecord;
use crate::review::ReviewDecision;
use crate::workflow::{self, Decider, GateCloser, WorkflowStatus};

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

#[cfg(test)]
mod tests;
