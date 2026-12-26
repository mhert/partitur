//! What goes out to a session's agent and what a user's prompt records, as the router asks it.
//!
//! When a prompt may go out, as the start of a turn and the sending of the queued prompts ask
//! it: whether the instructions are still due, [`needs_instructions`], whether a prompt waits
//! for the session's context, [`awaits_context`], whether the queued
//! prompts are held back on Partitur's side, [`held_back`], and what becomes of a prompt at the
//! start of a turn, [`prompt_start`].
//!
//! The sites keep their own conditions and share only [`held_back`]: the start of a turn also
//! asks whether the agent is attached and
//! [takes prompts](super::agents::Agents::takes_prompts), so a model change on its way holds
//! the prompt in the queue, and sending the queued prompts asks nothing else. Sending after a
//! load asks [`Agents::takes_prompts`](super::agents::Agents::takes_prompts) first; the queue
//! goes out once the agent reports the new model's options or refuses the change.
//!
//! What is sent and recorded: the content of a prompt, [`compose_prompt`], what a sent prompt
//! marks on the session, [`prompt_sent`], what a backend session is opened with, [`setup_of`],
//! why a session takes no user prompt, [`prompt_refusal`], the records of a user turn,
//! [`user_records`], the first prompt of a session, [`recorded_prompt`], [`first_prompt`] and
//! [`record_first_prompt`], the notices of a closed connection, [`closed_notice`], and of a
//! skipped instruction file, [`skipped_notice`], and the prompt that resumes an interrupted
//! session, [`RESUME_PROMPT`].

use super::{AppError, QueuedPrompt};
use crate::backend::{PromptContent, SentAttachment, SessionSetup};
use crate::blocks::Block;
use crate::context::SessionContext;
use crate::host::NotConnected;
use crate::ids::BackendId;
use crate::instructions::{SkippedInstruction, inject};
use crate::orchestrator::project_block;
use crate::project::Project;
use crate::record::TranscriptRecord;
use crate::session::{Session, split_skill};
use crate::system_text::child_system_text;

use super::reviews::{review_instructions, review_note};
use super::titles::child_title_note;

/// The prompt that resumes an interrupted session.
pub const RESUME_PROMPT: &str = "Continue where you left off.";

/// Whether the instructions are still due for `session`: they have not been sent to its agent,
/// so its context is read before its prompt goes out.
pub(super) fn needs_instructions(session: &Session) -> bool {
    !session.instructions_injected
}

/// Whether a prompt to `session` has to wait for its context: it carries the instructions, and
/// `awaited` says the context has not arrived or a read is on its way. A session not found
/// counts as one whose instructions are due. `awaited` is asked only when they are due.
pub(super) fn awaits_context(session: Option<&Session>, awaited: impl FnOnce() -> bool) -> bool {
    session.is_none_or(needs_instructions) && awaited()
}

/// Whether a session's prompts are held back on Partitur's side: its transcript is `loading`,
/// or `awaits_context` says the first of them carries the instructions and waits for the
/// session's context. `awaits_context` is called only when the transcript is not loading.
pub(super) fn held_back(loading: bool, awaits_context: impl FnOnce() -> bool) -> bool {
    loading || awaits_context()
}

/// What becomes of a prompt at the start of a turn ([`prompt_start`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PromptStart {
    /// The prompt goes out now.
    Send,
    /// The prompt waits for the session, behind the ones waiting already.
    Queue {
        /// Whether the session's backend session is asked for first, as its agent is not
        /// attached.
        ask_for_session: bool,
    },
}

/// What becomes of a prompt at the start of a turn of a session whose agent is `attached`: it
/// goes out when the agent is attached, `takes_prompts` (no model change waits for its answer,
/// [`Agents::takes_prompts`](super::agents::Agents::takes_prompts)) and the prompts are not
/// [held back](held_back) by `loading` and `awaits_context`. Otherwise it is queued, and the
/// backend session is asked for when the agent is not attached. `loading` is called only for
/// an attached agent that takes prompts, and `awaits_context` only when it is not loading.
pub(super) fn prompt_start(
    attached: bool,
    takes_prompts: bool,
    loading: impl FnOnce() -> bool,
    awaits_context: impl FnOnce() -> bool,
) -> PromptStart {
    if attached && takes_prompts && !held_back(loading(), awaits_context) {
        PromptStart::Send
    } else {
        PromptStart::Queue {
            ask_for_session: !attached,
        }
    }
}

