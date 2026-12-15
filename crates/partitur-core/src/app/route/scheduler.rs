//! The prompts Partitur writes to a session on its own: the wake of an orchestrator, a prompt
//! an orchestrator sends its child, a child's result and a child's title proposal. A child's
//! finished turn reaches its parent as a prompt. Generated prompts for a busy session wait for
//! its turn to end and then go out one per turn, in the order they came, but for one
//! exception: a child's newer title proposal takes the place of its older one still waiting,
//! and a title proposal that goes out from the queue carries the child's title as it is then.
//!
//! A session is parked, and its generated prompts wait, while its project is closed, while it
//! is archived, while it waits at a gate of its own and while it has a question or a review
//! open; they go out once it is reopened or restored, or its gate was decided, its question
//! answered or dismissed or its review decided.
//!
//! Every child result carries where the child stands in its workflow. A child whose turn ends
//! at a gate or with a question open does not wait for the user while it has a live
//! orchestrator: the orchestrator hears at once, with a `child waits` prompt. A child whose
//! turn ends with a review open waits for the user whatever its orchestrator, which hears
//! nothing of that turn: it hears of the child's next turn, once the user decided.
//!
//! Such a child [waits for its orchestrator](App::waits_for_orchestrator) rather than for the
//! user, so the tree and `G` do not count it as asking the user, unless a permission request
//! of it waits: that stays the user's to answer.
//!
//! The user can still decide in the child: that drops the child's `child waits` still queued.
//! An orchestrator with a question to the user open is parked so until the question is
//! answered or dismissed. A child that waits while its orchestrator is archived
//! keeps its wait for the user until the orchestrator is restored, which then hears of it.
//! Which wait went out is stored with the child, so after a restart a wait still open that
//! never reached the orchestrator is reported, and one that did is not reported twice.
//!
//! The prompts themselves are [`Generated`]; the rules of where a session stands that decide
//! when they go out and what they report are queries of
//! [`Standing`](crate::app::Standing).

use std::collections::HashSet;

use crate::app::generated::{Generated, NO_FINAL_MESSAGE, final_message, is_wait_of, refreshed};
use crate::app::transcripts::AfterLoad;
use crate::app::{App, AppError};
use crate::backend::{ChildOutcome, ChildState, StopReason, TurnOrigin};
use crate::ids::SessionId;
use crate::session::WaitMark;
use crate::transcript::Transcript;

impl App {
    /// [`Standing::child_state`](crate::app::Standing::child_state) with the open question
    /// read from the child's loaded transcript.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists.
    pub(in crate::app) fn child_state(&self, child: &SessionId) -> Result<ChildState, AppError> {
        self.standing().child_state(child, self.transcript(child))
    }

    /// Whether `session` waits for its orchestrator rather than for the user: it waits for
    /// you at a gate or with a question open, its orchestrator decides for it (its parent is
    /// an orchestrator that is not archived) and has heard of this very wait, or a
    /// `child waits` for it is queued, and no permission request of it waits, which stays the
    /// user's to answer. A session with a review open waits for the user, whose decision it
    /// is. `false` for a session that does not exist.
    pub fn waits_for_orchestrator(&self, session: &SessionId) -> bool {
        self.standing().waits_for_orchestrator(session)
    }

    /// [`Standing::delegated`](crate::app::Standing::delegated).
    pub(in crate::app) fn delegated(&self) -> HashSet<SessionId> {
        self.standing().delegated()
    }

    /// [`Standing::wait_mark`](crate::app::Standing::wait_mark).
    pub(in crate::app) fn wait_mark(&self, child: &SessionId) -> Option<WaitMark> {
        self.standing().wait_mark(child)
    }

    /// Reports to every orchestrator the children of it that wait and were not reported yet,
    /// as [`report_waiting_children`](Self::report_waiting_children) does for one; meant to be
    /// called once, after [`load`](Self::load). It takes up a `child waits` that was queued
    /// when Partitur closed, and a wait an older version held for the user. A child whose
    /// report fails is skipped and keeps waiting for the user; the others are reported all
    /// the same.
    ///
    /// # Errors
    ///
    /// Returns the first error a child's report ran into, as
    /// [`report_to_parent`](Self::report_to_parent) describes them.
    pub fn report_waiting_at_start(&mut self) -> Result<(), AppError> {
        let orchestrators: Vec<SessionId> = self
            .sessions
            .all()
            .iter()
            .filter(|session| session.role.is_orchestrator())
            .map(|session| session.id.clone())
            .collect();
        let mut first = None;
        for orchestrator in orchestrators {
            for child in self.standing().unreported_waits(&orchestrator) {
                if let Err(error) = self.report_wait(&child) {
                    first.get_or_insert(error);
                }
            }
        }
        first.map_or(Ok(()), Err)
    }

