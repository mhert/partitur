//! The backends and models a project lets proposals suggest, as its page edits them.
//!
//! The backend checklist lists the checked backends first, in the order `backends` gives
//! them, then the configured backends it leaves out, in `config.toml`'s order; a name the
//! file has but `config.toml` does not shows checked and warns. Each backend the project
//! allows, every configured one while `backends` is unset, has a block of models: the ones
//! the app has cached for it, then the entries of `models` the cache lacks. A backend that
//! `models` names but `config.toml` does not have gets a block after those, so its entries
//! can be unchecked.
//!
//! Every change queues one [`ProjectEdit::Rules`] that writes both settings at once, built
//! from what the page shows: an emptied list removes its key, and the `models` entries of a
//! backend no longer allowed, or of the backend unchecked, go in the same write. New entries are written as
//! `<backend id>/<model>`; existing ones keep their spelling. An edit whose rules would not
//! fit the configured backends is not written and says why on the page, unless the file's
//! rules do not fit already and the edit is a step towards the fix.
//!
//! The blocks read the app's model cache, so a page whose file was read wants the models of
//! each configured backend its blocks show, as a source of the probes' demand: ticking a
//! backend starts its probe at once, unticking closes it.

use crate::app::App;
use crate::app::probes::ModelDemand;
use crate::backend::ConfigChoice;
use crate::ids::{BackendId, BackendInfo, ProjectId};
use crate::project_settings_file::{ProjectEdit, ProjectKey, ProjectProblem, ProjectProblemAt};
use crate::proposal_settings::{ProposalRules, configured_backend, find_choice};
use crate::session::Scope;
use crate::settings::{Level, ProjectSettings, SettingsLayer};

use super::NOT_SAVED;
use super::project::{ProjectPage, ProjectWaiting, shown_page};

/// One row of a project's backend checklist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendRow {
    /// The backend as `backends` spells it for a checked row, its id for an unchecked one.
    pub entry: String,
    /// The name the row shows.
    pub name: String,
    /// Whether `backends` lists the backend.
    pub checked: bool,
    /// Whether `config.toml` has the backend; a checked row it does not have warns.
    pub configured: bool,
}

/// The model checklist of one backend a project allows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelBlock {
    /// The backend.
    pub backend: BackendId,
    /// Its name, which heads the block.
    pub name: String,
    /// The models to check: the cached ones, then the entries the cache lacks.
    pub rows: Vec<ModelRow>,
    /// Whether the app has the backend's models cached; without them the block offers only
    /// a field to add a model.
    pub cached: bool,
    /// Whether `config.toml` has the backend; a block of one it does not have only lets its
    /// `models` entries be unchecked.
    pub configured: bool,
    /// Whether nothing is cached for the backend and its probe is finding its models; while
    /// a renewal runs, the cached rows show and this is false.
    pub loading: bool,
}

/// One row of a backend's model checklist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelRow {
    /// The model: the cached choice's id, or the entry's model as written.
    pub model: String,
    /// What the row shows: the cached choice's name, or the entry's model.
    pub label: String,
    /// Whether `models` lists the model.
    pub checked: bool,
}

/// Which way a checked backend moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shift {
    /// Towards the start of `backends`.
    Up,
    /// Towards its end.
    Down,
}

impl App {
    /// The backend checklist of `project`'s page, the waiting edits included: the checked
    /// backends in the `backends` order, each once, then the unchecked configured ones in
    /// `config.toml`'s order.
    #[must_use]
    pub fn project_backend_rows(&self, project: &ProjectId) -> Vec<BackendRow> {
        let listed = self.page_backends(project).unwrap_or_default();
        let mut keys: Vec<String> = Vec::new();
        let mut rows = Vec::new();
        for entry in listed {
            let key = backend_key(self.settings.backends(), &entry);
            if keys.contains(&key) {
                continue;
            }
            keys.push(key);
            let info = configured_backend(self.settings.backends(), &entry);
            rows.push(BackendRow {
                name: info.map_or_else(|| entry.clone(), |info| info.name.clone()),
                checked: true,
                configured: info.is_some(),
                entry,
            });
        }
        rows.extend(
            self.settings
                .backends()
                .iter()
                .filter(|info| !keys.iter().any(|key| key == info.id.as_str()))
                .map(|info| BackendRow {
                    entry: info.id.as_str().to_owned(),
                    name: info.name.clone(),
                    checked: false,
                    configured: true,
                }),
        );
        rows
    }

