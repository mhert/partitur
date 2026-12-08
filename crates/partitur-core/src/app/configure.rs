//! Applying the settings the user approved for a child: its backend, model, effort and review
//! mode. A child in a turn keeps them pending until the turn ends; otherwise they apply at
//! once, to its agent when one is attached or starting, and onto the session record when
//! none is, which the next agent start then honours.

use super::{App, AppError};
use crate::backend::ConfigCategory;
use crate::child_settings::{ChildSettings, ConfigOutcome};
use crate::ids::{ConfigValueId, SessionId};
use crate::record::TranscriptRecord;
use crate::review::ReviewDecision;
use crate::session::Status;
use crate::workflow::Decider;

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the approval of the settings card and the end of a child's turn apply them"
    )
)]
impl App {
    /// Applies `settings` to `child`: a child [in a turn](Self::in_turn) keeps them as its
    /// pending settings, replacing any pending before, and the outcome is
    /// [`AfterTurn`](ConfigOutcome::AfterTurn); any other child gets them at once, as
    /// [`apply_now`](Self::apply_now) describes.
    ///
    /// # Errors
    ///
    /// As [`apply_now`](Self::apply_now); [`AppError::UnknownSession`] when `child` does not
    /// exist.
    pub(super) fn apply_settings(
        &mut self,
        child: &SessionId,
        settings: ChildSettings,
    ) -> Result<ConfigOutcome, AppError> {
        if self.in_turn(child)? {
            self.change_session(child.clone(), |pending| {
                pending.pending_settings = Some(settings);
            })?;
            return Ok(ConfigOutcome::AfterTurn);
        }
        self.apply_now(child, settings)
    }

    /// Applies `settings` to `child` now and drops its pending settings; a setting equal to
    /// the session's own changes nothing.
    ///
    /// The review mode comes first: turning reviews off closes an open review as
    /// [superseded](ReviewDecision::Superseded) by the user, turning them on in a session
    /// with no review state reads its start commit, and either way the child's next prompt
    /// starts with a note of the new mode. Then the backend: a child whose agent is attached
    /// or starting [switches](Self::switch_backend) to the new one, and the model and effort
    /// are recorded for the [re-application](Self::reapply_choices) on attach; a child
    /// without one gets the backend, model and effort written onto its record, with the
    /// switch notice when its transcript has entries. On the same backend an attached agent
    /// is asked to switch model and effort (the agent default sends nothing; a new effort
    /// waits for the options of a new model), and without one they are recorded. Last, a
    /// child whose open review was superseded is
    /// [released from it](Self::release_from_review).
    ///
    /// Returns [`Applied`](ConfigOutcome::Applied) when the child's agent is attached or
    /// starting, and [`Recorded`](ConfigOutcome::Recorded) when only the record changed.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when `child` does not exist,
    /// [`AppError::UnknownBackend`] when the new backend is not configured, [`AppError::Store`]
    /// when the child's history could not be read and [`AppError::Backend`] when the backend
    /// cannot queue a command. A start commit git cannot read is noted in the child's
    /// transcript and is no error here.
    pub(super) fn apply_now(
        &mut self,
        child: &SessionId,
        settings: ChildSettings,
    ) -> Result<ConfigOutcome, AppError> {
        let ChildSettings {
            backend,
            model,
            effort,
            review,
        } = settings;
        let starting = self.attached(child) || self.requests.any_for(child);
        if self.session(child)?.backend != backend && !self.is_configured(&backend) {
            return Err(AppError::UnknownBackend(backend));
        }
        let superseded = self.apply_review(child, review)?;
        if self.session(child)?.backend == backend {
            self.apply_config(child, model, effort)?;
        } else if starting {
            self.switch_backend(child.clone(), backend)?;
            self.change_session(child.clone(), |switched| {
                switched.model = model;
                switched.effort = effort;
            })?;
        } else {
            if self.has_entries(child)? {
                let notice =
                    format!("switched to {backend}; the new agent has no memory of earlier turns");
                self.apply_update(child, &TranscriptRecord::Notice(notice))?;
            }
            self.change_session(child.clone(), |recorded| {
                recorded.backend = backend;
                recorded.backend_session = None;
                recorded.instructions_injected = false;
                recorded.model = model;
                recorded.effort = effort;
            })?;
        }
        if self.session(child)?.pending_settings.is_some() {
            self.change_session(child.clone(), |applied| applied.pending_settings = None)?;
        }
        if superseded {
            self.release_from_review(child)?;
        }
        Ok(if starting {
            ConfigOutcome::Applied
        } else {
            ConfigOutcome::Recorded
        })
    }

