//! The prompts Partitur writes to a session on its own, [`Generated`]: what each records in the
//! receiving session's transcript, the text the agent is prompted with, and which takes the
//! place of another while both wait. The two differ where a prompt is sent with tags of
//! Partitur's, which no record holds. A wake is recorded as its text and sent between the tags
//! of a `<partitur-event>` block. A child's result and a child's title proposal are records of
//! their own and are sent as the `<partitur-event>` blocks `orchestrator` writes. The first
//! prompt of a session another session proposed is recorded as its note, a blank line and the
//! proposed prompt, and sent with the note in a `<partitur-note>` block on one line. Only what
//! an orchestrator sends its child goes out as it is recorded: it is an instruction, not a
//! report of Partitur's. Also how a child's final message is read from its
//! transcript, what the result of a child's turn tells its parent
//! ([`Generated::child_result`]), and what a child result takes and leaves when it goes out:
//! the line of settings that applied to the child, and the wait it reports.

use crate::app::sessions::Sessions;
use crate::backend::{ChildOutcome, ChildState, TitleProposal, TurnOrigin};
use crate::blocks::Block;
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
    /// The first prompt of a session another session proposed.
    Proposed {
        /// What the note ahead of the prompt says: who proposed the session.
        note: String,
        /// The prompt the session was proposed with.
        prompt: String,
    },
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
    /// The result of the turn of `child`, titled `title` and working in `repository`, that
    /// `origin` started and that ended with `outcome`, as its parent is told: `state` says
    /// where the child stands, without its wait when the turn did not [end](ended) but failed;
    /// the text is the [final message](final_message_in) of `at_end`, the child's transcript as
    /// the caller read it. It carries no line of settings yet.
    pub(super) fn child_result(
        child: SessionId,
        repository: RepositoryId,
        title: String,
        origin: TurnOrigin,
        outcome: ChildOutcome,
        mut state: ChildState,
        at_end: Option<&Transcript>,
    ) -> Self {
        if !ended(&outcome) {
            state.waits = None;
        }
        Self::ChildResult {
            child,
            repository,
            title,
            origin,
            outcome,
            text: final_message_in(at_end),
            state,
            settings: None,
        }
    }

    /// Lets a child result that carries no line of settings yet take the one `take` gives for
    /// its child; `take` is called only then, and every other prompt stays as it is.
    pub(super) fn take_applied(&mut self, take: impl FnOnce(&SessionId) -> Option<String>) {
        if let Self::ChildResult {
            child,
            settings: settings @ None,
            ..
        } = self
        {
            *settings = take(child);
        }
    }

    /// The child and the line of settings a child result carries, which the child keeps
    /// when the result does not go out; `None` for a result without a line and for every
    /// other prompt.
    pub(super) fn applied_line(&self) -> Option<(&SessionId, &str)> {
        match self {
            Self::ChildResult {
                child,
                settings: Some(line),
                ..
            } => Some((child, line)),
            _ => None,
        }
    }

    /// The child whose wait this prompt reports, a `child waits` prompt: a child result of a
    /// child that waits at a gate or with a question open. `None` for every other prompt.
    pub(super) fn reported_wait(&self) -> Option<&SessionId> {
        match self {
            Self::ChildResult { child, state, .. } if state.waits.is_some() => Some(child),
            _ => None,
        }
    }

    /// The update that records the prompt in the receiving session's transcript.
    pub(super) fn record(&self) -> TranscriptRecord {
        match self {
            Self::Wake(text) => TranscriptRecord::PartiturPrompt(text.clone()),
            Self::Proposed { note, prompt } => {
                TranscriptRecord::PartiturPrompt(format!("{note}\n\n{prompt}"))
            }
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

    /// The text the agent is prompted with: a wake, a child's result and a title proposal as a
    /// `<partitur-event>` block, a proposed session's first prompt with its note in a
    /// `<partitur-note>` block, and an orchestrator's prompt as it is.
    pub(super) fn text(&self) -> String {
        match self {
            Self::Wake(text) => Block::new("partitur-event").text(text).to_string(),
            Self::FromOrchestrator(text) => text.clone(),
            Self::Proposed { note, prompt } => {
                let note = Block::new("partitur-note").text(note);
                format!("{}\n\n{prompt}", note.to_inline())
            }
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

/// The [final message](final_message) of `transcript`, or `(no final message)` without one.
pub(super) fn final_message_in(transcript: Option<&Transcript>) -> String {
    transcript.map_or_else(|| NO_FINAL_MESSAGE.to_owned(), final_message)
}

/// Whether a child's turn that came to `outcome` ended, for whatever reason, rather than
/// failed.
pub(super) fn ended(outcome: &ChildOutcome) -> bool {
    matches!(outcome, ChildOutcome::Ended(_))
}

/// Whether `generated` is a `child waits` prompt of `child`: it
/// [reports the wait](Generated::reported_wait) of `child`.
pub(super) fn is_wait_of(generated: &Generated, child: &SessionId) -> bool {
    generated.reported_wait() == Some(child)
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