    /// The model blocks of `project`'s page, the waiting edits included: one per configured
    /// backend the project allows, every one while `backends` is unset, in the order of the
    /// backend rows; then one per backend `models` names that `config.toml` does not have,
    /// in the order `models` first names them, so its entries can be unchecked.
    #[must_use]
    pub fn project_model_blocks(&self, project: &ProjectId) -> Vec<ModelBlock> {
        let restricted = self.page_backends(project).is_some();
        let models = self.page_models(project).unwrap_or_default();
        let mut blocks = self.configured_blocks(project, restricted, &models);
        blocks.extend(unconfigured_blocks(self.settings.backends(), &models));
        blocks
    }

    /// The model blocks of the configured backends `project` allows, as
    /// [`App::project_model_blocks`] describes.
    fn configured_blocks(
        &self,
        project: &ProjectId,
        restricted: bool,
        models: &[String],
    ) -> Vec<ModelBlock> {
        self.project_backend_rows(project)
            .iter()
            .filter(|row| row.checked || !restricted)
            .filter_map(|row| configured_backend(self.settings.backends(), &row.entry))
            .map(|info| ModelBlock {
                backend: info.id.clone(),
                name: info.name.clone(),
                rows: model_rows(
                    self.cached_models(&info.id),
                    &entries_of(self.settings.backends(), models, &info.id),
                ),
                cached: self.cached_models(&info.id).is_some(),
                configured: true,
                loading: self.cached_models(&info.id).is_none()
                    && self.probe_finds_models(&info.id),
            })
            .collect()
    }

