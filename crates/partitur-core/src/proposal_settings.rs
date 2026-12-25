//! The settings a proposed session can suggest and how they are resolved. A proposer (an
//! orchestrator with `propose_children`, a plain session with `propose_session`) may suggest a
//! session's backend, model, effort, review mode, folder, branch and branch name; the
//! suggestions travel with the stored [`ProposedChild`](crate::ProposedChild) as [`Suggested`],
//! and a proposal recorded before they existed reads without any. A setting left out follows
//! the proposer, and the user can change every one on the proposal's card. The functions here
//! turn a suggestion into the values the card starts from: a name that matches nothing is
//! ignored. Only a project's [`ProposalRules`] refuse a suggestion, one of a backend or model
//! the project does not allow. The models and efforts agents report while they run are
//! remembered in a [`ModelCache`] for a day, so the proposal's card can offer them without
//! starting an agent. A card's row starts from [`StartSettings`], offers the
//! [`ProposalOptions`] of its backend and model, and remembers in [`Picked`] which settings
//! the user picked, so what agents report later changes only the others.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::backend::{ConfigCategory, ConfigChoice, ConfigOption};
use crate::ids::{BackendId, BackendInfo, ConfigValueId};
use crate::machine_path::Machine;
use crate::project_settings_file::ProjectKey;
use crate::review::ReviewMode;
use crate::session::{BranchChoice, BranchKind, BranchMode, Folder};
use crate::settings::SettingsLayer;

#[cfg(test)]
mod tests;

/// How long, in seconds, a reported list of models or efforts is offered after it was heard.
pub(crate) const CACHE_TTL: u64 = 24 * 60 * 60;

/// The models and efforts agents reported, by the machine they ran on and backend, each with the
/// time it was heard. What an agent reports while it runs is all that tells which models a
/// backend offers and which efforts each model supports; this keeps the latest for
/// [`CACHE_TTL`]. Backends of the same name on two machines have nothing to do with each other.
#[derive(Debug, Default)]
pub(crate) struct ModelCache {
    /// The models of each backend and when they were reported.
    models: HashMap<(Machine, BackendId), (Vec<ConfigChoice>, u64)>,
    /// The efforts of each model of each backend and when they were reported.
    efforts: HashMap<(Machine, BackendId, ConfigValueId), (Vec<ConfigChoice>, u64)>,
}

/// The entry's list while it is no older than [`CACHE_TTL`] at `now`.
fn fresh(entry: Option<&(Vec<ConfigChoice>, u64)>, now: u64) -> Option<&[ConfigChoice]> {
    entry
        .filter(|(_, stamp)| now.saturating_sub(*stamp) <= CACHE_TTL)
        .map(|(list, _)| list.as_slice())
}

impl ModelCache {
    /// Remembers the models `options` of an agent of `backend` on `machine` list and the
    /// efforts it lists for the model in use, as heard at `now`; a model with no effort option
    /// has no efforts. A report without a model option changes nothing.
    pub(crate) fn record(
        &mut self,
        machine: &Machine,
        backend: &BackendId,
        options: &[ConfigOption],
        now: u64,
    ) {
        let Some(model) = options
            .iter()
            .find(|option| option.category == ConfigCategory::Model)
        else {
            return;
        };
        let efforts = options
            .iter()
            .find(|option| option.category == ConfigCategory::Effort)
            .map(|option| option.choices.clone())
            .unwrap_or_default();
        self.models.insert(
            (machine.clone(), backend.clone()),
            (model.choices.clone(), now),
        );
        self.efforts.insert(
            (machine.clone(), backend.clone(), model.current.clone()),
            (efforts, now),
        );
    }

    /// The models `backend` on `machine` reported, unless that is more than a day ago at `now`.
    pub(crate) fn models(
        &self,
        machine: &Machine,
        backend: &BackendId,
        now: u64,
    ) -> Option<&[ConfigChoice]> {
        fresh(self.models.get(&(machine.clone(), backend.clone())), now)
    }

    /// The efforts `model` of `backend` on `machine` reported, unless that is more than a day
    /// ago at `now`.
    pub(crate) fn efforts(
        &self,
        machine: &Machine,
        backend: &BackendId,
        model: &ConfigValueId,
        now: u64,
    ) -> Option<&[ConfigChoice]> {
        let key = (machine.clone(), backend.clone(), model.clone());
        fresh(self.efforts.get(&key), now)
    }
}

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

