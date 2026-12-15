//! The card of an orchestrator's proposed settings for its children, and applying the
//! settings the user approved for a child: its backend, model, effort and review mode.
//!
//! Each row of the card starts on the orchestrator's suggestion, else on what the child runs
//! once its pending change applies, as [`App::settings_start`] describes. Approving checks
//! every row before it applies any. A child in a turn keeps its settings pending until the
//! turn ends; otherwise they apply at once, to its agent when one is attached or starting, and
//! onto the session record when none is, which the next agent start then honours.
//!
//! The card reports the rows it shows ([`App::sync_settings_rows`]) after every change of them,
//! and the probes fetch the model lists of the backend and model each row sets, as they do for
//! a split card's rows, until the proposal is decided or its orchestrator goes.

use super::probes::ModelDemand;
use super::{App, AppError};
use crate::backend::{ConfigCategory, Decision};
use crate::child_settings::{ChildSettings, ConfigOutcome, ConfiguredChild};
use crate::ids::{ConfigValueId, ProjectId, ProposalId, RepositoryId, SessionId};
use crate::orchestrator::settings_prompt;
use crate::proposal_settings::{Picked, Suggested};
use crate::record::TranscriptRecord;
use crate::review::ReviewDecision;
use crate::session::{Scope, Status};
use crate::workflow::Decider;

/// Why a settings proposal without a child left to configure cannot be approved.
pub const NO_CHILD_LEFT: &str = "no child left to configure";

/// One row of the card of a settings proposal: a child, what it runs and what the row would
/// set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsChoice {
    /// The child whose settings change.
    pub child: SessionId,
    /// The repository the child works in.
    pub repository: RepositoryId,
    /// The child's title.
    pub title: String,
    /// What the child runs once its pending change applies: the pending settings when it has
    /// some, else its own.
    pub current: ChildSettings,
    /// Whether `current` is a change still pending for the child.
    pub pending: bool,
    /// The settings the row would set, as the user edits them.
    pub settings: ChildSettings,
    /// Whether the child is in a turn, so the change applies when the turn ends.
    pub in_turn: bool,
    /// What the orchestrator suggested for the child.
    pub suggested: Suggested,
    /// Which of backend, model and effort the user picked on the row.
    pub picked: Picked,
    /// Whether the user picked the review on the row.
    pub review_picked: bool,
}