    /// What the open settings dialog's project pages want: one [`ModelDemand`] per configured
    /// backend each page's model blocks show, for the pages whose file was read, in the order
    /// of the dialog's groups and then of the blocks. A probe starts in the project's first
    /// repository and asks for the model list only, never for efforts. Nothing is wanted
    /// while the dialog does not show.
    pub(in crate::app) fn settings_demand(&self) -> Vec<ModelDemand> {
        if self.settings().is_none() {
            return Vec::new();
        }
        self.settings_groups()
            .into_iter()
            .filter(|group| {
                self.project_page(&group.project)
                    .and_then(ProjectPage::path)
                    .is_some()
            })
            .filter_map(|group| Some((group.repositories.first()?.clone(), group.project)))
            .flat_map(|(repository, project)| {
                self.project_model_blocks(&project)
                    .into_iter()
                    .filter(|block| block.configured)
                    .map(|block| ModelDemand {
                        backend: block.backend,
                        project: project.clone(),
                        repository: repository.clone(),
                        model: None,
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// Checks `entry` in `project`'s backends, appending it to the checked ones, or unchecks
    /// it with the `models` entries of its backend.
    pub fn toggle_project_backend(&mut self, project: &ProjectId, entry: &str) {
        let mut backends = self.page_backends(project).unwrap_or_default();
        let key = backend_key(self.settings.backends(), entry);
        let before = backends.len();
        backends.retain(|each| backend_key(self.settings.backends(), each) != key);
        let mut models = self.page_models(project).unwrap_or_default();
        if backends.len() == before {
            backends.push(entry.to_owned());
        } else {
            models.retain(|each| backend_key(self.settings.backends(), split_entry(each).0) != key);
        }
        self.queue_rules(project, backends, models);
        self.sync_probes();
    }

    /// Moves the checked backend `entry` one place towards `shift` in `project`'s backends;
    /// one at the end it moves towards, or not checked, stays.
    pub fn move_project_backend(&mut self, project: &ProjectId, entry: &str, shift: Shift) {
        let mut backends = self.page_backends(project).unwrap_or_default();
        let key = backend_key(self.settings.backends(), entry);
        let Some(at) = backends
            .iter()
            .position(|each| backend_key(self.settings.backends(), each) == key)
        else {
            return;
        };
        let to = match shift {
            Shift::Up => at.checked_sub(1),
            Shift::Down => Some(at.saturating_add(1)).filter(|to| *to < backends.len()),
        };
        let Some(to) = to else {
            return;
        };
        backends.swap(at, to);
        let models = self.page_models(project).unwrap_or_default();
        self.queue_rules(project, backends, models);
    }

    /// Checks `model` of `backend` in `project`'s models, or unchecks every entry that names
    /// it.
    pub fn toggle_project_model(&mut self, project: &ProjectId, backend: &BackendId, model: &str) {
        let models = self.page_models(project).unwrap_or_default();
        let (named, mut rest): (Vec<String>, Vec<String>) = models
            .into_iter()
            .partition(|entry| self.names_model(entry, backend, model));
        if named.is_empty() {
            rest.push(format!("{backend}/{model}"));
        }
        let backends = self.page_backends(project).unwrap_or_default();
        self.queue_rules(project, backends, rest);
    }

    /// Checks `model` of `backend` in `project`'s models. A blank model and one already
    /// checked change nothing.
    pub fn add_project_model(&mut self, project: &ProjectId, backend: &BackendId, model: &str) {
        let model = model.trim();
        let mut models = self.page_models(project).unwrap_or_default();
        if model.is_empty()
            || models
                .iter()
                .any(|entry| self.names_model(entry, backend, model))
        {
            return;
        }
        models.push(format!("{backend}/{model}"));
        let backends = self.page_backends(project).unwrap_or_default();
        self.queue_rules(project, backends, models);
    }

    /// The backends `project`'s page lists, the waiting edits included.
    fn page_backends(&self, project: &ProjectId) -> Option<Vec<String>> {
        self.project_page(project).and_then(ProjectPage::backends)
    }

    /// The models `project`'s page lists, the waiting edits included.
    fn page_models(&self, project: &ProjectId) -> Option<Vec<String>> {
        self.project_page(project).and_then(ProjectPage::models)
    }

    /// Whether the `models` entry `entry` names `model` of `backend`: as written, ignoring
    /// case, or as the same choice among the backend's cached models.
    fn names_model(&self, entry: &str, backend: &BackendId, model: &str) -> bool {
        let (name, written) = split_entry(entry);
        if backend_key(self.settings.backends(), name) != backend.as_str() {
            return false;
        }
        let choices = self.cached_models(backend).unwrap_or_default();
        written.eq_ignore_ascii_case(model)
            || find_choice(choices, written)
                .zip(find_choice(choices, model))
                .is_some_and(|(one, other)| one.id == other.id)
    }

    /// Queues the edit that writes `backends` and `models` to `project`'s file, as the module
    /// describes. An edit that changes nothing is not queued.
    fn queue_rules(&mut self, project: &ProjectId, backends: Vec<String>, models: Vec<String>) {
        let backends = (!backends.is_empty()).then_some(backends);
        let models: Vec<String> = models
            .into_iter()
            .filter(|entry| allowed(self.settings.backends(), backends.as_deref(), entry))
            .collect();
        let models = (!models.is_empty()).then_some(models);
        if self.page_backends(project) == backends && self.page_models(project) == models {
            return;
        }
        let editable = self.project_editable(project, &Scope::Project, ProjectKey::Backends);
        // While the rules can be edited, a problem of the file can only lie in them.
        let fixing = self.project_problem(project).is_some();
        let checked = check(
            backends.as_deref(),
            models.as_deref(),
            self.settings.backends(),
        );
        let Some(page) = shown_page(&mut self.settings_editor.dialog, project).filter(|_| editable)
        else {
            return;
        };
        match checked {
            Err(reason) if !fixing => page.failure = Some(format!("{reason}{NOT_SAVED}")),
            _ => {
                page.writes
                    .push(ProjectWaiting::new(ProjectEdit::Rules { backends, models }));
                self.pump_project(project);
            }
        }
    }
}

/// Why `settings`' `backends` and `models` do not fit the `configured` backends, as a problem
/// at the setting at fault.
pub(super) fn rules_problem(
    settings: &ProjectSettings,
    configured: &[BackendInfo],
) -> Option<ProjectProblem> {
    let error = ProposalRules::new(&settings.project, configured).err()?;
    Some(ProjectProblem {
        at: ProjectProblemAt::Setting {
            scope: Scope::Project,
            key: error.key(),
        },
        message: error.to_string(),
        reason: error.to_string(),
    })
}

/// Why `backends` and `models` would not be valid rules over the `configured` backends.
fn check(
    backends: Option<&[String]>,
    models: Option<&[String]>,
    configured: &[BackendInfo],
) -> Result<(), String> {
    let mut layer = SettingsLayer::default();
    for (key, values) in [("backends", backends), ("models", models)] {
        if let Some(values) = values {
            layer
                .set_list(Level::Project, key, values)
                .map_err(|error| error.to_string())?;
        }
    }
    ProposalRules::new(&layer, configured)
        .map(drop)
        .map_err(|error| error.to_string())
}

/// What tells the backend `name` names apart from the others: the configured backend's id,
/// or else the name in lower case.
fn backend_key(configured: &[BackendInfo], name: &str) -> String {
    configured_backend(configured, name).map_or_else(
        || name.to_ascii_lowercase(),
        |info| info.id.as_str().to_owned(),
    )
}

/// The backend and the model a `models` entry names.
fn split_entry(entry: &str) -> (&str, &str) {
    entry.split_once('/').unwrap_or((entry, ""))
}

/// Whether `backends` allows the backend the `models` entry `entry` names; every one while
/// it is `None`.
fn allowed(configured: &[BackendInfo], backends: Option<&[String]>, entry: &str) -> bool {
    let key = backend_key(configured, split_entry(entry).0);
    backends.is_none_or(|backends| {
        backends
            .iter()
            .any(|each| backend_key(configured, each) == key)
    })
}

/// The models the `models` entries name for `backend`, as written.
fn entries_of<'a>(
    configured: &[BackendInfo],
    models: &'a [String],
    backend: &BackendId,
) -> Vec<&'a str> {
    models
        .iter()
        .map(|entry| split_entry(entry))
        .filter(|(name, _)| backend_key(configured, name) == backend.as_str())
        .map(|(_, model)| model)
        .collect()
}

/// The blocks of the backends the `models` entries name that are not `configured`, in the
/// order the entries first name them, each with its entries as checked rows. A name that
/// cannot be a backend id gets none.
fn unconfigured_blocks(configured: &[BackendInfo], models: &[String]) -> Vec<ModelBlock> {
    let mut blocks: Vec<ModelBlock> = Vec::new();
    for entry in models {
        let name = split_entry(entry).0;
        let key = backend_key(configured, name);
        if configured_backend(configured, name).is_some()
            || blocks.iter().any(|block| block.backend.as_str() == key)
        {
            continue;
        }
        let Ok(backend) = BackendId::try_from(key) else {
            continue;
        };
        blocks.push(ModelBlock {
            rows: model_rows(None, &entries_of(configured, models, &backend)),
            backend,
            name: name.to_owned(),
            cached: false,
            configured: false,
            loading: false,
        });
    }
    blocks
}

/// The rows of a model block: the `cached` choices, checked where one of `entries` names
/// them, then each of `entries` they lack.
fn model_rows(cached: Option<&[ConfigChoice]>, entries: &[&str]) -> Vec<ModelRow> {
    let choices = cached.unwrap_or_default();
    let mut rows: Vec<ModelRow> = choices
        .iter()
        .map(|choice| ModelRow {
            model: choice.id.as_str().to_owned(),
            label: choice.name.clone(),
            checked: entries
                .iter()
                .any(|entry| find_choice(choices, entry).is_some_and(|it| it.id == choice.id)),
        })
        .collect();
    rows.extend(
        entries
            .iter()
            .filter(|entry| find_choice(choices, entry).is_none())
            .map(|&entry| ModelRow {
                model: entry.to_owned(),
                label: entry.to_owned(),
                checked: true,
            }),
    );
    rows
}

#[cfg(test)]
mod tests;
