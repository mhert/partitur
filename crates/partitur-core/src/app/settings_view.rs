//! The settings dialog's reads: what its sidebar and project pages show, derived from the
//! dialog the [`SettingsEditor`] keeps, the [`Settings`] the app runs with, the open projects
//! and the model lists the [`Probes`] found. The backends of a project's page are those of the
//! machine the project is on. Each is a pure function over shared references;
//! the time a cached model list is checked against arrives as a value.

use crate::app::probes::{ModelDemand, Probes};
use crate::app::settings::Settings;
use crate::app::settings_dialog::{
    BackendRow, Fallback, FallbackFrom, ModelBlock, NotifyChoice, ProjectPage, SettingField,
    SettingsEditor, SettingsGroup, backend_key, backends_known, configured_for, default_text,
    editable_in, entries_of, machine_in, model_rows, notify_choice, problem_in, text_of,
    unconfigured_blocks,
};
use crate::ids::{BackendId, HostId, ProjectId};
use crate::machine_path::Machine;
use crate::project::Project;
use crate::project_settings_file::{ProjectKey, ProjectProblem};
use crate::proposal_settings::configured_backend;
use crate::session::Scope;

/// The names of the `projects` on this computer whose settings, as `settings` keeps them, name
/// its backend `id` in `backends`, or as `<id>/…` in `models`, in the order of `projects`.
pub(super) fn projects_naming(
    settings: &Settings,
    projects: &[Project],
    id: &BackendId,
) -> Vec<String> {
    projects
        .iter()
        .filter(|project| *project.root.machine() == Machine::Local)
        .filter(|project| {
            settings
                .project(&project.id)
                .and_then(|settings| settings.as_ref().ok())
                .is_some_and(|settings| {
                    let layer = &settings.project;
                    layer
                        .backends()
                        .unwrap_or_default()
                        .iter()
                        .any(|name| name == id.as_str())
                        || layer.models().unwrap_or_default().iter().any(|model| {
                            model.split_once('/').map(|(backend, _)| backend) == Some(id.as_str())
                        })
                })
        })
        .map(|project| project.name.clone())
        .collect()
}

/// The names of the `projects`, open or closed, that are on `host`, in their order.
pub(super) fn projects_on(projects: &[Project], host: &HostId) -> Vec<String> {
    projects
        .iter()
        .filter(|project| matches!(project.root.machine(), Machine::Host(on) if on == host))
        .map(|project| project.name.clone())
        .collect()
}

/// The open ones of `projects` the dialog lists, in their order, each with every repository.
pub(super) fn settings_groups(projects: &[Project]) -> Vec<SettingsGroup> {
    projects
        .iter()
        .filter(|project| !project.closed)
        .map(|project| SettingsGroup {
            project: project.id.clone(),
            name: project.name.clone(),
            repositories: project
                .repositories
                .iter()
                .map(|repository| repository.id.clone())
                .collect(),
        })
        .collect()
}

/// Why the file of `project`'s page does not apply, over the backends of `settings`, as
/// `App::project_problem` describes; `None` while the page does not show.
pub(super) fn project_problem(
    editor: &SettingsEditor,
    settings: &Settings,
    projects: &[Project],
    project: &ProjectId,
) -> Option<ProjectProblem> {
    problem_in(
        projects,
        backends_known(projects, settings, project).ok(),
        project,
        editor.project_page(project)?,
    )
}

/// Whether `key` of `scope`'s section of `project`'s file can be edited now, over the backends
/// of `settings`, as `App::project_editable` describes; never while the page does not show.
pub(super) fn project_editable(
    editor: &SettingsEditor,
    settings: &Settings,
    projects: &[Project],
    project: &ProjectId,
    scope: &Scope,
    key: ProjectKey,
) -> bool {
    let known = backends_known(projects, settings, project).ok();
    editor
        .project_page(project)
        .is_some_and(|page| editable_in(projects, known, project, page, scope, key))
}

/// What `field` of `scope`'s section of `project`'s page falls back to while it is unset: on a
/// repository page the project's own section, then the global layer of `settings`, then the
/// default; on the project page the global layer, then the default.
pub(super) fn project_fallback(
    editor: &SettingsEditor,
    settings: &Settings,
    project: &ProjectId,
    scope: &Scope,
    field: SettingField,
) -> Fallback {
    let from_project = match scope {
        Scope::Repository(_) => text_of(
            editor
                .project_page(project)
                .and_then(ProjectPage::values)
                .map(|values| &values.project),
            field,
        ),
        Scope::Project => None,
    };
    if let Some(value) = from_project {
        return Fallback {
            value,
            from: FallbackFrom::Project,
        };
    }
    let global = settings.global();
    let configured = match field {
        SettingField::WorktreePath => global
            .worktree_path()
            .map(|pattern| pattern.as_str().to_owned()),
        SettingField::LinkOpener => global.link_opener().map(ToString::to_string),
        SettingField::FileOpener => global.file_opener().map(ToString::to_string),
        SettingField::CommandCheckModel => global.command_check_model().map(ToString::to_string),
    };
    match configured {
        Some(value) => Fallback {
            value,
            from: FallbackFrom::Config,
        },
        None => Fallback {
            value: default_text(field),
            from: FallbackFrom::Default,
        },
    }
}

