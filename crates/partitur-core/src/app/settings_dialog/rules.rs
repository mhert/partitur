//! The backends and models a project lets proposals suggest, as its page edits them.
//!
//! The configured backends are those of the machine the project is on: `config.toml` here is the
//! one of that machine. While it is a host that is not connected they are not known: the page
//! shows none, nothing is said of the file's rules, and a change of them is refused with
//! `<host> is not connected`.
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
//! backend no longer allowed, or of the backend unchecked, go in the same write. New entries
//! are written as `<backend id>/<model>`; existing ones keep their spelling. An edit whose
//! rules would not fit the configured backends is not written and says why on the page, unless
//! the file's rules do not fit already and the edit is a step towards the fix.
//!
//! The blocks read the app's model cache, so a page whose file was read wants the models of
//! each configured backend its blocks show, as a source of the probes' demand: ticking a
//! backend starts its probe at once, unticking closes it.

use crate::app::ids::Ids;
use crate::app::settings::Settings;
use crate::backend::ConfigChoice;
use crate::ids::{BackendId, BackendInfo, ProjectId};
use crate::project::Project;
use crate::project_settings_file::{ProjectEdit, ProjectKey, ProjectProblem, ProjectProblemAt};
use crate::proposal_settings::{ProposalRules, configured_backend, find_choice};
use crate::session::Scope;
use crate::settings::{Level, ProjectSettings, SettingsLayer};

use super::project::{
    ProjectPage, ProjectWaiting, backends_known, configured_for, editable_in, problem_in,
    shown_page,
};
use super::{ConfigEffect, NOT_SAVED, SettingsEditor};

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

impl SettingsEditor {
    /// Checks `entry` in `project`'s backends, appending it to the checked ones, or unchecks
    /// it with the `models` entries of its backend.
    pub(in crate::app) fn toggle_project_backend(
        &mut self,
        project: &ProjectId,
        entry: &str,
        projects: &[Project],
        settings: &Settings,
        ids: &mut Ids,
    ) -> Vec<ConfigEffect> {
        let mut backends = self.page_backends(project).unwrap_or_default();
        let configured = configured_for(projects, settings, project);
        let key = backend_key(configured, entry);
        let before = backends.len();
        backends.retain(|each| backend_key(configured, each) != key);
        let mut models = self.page_models(project).unwrap_or_default();
        if backends.len() == before {
            backends.push(entry.to_owned());
        } else {
            models.retain(|each| backend_key(configured, split_entry(each).0) != key);
        }
        self.queue_rules(project, backends, models, projects, settings, ids)
    }

    /// Moves the checked backend `entry` one place towards `shift` in `project`'s backends;
    /// one at the end it moves towards, or not checked, stays.
    pub(in crate::app) fn move_project_backend(
        &mut self,
        project: &ProjectId,
        entry: &str,
        shift: Shift,
        projects: &[Project],
        settings: &Settings,
        ids: &mut Ids,
    ) -> Vec<ConfigEffect> {
        let mut backends = self.page_backends(project).unwrap_or_default();
        let configured = configured_for(projects, settings, project);
        let key = backend_key(configured, entry);
        let Some(at) = backends
            .iter()
            .position(|each| backend_key(configured, each) == key)
        else {
            return Vec::new();
        };
        let to = match shift {
            Shift::Up => at.checked_sub(1),
            Shift::Down => Some(at.saturating_add(1)).filter(|to| *to < backends.len()),
        };
        let Some(to) = to else {
            return Vec::new();
        };
        backends.swap(at, to);
        let models = self.page_models(project).unwrap_or_default();
        self.queue_rules(project, backends, models, projects, settings, ids)
    }

