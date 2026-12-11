//! Routes the settings dialog: hands the UI's input and the answers of the config port and the
//! project settings port to [`SettingsEditor`], performs the reads, writes and command checks it
//! returns on those ports, and passes a file that applies on to the settings, the update check
//! and the proposal tools' notes.
//!
//! [`SettingsEditor`]: crate::app::settings_dialog::SettingsEditor

use crate::app::App;
use crate::app::probes::ModelDemand;
use crate::app::settings_dialog::{
    BackendPart, BackendRow, ConfigEffect, Fallback, FallbackFrom, ModelBlock, NotifyChoice,
    ProjectPage, SettingField, SettingsDialog, SettingsGroup, Shift, backend_key, default_text,
    editable_in, entries_of, model_rows, named, problem_in, text_of, unconfigured_blocks,
};
use crate::config_file::{ConfigEvent, ConfigFile, Thinking};
use crate::ids::{BackendId, ProjectId};
use crate::notify_event::NotifyEvent;
use crate::project_settings_file::{
    ProjectKey, ProjectProblem, ProjectSettingsEvent, ProjectSettingsFile,
};
use crate::proposal_settings::configured_backend;
use crate::session::Scope;

impl App {
    /// Gives the app the port `config.toml` is read and written through.
    pub fn set_config_file(&mut self, port: Box<dyn ConfigFile>) {
        self.config = port;
    }

    /// Opens the settings dialog and reads the file afresh, and the file of every open
    /// project into its page.
    pub fn open_settings(&mut self) {
        let effects = self.settings_editor.open(&mut self.ids);
        self.perform_config(effects);
        self.read_project_pages();
        self.sync_probes();
    }

    /// Closes the settings dialog and drops its drafts, the project pages' included. A write
    /// in flight and the edits waiting behind it still go out.
    pub fn close_settings(&mut self) {
        let effects = self.settings_editor.close();
        self.perform_config(effects);
        self.sync_probes();
    }

    /// Reads the file again; its answer commits every draft and waiting edit afresh.
    pub fn reload_settings(&mut self) {
        let effects = self.settings_editor.reload(&mut self.ids);
        self.perform_config(effects);
    }

    /// The settings dialog, while it shows.
    #[must_use]
    pub fn settings(&self) -> Option<&SettingsDialog> {
        self.settings_editor.shown()
    }

    /// Stores `value` as the draft of `field`, without validating it.
    pub fn edit_setting(&mut self, field: SettingField, value: String) {
        let effects = self.settings_editor.edit_setting(field, value);
        self.perform_config(effects);
    }

    /// Validates the draft of `field`: an invalid one stays a draft with its reason, a valid
    /// one is written. An emptied field removes its key.
    pub fn commit_setting(&mut self, field: SettingField) {
        let effects = self.settings_editor.commit_setting(field, &mut self.ids);
        self.perform_config(effects);
    }

    /// Turns the check for updates over and writes it.
    pub fn toggle_update_check(&mut self) {
        let effects = self.settings_editor.toggle_update_check(&mut self.ids);
        self.perform_config(effects);
    }

    /// Turns `event` over in the notified events and writes them: every event removes the
    /// key, any other choice lists the events in [`NotifyEvent::ALL`] order.
    pub fn toggle_notify(&mut self, event: NotifyEvent) {
        let effects = self.settings_editor.toggle_notify(event, &mut self.ids);
        self.perform_config(effects);
    }

    /// Takes up the answer of a request made through the config port, as
    /// [the module](crate::app::settings_dialog) describes. An answer to a request the dialog
    /// no longer waits for is ignored.
    pub fn apply_config_event(&mut self, event: ConfigEvent) {
        let effects = self.settings_editor.answered(event, &mut self.ids);
        self.perform_config(effects);
        self.sync_probes();
    }

    /// Says in the error bar that the configuration could not be read, for `error`, and opens
    /// the dialog to show it.
    pub fn config_failed(&mut self, error: &str) {
        let effects = self.settings_editor.config_failed(error, &mut self.ids);
        self.perform_config(effects);
        self.read_project_pages();
        self.sync_probes();
    }

    /// The error bar text [`config_failed`](Self::config_failed) set, until the UI takes it.
    pub fn take_config_error(&mut self) -> Option<String> {
        self.settings_editor.take_config_error()
    }