/// The backend, model, effort and review a proposed session starts with, as its card shows
/// them; a model or effort of `None` leaves the choice to the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartSettings {
    /// The backend the session runs on.
    pub backend: BackendId,
    /// The model the session runs; `None` for the agent's default.
    pub model: Option<ConfigValueId>,
    /// The model's effort; `None` for the agent's default.
    pub effort: Option<ConfigValueId>,
    /// When the session's commits are reviewed.
    pub review: ReviewMode,
}

/// Which of a proposed session's settings the user picked on its card; a picked setting
/// keeps the user's value when the card takes in what agents reported since.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Picked {
    /// The user picked the backend.
    pub backend: bool,
    /// The user picked the model.
    pub model: bool,
    /// The user picked the effort.
    pub effort: bool,
}

/// Which of a proposed session's settings equal the ones its proposer records: the backend
/// as it is, the model while the backend is the proposer's too, and the effort while the model
/// is as well.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Inherited {
    /// The session runs the proposer's backend.
    pub backend: bool,
    /// The session runs the proposer's backend and model.
    pub model: bool,
    /// The session runs the proposer's backend, model and effort.
    pub effort: bool,
}

/// What a proposed session's card offers for one backend and model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposalOptions {
    /// The backends the project allows, in its setting's order.
    pub backends: Vec<BackendInfo>,
    /// The models the backend offers: the ones the project allows, or else the ones its agent
    /// reported; `None` when they are not known, and the model cannot be picked.
    pub models: Option<Vec<ConfigChoice>>,
    /// Whether the agent's own default model may be picked; not where the project restricts
    /// the backend's models.
    pub agent_default: bool,
    /// The efforts the model offers as its agent reported them; `None` for the agent's
    /// default model, or when they are not known.
    pub efforts: Option<Vec<ConfigChoice>>,
    /// Whether the models are not known and a background agent of the backend is finding
    /// them.
    pub models_loading: bool,
    /// Whether a model is chosen whose efforts are not known and a background agent of the
    /// backend is finding them.
    pub efforts_loading: bool,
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

/// Why a project's `backends` and `models` settings are not valid rules.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RulesError {
    /// `backends` names something that is not a configured backend.
    #[error("backends names {0}, which is not a configured backend")]
    UnknownBackend(String),
    /// A `models` entry names something that is not a configured backend.
    #[error("models entry \"{entry}\" names {backend}, which is not a configured backend")]
    UnknownModelBackend {
        /// The entry as written.
        entry: String,
        /// The backend name the entry starts with.
        backend: String,
    },
    /// A `models` entry names a backend `backends` does not allow.
    #[error("models entry \"{entry}\" names {backend}, which backends does not allow")]
    DisallowedModelBackend {
        /// The entry as written.
        entry: String,
        /// The backend name the entry starts with.
        backend: String,
    },
}

impl RulesError {
    /// The setting the error is about.
    #[must_use]
    pub fn key(&self) -> ProjectKey {
        match self {
            Self::UnknownBackend(_) => ProjectKey::Backends,
            Self::UnknownModelBackend { .. } | Self::DisallowedModelBackend { .. } => {
                ProjectKey::Models
            }
        }
    }
}

/// The configured backend `wanted` names, by id or by name, ignoring case.
pub(crate) fn configured_backend<'a>(
    configured: &'a [BackendInfo],
    wanted: &str,
) -> Option<&'a BackendInfo> {
    configured.iter().find(|info| {
        info.id.as_str().eq_ignore_ascii_case(wanted) || info.name.eq_ignore_ascii_case(wanted)
    })
}

