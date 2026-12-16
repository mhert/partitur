//! The rules and texts of the tools that change session titles from inside a session.
//!
//! A standalone session or an orchestrator renames itself with `rename_session`, and an
//! orchestrator also renames its own children with it. The new title is cleaned, replaces any
//! earlier one, also one the user typed, and is [chosen](TitleSource::Chosen), so the agent's
//! automatic title never replaces it. A child instead proposes a title with
//! `propose_title`: its title stays, and the cleaned proposal reaches its orchestrator as a
//! generated prompt, delivered like a child result; a newer proposal replaces one that still
//! waits. A child learns its title from a note before its first prompt. Cleaning puts a title
//! on one line, with every run of whitespace one space, and cuts it like a title derived from a
//! prompt; a title that is blank then changes nothing and is an error result. Which session may
//! call which tool is checked before the call reaches the tools' handlers, which are defined
//! in `route/titles.rs`; this file holds the pure rules and texts they use, among them
//! [`child_renamed`], which child a rename names, and [`takes_agent_title`], whether the
//! agent's own title still names a session.

use crate::backend::TitleProposal;
use crate::ids::{RepositoryId, SessionId};
use crate::peers::one_line;
use crate::session::{Session, TitleSource, title_from_prompt};

/// The error result of `rename_session` with a blank title.
pub(super) const NO_RENAME_TITLE: &str = "rename_session needs a title";

/// The error result of `propose_title` with a blank title.
pub(super) const NO_PROPOSED_TITLE: &str = "propose_title needs a title";

/// The error result of `propose_title` from a session without a parent or without a
/// repository.
pub(super) const NO_REPOSITORY: &str = "this session works in no repository";

/// The answer to a child's `propose_title` call.
pub(super) const PROPOSAL_SENT: &str = "sent to the orchestrator";

/// The answer to `rename_session` that changed the title `old` to `title`.
pub(super) fn renamed_answer(old: &str, title: &str) -> String {
    format!("renamed \"{old}\" to \"{title}\"")
}

/// The note a child's first prompt starts with: its title, and when to propose another.
pub(super) fn child_title_note(title: &str) -> String {
    format!(
        "Your session is titled \"{title}\". If your work drifts from that title, propose a new one with propose_title."
    )
}

/// `title` on one line, every run of whitespace one space, cut like a title derived from a
/// prompt.
pub(super) fn clean_title(title: &str) -> String {
    title_from_prompt(&one_line(title))
}

/// The child a `rename_session` call of `caller` that names `target` renames, which must be a
/// child of the caller: `target` when it names another session. `None` when it names none, or
/// names the caller itself: the caller renames itself then.
pub(super) fn child_renamed<'a>(
    caller: &SessionId,
    target: Option<&'a SessionId>,
) -> Option<&'a SessionId> {
    target.filter(|target| *target != caller)
}

/// Whether the agent's title names `session`: only while its title is
/// [derived](TitleSource::Derived), so an agent title never replaces a given or chosen one.
pub(super) fn takes_agent_title(session: &Session) -> bool {
    session.title_source == TitleSource::Derived
}

/// The proposal of the cleaned title `proposed` that `child`, a child working in `repository`,
/// makes for itself: it carries the child's current title and whether the user typed it.
pub(super) fn proposal(
    child: &Session,
    repository: &RepositoryId,
    proposed: String,
) -> TitleProposal {
    TitleProposal {
        child: child.id.clone(),
        repository: repository.clone(),
        title: child.title.clone(),
        proposed,
        by_user: child.title_source == TitleSource::Given,
    }
}

#[cfg(test)]
mod tests;
