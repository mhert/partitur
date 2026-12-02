//! The settings a proposed session can suggest and how they are resolved. A proposer (an
//! orchestrator with `propose_children`, a plain session with `propose_session`) may suggest a
//! session's backend, model, effort, review mode, folder, branch and branch name; the
//! suggestions travel with the stored [`ProposedChild`](crate::ProposedChild) as [`Suggested`],
//! and a proposal recorded before they existed reads without any. A setting left out follows
//! the proposer, and the user can change every one on the proposal's card. The functions here
//! turn a suggestion into the values the card starts from, and never refuse one: a name that
//! matches nothing is ignored.

use serde::{Deserialize, Serialize};

use crate::backend::ConfigChoice;
use crate::review::ReviewMode;
use crate::session::{BranchChoice, BranchKind, BranchMode, Folder};

#[cfg(test)]
mod tests;

/// The settings a proposer suggests for a proposed session; each is `None` when it suggested
/// none, and then follows the proposer's own.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Suggested {
    /// The name of a backend in Partitur's configuration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<String>,
    /// The model's id or name as the agent lists it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The effort's id or name as the agent lists it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// When the session's commits are reviewed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<ReviewMode>,
    /// The folder of the repository the session works in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<Folder>,
    /// Which branch the session works on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<BranchKind>,
    /// The new branch's name, or the existing branch with [`BranchKind::Existing`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_name: Option<String>,
}

/// `choice` with the folder, branch kind and branch name `suggested` names applied. A kind
/// that does not fit the folder (as-is in a worktree) leaves the mode as it is, and a folder
/// alone moves the choice as the card's folder switch does. The base and the fetch flag stay.
#[must_use]
pub fn suggested_branch(mut choice: BranchChoice, suggested: &Suggested) -> BranchChoice {
    let folder = suggested.folder.unwrap_or_else(|| choice.mode.folder());
    let kind = suggested.branch.unwrap_or_else(|| choice.mode.kind());
    if suggested.folder.is_some() && suggested.branch.is_none() {
        choice.set_folder(folder);
    } else if let Some(mode) = BranchMode::from_parts(folder, kind) {
        choice.mode = mode;
    }
    if let Some(name) = &suggested.branch_name {
        match choice.mode.kind() {
            BranchKind::New => choice.branch.clone_from(name),
            BranchKind::Existing => choice.existing = Some(name.clone()),
            BranchKind::AsIs => {}
        }
    }
    choice
}

/// The choice whose id, or else whose name, is `wanted`, ignoring case.
#[cfg_attr(not(test), expect(dead_code, reason = "the card's pickers use it"))]
pub(crate) fn find_choice<'a>(
    choices: &'a [ConfigChoice],
    wanted: &str,
) -> Option<&'a ConfigChoice> {
    choices
        .iter()
        .find(|choice| choice.id.as_str().eq_ignore_ascii_case(wanted))
        .or_else(|| {
            choices
                .iter()
                .find(|choice| choice.name.eq_ignore_ascii_case(wanted))
        })
}