impl ProposalRules {
    /// The rules `project` sets, over the `configured` backends.
    /// A backend `backends` names twice, by id or by name, is allowed once, at its first place.
    ///
    /// # Errors
    ///
    /// Returns a [`RulesError`] naming the entry when `backends` or `models` names a backend that
    /// is not configured, or a `models` entry names a backend `backends` does not allow.
    pub fn new(project: &SettingsLayer, configured: &[BackendInfo]) -> Result<Self, RulesError> {
        let backends = match project.backends() {
            None => None,
            Some(names) => {
                let mut ids = Vec::new();
                for name in names {
                    let info = configured_backend(configured, name)
                        .ok_or_else(|| RulesError::UnknownBackend(name.clone()))?;
                    if !ids.contains(&info.id) {
                        ids.push(info.id.clone());
                    }
                }
                Some(ids)
            }
        };
        let mut models: BTreeMap<BackendId, Vec<String>> = BTreeMap::new();
        for entry in project.models().unwrap_or_default() {
            let (name, model) = entry.split_once('/').unwrap_or((entry, ""));
            let info = configured_backend(configured, name).ok_or_else(|| {
                RulesError::UnknownModelBackend {
                    entry: entry.clone(),
                    backend: name.to_owned(),
                }
            })?;
            if backends.as_ref().is_some_and(|ids| !ids.contains(&info.id)) {
                return Err(RulesError::DisallowedModelBackend {
                    entry: entry.clone(),
                    backend: name.to_owned(),
                });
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

    /// Why a proposal may not suggest `suggested`, or `None` when it may. A `backend` the
    /// rules do not allow is refused, and so is one that is not `configured` while only some
    /// are allowed. A `model` is checked against the allowed models of the backend suggested,
    /// or else of `default`: it fits an entry it equals ignoring case, or one that names the
    /// same model among the models `cached` lists for that backend. What no rule covers is not
    /// refused.
    pub fn refusal<'a>(
        &self,
        configured: &[BackendInfo],
        default: &BackendId,
        suggested: &Suggested,
        cached: impl Fn(&BackendId) -> Option<&'a [ConfigChoice]>,
    ) -> Option<String> {
        let backend = match suggested.backend.as_deref() {
            None => default,
            Some(name) => match configured_backend(configured, name) {
                Some(info) if self.allows_backend(&info.id) => &info.id,
                None if self.backends.is_none() => default,
                _ => {
                    return Some(format!(
                        "backend \"{name}\" is not allowed in this project; allowed: {}",
                        self.allowed_names(configured)
                    ));
                }
            },
        };
        let model = suggested.model.as_deref()?;
        let allowed = self.allowed_models(backend)?;
        let choices = cached(backend);
        let same = |name: &str| choices.and_then(|choices| find_choice(choices, name));
        let wanted = same(model);
        let fits = allowed.iter().any(|entry| {
            entry.eq_ignore_ascii_case(model)
                || wanted.is_some_and(|wanted| same(entry).is_some_and(|it| it.id == wanted.id))
        });
        if fits {
            return None;
        }
        let name = configured
            .iter()
            .find(|info| info.id == *backend)
            .map_or(backend.as_str(), |info| info.name.as_str());
        Some(format!(
            "model \"{model}\" is not allowed for {name} in this project; allowed: {}",
            allowed.join(", ")
        ))
    }

    /// The names of the `configured` backends a proposal may use, joined with commas.
    fn allowed_names(&self, configured: &[BackendInfo]) -> String {
        let names: Vec<&str> = self
            .allowed_backends(configured)
            .iter()
            .map(|info| info.name.as_str())
            .collect();
        names.join(", ")
    }

    /// A sentence for the proposer's instructions that names what it may suggest.
    #[must_use]
    pub fn note(&self, configured: &[BackendInfo]) -> String {
        let mut note = format!(
            "Backends you may suggest: {}.",
            self.allowed_names(configured)
        );
        for info in self.allowed_backends(configured) {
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
/// alone moves the choice as the card's folder switch does. A branch name without a kind asks
/// for a new branch of that name, in the folder suggested or else the current one. The base and
/// the fetch flag stay.
#[must_use]
pub fn suggested_branch(mut choice: BranchChoice, suggested: &Suggested) -> BranchChoice {
    let folder = suggested.folder.unwrap_or_else(|| choice.mode.folder());
    let kind = match (suggested.branch, &suggested.branch_name) {
        (Some(kind), _) => kind,
        (None, Some(_)) => BranchKind::New,
        (None, None) => choice.mode.kind(),
    };
    if suggested.folder.is_some() && suggested.branch.is_none() && suggested.branch_name.is_none() {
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