/// What the first prompt of a session is composed with besides its own text
/// ([`compose_prompt`]).
pub(super) struct InstructionParts<'a> {
    /// The session's project, which an orchestrator's project block describes.
    pub(super) project: &'a Project,
    /// The session's latest context; `None` when none was read, which counts as an empty one.
    pub(super) context: Option<&'a SessionContext>,
}

/// What a prompt sends and which instruction files it had to skip ([`compose_prompt`]).
pub(super) struct Composed {
    /// The content sent to the agent: the composed text unless it is empty, then the
    /// attachments in order.
    pub(super) content: Vec<PromptContent>,
    /// The instruction files of the context that could not be used; none when the
    /// instructions were not due.
    pub(super) skipped: Vec<SkippedInstruction>,
}

/// What `prompt` sends to the agent of `session`.
///
/// When the instructions went out already ([`needs_instructions`]), the text is the prompt's
/// own, after the [note of the session's review mode](review_note) and a blank line when the
/// mode changed since (`review_note`), and `parts` is not called. Otherwise `parts` is called
/// once, and its error is returned; the body is the prompt's text, after the
/// [review instructions](review_instructions) of the session's mode and a blank line unless
/// the session is an orchestrator; a mode without review instructions adds nothing. An
/// orchestrator's text is its [project block](project_block), a blank line and the body; a
/// child's is its [title note](child_title_note) as a `<partitur-note>` block on one line, a
/// blank line and the body; any other
/// session's is the body. No role is among them: a session reads its role in its system text
/// ([`setup_of`]). The context's instruction files are [put before](inject) that text, and the
/// files it skipped are returned.
///
/// The text is sent unless it is empty, followed by the prompt's attachments in order.
pub(super) fn compose_prompt<'a>(
    session: &Session,
    prompt: QueuedPrompt,
    parts: impl FnOnce() -> Result<InstructionParts<'a>, AppError>,
) -> Result<Composed, AppError> {
    let (text, skipped) = if needs_instructions(session) {
        let parts = parts()?;
        let context = parts.context.cloned().unwrap_or_default();
        let body = match review_instructions(session.review) {
            Some(instructions) if !session.role.is_orchestrator() => {
                format!("{instructions}\n\n{}", prompt.text)
            }
            _ => prompt.text,
        };
        let text = if session.role.is_orchestrator() {
            format!("{}\n\n{body}", project_block(parts.project, &context))
        } else if session.role.parent().is_some() {
            let note = Block::new("partitur-note").text(&child_title_note(&session.title));
            format!("{}\n\n{body}", note.to_inline())
        } else {
            body
        };
        (inject(&context.chain, &text), context.chain.skipped)
    } else {
        let text = if session.review_note {
            format!("{}\n\n{}", review_note(session.review), prompt.text)
        } else {
            prompt.text
        };
        (text, Vec::new())
    };
    let mut content = Vec::new();
    if !text.is_empty() {
        content.push(PromptContent::Text(text));
    }
    content.extend(prompt.attachments);
    Ok(Composed { content, skipped })
}

/// Records on `session` that a prompt went out to its agent: the instructions and the note of
/// its review mode count as given.
pub(super) fn prompt_sent(session: &mut Session) {
    session.instructions_injected = true;
    session.review_note = false;
}

/// What `session`'s backend session is opened with: a child's system text names its parent, by
/// `parent_title` when that is known ([`child_system_text`]); every other session gets its
/// role's system text, and `parent_title` is not used.
pub(super) fn setup_of(session: &Session, parent_title: Option<&str>) -> SessionSetup {
    let role = session.tool_role();
    match session.role.parent() {
        Some(parent) => SessionSetup {
            role,
            instructions: child_system_text(parent, parent_title),
        },
        None => SessionSetup::for_role(role),
    }
}

