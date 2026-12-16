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
//!
//! The handlers of the card are in `route/configure.rs` and the rows it reported are kept by
//! [`SettingsCards`](super::settings_cards::SettingsCards). This file holds the public types,
//! the pure functions the handlers use (what a child runs, [`effective`] and [`running`], the
//! repository it works in, [`repository_of`], a row of the card, [`start_row`], and the check
//! of an approved row, [`row_refusal`]) and the applying of settings.

use super::{App, AppError};
use crate::backend::ConfigCategory;
use crate::child_settings::{ChildSettings, ConfigOutcome, ProposedSettings};
use crate::ids::{BackendId, ConfigValueId, RepositoryId, SessionId};
use crate::project::Project;
use crate::proposal_settings::{Picked, Suggested};
use crate::record::TranscriptRecord;
use crate::review::ReviewDecision;
use crate::session::{Scope, Session, Status};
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

/// The settings `session` runs once its pending change applies: the pending settings when it
/// has some, else its own ([`running`]).
pub(super) fn effective(session: &Session) -> ChildSettings {
    session
        .pending_settings
        .clone()
        .unwrap_or_else(|| running(session))
}

/// The settings `session` runs as its record holds them: its backend, model, effort and review
/// mode, whatever settings are pending.
pub(super) fn running(session: &Session) -> ChildSettings {
    ChildSettings {
        backend: session.backend.clone(),
        model: session.model.clone(),
        effort: session.effort.clone(),
        review: session.review,
    }
}

/// The repository `session` works in: the one its scope names, else, for a session of the
/// whole project, the root folder of the project `project` looks up when that is a repository
/// itself. `project` is called only for a session of the whole project.
///
/// # Errors
///
/// Returns the error of `project`, and [`AppError::InvalidChildren`] when the root folder is no
/// repository.
pub(super) fn repository_of<'a>(
    session: &Session,
    project: impl FnOnce() -> Result<&'a Project, AppError>,
) -> Result<RepositoryId, AppError> {
    if let Scope::Repository(repository) = &session.scope {
        return Ok(repository.clone());
    }
    let child = &session.id;
    project()?
        .repository_of(&session.scope)
        .map(|repository| repository.id.clone())
        .ok_or_else(|| AppError::InvalidChildren(format!("{child} works in no repository")))
}

/// The row of a settings card for the child `session`, which works in `repository`, runs
/// `current` once its pending change applies and is in a turn when `in_turn`: it would set
/// `backend` and the model and effort of `model_effort`, and the review `suggested` names,
/// else the one of `current`. Nothing is picked on it yet.
pub(super) fn start_row(
    session: &Session,
    repository: RepositoryId,
    current: ChildSettings,
    backend: BackendId,
    model_effort: (Option<ConfigValueId>, Option<ConfigValueId>),
    suggested: &Suggested,
    in_turn: bool,
) -> SettingsChoice {
    let (model, effort) = model_effort;
    SettingsChoice {
        child: session.id.clone(),
        repository,
        title: session.title.clone(),
        pending: session.pending_settings.is_some(),
        settings: ChildSettings {
            backend,
            model,
            effort,
            review: suggested.review.unwrap_or(current.review),
        },
        current,
        in_turn,
        suggested: suggested.clone(),
        picked: Picked::default(),
        review_picked: false,
    }
}

/// Whether the proposed child `session`, which exists, gets a row on the settings card: not
/// when it is archived.
pub(super) fn has_row(session: &Session) -> bool {
    session.archived.is_none()
}

/// Whether an approved row that gives its child `wanted` changes nothing: the child runs
/// `effective`, its settings once its pending change applies, and `wanted` equals them.
pub(super) fn changes_nothing(effective: &ChildSettings, wanted: &ChildSettings) -> bool {
    effective == wanted
}

/// Why the approved row giving `child` the settings `settings` is refused, `None` when it is
/// not. Checked in this order: `child` is in none of the `proposed` rows, or `earlier`, the
/// approved rows before this one, names it already ([`AppError::InvalidChildren`]); then the
/// child as `session` looks it up, which fails for one that does not exist; then a child that
/// is archived ([`AppError::Archived`]); last, a row that moves the child off the backend its
/// record holds to one that is not `configured` ([`AppError::UnknownBackend`]). `session` is
/// called only after the first two checks pass, and its error becomes the refusal; `configured`
/// is called only for a row that moves the child.
pub(super) fn row_refusal<'a>(
    proposed: &[ProposedSettings],
    earlier: &[(SessionId, ChildSettings)],
    (child, settings): (&SessionId, &ChildSettings),
    session: impl FnOnce() -> Result<&'a Session, AppError>,
    configured: impl FnOnce(&BackendId) -> bool,
) -> Option<AppError> {
    if !proposed.iter().any(|wanted| wanted.child == *child) {
        return Some(AppError::InvalidChildren(format!(
            "{child} is not in the proposal"
        )));
    }
    if earlier.iter().any(|(named, _)| named == child) {
        return Some(AppError::InvalidChildren(format!("{child} is named twice")));
    }
    let session = match session() {
        Ok(session) => session,
        Err(error) => return Some(error),
    };
    if session.archived.is_some() {
        return Some(AppError::Archived(child.clone()));
    }
    if session.backend != settings.backend && !configured(&settings.backend) {
        return Some(AppError::UnknownBackend(settings.backend.clone()));
    }
    None
}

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
        self.turns.settings_applied(child, line);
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
        Ok(format!(
            "settings applied: {}",
            running(self.session(child)?).line()
        ))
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
        let starting = self.agents.is_attached(child) || self.requests.any_for(child);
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
        let waits = self.standing().waits(child);
        let waited_only_for_the_review = self.session(child)?.status == Status::WaitingForYou
            && !waits.gate
            && !waits.question
            && !waits.proposal
            && !waits.permission;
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
        let attached = self.agents.is_attached(child);
        let mut model_sent = false;
        if let Some(value) = model.as_ref().filter(|_| new_model && attached) {
            model_sent = self.try_set_config(child, ConfigCategory::Model, value)?;
        }
        if new_effort && attached {
            if model_sent {
                // The options list the old model's efforts until the agent reports the new
                // model's: the recorded effort is applied against those.
                self.agents.effort_waits(child);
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

#[cfg(test)]
mod rules_tests;
