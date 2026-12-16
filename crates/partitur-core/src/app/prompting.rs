//! When a prompt may go out to a session's agent, as the start of a turn and the sending of the
//! queued prompts ask it: whether the instructions are still due, [`needs_instructions`],
//! whether the queued prompts are held back on Partitur's side, [`held_back`], and what becomes
//! of a prompt at the start of a turn, [`prompt_start`].
//!
//! The sites keep their own conditions and share only [`held_back`]: the start of a turn also
//! asks whether the agent is attached, and sending the queued prompts asks nothing else.
//! Sending after a load asks [`Agents::takes_prompts`](super::agents::Agents::takes_prompts)
//! first. A model change on its way holds back no prompt at the start of a turn.

use crate::session::Session;

/// Whether the instructions are still due for `session`: they have not been sent to its agent,
/// so its context is read before its prompt goes out.
pub(super) fn needs_instructions(session: &Session) -> bool {
    !session.instructions_injected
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
/// goes out when the agent is attached and the prompts are not [held back](held_back) by
/// `loading` and `awaits_context`; a model change on its way does not hold it. Otherwise it is
/// queued, and the backend session is asked for when the agent is not attached. `loading` is
/// called only for an attached agent, and `awaits_context` only when it is not loading.
pub(super) fn prompt_start(
    attached: bool,
    loading: impl FnOnce() -> bool,
    awaits_context: impl FnOnce() -> bool,
) -> PromptStart {
    if attached && !held_back(loading(), awaits_context) {
        PromptStart::Send
    } else {
        PromptStart::Queue {
            ask_for_session: !attached,
        }
    }
}

#[cfg(test)]
mod tests;