/// Why `session` takes no user prompt now, `None` when it takes one. The checks run in this
/// order and the first that fails answers: an archived session is refused
/// ([`AppError::Archived`]); a session whose machine is not `connected` is refused with the error
/// that gives ([`AppError::NotConnected`]), whether its agent was attached or not, since nothing
/// reaches it there; a session whose agent is not `attached` and whose backend is not
/// `configured` is refused ([`AppError::UnknownBackend`]), since an attached agent keeps the
/// configuration it started with; a session `in_turn` is refused
/// ([`AppError::TurnInProgress`]), and the error `in_turn` returns is answered as it is.
/// `connected` is called only for a live session, `configured` only for one on a connected
/// machine whose agent is not attached, `in_turn` only when the checks before it pass.
pub(super) fn prompt_refusal(
    session: &Session,
    attached: bool,
    connected: impl FnOnce() -> Result<(), NotConnected>,
    configured: impl FnOnce(&BackendId) -> bool,
    in_turn: impl FnOnce() -> Result<bool, AppError>,
) -> Option<AppError> {
    if session.archived.is_some() {
        return Some(AppError::Archived(session.id.clone()));
    }
    if let Err(lost) = connected() {
        return Some(lost.into());
    }
    if !attached && !configured(&session.backend) {
        return Some(AppError::UnknownBackend(session.backend.clone()));
    }
    match in_turn() {
        Ok(true) => Some(AppError::TurnInProgress),
        Ok(false) => None,
        Err(error) => Some(error),
    }
}

/// What the transcript records of a turn the user began with `text`: the text, then what was
/// `sent` as attachments when that is not empty.
pub(super) fn user_records(text: &str, sent: &[SentAttachment]) -> Vec<TranscriptRecord> {
    let mut records = vec![TranscriptRecord::UserText(text.to_owned())];
    if !sent.is_empty() {
        records.push(TranscriptRecord::UserAttachments(sent.to_vec()));
    }
    records
}

/// The prompt of a turn as its `records` keep it: the text of the first of them that records
/// a prompt's text, whoever wrote the prompt. `None` when none does, as for a child's result.
/// A prompt of Partitur's is recorded without the tags it is sent in, so this is what a session
/// keeps as its first prompt.
pub(super) fn recorded_prompt(records: &[TranscriptRecord]) -> Option<&str> {
    records.iter().find_map(|record| match record {
        TranscriptRecord::UserText(text)
        | TranscriptRecord::OrchestratorPrompt(text)
        | TranscriptRecord::PartiturPrompt(text) => Some(text.as_str()),
        _ => None,
    })
}

/// The first prompt a turn started with `text` gives `session`: `text` when the turn is its
/// first, `None` otherwise. A turn is the first while the session has no first prompt and
/// `has_history` says its transcript holds nothing but notices; `has_history` is called only
/// for a session without a first prompt, and its error is returned.
pub(super) fn first_prompt(
    session: &Session,
    text: &str,
    has_history: impl FnOnce() -> Result<bool, AppError>,
) -> Result<Option<String>, AppError> {
    let first = session.first_prompt.is_empty() && !has_history()?;
    Ok(first.then(|| text.to_owned()))
}

/// Keeps `text` whole as `session`'s first prompt, with the [skill](split_skill) it starts
/// with; the title is left alone.
pub(super) fn record_first_prompt(session: &mut Session, text: String) {
    session.skill = split_skill(&text).0;
    session.first_prompt = text;
}

/// The notice of a connection to the agent that closed with `error`, which is also the failure
/// a child in a turn reports: `connection to the agent closed: <error>`.
pub(super) fn closed_notice(error: &str) -> String {
    format!("connection to the agent closed: {error}")
}

/// The notice of an instruction file that had to be skipped:
/// `instruction file skipped: <path>: <reason>`.
pub(super) fn skipped_notice(file: &SkippedInstruction) -> String {
    format!(
        "instruction file skipped: {}: {}",
        file.path.display(),
        file.reason
    )
}

#[cfg(test)]
mod tests;
