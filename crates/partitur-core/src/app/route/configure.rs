//! The handlers of the card of an orchestrator's proposed settings: the rows it reports, what
//! they want from the probes, where a row starts and approving the rows; and applying settings
//! to a child, at once, after its turn and at load. The rows are kept by [`SettingsCards`];
//! the rules the handlers follow and the texts they write are pure functions in
//! `configure.rs`.
//!
//! [`SettingsCards`]: crate::app::settings_cards::SettingsCards

use crate::app::configure::{
    BackendMove, NO_CHILD_LEFT, ReviewChange, SettingsChoice, applied_line, backend_move,
    changes_nothing, effective, has_agent, has_row, holds_pending, keeps_status, model_effort,
    move_refusal, not_applied, outcome, repository_of, review_change, row_refusal, start_row,
    switch_notice,
};
use crate::app::probes::ModelDemand;
use crate::app::{App, AppError};
use crate::backend::{ConfigCategory, Decision};
use crate::child_settings::{ChildSettings, ConfigOutcome, ConfiguredChild};
use crate::ids::{ConfigValueId, ProposalId, SessionId};
use crate::orchestrator::settings_prompt;
use crate::record::TranscriptRecord;
use crate::review::{ReviewDecision, ReviewMode};
use crate::session::Status;
use crate::workflow::Decider;

impl App {
    /// Takes `rows` as what the card of the undecided settings proposal `proposal` of the
    /// orchestrator `orchestrator` shows now, and lets the background agents fetch the model
    /// lists of the backend and model each row sets, as for a split card's rows, until the
    /// proposal is decided or `orchestrator` goes; a row on a backend that is not configured
    /// wants nothing.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when the orchestrator does not exist and
    /// [`AppError::UnknownProposal`] when its loaded transcript has no undecided settings
    /// proposal `proposal`; nothing changes then.
    pub fn sync_settings_rows(
        &mut self,
        orchestrator: &SessionId,
        proposal: &ProposalId,
        rows: &[SettingsChoice],
    ) -> Result<(), AppError> {
        self.session(orchestrator)?;
        self.transcript(orchestrator)
            .and_then(|transcript| transcript.pending_settings_proposal(proposal))
            .ok_or_else(|| AppError::UnknownProposal(proposal.clone()))?;
        self.settings_cards
            .shown(proposal.clone(), orchestrator.clone(), rows.to_vec());
        self.sync_probes();
        Ok(())
    }

    /// What the rows of the settings cards want, as
    /// [`SettingsCards::demand`](crate::app::settings_cards::SettingsCards::demand) describes:
    /// the selected session's cards first, a card counting while its proposal is an undecided
    /// settings proposal of its orchestrator and the orchestrator exists.
    pub(in crate::app) fn settings_card_demand(&self) -> Vec<ModelDemand> {
        self.settings_cards.demand(
            self.sessions.current(),
            &|orchestrator, proposal| self.undecided.has_settings(orchestrator, proposal),
            &|orchestrator| {
                self.session(orchestrator)
                    .ok()
                    .map(|session| session.project.clone())
            },
            &|backend| self.is_configured(backend),
        )
    }

    /// The rows of the card of the undecided settings proposal `proposal` of the orchestrator
    /// `orchestrator`, one per child in the proposal's order. A row's backend is the
    /// suggested one when it names a configured backend the project allows, else the one the
    /// child runs once its pending change applies; its model and effort start as a split
    /// card's row whose proposer is the child running those settings, so they stay the
    /// child's on its backend and start afresh on another; its review is the suggested one,
    /// else the child's. A proposed child that no longer exists or was archived since gets
    /// no row; a card left without rows can still be rejected. A row's repository is the one
    /// its child works in; for a child of the whole project, the root folder when that is a
    /// repository itself.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when the orchestrator does not exist,
    /// [`AppError::UnknownProposal`] when the orchestrator's loaded transcript has no
    /// undecided settings proposal `proposal`, and, for a child of the whole project,
    /// [`AppError::UnknownProject`] when its project is not open and
    /// [`AppError::InvalidChildren`] when its root folder is no repository.
    pub fn settings_start(
        &self,
        orchestrator: &SessionId,
        proposal: &ProposalId,
    ) -> Result<Vec<SettingsChoice>, AppError> {
        self.session(orchestrator)?;
        let proposed = self
            .transcript(orchestrator)
            .and_then(|transcript| transcript.pending_settings_proposal(proposal))
            .ok_or_else(|| AppError::UnknownProposal(proposal.clone()))?;
        let query = self.proposal_query();
        proposed
            .iter()
            // A child that no longer exists or was archived since gets no row.
            .filter(|wanted| self.session(&wanted.child).is_ok_and(has_row))
            .map(|wanted| {
                let child = &wanted.child;
                let suggested = &wanted.suggested;
                let session = self.session(child)?;
                let current = self.effective_settings(child)?;
                let backend = query.settings_backend(child, &current, suggested)?;
                let model_effort = query.settings_row(child, &current, &backend, suggested)?;
                let repository = repository_of(session, || self.project(&session.project))?;
                let in_turn = self.in_turn(child)?;
                Ok(start_row(
                    session,
                    repository,
                    current,
                    backend,
                    model_effort,
                    suggested,
                    in_turn,
                ))
            })
            .collect()
    }

