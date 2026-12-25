//! The rows each card of an undecided settings proposal last reported, by proposal, and what
//! they want from the probes.
//!
//! A card's rows are the ones it [showed](SettingsCards::shown) last; they go when the proposal
//! is [decided](SettingsCards::decided) and when its orchestrator is
//! [forgotten](SettingsCards::forget) as it is deleted. [`demand`](SettingsCards::demand)
//! leaves out a card whose proposal is no longer undecided and one whose orchestrator is gone
//! or in a closed project. Kept in memory only.

use std::collections::HashMap;

use super::configure::SettingsChoice;
use super::probes::ModelDemand;
use crate::ids::{BackendId, ProjectId, ProposalId, SessionId};

/// The rows an undecided settings proposal's card last reported.
#[derive(Debug)]
struct SettingsCard {
    /// The orchestrator that proposed the settings.
    session: SessionId,
    /// The rows, as the card shows them.
    rows: Vec<SettingsChoice>,
}

/// The rows each settings proposal's card last reported, by proposal.
#[derive(Debug, Default)]
pub(super) struct SettingsCards {
    /// The cards, by the proposal they show.
    cards: HashMap<ProposalId, SettingsCard>,
}

impl SettingsCards {
    /// The card of the settings proposal `proposal` of `orchestrator` shows `rows` now; they
    /// replace the rows it showed before.
    pub(super) fn shown(
        &mut self,
        proposal: ProposalId,
        orchestrator: SessionId,
        rows: Vec<SettingsChoice>,
    ) {
        let card = SettingsCard {
            session: orchestrator,
            rows,
        };
        self.cards.insert(proposal, card);
    }

    /// The settings proposal `proposal` was decided: its card goes.
    pub(super) fn decided(&mut self, proposal: &ProposalId) {
        self.cards.remove(proposal);
    }

    /// Whether a card of the orchestrator `session` is here.
    #[cfg(test)]
    pub(super) fn holds(&self, session: &SessionId) -> bool {
        self.cards.values().any(|card| card.session == *session)
    }

    /// The orchestrator `orchestrator` is deleted: its cards go.
    pub(super) fn forget(&mut self, orchestrator: &SessionId) {
        self.cards.retain(|_, card| card.session != *orchestrator);
    }

    /// What the rows of the cards want: one [`ModelDemand`] per row, with the row's backend,
    /// repository and model and the project of the card's orchestrator. A card counts when
    /// `open` answers that its proposal is still an undecided settings proposal of its
    /// orchestrator and then `project_of` gives the orchestrator's project, `None` for one that
    /// does not exist or whose project is closed. The cards of the `selected` session come
    /// first, then by orchestrator and proposal as text; a row on a backend that is not
    /// `configured` for the orchestrator's project wants nothing.
    pub(super) fn demand(
        &self,
        selected: Option<&SessionId>,
        open: &dyn Fn(&SessionId, &ProposalId) -> bool,
        project_of: &dyn Fn(&SessionId) -> Option<ProjectId>,
        configured: &dyn Fn(&ProjectId, &BackendId) -> bool,
    ) -> Vec<ModelDemand> {
        let mut cards: Vec<(&ProposalId, &SettingsCard, ProjectId)> = self
            .cards
            .iter()
            .filter(|(proposal, card)| open(&card.session, proposal))
            .filter_map(|(proposal, card)| Some((proposal, card, project_of(&card.session)?)))
            .collect();
        cards.sort_by_cached_key(|(proposal, card, _)| {
            (
                Some(&card.session) != selected,
                card.session.to_string(),
                proposal.to_string(),
            )
        });
        cards
            .into_iter()
            .flat_map(|(_, card, project)| {
                card.rows
                    .iter()
                    .filter(|row| configured(&project, &row.settings.backend))
                    .map(|row| ModelDemand {
                        backend: row.settings.backend.clone(),
                        project: project.clone(),
                        repository: row.repository.clone(),
                        model: row.settings.model.clone(),
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }
}

#[cfg(test)]
mod tests;