    /// The settings `child` runs once its pending change applies: the pending settings when
    /// it has some, else its own.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when `child` does not exist.
    pub(super) fn effective_settings(&self, child: &SessionId) -> Result<ChildSettings, AppError> {
        let session = self.session(child)?;
        Ok(session
            .pending_settings
            .clone()
            .unwrap_or_else(|| ChildSettings {
                backend: session.backend.clone(),
                model: session.model.clone(),
                effort: session.effort.clone(),
                review: session.review,
            }))
    }

    /// Sets the review mode of `child` to `review` when it differs, as
    /// [`apply_now`](Self::apply_now) describes; returns whether an open review was
    /// superseded.
    fn apply_review(
        &mut self,
        child: &SessionId,
        review: crate::review::ReviewMode,
    ) -> Result<bool, AppError> {
        let session = self.session(child)?;
        if session.review == review {
            return Ok(false);
        }
        let unstarted = session.review_state.is_none();
        let superseded = review.is_none() && self.review_open(child).is_some();
        if superseded {
            self.close_review(child, ReviewDecision::Superseded, Decider::User)?;
        }
        self.change_session(child.clone(), |changed| {
            changed.review = review;
            changed.review_note = true;
        })?;
        if !review.is_none() && unstarted {
            match self.queue_start_commit(child) {
                // The refusal is noted in the child's transcript; the review state starts
                // with the first review then.
                Ok(()) | Err(AppError::Git(_)) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(superseded)
    }

    /// Lets `child` go on after its open review was superseded, as
    /// [`cancel_question`](Self::cancel_question) does after a dismissed question: a child
    /// that waited for you only for the review is [`Done`](Status::Done), and a child not in a
    /// turn takes the oldest generated prompt the review held back. Nothing is reported to
    /// its orchestrator, which hears from the child again after its next turn.
    fn release_from_review(&mut self, child: &SessionId) -> Result<(), AppError> {
        let waited_only_for_the_review = self.session(child)?.status == Status::WaitingForYou
            && self.gate_open(child).is_none()
            && !self.question_open(child)
            && !self.awaits_decision(child)
            && self.waiting_permissions(child).is_empty();
        if waited_only_for_the_review {
            self.set_status(child.clone(), Status::Done)?;
        }
        if self.in_turn(child)? {
            return Ok(());
        }
        self.deliver_next(child)
    }

    /// Switches `child`'s model and effort on its own backend to `model` and `effort` where
    /// they differ from the ones it records, as [`apply_now`](Self::apply_now) describes.
    fn apply_config(
        &mut self,
        child: &SessionId,
        model: Option<ConfigValueId>,
        effort: Option<ConfigValueId>,
    ) -> Result<(), AppError> {
        let session = self.session(child)?;
        let new_model = session.model != model;
        let new_effort = session.effort != effort;
        if !new_model && !new_effort {
            return Ok(());
        }
        let attached = self.attached(child);
        let mut model_sent = false;
        if let Some(value) = model.as_ref().filter(|_| new_model && attached) {
            model_sent = self.try_set_config(child, ConfigCategory::Model, value)?;
        }
        if new_effort && attached {
            if model_sent {
                // The options list the old model's efforts until the agent reports the new
                // model's: the recorded effort is applied against those.
                self.live_entry(child).effort_pending = true;
            } else if let Some(value) = &effort {
                self.try_set_config(child, ConfigCategory::Effort, value)?;
            }
        }
        self.change_session(child.clone(), |changed| {
            changed.model = model;
            changed.effort = effort;
        })
    }

    /// Asks the backend to set `child`'s option of `category` to `value`; returns whether
    /// it was asked, `false` when the agent offers no such option.
    fn try_set_config(
        &mut self,
        child: &SessionId,
        category: ConfigCategory,
        value: &ConfigValueId,
    ) -> Result<bool, AppError> {
        match self.set_config(child, category, value) {
            Ok(()) => Ok(true),
            Err(AppError::NoSuchConfig(_)) => Ok(false),
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests;