    /// Approves the undecided settings proposal `proposal` of the orchestrator
    /// `orchestrator` with the settings each of `rows` gives its child: each is applied in
    /// order as [`apply_settings`](Self::apply_settings) describes, except a row equal to the
    /// settings its child runs once its pending change applies, which changes nothing and is
    /// [`Unchanged`](ConfigOutcome::Unchanged); the decision goes into the orchestrator's
    /// transcript, and the orchestrator is woken with the outcome per child. Every row is
    /// checked before any is applied. Returns the children as configured.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when the orchestrator or a row's child does not
    /// exist, [`AppError::Archived`] when the orchestrator or a row's child is archived,
    /// [`AppError::UnknownProposal`] when the orchestrator's loaded transcript has no
    /// undecided settings proposal `proposal`, [`AppError::InvalidChildren`] when `rows` is
    /// empty ([`NO_CHILD_LEFT`]) or a row names a child the proposal does not or one an
    /// earlier row names, and
    /// [`AppError::UnknownBackend`] when a row moves its child to a backend that is not
    /// configured; nothing changes in these cases. Applying
    /// returns [`AppError::Store`] when a child's history could not be read and
    /// [`AppError::Backend`] when the backend cannot queue a command: the rows applied before
    /// stay applied, and the proposal stays undecided.
    pub fn approve_settings(
        &mut self,
        orchestrator: SessionId,
        proposal: ProposalId,
        rows: Vec<(SessionId, ChildSettings)>,
    ) -> Result<Vec<ConfiguredChild>, AppError> {
        if self.is_archived(&orchestrator)? {
            return Err(AppError::Archived(orchestrator));
        }
        let proposed = self
            .transcript(&orchestrator)
            .and_then(|transcript| transcript.pending_settings_proposal(&proposal))
            .ok_or_else(|| AppError::UnknownProposal(proposal.clone()))?;
        if rows.is_empty() {
            return Err(AppError::InvalidChildren(NO_CHILD_LEFT.to_owned()));
        }
        for (index, (child, settings)) in rows.iter().enumerate() {
            let earlier = rows.get(..index).unwrap_or_default();
            if let Some(refusal) = row_refusal(
                proposed,
                earlier,
                (child, settings),
                || self.session(child),
                |backend| self.is_configured(backend),
            ) {
                return Err(refusal);
            }
        }
        let mut configured = Vec::with_capacity(rows.len());
        for (child, settings) in rows {
            let outcome = if changes_nothing(&self.effective_settings(&child)?, &settings) {
                ConfigOutcome::Unchanged
            } else {
                self.apply_settings(&child, settings.clone())?
            };
            configured.push(ConfiguredChild {
                title: self.session(&child)?.title.clone(),
                child,
                settings,
                outcome,
            });
        }
        let wake = settings_prompt(&configured);
        self.decide(
            orchestrator,
            proposal,
            Decision::Configured(configured.clone()),
            wake,
        )?;
        Ok(configured)
    }

    /// The settings `child` runs once its pending change applies, as [`effective`] answers.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when `child` does not exist.
    pub(in crate::app) fn effective_settings(
        &self,
        child: &SessionId,
    ) -> Result<ChildSettings, AppError> {
        self.session(child).map(effective)
    }

