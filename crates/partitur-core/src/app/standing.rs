//! Where a session stands: whether it is in a turn, what it waits for, and what a finished turn
//! of it leaves. Each is a pure query over shared references to the sessions, their permission
//! requests, their undecided proposals and the state of their turns; the router builds a
//! [`Standing`] where it asks one of them.

use crate::app::AppError;
use crate::app::permissions::Permissions;
use crate::app::reviews;
use crate::app::sessions::Sessions;
use crate::app::turns::Turns;
use crate::app::undecided::Undecided;
use crate::ids::SessionId;
use crate::review::OpenReview;
use crate::session::{Session, Status};
use crate::workflow::{GateKind, ModuleId};

/// The components the rules about where a session stands read.
pub(super) struct Standing<'a> {
    sessions: &'a Sessions,
    permissions: &'a Permissions,
    undecided: &'a Undecided,
    #[expect(dead_code, reason = "no rule of the standing reads the turns yet")]
    turns: &'a Turns,
}

/// What of a session waits, a field for each thing a session can wait for: each is `true` while
/// that thing of the session waits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
            Status::Idle | Status::Interrupted | Status::Done | Status::Failed => false,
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

    /// Whether the session has a question the user has not closed yet; `false` when the
    /// session does not exist.
    pub(super) fn question_open(&self, session: &SessionId) -> bool {
        self.sessions
            .get(session)
            .is_some_and(|asked| asked.question.is_some())
    }

    /// The review `session` waits for, `None` when none is open or the session does not
    /// exist.
    pub(super) fn review_open(&self, session: &SessionId) -> Option<&'a OpenReview> {
        reviews::open_of(self.sessions.get(session)?)
    }

    /// What of the session waits; all `false` for a session that does not exist. A permission
    /// request counts while it waits, also while its paths are being resolved.
    pub(super) fn waits(&self, session: &SessionId) -> Waits {
        if self.sessions.get(session).is_none() {
            return Waits {
                permission: false,
                proposal: false,
                gate: false,
                question: false,
                review: false,
            };
        }
        Waits {
            permission: self.permissions.any_of(session),
            proposal: self.undecided.any_of(session),
            gate: self.gate_open(session).is_some(),
            question: self.question_open(session),
            review: self.review_open(session).is_some(),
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

    /// Whether the review of its commits is all `session` waits for you for: it waits for
    /// you with a review open, and no gate, question, undecided proposal or permission
    /// request of it waits as well. `false` for a session that does not exist.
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
}

#[cfg(test)]
mod tests;