/// The `notify` choice of `scope`'s section of `project`'s page, the waiting edits included,
/// over the global settings of `settings`.
pub(super) fn project_notify(
    editor: &SettingsEditor,
    settings: &Settings,
    project: &ProjectId,
    scope: &Scope,
) -> NotifyChoice {
    notify_choice(editor.project_page(project), settings.global(), scope)
}

/// The backend checklist of `project`'s page, the waiting edits included: the checked backends
/// in the `backends` order, each once, then the unchecked ones configured on its machine, as
/// `settings` has them for that of `projects`, in their order.
pub(super) fn project_backend_rows(
    editor: &SettingsEditor,
    settings: &Settings,
    projects: &[Project],
    project: &ProjectId,
) -> Vec<BackendRow> {
    let configured = configured_for(projects, settings, project);
    let listed = editor.page_backends(project).unwrap_or_default();
    let mut keys: Vec<String> = Vec::new();
    let mut rows = Vec::new();
    for entry in listed {
        let key = backend_key(configured, &entry);
        if keys.contains(&key) {
            continue;
        }
        keys.push(key);
        let info = configured_backend(configured, &entry);
        rows.push(BackendRow {
            name: info.map_or_else(|| entry.clone(), |info| info.name.clone()),
            checked: true,
            configured: info.is_some(),
            entry,
        });
    }
    rows.extend(
        configured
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

/// The model blocks of `project`'s page, the waiting edits included: one per backend configured
/// on the machine `projects` has it on that the project allows, every one while `backends` is
/// unset, in the order of the backend rows; then one per backend `models` names that is not
/// configured, in the order `models` first names them, so its entries can be unchecked. A
/// configured block offers the models `probes` cached for its backend as of `now`, and is
/// loading while it has none and its probe is finding them.
pub(super) fn project_model_blocks(
    editor: &SettingsEditor,
    settings: &Settings,
    projects: &[Project],
    probes: &Probes,
    now: u64,
    project: &ProjectId,
) -> Vec<ModelBlock> {
    let restricted = editor.page_backends(project).is_some();
    let models = editor
        .project_page(project)
        .and_then(ProjectPage::models)
        .unwrap_or_default();
    let configured = configured_for(projects, settings, project);
    let machine = machine_in(projects, project);
    let mut blocks: Vec<ModelBlock> = project_backend_rows(editor, settings, projects, project)
        .iter()
        .filter(|row| row.checked || !restricted)
        .filter_map(|row| configured_backend(configured, &row.entry))
        .map(|info| {
            let cached = probes.cached_models(machine, &info.id, now);
            ModelBlock {
                backend: info.id.clone(),
                name: info.name.clone(),
                rows: model_rows(cached, &entries_of(configured, &models, &info.id)),
                cached: cached.is_some(),
                configured: true,
                loading: cached.is_none() && probes.finds_models(machine, &info.id),
            }
        })
        .collect();
    blocks.extend(unconfigured_blocks(configured, &models));
    blocks
}

/// What the open settings dialog's project pages want: one [`ModelDemand`] per configured
/// backend each page's model blocks show, for the pages whose file was read, in the order of
/// the dialog's groups and then of the blocks. A probe starts in the project's first
/// repository and asks for the model list only, never for efforts. Nothing is wanted while the
/// dialog does not show.
pub(super) fn settings_demand(
    editor: &SettingsEditor,
    settings: &Settings,
    projects: &[Project],
    probes: &Probes,
    now: u64,
) -> Vec<ModelDemand> {
    if editor.shown().is_none() {
        return Vec::new();
    }
    settings_groups(projects)
        .into_iter()
        .filter(|group| {
            editor
                .project_page(&group.project)
                .and_then(ProjectPage::path)
                .is_some()
        })
        .filter_map(|group| Some((group.repositories.first()?.clone(), group.project)))
        .flat_map(|(repository, project)| {
            project_model_blocks(editor, settings, projects, probes, now, &project)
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

#[cfg(test)]
mod tests;
