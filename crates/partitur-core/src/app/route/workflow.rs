//! The workflow reports of a session: an agent's reports are appended to the session's
//! history and folded into the view stored with the session, and that view is rebuilt from
//! the history whenever it has fallen behind. A gate the agent opens is closed only by the
//! user, by approving it or by prompting the session, or by an orchestrator for its child.
//! The next gate the user is taken to is one the user must decide: a child's gate that its
//! orchestrator decides is skipped. An open review counts as a gate there.
//! Closing a child's gate drops the `child waits` prompt still queued for its orchestrator.
//! A superpowers task a child finishes is recorded in its orchestrator's history as well, when
//! the orchestrator follows superpowers too, so the plan it wrote marks the task done.
//! Which gate comes next, which one can be approved, which orchestrator hears of a finished
//! task and whether a session waited only for a stale gate are queries of
//! [`Standing`](crate::app::Standing); the view is rebuilt by
//! [`rebuilt`](crate::app::workflow::rebuilt).

use crate::app::prompting::user_records;
use crate::app::workflow::{Closing, rebuilt};
use crate::app::{App, AppError};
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

impl App {
    /// Approves the design, plan or checkpoint the session waits at: the gate closes as
    /// approved by the user, and the session is prompted with the gate's fixed
    /// [approval text](workflow::GateTexts::approval_text) as the user's message, which also
    /// answers a question the session still has open and closes an open review as superseded.
    /// Any session can be approved, selected or not; one whose backend session is not
    /// attached queues the prompt and is created or loaded, as
    /// [`submit_prompt`](Self::submit_prompt) describes. The gate closes only once the backend
    /// has taken the command.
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
            &user_records(text, &[]),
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
    /// that are not archived, do not [wait for their orchestrator](Self::waits_for_orchestrator)
    /// and whose project exists and is open, the one whose gate opened, or whose review was
    /// requested, first, the earlier of the two counting for a session that has both; the
    /// older session on a tie. `None` when no such session waits.
    pub fn next_gate(&self) -> Option<SessionId> {
        self.standing().next_gate()
    }

    /// The workflow of the selected session, `None` when no session is selected or it
    /// reports none. Unlike [`session_view`](Self::session_view) it looks at no transcript,
    /// so it is cheap enough to ask on every frame.
    pub fn current_workflow(&self) -> Option<&WorkflowStatus> {
        self.standing().workflow_of(self.sessions.current()?)
    }

    /// The kind of the gate the selected session waits at, when it can be approved now: the
    /// session is not archived and not in a turn. `None` otherwise, and when no session is
    /// selected. Cheap enough to ask on every frame, like
    /// [`current_workflow`](Self::current_workflow).
    pub fn approvable_gate(&self) -> Option<GateKind> {
        self.standing().approvable_gate(self.sessions.current()?)
    }

    /// [`Standing::gate_open`](crate::app::Standing::gate_open).
    pub(in crate::app) fn gate_open(&self, session: &SessionId) -> Option<(ModuleId, GateKind)> {
        self.standing().gate_open(session)
    }

    /// Closes the session's open gate, closed `by` the user or an orchestrator as `decider`
    /// says, in its history and its stored view, and drops the session's `child waits` prompt
    /// still queued for its parent; a session without an open gate is left alone.
    ///
    /// # Errors
    ///
    /// As [`record_workflow`](Self::record_workflow).
    pub(in crate::app) fn close_gate(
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
    pub(in crate::app) fn workflow_reported(
        &mut self,
        session: &SessionId,
        event: ModuleEvent,
    ) -> Result<ToolAnswer, AppError> {
        let answer = workflow::tool_answer(&event);
        self.record_workflow(session, WorkflowEvent::Reported(event.clone()))?;
        self.tell_orchestrator(session, event)?;
        Ok(Ok(answer.into()))
    }

    /// Records a superpowers task that `child` finished in the history of its
    /// [orchestrator that follows superpowers](crate::app::Standing::superpowers_orchestrator)
    /// too, so the plan the orchestrator wrote marks the task done. No other report of a child
    /// reaches it.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when `child` does not exist.
    fn tell_orchestrator(&mut self, child: &SessionId, event: ModuleEvent) -> Result<(), AppError> {
        let ModuleEvent::SuperpowersV7(finished @ SuperpowersV7Event::FinishTask { .. }) = event
        else {
            return Ok(());
        };
        let Some(orchestrator) = self.standing().superpowers_orchestrator(child)?.cloned() else {
            return Ok(());
        };
        self.record_workflow(&orchestrator, finished.into())
    }

    /// Appends `event` to the session's history, stamped with the current time, then folds it
    /// into the view stored with the session. The history comes first: the view is only a
    /// cache of it and is rebuilt when a crash leaves it behind.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when the session does not exist.
    pub(in crate::app) fn record_workflow(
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
    /// number of workflow events than `transcript` holds. The session becomes
    /// [`Idle`](Status::Idle) as well when it
    /// [waited only for the stale gate](crate::app::Standing::waits_only_for_stale_gate): the
    /// rebuilt view has no gate open, the session is [`WaitingForYou`](Status::WaitingForYou),
    /// `transcript` holds no pending proposal and no pending settings proposal, no question of
    /// it is open and it is not in a turn, so no permission request of it waits. An open review
    /// is not asked.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when the session does not exist.
    pub(in crate::app) fn refresh_workflow(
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
        let rebuilt = rebuilt(updates);
        let rebuilt_has_gate = rebuilt.as_ref().is_some_and(|view| view.gate.is_some());
        let waited_only_for_the_gate =
            self.standing()
                .waits_only_for_stale_gate(session, rebuilt_has_gate, transcript)?;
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
