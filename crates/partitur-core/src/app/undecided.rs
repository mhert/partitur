//! The proposals of children and of settings that the user has not decided yet, by session:
//! the ones made in this process and the undecided ones of the transcripts loaded from the
//! store.
//!
//! A proposal leaves when it is [decided](Undecided::decided) or, a proposal of children only,
//! [superseded](Undecided::superseded); a settings proposal is never superseded. A session this
//! component holds nothing for has no undecided proposal. The order a loaded transcript holds
//! its pending proposals in is [`pending_order`], whether it holds one undecided is
//! [`is_pending_in`] (of children only, [`is_proposed_in`]), and the settings of an undecided
//! settings proposal [`settings_proposal`]. Kept in memory only: a restart finds them again in
//! the transcripts.

use std::collections::HashMap;

use super::AppError;
use crate::backend::ProposedChild;
use crate::child_settings::ProposedSettings;
use crate::ids::{ProposalId, SessionId};
use crate::transcript::Transcript;

/// The undecided proposals of one kind, by session and proposal. A session is never kept with
/// no proposal.
type Table<T> = HashMap<SessionId, HashMap<ProposalId, Vec<T>>>;

/// The proposals of children and of settings the user has not decided yet, by session.
#[derive(Debug, Default)]
pub(super) struct Undecided {
    /// The undecided proposals of children, with their children.
    proposals: Table<ProposedChild>,
    /// The undecided settings proposals, with their settings.
    settings: Table<ProposedSettings>,
}

impl Undecided {
    /// Keeps `proposal` of `children` as undecided in `session`.
    pub(super) fn proposed(
        &mut self,
        session: &SessionId,
        proposal: ProposalId,
        children: Vec<ProposedChild>,
    ) {
        self.proposals
            .entry(session.clone())
            .or_default()
            .insert(proposal, children);
    }

    /// Keeps the settings proposal `proposal` of `children` as undecided in `session`.
    pub(super) fn settings_proposed(
        &mut self,
        session: &SessionId,
        proposal: ProposalId,
        children: Vec<ProposedSettings>,
    ) {
        self.settings
            .entry(session.clone())
            .or_default()
            .insert(proposal, children);
    }

    /// Takes `proposal` of `session` off the proposals and off the settings proposals.
    pub(super) fn decided(&mut self, session: &SessionId, proposal: &ProposalId) {
        remove(&mut self.proposals, session, proposal);
        remove(&mut self.settings, session, proposal);
    }

    /// Takes `proposal` of `session` off the proposals of children; a settings proposal with
    /// the same id stays.
    pub(super) fn superseded(&mut self, session: &SessionId, proposal: &ProposalId) {
        remove(&mut self.proposals, session, proposal);
    }

    /// Drops every undecided proposal and settings proposal of `session`.
    pub(super) fn forget(&mut self, session: &SessionId) {
        self.proposals.remove(session);
        self.settings.remove(session);
    }

    /// Whether `session` has a proposal or a settings proposal the user has not decided yet.
    pub(super) fn any_of(&self, session: &SessionId) -> bool {
        self.proposals.contains_key(session) || self.settings.contains_key(session)
    }

    /// The undecided proposals of children of `session`, in no particular order; its settings
    /// proposals are left out.
    pub(super) fn proposals_of(&self, session: &SessionId) -> Vec<ProposalId> {
        self.proposals
            .get(session)
            .map(|proposals| proposals.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// The undecided proposals of children of `session`: those `transcript`, its loaded history,
    /// does not hold pending first, then the others in the order it holds them; in no particular
    /// order without a transcript. Its settings proposals are left out.
    pub(super) fn proposals_in_order(
        &self,
        session: &SessionId,
        transcript: Option<&Transcript>,
    ) -> Vec<ProposalId> {
        let mut undecided = self.proposals_of(session);
        let order = pending_order(transcript);
        undecided.sort_by_key(|id| order.iter().position(|pending| *pending == id));
        undecided
    }

    /// The undecided settings proposals of `session`, in no particular order; its proposals of
    /// children are left out.
    #[cfg(test)]
    pub(super) fn settings_of(&self, session: &SessionId) -> Vec<ProposalId> {
        self.settings
            .get(session)
            .map(|proposals| proposals.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// The children of the undecided proposal `proposal` of `session`, empty when it is not
    /// one.
    pub(super) fn children(&self, session: &SessionId, proposal: &ProposalId) -> &[ProposedChild] {
        self.proposals
            .get(session)
            .and_then(|proposals| proposals.get(proposal))
            .map_or(&[], Vec::as_slice)
    }

    /// Whether `proposal` is an undecided settings proposal of `session`.
    pub(super) fn has_settings(&self, session: &SessionId, proposal: &ProposalId) -> bool {
        self.settings
            .get(session)
            .is_some_and(|settings| settings.contains_key(proposal))
    }

    /// Whether no session has an undecided proposal or settings proposal.
    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.proposals.is_empty() && self.settings.is_empty()
    }

    /// Whether anything here still mentions `session`.
    #[cfg(test)]
    pub(super) fn holds(&self, session: &SessionId) -> bool {
        self.any_of(session)
    }
}

/// The proposals of children `transcript`, a session's loaded history, holds pending, in the
/// order it holds them; none without a transcript.
pub(super) fn pending_order(transcript: Option<&Transcript>) -> Vec<&ProposalId> {
    transcript.map_or_else(Vec::new, |transcript| {
        transcript.pending_proposals().map(|(id, _)| id).collect()
    })
}

/// Whether `transcript`, a session's loaded history, holds `proposal` undecided as a proposal
/// of children; `false` without a transcript.
pub(super) fn is_proposed_in(transcript: Option<&Transcript>, proposal: &ProposalId) -> bool {
    transcript.is_some_and(|transcript| transcript.pending_proposal(proposal).is_some())
}

/// Whether `transcript`, a session's loaded history, holds `proposal` undecided, of children or
/// of settings; `false` without a transcript.
pub(super) fn is_pending_in(transcript: Option<&Transcript>, proposal: &ProposalId) -> bool {
    transcript.is_some_and(|transcript| {
        transcript.pending_proposal(proposal).is_some()
            || transcript.pending_settings_proposal(proposal).is_some()
    })
}

/// The settings `transcript`, a session's loaded history, holds undecided under `proposal`.
///
/// # Errors
///
/// Returns [`AppError::UnknownProposal`] when there is no transcript or it holds no undecided
/// settings proposal `proposal`.
pub(super) fn settings_proposal<'a>(
    transcript: Option<&'a Transcript>,
    proposal: &ProposalId,
) -> Result<&'a [ProposedSettings], AppError> {
    transcript
        .and_then(|transcript| transcript.pending_settings_proposal(proposal))
        .ok_or_else(|| AppError::UnknownProposal(proposal.clone()))
}

/// Takes `proposal` of `session` off `table`, and the session with it once it has no proposal
/// left.
fn remove<T>(table: &mut Table<T>, session: &SessionId, proposal: &ProposalId) {
    if let Some(proposals) = table.get_mut(session) {
        proposals.remove(proposal);
        if proposals.is_empty() {
            table.remove(session);
        }
    }
}

#[cfg(test)]
mod tests;