/// The rows an undecided settings proposal's card last reported.
#[derive(Debug)]
pub(super) struct SettingsCard {
    /// The orchestrator that proposed the settings.
    session: SessionId,
    /// The rows, as the card shows them.
    rows: Vec<SettingsChoice>,
}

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
        let card = SettingsCard {
            session: orchestrator.clone(),
            rows: rows.to_vec(),
        };
        self.settings_cards.insert(proposal.clone(), card);
        self.sync_probes();
        Ok(())
    }

    /// What the rows of the settings cards want: one [`ModelDemand`] per row, the current
    /// session's cards first, then the others by orchestrator and proposal, without the rows
    /// of a card whose orchestrator is gone or whose proposal is no longer undecided, or on a
    /// backend that is not configured.
    pub(super) fn settings_card_demand(&self) -> Vec<ModelDemand> {
        let shown = self.sessions.current();
        let mut cards: Vec<(&ProposalId, &SettingsCard, &ProjectId)> = self
            .settings_cards
            .iter()
            .filter(|(proposal, card)| {
                self.live(&card.session)
                    .is_some_and(|live| live.configurations.contains_key(*proposal))
            })
            .filter_map(|(proposal, card)| {
                let project = &self.session(&card.session).ok()?.project;
                Some((proposal, card, project))
            })
            .collect();
        cards.sort_by_cached_key(|(proposal, card, _)| {
            (
                Some(&card.session) != shown,
                card.session.to_string(),
                proposal.to_string(),
            )
        });
        cards
            .into_iter()
            .flat_map(|(_, card, project)| {
                card.rows
                    .iter()
                    .filter(|row| self.is_configured(&row.settings.backend))
                    .map(|row| ModelDemand {
                        backend: row.settings.backend.clone(),
                        project: project.clone(),
                        repository: row.repository.clone(),
                        model: row.settings.model.clone(),
                    })
            })
            .collect()
    }

    /// The rows of the card of the undecided settings proposal `proposal` of the orchestrator
    /// `orchestrator`, one per child in the proposal's order. A row's backend is the
    /// suggested one when it names a configured backend the project allows, else the one the
    /// child runs once its pending change applies; its model and effort start as a split
    /// card's row whose proposer is the child running those settings, so they stay the
    /// child's on its backend and start afresh on another; its review is the suggested one,
    /// else the child's. A proposed child that no longer exists or was archived since gets
    /// no row; a card left without rows can still be rejected.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when the orchestrator does not exist,
    /// [`AppError::UnknownProposal`] when the orchestrator's loaded transcript has no
    /// undecided settings proposal `proposal`, and the errors of
    /// [`repository_of`](Self::repository_of) for a child of the whole project.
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
        proposed
            .iter()
            // A child that no longer exists or was archived since gets no row.
            .filter(|wanted| {
                self.session(&wanted.child)
                    .is_ok_and(|session| session.archived.is_none())
            })
            .map(|wanted| {
                let child = &wanted.child;
                let suggested = &wanted.suggested;
                let session = self.session(child)?;
                let current = self.effective_settings(child)?;
                let backend = self.settings_backend(child, &current, suggested)?;
                let (model, effort) = self.settings_row(child, &current, &backend, suggested)?;
                Ok(SettingsChoice {
                    child: child.clone(),
                    repository: self.repository_of(child)?,
                    title: session.title.clone(),
                    pending: session.pending_settings.is_some(),
                    settings: ChildSettings {
                        backend,
                        model,
                        effort,
                        review: suggested.review.unwrap_or(current.review),
                    },
                    current,
                    in_turn: self.in_turn(child)?,
                    suggested: suggested.clone(),
                    picked: Picked::default(),
                    review_picked: false,
                })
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
            if !proposed.iter().any(|wanted| wanted.child == *child) {
                return Err(AppError::InvalidChildren(format!(
                    "{child} is not in the proposal"
                )));
            }
            if rows.iter().take(index).any(|(earlier, _)| earlier == child) {
                return Err(AppError::InvalidChildren(format!("{child} is named twice")));
            }
            let session = self.session(child)?;
            if session.archived.is_some() {
                return Err(AppError::Archived(child.clone()));
            }
            if session.backend != settings.backend && !self.is_configured(&settings.backend) {
                return Err(AppError::UnknownBackend(settings.backend.clone()));
            }
        }
        let mut configured = Vec::with_capacity(rows.len());
        for (child, settings) in rows {
            let outcome = if self.effective_settings(&child)? == settings {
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

    /// The repository `child` works in; for a session of the whole project, the root folder
    /// when that is a repository itself.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when `child` does not exist,
    /// [`AppError::UnknownProject`] when a project session's project is not open and
    /// [`AppError::InvalidChildren`] when its root folder is no repository.
    fn repository_of(&self, child: &SessionId) -> Result<RepositoryId, AppError> {
        let session = self.session(child)?;
        if let Scope::Repository(repository) = &session.scope {
            return Ok(repository.clone());
        }
        self.project(&session.project)?
            .repository_of(&session.scope)
            .map(|repository| repository.id.clone())
            .ok_or_else(|| AppError::InvalidChildren(format!("{child} works in no repository")))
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
    /// or starting [switches](Self::switch_backend) to the new one, keeping its status when
    /// it waits for you at a gate, with a question or for a decision, or is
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
    pub(super) fn apply_now(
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
    /// prompt once the turn's result went out. The line naming what the child runs now waits
    /// for the next child result or `child waits` of the child that goes out. A child without
    /// pending settings, or still in a turn because a permission request outlasted its end, is
    /// left as it is: its settings apply once the last such request is answered. Settings that
    /// cannot be applied are dropped with a notice, as at
    /// [load](Self::apply_pending_at_load), so they do not fail every later turn end.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when `child` does not exist, and the errors of
    /// releasing a child whose open review the settings superseded.
    pub(super) fn apply_pending(&mut self, child: &SessionId) -> Result<(), AppError> {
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
        let line = self.applied_line(child)?;
        self.live_entry(child).applied_settings = Some(line);
        Ok(())
    }

    /// Applies the pending settings of every session onto its record, as
    /// [`apply_now`](Self::apply_now) does for a child without an agent: at load no agent is
    /// attached, and the turn they waited for ended when Partitur closed. Each changed
    /// session list is saved. Settings that cannot be applied, for a backend no longer
    /// configured for instance, are dropped, and a notice in the session's transcript says
    /// why: `settings not applied: <reason>`. Returns the app so changed.
    pub(super) fn apply_pending_at_load(mut self) -> Self {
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
    /// notice in its transcript that says why: `settings not applied: <reason>`.
    fn drop_pending(&mut self, child: &SessionId, error: &AppError) {
        let why = match error {
            AppError::UnknownBackend(backend) => {
                format!("backend \"{backend}\" is not configured")
            }
            other => other.to_string(),
        };
        let notice = TranscriptRecord::Notice(format!("settings not applied: {why}"));
        // A session that vanished cannot have failed to apply; the store reports a failed
        // write on its own.
        let _ = self.apply_update(child, &notice);
        let _ = self.change_session(child.clone(), |dropped| dropped.pending_settings = None);
    }

    /// The line that tells the orchestrator what `child` runs after its pending settings
    /// applied, as its session records them:
    /// `settings applied: <backend> · <model> · <effort> · review <mode>`, with
    /// `agent default` for a model or effort left to the agent and the mode as the tools
    /// spell it.
    fn applied_line(&self, child: &SessionId) -> Result<String, AppError> {
        let session = self.session(child)?;
        let running = ChildSettings {
            backend: session.backend.clone(),
            model: session.model.clone(),
            effort: session.effort.clone(),
            review: session.review,
        };
        Ok(format!("settings applied: {}", running.line()))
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
        let starting = self.attached(child) || self.requests.any_for(child);
        if self.session(child)?.backend != backend && !self.is_configured(&backend) {
            return Err(AppError::UnknownBackend(backend));
        }
        let superseded = self.apply_review(child, review)?;
        if self.session(child)?.backend == backend {
            self.apply_model_effort(child, model, effort)?;
        } else if starting {
            let before = self.session(child)?.status;
            self.switch_backend(child.clone(), backend)?;
            let kept = match before {
                // The new agent changes nothing about the gate, question or decision the
                // child waits for.
                Status::WaitingForYou => self.waits_for_you(child)?,
                // Nor about how its last turn ended.
                Status::Done | Status::Failed => true,
                _ => false,
            };
            if kept {
                self.set_status(child.clone(), before)?;
            }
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
        let outcome = if starting {
            ConfigOutcome::Applied
        } else {
            ConfigOutcome::Recorded
        };
        Ok((outcome, superseded))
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
        self.end_review_wait(child)?;
        if self.in_turn(child)? {
            return Ok(());
        }
        self.deliver_next(child)
    }

    /// Makes `child`, which waited for you only for its superseded review,
    /// [`Done`](Status::Done), as [`release_from_review`](Self::release_from_review)
    /// describes; sends nothing.
    fn end_review_wait(&mut self, child: &SessionId) -> Result<(), AppError> {
        let waited_only_for_the_review = self.session(child)?.status == Status::WaitingForYou
            && self.gate_open(child).is_none()
            && !self.question_open(child)
            && !self.awaits_decision(child)
            && self.waiting_permissions(child).is_empty();
        if waited_only_for_the_review {
            self.set_status(child.clone(), Status::Done)?;
        }
        Ok(())
    }

    /// Switches `child`'s model and effort on its own backend to `model` and `effort` where
    /// they differ from the ones it records, as [`apply_now`](Self::apply_now) describes.
    fn apply_model_effort(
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