    /// Adds a new, empty backend row.
    pub fn add_backend(&mut self) {
        let effects = self.settings_editor.add_backend();
        self.perform_config(effects);
    }

    /// Changes `part` of the backend row at `index` to `value`, without validating it.
    pub fn edit_backend(&mut self, index: usize, part: BackendPart, value: String) {
        let effects = self.settings_editor.edit_backend(index, part, value);
        self.perform_config(effects);
    }

    /// Validates the backend row at `index` and looks for its command; the row is written
    /// once the command is found. A row that says what the file says is only unmarked.
    pub fn commit_backend(&mut self, index: usize) {
        let effects = self.settings_editor.commit_backend(index, &mut self.ids);
        self.perform_config(effects);
    }

    /// Sets the thinking of the backend row at `index` and commits the row.
    pub fn set_backend_thinking(&mut self, index: usize, thinking: Thinking) {
        let effects = self
            .settings_editor
            .set_backend_thinking(index, thinking, &mut self.ids);
        self.perform_config(effects);
    }

    /// Makes `id` the default backend.
    pub fn make_default(&mut self, id: &BackendId) {
        let effects = self.settings_editor.make_default(id, &mut self.ids);
        self.perform_config(effects);
    }

    /// Removes the backend `id`, unless it is the default or the last one; then its row is
    /// marked with the reason instead.
    pub fn remove_backend(&mut self, id: &BackendId) {
        let effects = self.settings_editor.remove_backend(id, &mut self.ids);
        self.perform_config(effects);
    }

