//! The workflow reports of a session: an agent's reports are appended to the session's
//! history and folded into the view stored with the session, and that view is rebuilt from
//! the history whenever it has fallen behind. A gate the agent opens is closed only by the
//! user, by approving it or by prompting the session, or by an orchestrator for its child.
//! The next gate the user is taken to is one the user must decide: a child's gate that its
//! orchestrator decides is skipped. An open review counts as a gate there.
//! Closing a child's gate drops the `child waits` prompt still queued for its orchestrator.
//! A superpowers task a child finishes is recorded in its orchestrator's history as well, when
//! the orchestrator follows superpowers too, so the plan it wrote marks the task done.

use super::{App, AppError};
use crate::backend::TurnOrigin;
use crate::ids::SessionId;
use crate::question::QuestionOutcome;
use crate::record::TranscriptRecord;
use crate::review::ReviewDecision;
use crate::session::Status;
use crate::tool_call::ToolAnswer;
use crate::transcript::Transcript;
use crate::workflow::superpowers_v7::Event as SuperpowersV7Event;
use crate::workflow::{
    self, Decider, GateCloser, GateKind, ModuleEvent, ModuleId, WorkflowEvent, WorkflowStatus,
};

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

impl App {
    /// Approves the design, plan or checkpoint the session waits at: the gate closes as
    /// approved by the user, and the session is prompted with the gate's fixed
    /// [approval text](workflow::GateTexts::approval_text) as the user's message, which also
    /// answers a question the session still has open and closes an open review as superseded.
    /// Any
    /// session can be approved, selected or not; one whose backend session is not attached
    /// queues the prompt and is created or loaded, as [`submit_prompt`](Self::submit_prompt)
    /// describes. The gate closes only once the backend has taken the command.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists, [`AppError::Archived`]
    /// when it is archived, [`AppError::UnknownBackend`] when its backend is no longer configured,
    /// [`AppError::TurnInProgress`] when it is in a turn, [`AppError::NoGate`] when no gate is open
    /// and [`AppError::Backend`] when the backend cannot queue the command (nothing changes in
    /// these cases, and the gate stays open).
    pub fn approve_gate(&mut self, session: SessionId) -> Result<(), AppError> {
        self.check_promptable(&session)?;
        let Some((module, kind)) = self.gate_open(&session) else {
            return Err(AppError::NoGate(session));
        };
        let text = workflow::gate_texts(module, &kind).approval_text;
        self.start_turn(
            &session,
            &[TranscriptRecord::UserText(text.to_owned())],
            text.to_owned(),
            Vec::new(),
            TurnOrigin::User,
            Some(Closing {
                by: GateCloser::Approve,
                decider: Decider::User,
                review: Some(ReviewDecision::Superseded),
            }),
        )?;
        self.close_question(
            &session,
            QuestionOutcome::Answered(text.to_owned()),
            Decider::User,
        )
    }

