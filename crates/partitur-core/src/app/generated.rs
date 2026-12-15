//! The prompts Partitur writes to a session on its own, [`Generated`]: what each records in the
//! receiving session's transcript, the text the agent is prompted with, and which takes the
//! place of another while both wait. Also how a child's final message is read from its
//! transcript.

use crate::app::sessions::Sessions;
use crate::backend::{ChildOutcome, ChildState, TitleProposal, TurnOrigin};
use crate::ids::{RepositoryId, SessionId};
use crate::orchestrator::{child_result_prompt, title_proposal_prompt};
use crate::record::TranscriptRecord;
use crate::session::TitleSource;
use crate::transcript::{Entry, Transcript};

/// What a child reports when its turn ended without an answer from the agent.
pub(super) const NO_FINAL_MESSAGE: &str = "(no final message)";

/// A prompt Partitur writes to a session on its own, not typed by the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Generated {
    /// Wakes an orchestrator, for example with the decision on its proposal.
    Wake(String),
    /// A prompt an orchestrator sends one of its children.
    FromOrchestrator(String),
    /// A child's finished turn, reported to its orchestrator.
    ChildResult {
        /// The child session.
        child: SessionId,
        /// The repository the child works in.
        repository: RepositoryId,
        /// The child's display title.
        title: String,
        /// Who started the child's turn.
        origin: TurnOrigin,
        /// How the child's turn ended.
        outcome: ChildOutcome,
        /// The child's final answer of the turn.
        text: String,
        /// Where the child stands in its workflow, and what it waits for.
        state: ChildState,
        /// The line naming the settings that applied when a turn of the child ended, taken
        /// from the child when the result goes out; not recorded in the parent's transcript.
        settings: Option<String>,
    },
    /// A child's title proposal, brought to its orchestrator.
    TitleProposal(TitleProposal),
}

impl Generated {
    /// The update that records the prompt in the receiving session's transcript.
    pub(super) fn record(&self) -> TranscriptRecord {
        match self {
            Self::Wake(text) => TranscriptRecord::PartiturPrompt(text.clone()),
            Self::FromOrchestrator(text) => TranscriptRecord::OrchestratorPrompt(text.clone()),
            Self::ChildResult {
                child,
                repository,
                title,
                origin,
                outcome,
                text,
                state,
                settings: _,
            } => TranscriptRecord::ChildResult {
                child: child.clone(),
                repository: repository.clone(),
                title: title.clone(),
                origin: *origin,
                outcome: outcome.clone(),
                text: text.clone(),
                state: state.clone(),
            },
            Self::TitleProposal(proposal) => TranscriptRecord::TitleProposed(proposal.clone()),
        }
    }

    /// Whether `newer` takes this prompt's place while both wait: a child's title proposal
    /// replaces the one it made before.
    pub(super) fn replaced_by(&self, newer: &Self) -> bool {
        matches!(
            (self, newer),
            (Self::TitleProposal(older), Self::TitleProposal(newer)) if older.child == newer.child
        )
    }

    /// The text the agent is prompted with.
    pub(super) fn text(&self) -> String {
        match self {
            Self::Wake(text) | Self::FromOrchestrator(text) => text.clone(),
            Self::ChildResult {
                child,
                repository,
                title,
                origin,
                outcome,
                text,
                state,
                settings,
            } => child_result_prompt(
                child,
                repository,
                title,
                *origin,
                outcome,
                state,
                settings.as_deref(),
                text,
            ),
            Self::TitleProposal(proposal) => title_proposal_prompt(proposal),
        }
    }
}

/// `generated` as it reads now: a title proposal takes its child's current title from
/// `sessions`, and whether the user typed it, in place of the ones it was made with. A proposal
/// whose child is gone, and every other prompt, stays as it is.
pub(super) fn refreshed(generated: Generated, sessions: &Sessions) -> Generated {
    match generated {
        Generated::TitleProposal(mut proposal) => {
            if let Some(child) = sessions.get(&proposal.child) {
                proposal.title.clone_from(&child.title);
                proposal.by_user = child.title_source == TitleSource::Given;
            }
            Generated::TitleProposal(proposal)
        }
        other => other,
    }
}

/// The agent's last answer in the latest turn of `transcript`, or `(no final message)` when
/// the agent said nothing since the turn's prompt.
pub(super) fn final_message(transcript: &Transcript) -> String {
    transcript
        .entries()
        .iter()
        .rev()
        .take_while(|entry| !starts_turn(entry))
        .find_map(|entry| match entry {
            Entry::Agent(text) => Some(text.clone()),
            _ => None,
        })
        .unwrap_or_else(|| NO_FINAL_MESSAGE.to_owned())
}

/// Whether `generated` is a `child waits` prompt of `child`.
pub(super) fn is_wait_of(generated: &Generated, child: &SessionId) -> bool {
    matches!(generated, Generated::ChildResult { child: waiting, state, .. }
        if waiting == child && state.waits.is_some())
}

/// Whether `entry` is the prompt a turn starts with.
fn starts_turn(entry: &Entry) -> bool {
    matches!(
        entry,
        Entry::User { .. }
            | Entry::OrchestratorPrompt(_)
            | Entry::PartiturPrompt(_)
            | Entry::ChildResult { .. }
            | Entry::TitleProposal(_)
            | Entry::AgentTurn
    )
}

#[cfg(test)]
mod tests;
