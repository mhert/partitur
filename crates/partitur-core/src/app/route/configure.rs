//! The handlers of the card of an orchestrator's proposed settings: the rows it reports, what
//! they want from the probes, where a row starts and approving the rows. The rows are kept by
//! [`SettingsCards`]; what a child runs, the repository it works in, a row of the card and the
//! check of an approved row are pure functions in `configure.rs`. Applying settings to a child
//! is in `configure.rs` too.
//!
//! [`SettingsCards`]: crate::app::settings_cards::SettingsCards

use crate::app::configure::{
    NO_CHILD_LEFT, SettingsChoice, effective, repository_of, row_refusal, start_row,
};
use crate::app::probes::ModelDemand;
use crate::app::{App, AppError};
use crate::backend::Decision;
use crate::child_settings::{ChildSettings, ConfigOutcome, ConfiguredChild};
use crate::ids::{ProposalId, SessionId};
use crate::orchestrator::settings_prompt;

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
            .filter(|wanted| {
                self.session(&wanted.child)
                    .is_ok_and(|session| session.archived.is_none())
            })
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
}