    /// The session that has waited longest at a gate or with a review open: of the sessions
    /// in open projects that are not archived and do not
    /// [wait for their orchestrator](Self::waits_for_orchestrator), the one whose gate opened,
    /// or whose review was requested, first, the older session on a tie. `None` when no such
    /// session waits.
    pub fn next_gate(&self) -> Option<SessionId> {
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

    /// The workflow of the selected session, `None` when no session is selected or it
    /// reports none. Unlike [`session_view`](Self::session_view) it looks at no transcript,
    /// so it is cheap enough to ask on every frame.
    pub fn current_workflow(&self) -> Option<&WorkflowStatus> {
        self.session(self.sessions.current()?)
            .ok()?
            .workflow
            .as_ref()
    }

    /// The kind of the gate the selected session waits at, when it can be approved now: the
    /// session is not archived and not in a turn. `None` otherwise, and when no session is
    /// selected. Cheap enough to ask on every frame, like
    /// [`current_workflow`](Self::current_workflow).
    pub fn approvable_gate(&self) -> Option<GateKind> {
        let id = self.sessions.current()?;
        let session = self.session(id).ok()?;
        let kind = &session.workflow.as_ref()?.gate.as_ref()?.kind;
        let free = session.archived.is_none() && !self.in_turn(id).ok()?;
        free.then(|| kind.clone())
    }

    /// The module and the kind of the gate the session waits at, `None` when no gate is open
    /// or the session does not exist.
    pub(super) fn gate_open(&self, session: &SessionId) -> Option<(ModuleId, GateKind)> {
        let status = self.session(session).ok()?.workflow.as_ref()?;
        Some((status.module(), status.gate.as_ref()?.kind.clone()))
    }

    /// Closes the session's open gate, closed `by` the user or an orchestrator as `decider`
    /// says, in its history and its stored view, and drops the session's `child waits` prompt
    /// still queued for its parent; a session without an open gate is left alone.
    ///
    /// # Errors
    ///
    /// As [`record_workflow`](Self::record_workflow).
    pub(super) fn close_gate(
        &mut self,
        session: &SessionId,
        by: GateCloser,
        decider: Decider,
    ) -> Result<(), AppError> {
        let Some((module, gate)) = self.gate_open(session) else {
            return Ok(());
        };
        self.record_workflow(
            session,
            WorkflowEvent::GateClosed {
                module,
                gate,
                by,
                decider,
            },
        )?;
        self.drop_waits(session);
        Ok(())
    }

    /// Records an agent's workflow report and answers with the text that tells it whether to
    /// stop and wait.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when the session does not exist.
    pub(super) fn workflow_reported(
        &mut self,
        session: &SessionId,
        event: ModuleEvent,
    ) -> Result<ToolAnswer, AppError> {
        let answer = workflow::tool_answer(&event);
        self.record_workflow(session, WorkflowEvent::Reported(event.clone()))?;
        self.tell_orchestrator(session, event)?;
        Ok(Ok(answer.into()))
    }

    /// Records a superpowers task that `child` finished in its orchestrator's history too,
    /// so the plan the orchestrator wrote marks the task done. Only an orchestrator that
    /// follows the superpowers workflow hears of it, and no other report of a child.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when `child` does not exist.
    fn tell_orchestrator(&mut self, child: &SessionId, event: ModuleEvent) -> Result<(), AppError> {
        let ModuleEvent::SuperpowersV7(finished @ SuperpowersV7Event::FinishTask { .. }) = event
        else {
            return Ok(());
        };
        let Some(orchestrator) = self.session(child)?.role.parent().cloned() else {
            return Ok(());
        };
        let follows = self
            .session(&orchestrator)
            .ok()
            .and_then(|session| session.workflow.as_ref())
            .is_some_and(|status| status.module() == ModuleId::SuperpowersV7);
        if !follows {
            return Ok(());
        }
        self.record_workflow(&orchestrator, finished.into())
    }

    /// Appends `event` to the session's history, stamped with the current time, then folds it
    /// into the view stored with the session. The history comes first: the view is only a
    /// cache of it and is rebuilt when a crash leaves it behind.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when the session does not exist.
    pub(super) fn record_workflow(
        &mut self,
        session: &SessionId,
        event: WorkflowEvent,
    ) -> Result<(), AppError> {
        let at = self.clock.now();
        self.apply_update(
            session,
            &TranscriptRecord::Workflow {
                at,
                event: event.clone(),
            },
        )?;
        self.change_session(session.clone(), move |recorded| {
            recorded.workflow = workflow::apply(recorded.workflow.take(), &event, at);
        })
    }

    /// Rebuilds the session's view from `updates` and saves it when it has applied a different
    /// number of workflow events than `transcript` holds. A session that waits for you only
    /// because the stale view had a gate open, which the rebuilt view no longer has, becomes
    /// [`Idle`](Status::Idle): it has no undecided proposal, no open question and no permission
    /// request waiting.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when the session does not exist.
    pub(super) fn refresh_workflow(
        &mut self,
        session: &SessionId,
        transcript: &Transcript,
        updates: &[TranscriptRecord],
    ) -> Result<(), AppError> {
        let applied = self
            .session(session)?
            .workflow
            .as_ref()
            .map_or(0, |view| view.applied);
        if transcript.workflow_events() == applied {
            return Ok(());
        }
        let rebuilt = workflow::rebuild(updates.iter().filter_map(|update| match update {
            TranscriptRecord::Workflow { at, event } => Some((*at, event)),
            _ => None,
        }));
        // A session waits for you after a restart because its stale view had a gate open.
        // When the history closed that gate and nothing else waits for an answer, the session
        // has nothing to wait for.
        let waited_only_for_the_gate = rebuilt.as_ref().is_none_or(|view| view.gate.is_none())
            && self.session(session)?.status == Status::WaitingForYou
            && transcript.pending_proposals().next().is_none()
            && transcript.pending_settings_proposals().next().is_none()
            && self.session(session)?.question.is_none()
            && !self.in_turn(session)?;
        self.change_session(session.clone(), |stale| {
            stale.workflow = rebuilt;
            if waited_only_for_the_gate {
                stale.status = Status::Idle;
            }
        })
    }
}

#[cfg(test)]
mod tests;