    /// The names of the projects whose settings name the backend `id` in `backends`, or as
    /// `<id>/…` in `models`, in the order they were first opened.
    #[must_use]
    pub fn projects_naming(&self, id: &BackendId) -> Vec<String> {
        self.projects
            .iter()
            .filter(|project| {
                self.settings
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
                                model.split_once('/').map(|(backend, _)| backend)
                                    == Some(id.as_str())
                            })
                    })
            })
            .map(|project| project.name.clone())
            .collect()
    }

    /// The open projects the dialog lists, in the tree's order, each with every repository.
    #[must_use]
    pub fn settings_groups(&self) -> Vec<SettingsGroup> {
        self.projects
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

    /// Why the file of `project`'s page does not apply: the problem its reading found, else
    /// why its `backends` and `models` do not fit the configured backends, which is checked
    /// anew on every call so a change of `config.toml` shows at once. A problem at a
    /// repository the project does not have lies in the file as a whole, as no page shows
    /// that repository.
    #[must_use]
    pub fn project_problem(&self, project: &ProjectId) -> Option<ProjectProblem> {
        problem_in(
            &self.projects,
            self.settings.backends(),
            project,
            self.project_page(project)?,
        )
    }

    /// Whether `key` of `scope`'s section of `project`'s file can be edited now: everything
    /// the section may set while the file applies, only the setting its problem lies in while
    /// it does not, and nothing before it was read, while it cannot be read or while its
    /// problem lies in the file as a whole. A problem at `backends` or `models` lets both be
    /// edited, as one edit writes them together.
    #[must_use]
    pub fn project_editable(&self, project: &ProjectId, scope: &Scope, key: ProjectKey) -> bool {
        self.project_page(project).is_some_and(|page| {
            editable_in(
                &self.projects,
                self.settings.backends(),
                project,
                page,
                scope,
                key,
            )
        })
    }

    /// What `field` of `scope`'s section falls back to while it is unset: on a repository
    /// page the project's own section, then `config.toml`, then the default; on the project
    /// page `config.toml`, then the default.
    #[must_use]
    pub fn project_fallback(
        &self,
        project: &ProjectId,
        scope: &Scope,
        field: SettingField,
    ) -> Fallback {
        let from_project = match scope {
            Scope::Repository(_) => text_of(
                self.project_page(project)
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
        let global = &self.settings.global().layer;
        let configured = match field {
            SettingField::WorktreePath => global
                .worktree_path()
                .map(|pattern| pattern.as_str().to_owned()),
            SettingField::LinkOpener => global.link_opener().map(ToString::to_string),
            SettingField::FileOpener => global.file_opener().map(ToString::to_string),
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

    /// The `notify` choice of `scope`'s section, the waiting edits included.
    #[must_use]
    pub fn project_notify(&self, project: &ProjectId, scope: &Scope) -> NotifyChoice {
        let page = self.project_page(project);
        if let Some(names) = page.and_then(|page| page.notify(scope)) {
            return NotifyChoice {
                inherited: false,
                events: named(&names),
            };
        }
        let from_project = match scope {
            Scope::Repository(_) => page.and_then(|page| page.notify(&Scope::Project)),
            Scope::Project => None,
        };
        let events = if let Some(names) = from_project {
            named(&names)
        } else {
            let global = self
                .settings
                .global()
                .layer
                .notify()
                .cloned()
                .unwrap_or_default();
            NotifyEvent::ALL
                .into_iter()
                .filter(|event| global.contains(*event))
                .collect()
        };
        NotifyChoice {
            inherited: true,
            events,
        }
    }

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

    /// Gives the app the port each project's `settings.toml` is read and written through.
    pub fn set_project_settings_file(&mut self, port: Box<dyn ProjectSettingsFile>) {
        self.project_files = port;
    }

    /// Stores `value` as the draft of `field` in `scope`'s section of `project`'s page,
    /// without validating it.
    pub fn edit_project_setting(
        &mut self,
        project: &ProjectId,
        scope: Scope,
        field: SettingField,
        value: String,
    ) {
        let effects = self
            .settings_editor
            .edit_project_setting(project, scope, field, value);
        self.perform_config(effects);
    }

    /// Validates the draft of `field` in `scope`'s section: an invalid one stays a draft with
    /// its reason, a valid one is written. An emptied field removes its key.
    pub fn commit_project_setting(
        &mut self,
        project: &ProjectId,
        scope: &Scope,
        field: SettingField,
    ) {
        let effects = self.settings_editor.commit_project_setting(
            project,
            scope,
            field,
            &self.projects,
            &self.settings,
            &mut self.ids,
        );
        self.perform_config(effects);
    }

    /// Switches `scope`'s section between the inherited events, which removes its `notify`,
    /// and chosen ones, which writes the inherited set as its list.
    pub fn set_project_notify_inherited(
        &mut self,
        project: &ProjectId,
        scope: &Scope,
        inherited: bool,
    ) {
        let effects = self.settings_editor.set_project_notify_inherited(
            project,
            scope,
            inherited,
            &self.projects,
            &self.settings,
            &mut self.ids,
        );
        self.perform_config(effects);
    }

    /// Turns `event` over in the events `scope`'s section chose and writes them in
    /// [`NotifyEvent::ALL`] order: every event writes the full list and none an empty one.
    /// A section that inherits its events is left alone.
    pub fn toggle_project_notify(
        &mut self,
        project: &ProjectId,
        scope: &Scope,
        event: NotifyEvent,
    ) {
        let effects = self.settings_editor.toggle_project_notify(
            project,
            scope,
            event,
            &self.projects,
            &self.settings,
            &mut self.ids,
        );
        self.perform_config(effects);
    }

    /// Reads `project`'s file again; its answer commits every draft afresh.
    pub fn reload_project_settings(&mut self, project: &ProjectId) {
        let effects = self
            .settings_editor
            .reload_project_settings(project, &mut self.ids);
        self.perform_config(effects);
    }

    /// Gives `project` a page and reads its file, while the dialog shows and has no page for
    /// it that shows.
    pub(crate) fn read_project_page(&mut self, project: &ProjectId) {
        let effects = self
            .settings_editor
            .read_project_page(project, &mut self.ids);
        self.perform_config(effects);
    }

    /// Reads the file of every open project into its page, as the dialog opens.
    fn read_project_pages(&mut self) {
        let effects = self
            .settings_editor
            .read_project_pages(&self.projects, &mut self.ids);
        self.perform_config(effects);
    }

    /// Drops the drafts and waiting edits of a closed project's page; the page goes once its
    /// write in flight is answered.
    pub(crate) fn drop_project_page(&mut self, project: &ProjectId) {
        let effects = self.settings_editor.drop_project_page(project);
        self.perform_config(effects);
    }

    /// Checks `entry` in `project`'s backends, appending it to the checked ones, or unchecks
    /// it with the `models` entries of its backend.
    pub fn toggle_project_backend(&mut self, project: &ProjectId, entry: &str) {
        let effects = self.settings_editor.toggle_project_backend(
            project,
            entry,
            &self.projects,
            &self.settings,
            &mut self.ids,
        );
        self.perform_config(effects);
        self.sync_probes();
    }

    /// Moves the checked backend `entry` one place towards `shift` in `project`'s backends;
    /// one at the end it moves towards, or not checked, stays.
    pub fn move_project_backend(&mut self, project: &ProjectId, entry: &str, shift: Shift) {
        let effects = self.settings_editor.move_project_backend(
            project,
            entry,
            shift,
            &self.projects,
            &self.settings,
            &mut self.ids,
        );
        self.perform_config(effects);
    }

    /// Checks `model` of `backend` in `project`'s models, or unchecks every entry that names
    /// it.
    pub fn toggle_project_model(&mut self, project: &ProjectId, backend: &BackendId, model: &str) {
        let now = self.clock.now();
        let effects = self.settings_editor.toggle_project_model(
            project,
            backend,
            model,
            self.probes.cached_models(backend, now),
            &self.projects,
            &self.settings,
            &mut self.ids,
        );
        self.perform_config(effects);
    }

    /// Checks `model` of `backend` in `project`'s models. A blank model and one already
    /// checked change nothing.
    pub fn add_project_model(&mut self, project: &ProjectId, backend: &BackendId, model: &str) {
        let now = self.clock.now();
        let effects = self.settings_editor.add_project_model(
            project,
            backend,
            model,
            self.probes.cached_models(backend, now),
            &self.projects,
            &self.settings,
            &mut self.ids,
        );
        self.perform_config(effects);
    }

    /// Takes up the answer of a request made through the project settings port, as
    /// [the module](crate::app::settings_dialog) describes. An answer to a request no page
    /// waits for is ignored.
    pub fn apply_project_settings_event(&mut self, event: ProjectSettingsEvent) {
        let effects = self.settings_editor.project_answered(
            event,
            &self.projects,
            &self.settings,
            &mut self.ids,
        );
        self.perform_config(effects);
        self.sync_probes();
    }

    /// Sends the next waiting edit of `project`'s page, when it can go out; only the tests
    /// call it on its own.
    #[cfg(test)]
    pub(in crate::app) fn pump_project(&mut self, project: &ProjectId) {
        let effects = self.settings_editor.pump_project(
            project,
            &self.projects,
            &self.settings,
            &mut self.ids,
        );
        self.perform_config(effects);
    }

    /// The backends `project`'s page lists, the waiting edits included.
    fn page_backends(&self, project: &ProjectId) -> Option<Vec<String>> {
        self.project_page(project).and_then(ProjectPage::backends)
    }

    /// The models `project`'s page lists, the waiting edits included.
    fn page_models(&self, project: &ProjectId) -> Option<Vec<String>> {
        self.project_page(project).and_then(ProjectPage::models)
    }

    /// The page of `project`, while it shows.
    pub(in crate::app) fn project_page(&self, project: &ProjectId) -> Option<&ProjectPage> {
        self.settings().and_then(|dialog| dialog.project(project))
    }

    /// Performs each effect of the settings editor, in order: the reads, writes and command
    /// checks on the config port and the project settings port, a file that applies on the
    /// settings and the update check, and a project's settings on the settings and the notes
    /// of the proposal tools.
    fn perform_config(&mut self, effects: Vec<ConfigEffect>) {
        for effect in effects {
            match effect {
                ConfigEffect::Read { request } => self.config.read(request),
                ConfigEffect::Write {
                    request,
                    edit,
                    fingerprint,
                } => self.config.write(request, edit, fingerprint),
                ConfigEffect::CheckCommand { request, command } => {
                    self.config.check_command(request, command);
                }
                ConfigEffect::Apply(applied) => {
                    let on = self.settings.apply(applied);
                    self.set_update_check(on);
                }
                ConfigEffect::ReadProject { request, project } => {
                    self.project_files.read(request, project);
                }
                ConfigEffect::WriteProject {
                    request,
                    project,
                    edit,
                    fingerprint,
                } => self
                    .project_files
                    .write(request, project, edit, fingerprint),
                ConfigEffect::ApplyProject { project, settings } => {
                    self.settings.set_project(project, settings);
                    self.refresh_tool_notes();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod project_tests;

#[cfg(test)]
mod rules_tests;