    /// Reports to `orchestrator` every child of it that waits and was not reported yet, as
    /// [`report_to_parent`](Self::report_to_parent) reports a turn that ended at a gate or
    /// with a question open. Such a child is one of
    /// [`Standing::unreported_waits`](crate::app::Standing::unreported_waits). A child
    /// without an orchestrator that [decides for it](crate::app::Standing::delegates) still
    /// reports nothing.
    ///
    /// The origin and the stop reason of the child's last turn are not stored, so the report
    /// names the turn as started by the orchestrator and ended normally
    /// ([`TurnOrigin::Orchestrator`], [`StopReason::EndTurn`]).
    ///
    /// This takes up what a child held for the user while it had no live orchestrator.
    ///
    /// # Errors
    ///
    /// As [`report_to_parent`](Self::report_to_parent); the children after the one that
    /// failed are not reported then.
    pub(in crate::app) fn report_waiting_children(
        &mut self,
        orchestrator: &SessionId,
    ) -> Result<(), AppError> {
        for child in self.standing().unreported_waits(orchestrator) {
            self.report_wait(&child)?;
        }
        Ok(())
    }

    /// Reports the wait of `child` to its parent, as a turn the orchestrator started that
    /// ended normally.
    ///
    /// # Errors
    ///
    /// As [`report_to_parent`](Self::report_to_parent).
    fn report_wait(&mut self, child: &SessionId) -> Result<(), AppError> {
        self.report_to_parent(
            child,
            ChildOutcome::Ended(StopReason::EndTurn),
            TurnOrigin::Orchestrator,
        )
    }

    /// Drops the `child waits` prompts of `child` still queued for its parent: the wait they
    /// report was decided in the child.
    pub(in crate::app) fn drop_waits(&mut self, child: &SessionId) {
        let Some(parent) = self
            .session(child)
            .ok()
            .and_then(|session| session.role.parent().cloned())
        else {
            return;
        };
        self.turns
            .drop_deferred(&parent, |generated| is_wait_of(generated, child));
    }

    /// Starts a turn with `generated` when the session
    /// [may start one](crate::app::Standing::may_start_generated): it is not in a turn
    /// (neither running nor waiting for a permission answer; an orchestrator waiting only for
    /// the decision on its proposal is free), it is not parked and no prompt is deferred for it
    /// yet. Else it queues `generated` behind the prompts already deferred, so generated prompts
    /// go out in arrival order. Returns whether it went out now. A session of a closed project
    /// never starts a turn on its own: its queue waits until the project is open again and a
    /// turn of the session ends.
    ///
    /// A generated turn counts as started by the orchestrator: a prompt from an orchestrator
    /// is, and the others go to orchestrators, which have no parent to report the origin to.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists,
    /// [`AppError::UnknownProject`] when its project does not exist and [`AppError::Backend`]
    /// when the backend cannot queue the prompt.
    pub(in crate::app) fn deliver(
        &mut self,
        session: &SessionId,
        generated: Generated,
    ) -> Result<bool, AppError> {
        if !self.standing().may_start_generated(session)? {
            self.turns.defer(session, generated);
            return Ok(false);
        }
        self.start_generated(session, &generated)?;
        Ok(true)
    }

    /// Sends the oldest prompt deferred for `session`, if any, [`refreshed`], unless
    /// the session is [parked](crate::app::Standing::parked).
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists,
    /// [`AppError::UnknownProject`] when its project does not exist and [`AppError::Backend`]
    /// when the backend cannot queue the prompt.
    pub(in crate::app) fn deliver_next(&mut self, session: &SessionId) -> Result<(), AppError> {
        if self.standing().parked(session)? {
            return Ok(());
        }
        let Some(generated) = self.turns.next(session) else {
            return Ok(());
        };
        let generated = refreshed(generated, &self.sessions);
        self.start_generated(session, &generated)
    }

    /// Settles the end of the session's turn, however it ended: git is read again for the
    /// Env tab when it shows the session, its [pending settings apply](Self::apply_pending),
    /// the session reports `outcome` to its parent with the turn's origin (the user's when
    /// none was recorded), then, when `drain` is set, its next deferred prompt goes out. So
    /// the result names the settings that applied, and a follow-up queued for the session
    /// runs on them; settings that could not be applied hold up neither.
    ///
    /// # Errors
    ///
    /// As [`apply_pending`](Self::apply_pending), [`report_to_parent`](Self::report_to_parent)
    /// and [`deliver_next`](Self::deliver_next); an error applying the settings is returned
    /// once the rest is done.
    pub(in crate::app) fn settle_turn(
        &mut self,
        session: &SessionId,
        outcome: ChildOutcome,
        drain: bool,
    ) -> Result<(), AppError> {
        self.recheck_env_git(session);
        let applied = self.apply_pending(session);
        let origin = self.turns.take_origin(session).unwrap_or(TurnOrigin::User);
        self.report_to_parent(session, outcome, origin)?;
        if drain {
            self.deliver_next(session)?;
        }
        applied
    }