    /// Applies `settings` to `child`: a child [in a turn](Self::in_turn) keeps them as its
    /// pending settings, replacing any pending before, and the outcome is
    /// [`AfterTurn`](ConfigOutcome::AfterTurn); any other child gets them at once, as
    /// [`apply_now`](Self::apply_now) describes.
    ///
    /// # Errors
    ///
    /// As [`apply_now`](Self::apply_now); [`AppError::UnknownSession`] when `child` does not
    /// exist.
    pub(in crate::app) fn apply_settings(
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
    /// [superseded](ReviewDecision::Superseded) by the user, setting a reviewing mode in a
    /// session with no review state reads its start commit, and either way the child's next prompt
    /// starts with a note of the new mode. Then the backend: a child whose agent is attached
    /// or starting [switches](Self::switch_backend) to the new one, keeping its status when
    /// it still waits for you (a proposal of it is undecided, or a gate, a question or a review
    /// of it is open; a permission request alone does not count), or is
    /// [`Done`](Status::Done) or [`Failed`](Status::Failed), and the model and effort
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
    pub(in crate::app) fn apply_now(
        &mut self,
        child: &SessionId,
        settings: ChildSettings,
    ) -> Result<ConfigOutcome, AppError> {
        let (outcome, superseded) = self.apply_unreleased(child, settings)?;
        if superseded {
            self.release_from_review(child)?;
        }
        Ok(outcome)
    }

    /// Applies the pending settings of `child` whose turn just ended, as
    /// [`apply_now`](Self::apply_now) describes, but sends no prompt: a child whose open
    /// review they superseded is no longer held for it, and the caller sends its next deferred
    /// prompt once the turn's result went out. The line naming what the child runs now
    /// ([`applied_line`]) waits for the next child result or `child waits` of the child that
    /// goes out. A child without pending settings, or still in a turn because a permission
    /// request outlasted its end, is left as it is: its settings apply once the last such
    /// request is answered. Settings that cannot be applied are dropped with a notice, as at
    /// [load](Self::apply_pending_at_load), so they do not fail every later turn end.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when `child` does not exist, and the errors of
    /// releasing a child whose open review the settings superseded.
    pub(in crate::app) fn apply_pending(&mut self, child: &SessionId) -> Result<(), AppError> {
        let Some(settings) = self.session(child)?.pending_settings.clone() else {
            return Ok(());
        };
        if self.in_turn(child)? {
            return Ok(());
        }
        let superseded = match self.apply_unreleased(child, settings) {
            Ok((_, superseded)) => superseded,
            Err(error) => {
                self.drop_pending(child, &error);
                return Ok(());
            }
        };
        if superseded {
            self.end_review_wait(child)?;
        }
        let line = applied_line(self.session(child)?);
        self.turns.settings_applied(child, line);
        Ok(())
    }

    /// Applies the pending settings of every session onto its record, as
    /// [`apply_now`](Self::apply_now) does for a child without an agent: at load no agent is
    /// attached, and the turn they waited for ended when Partitur closed. Each changed
    /// session list is saved. Settings that cannot be applied, for a backend no longer
    /// configured for instance, are dropped, and a notice in the session's transcript says
    /// why ([`not_applied`]). Returns the app so changed.
    pub(in crate::app) fn apply_pending_at_load(mut self) -> Self {
        let pending: Vec<(SessionId, ChildSettings)> = self
            .sessions
            .all()
            .iter()
            .filter_map(|session| {
                session
                    .pending_settings
                    .clone()
                    .map(|settings| (session.id.clone(), settings))
            })
            .collect();
        for (child, settings) in pending {
            if let Err(error) = self.apply_now(&child, settings) {
                self.drop_pending(&child, &error);
            }
        }
        self
    }

    /// Drops the pending settings of `child`, which could not be applied for `error`, with a
    /// notice in its transcript that says why ([`not_applied`]).
    fn drop_pending(&mut self, child: &SessionId, error: &AppError) {
        let notice = TranscriptRecord::Notice(not_applied(error));
        // A session that vanished cannot have failed to apply; the store reports a failed
        // write on its own.
        let _ = self.apply_update(child, &notice);
        let _ = self.change_session(child.clone(), |dropped| dropped.pending_settings = None);
    }

    /// [`apply_now`](Self::apply_now) without releasing the child from a review the new
    /// settings superseded; returns the outcome and whether an open review was superseded.
    fn apply_unreleased(
        &mut self,
        child: &SessionId,
        settings: ChildSettings,
    ) -> Result<(ConfigOutcome, bool), AppError> {
        let ChildSettings {
            backend,
            model,
            effort,
            review,
        } = settings;
        let starting = has_agent(self.agents.is_attached(child), self.requests.any_for(child));
        let refusal = move_refusal(&self.session(child)?.backend, &backend, |wanted| {
            self.is_configured(wanted)
        });
        if let Some(refusal) = refusal {
            return Err(refusal);
        }
        let superseded = self.apply_review(child, review)?;
        match backend_move(&self.session(child)?.backend, &backend, starting) {
            BackendMove::Stay => self.apply_model_effort(child, model, effort)?,
            BackendMove::SwitchAgent => {
                let before = self.session(child)?.status;
                self.switch_backend(child.clone(), backend)?;
                if keeps_status(before, || self.waits_for_you(child))? {
                    self.set_status(child.clone(), before)?;
                }
                self.change_session(child.clone(), |switched| {
                    switched.model = model;
                    switched.effort = effort;
                })?;
            }
            BackendMove::SwitchRecord => {
                if self.has_entries(child)? {
                    let notice = TranscriptRecord::Notice(switch_notice(&backend));
                    self.apply_update(child, &notice)?;
                }
                self.change_session(child.clone(), |recorded| {
                    recorded.backend = backend;
                    recorded.backend_session = None;
                    recorded.instructions_injected = false;
                    recorded.model = model;
                    recorded.effort = effort;
                })?;
            }
        }
        if holds_pending(self.session(child)?) {
            self.change_session(child.clone(), |applied| applied.pending_settings = None)?;
        }
        Ok((outcome(starting), superseded))
    }

    /// Sets the review mode of `child` to `review` when it differs, as
    /// [`apply_now`](Self::apply_now) describes and [`review_change`] decides; returns whether
    /// an open review was superseded.
    fn apply_review(&mut self, child: &SessionId, review: ReviewMode) -> Result<bool, AppError> {
        let session = self.session(child)?;
        let ReviewChange::Change {
            supersedes,
            reads_start_commit,
        } = review_change(session, review, self.review_open(child).is_some())
        else {
            return Ok(false);
        };
        if supersedes {
            self.close_review(child, ReviewDecision::Superseded, Decider::User)?;
        }
        self.change_session(child.clone(), |changed| {
            changed.review = review;
            changed.review_note = true;
        })?;
        if reads_start_commit {
            match self.queue_start_commit(child) {
                // The refusal is noted in the child's transcript; the review state starts
                // with the first review then.
                Ok(()) | Err(AppError::Git(_)) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(supersedes)
    }

    /// Lets `child` go on after its open review was superseded, as
    /// [`cancel_question`](Self::cancel_question) does after a dismissed question: a child
    /// that waited for you only for the review is [`Done`](Status::Done), and a child not in a
    /// turn takes the oldest generated prompt the review held back. Nothing is reported to
    /// its orchestrator, which hears from the child again after its next turn.
    fn release_from_review(&mut self, child: &SessionId) -> Result<(), AppError> {
        self.end_review_wait(child)?;
        if self.in_turn(child)? {
            return Ok(());
        }
        self.deliver_next(child)
    }

    /// Makes `child`, which waited for you only for its superseded review
    /// ([`Standing::waits_only_for_review`]), [`Done`](Status::Done), as
    /// [`release_from_review`](Self::release_from_review) describes; sends nothing.
    ///
    /// [`Standing::waits_only_for_review`]: crate::app::standing::Standing::waits_only_for_review
    fn end_review_wait(&mut self, child: &SessionId) -> Result<(), AppError> {
        if self.standing().waits_only_for_review(child)? {
            self.set_status(child.clone(), Status::Done)?;
        }
        Ok(())
    }

    /// Switches `child`'s model and effort on its own backend to `model` and `effort` where
    /// they differ from the ones it records, as [`apply_now`](Self::apply_now) describes and
    /// [`model_effort`] decides: a new effort waits when the new model was sent.
    fn apply_model_effort(
        &mut self,
        child: &SessionId,
        model: Option<ConfigValueId>,
        effort: Option<ConfigValueId>,
    ) -> Result<(), AppError> {
        let change = model_effort(
            self.session(child)?,
            model.as_ref(),
            effort.as_ref(),
            self.agents.is_attached(child),
        );
        if change.nothing_new() {
            return Ok(());
        }
        let mut model_sent = false;
        if let Some(value) = &change.send_model {
            model_sent = self.try_set_config(child, ConfigCategory::Model, value)?;
        }
        if model_sent && change.new_effort {
            // The options list the old model's efforts until the agent reports the new
            // model's: the recorded effort is applied against those.
            self.agents.effort_waits(child);
        } else if let Some(value) = &change.send_effort {
            self.try_set_config(child, ConfigCategory::Effort, value)?;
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
