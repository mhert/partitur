//! The settings a proposed session can suggest and how they are resolved. A proposer (an
//! orchestrator with `propose_children`, a plain session with `propose_session`) may suggest a
//! session's backend, model, effort, review mode, folder, branch and branch name; the
//! suggestions travel with the stored [`ProposedChild`](crate::ProposedChild) as [`Suggested`],
//! and a proposal recorded before they existed reads without any. A setting left out follows
//! the proposer, and the user can change every one on the proposal's card. The functions here
//! turn a suggestion into the values the card starts from, and never refuse one: a name that
//! matches nothing is ignored.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::backend::ConfigChoice;
use crate::ids::{BackendId, BackendInfo};
use crate::review::ReviewMode;
use crate::session::{BranchChoice, BranchKind, BranchMode, Folder};
use crate::settings::SettingsLayer;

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

/// The backends and models a project allows a proposer to suggest and the proposal's card to
/// offer: its `backends` and `models` settings checked against the configured backends. A
/// setting that is not set allows every backend, or every model of a backend.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProposalRules {
    /// The allowed backends in the setting's order; `None` allows every one.
    backends: Option<Vec<BackendId>>,
    /// The allowed models of each backend the `models` setting names.
    models: BTreeMap<BackendId, Vec<String>>,
}

/// The configured backend `wanted` names, by id or by name, ignoring case.
fn configured_backend<'a>(configured: &'a [BackendInfo], wanted: &str) -> Option<&'a BackendInfo> {
    configured.iter().find(|info| {
        info.id.as_str().eq_ignore_ascii_case(wanted) || info.name.eq_ignore_ascii_case(wanted)
    })
}

impl ProposalRules {
    /// The rules `project` sets, over the `configured` backends.
    ///
    /// # Errors
    ///
    /// Returns a sentence naming the entry when `backends` or `models` names a backend that is
    /// not configured, or a `models` entry names a backend `backends` does not allow.
    pub fn new(project: &SettingsLayer, configured: &[BackendInfo]) -> Result<Self, String> {
        let backends = match project.backends() {
            None => None,
            Some(names) => {
                let mut ids = Vec::new();
                for name in names {
                    let info = configured_backend(configured, name).ok_or_else(|| {
                        format!("backends names {name}, which is not a configured backend")
                    })?;
                    ids.push(info.id.clone());
                }
                Some(ids)
            }
        };
        let mut models: BTreeMap<BackendId, Vec<String>> = BTreeMap::new();
        for entry in project.models().unwrap_or_default() {
            let (name, model) = entry.split_once('/').unwrap_or((entry, ""));
            let info = configured_backend(configured, name).ok_or_else(|| {
                format!("models entry \"{entry}\" names {name}, which is not a configured backend")
            })?;
            if backends.as_ref().is_some_and(|ids| !ids.contains(&info.id)) {
                return Err(format!(
                    "models entry \"{entry}\" names {name}, which backends does not allow"
                ));
            }
            models
                .entry(info.id.clone())
                .or_default()
                .push(model.to_owned());
        }
        Ok(Self { backends, models })
    }

    /// Whether a proposal may use `backend`.
    #[must_use]
    pub fn allows_backend(&self, backend: &BackendId) -> bool {
        self.backends
            .as_ref()
            .is_none_or(|allowed| allowed.contains(backend))
    }

    /// The `configured` backends a proposal may use: in the setting's order, or all of them in
    /// their own when it is not set.
    #[must_use]
    pub fn allowed_backends<'a>(&self, configured: &'a [BackendInfo]) -> Vec<&'a BackendInfo> {
        match &self.backends {
            None => configured.iter().collect(),
            Some(allowed) => allowed
                .iter()
                .filter_map(|id| configured.iter().find(|info| info.id == *id))
                .collect(),
        }
    }

    /// The models a proposal may use on `backend`, or `None` when any may.
    #[must_use]
    pub fn allowed_models(&self, backend: &BackendId) -> Option<&[String]> {
        self.models.get(backend).map(Vec::as_slice)
    }

    /// A sentence for the proposer's instructions that names what it may suggest.
    #[must_use]
    pub fn note(&self, configured: &[BackendInfo]) -> String {
        let allowed = self.allowed_backends(configured);
        let names: Vec<&str> = allowed.iter().map(|info| info.name.as_str()).collect();
        let mut note = format!("Backends you may suggest: {}.", names.join(", "));
        for info in allowed {
            if let Some(models) = self.allowed_models(&info.id) {
                note.push_str(" Models you may suggest on ");
                note.push_str(&info.name);
                note.push_str(": ");
                note.push_str(&models.join(", "));
                note.push('.');
            }
        }
        note
    }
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