    /// A child's turn that `origin` started ended with `outcome`: its final message goes to
    /// its parent. A session without a parent reports to nobody, and so does a
    /// project-scoped session, which is never a child.
    ///
    /// The result carries the child's [`child_state`](Self::child_state); the line naming the
    /// settings that applied when a turn ended is added once a result
    /// [goes out](Self::start_generated). A turn that ended
    /// with the child waiting at a gate, or with a question of the child's open, reaches a
    /// parent that [decides for it](crate::app::Standing::delegates) as a `child waits`
    /// prompt, so the orchestrator decides the gate or answers the question. A `child waits` still
    /// queued when the user decides the gate or answers the question in the child is dropped.
    /// Without such a parent it reports nothing: the user decides the gate or answers the
    /// question, and the next turn that ends with neither open reports its own final message;
    /// once the orchestrator is restored, or on the next start, a wait still open reaches it
    /// after all ([`report_waiting_children`](Self::report_waiting_children),
    /// [`report_waiting_at_start`](Self::report_waiting_at_start)). A failed turn is reported
    /// as a child result whatever gate or question is open, with its step but no wait. A turn
    /// that ended with a review of the child open reports nothing to any parent, not even a
    /// `child waits`: the user decides the review, and the child's next turn that ends with
    /// none open reports its own final message.
    ///
    /// The result is made once the child's transcript is loaded, which holds its final
    /// message, and delivered once the parent's is, so the parent's undecided proposals from
    /// before a restart are known: the turn the result starts then ends waiting for you
    /// instead of done. Either load runs in the background when it is needed.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when `child` does not exist, and what
    /// [`report_loaded`](Self::report_loaded) returns when the child's transcript is loaded.
    pub(in crate::app) fn report_to_parent(
        &mut self,
        child: &SessionId,
        outcome: ChildOutcome,
        origin: TurnOrigin,
    ) -> Result<(), AppError> {
        self.session(child)?;
        if self.standing().reports_to(child).is_none() {
            return Ok(());
        }
        self.with_transcript(
            child,
            AfterLoad::Report {
                outcome,
                origin,
                seen: 0,
            },
        )
    }

    /// Reports the turn of `child` that `origin` started and that ended with `outcome`, as
    /// [`report_to_parent`](Self::report_to_parent) describes, now that the child's
    /// transcript is loaded; it reports nothing when
    /// [`Standing::reports_nothing`](crate::app::Standing::reports_nothing) holds. The
    /// final message and the open question are read from `at_end`, the child's transcript as it
    /// stood when the turn ended, or else from its loaded one: a prompt that went out after
    /// the turn ended may be in that already.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when `child` or its parent does not exist and
    /// [`AppError::Backend`] when the backend cannot queue the prompt.
    pub(in crate::app) fn report_loaded(
        &mut self,
        child: &SessionId,
        outcome: ChildOutcome,
        origin: TurnOrigin,
        at_end: Option<&Transcript>,
    ) -> Result<(), AppError> {
        let session = self.session(child)?;
        let Some((parent, repository)) = self.standing().reports_to(child) else {
            return Ok(());
        };
        let ended = matches!(outcome, ChildOutcome::Ended(_));
        if self.standing().reports_nothing(child, ended) {
            return Ok(());
        }
        let (parent, repository, title) =
            (parent.clone(), repository.clone(), session.title.clone());
        let at_end = at_end.or_else(|| self.transcript(child));
        let mut state = self.standing().child_state(child, at_end)?;
        if !ended {
            state.waits = None;
        }
        let result = Generated::ChildResult {
            child: child.clone(),
            repository,
            title,
            origin,
            outcome,
            text: at_end.map_or_else(|| NO_FINAL_MESSAGE.to_owned(), final_message),
            state,
            settings: None,
        };
        self.with_transcript(&parent, AfterLoad::Deliver(result))
    }

    /// The final message of `child`'s latest turn, as [`final_message`] reads it from its
    /// transcript, which the caller has loaded.
    pub(in crate::app) fn final_message_of(&self, child: &SessionId) -> String {
        self.transcript(child)
            .map_or_else(|| NO_FINAL_MESSAGE.to_owned(), final_message)
    }

    /// Starts a turn of `session` with `generated`, as [`deliver`](Self::deliver) describes.
    /// A `child waits` prompt marks the child's wait as [reported](crate::Session::wait_reported)
    /// once it went out. A child result or `child waits` carries the line naming the settings
    /// that applied to the child since its last report went out, which the child keeps until
    /// one does: a turn whose report is held back or never made passes it on to the next.
    pub(in crate::app) fn start_generated(
        &mut self,
        session: &SessionId,
        generated: &Generated,
    ) -> Result<(), AppError> {
        let mut generated = generated.clone();
        if let Generated::ChildResult {
            child, settings, ..
        } = &mut generated
            && settings.is_none()
        {
            *settings = self.turns.take_applied(child);
        }
        let generated = &generated;
        let started = self.start_turn(
            session,
            &[generated.record()],
            generated.text(),
            Vec::new(),
            TurnOrigin::Orchestrator,
            None,
        );
        if let Err(error) = started {
            // The result did not go out: the child keeps the line for the next one.
            if let Generated::ChildResult {
                child,
                settings: Some(line),
                ..
            } = generated
            {
                self.turns.keep_applied(child, line.clone());
            }
            return Err(error);
        }
        if let Generated::ChildResult { child, state, .. } = generated
            && state.waits.is_some()
        {
            let mark = self.wait_mark(child);
            self.change_session(child.clone(), |waiting| waiting.wait_reported = mark)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