    /// Checks `model` of `backend` in `project`'s models, or unchecks every entry that names
    /// it; `cached` are the models the app has cached for `backend`.
    #[expect(
        clippy::too_many_arguments,
        reason = "the model, its backend and cache come with the state the edit is checked against"
    )]
    pub(in crate::app) fn toggle_project_model(
        &mut self,
        project: &ProjectId,
        backend: &BackendId,
        model: &str,
        cached: Option<&[ConfigChoice]>,
        projects: &[Project],
        settings: &Settings,
        ids: &mut Ids,
    ) -> Vec<ConfigEffect> {
        let configured = configured_for(projects, settings, project);
        let models = self.page_models(project).unwrap_or_default();
        let (named, mut rest): (Vec<String>, Vec<String>) = models
            .into_iter()
            .partition(|entry| names_model(configured, cached, entry, backend, model));
        if named.is_empty() {
            rest.push(format!("{backend}/{model}"));
        }
        let backends = self.page_backends(project).unwrap_or_default();
        self.queue_rules(project, backends, rest, projects, settings, ids)
    }

    /// Checks `model` of `backend` in `project`'s models; `cached` are the models the app has
    /// cached for `backend`. A blank model and one already checked change nothing.
    #[expect(
        clippy::too_many_arguments,
        reason = "the model, its backend and cache come with the state the edit is checked against"
    )]
    pub(in crate::app) fn add_project_model(
        &mut self,
        project: &ProjectId,
        backend: &BackendId,
        model: &str,
        cached: Option<&[ConfigChoice]>,
        projects: &[Project],
        settings: &Settings,
        ids: &mut Ids,
    ) -> Vec<ConfigEffect> {
        let configured = configured_for(projects, settings, project);
        let model = model.trim();
        let mut models = self.page_models(project).unwrap_or_default();
        if model.is_empty()
            || models
                .iter()
                .any(|entry| names_model(configured, cached, entry, backend, model))
        {
            return Vec::new();
        }
        models.push(format!("{backend}/{model}"));
        let backends = self.page_backends(project).unwrap_or_default();
        self.queue_rules(project, backends, models, projects, settings, ids)
    }

    /// The backends `project`'s page lists, the waiting edits included.
    pub(in crate::app) fn page_backends(&self, project: &ProjectId) -> Option<Vec<String>> {
        self.project_page(project).and_then(ProjectPage::backends)
    }

    /// The models `project`'s page lists, the waiting edits included.
    fn page_models(&self, project: &ProjectId) -> Option<Vec<String>> {
        self.project_page(project).and_then(ProjectPage::models)
    }

    /// Queues the edit that writes `backends` and `models` to `project`'s file, as the module
    /// describes, then sends the page's next waiting edit. An edit that changes nothing is not
    /// queued, and none is while the project's host is not connected.
    fn queue_rules(
        &mut self,
        project: &ProjectId,
        backends: Vec<String>,
        models: Vec<String>,
        projects: &[Project],
        settings: &Settings,
        ids: &mut Ids,
    ) -> Vec<ConfigEffect> {
        let known = backends_known(projects, settings, project);
        let Some(page) = shown_page(&mut self.dialog, project).filter(|page| {
            let known = known.as_ref().ok().copied();
            let key = ProjectKey::Backends;
            editable_in(projects, known, project, page, &Scope::Project, key)
        }) else {
            return Vec::new();
        };
        let configured = match known {
            Ok(configured) => configured,
            Err(lost) => {
                page.failure = Some(format!("{lost}{NOT_SAVED}"));
                return Vec::new();
            }
        };
        let backends = (!backends.is_empty()).then_some(backends);
        let models: Vec<String> = models
            .into_iter()
            .filter(|entry| allowed(configured, backends.as_deref(), entry))
            .collect();
        let models = (!models.is_empty()).then_some(models);
        if page.backends() == backends && page.models() == models {
            return Vec::new();
        }
        // While the rules can be edited, a problem of the file can only lie in them.
        let fixing = problem_in(projects, Some(configured), project, page).is_some();
        match check(backends.as_deref(), models.as_deref(), configured) {
            Err(reason) if !fixing => {
                page.failure = Some(format!("{reason}{NOT_SAVED}"));
                Vec::new()
            }
            _ => {
                page.writes
                    .push(ProjectWaiting::new(ProjectEdit::Rules { backends, models }));
                self.pump_project(project, projects, settings, ids)
            }
        }
    }
}

/// Whether the `models` entry `entry` names `model` of `backend`: as written, ignoring case,
/// or as the same choice among the backend's `cached` models, over the `configured` backends.
fn names_model(
    configured: &[BackendInfo],
    cached: Option<&[ConfigChoice]>,
    entry: &str,
    backend: &BackendId,
    model: &str,
) -> bool {
    let (name, written) = split_entry(entry);
    if backend_key(configured, name) != backend.as_str() {
        return false;
    }
    let choices = cached.unwrap_or_default();
    written.eq_ignore_ascii_case(model)
        || find_choice(choices, written)
            .zip(find_choice(choices, model))
            .is_some_and(|(one, other)| one.id == other.id)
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
pub(in crate::app) fn backend_key(configured: &[BackendInfo], name: &str) -> String {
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
pub(in crate::app) fn entries_of<'a>(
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
pub(in crate::app) fn unconfigured_blocks(
    configured: &[BackendInfo],
    models: &[String],
) -> Vec<ModelBlock> {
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
pub(in crate::app) fn model_rows(
    cached: Option<&[ConfigChoice]>,
    entries: &[&str],
) -> Vec<ModelRow> {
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
