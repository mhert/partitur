//! Routes the settings dialog: hands the UI's input and the answers of the config port and the
//! project settings port to `SettingsEditor`, performs the reads, writes and command checks it
//! returns on those ports, and passes a file that applies on to the settings, the update check
//! and the proposal tools' notes. What the dialog shows is read through the queries of
//! `settings_view`.

use crate::app::probes::ModelDemand;
use crate::app::settings_dialog::{
    BackendPart, BackendRow, ConfigEffect, Fallback, HostPart, ModelBlock, NotifyChoice,
    SettingField, SettingsDialog, SettingsGroup, Shift,
};
use crate::app::{App, settings_view};
use crate::config_file::{ConfigEvent, ConfigFile, Thinking};
use crate::host_links::TypedCode;
use crate::ids::{BackendId, HostId, ProjectId};
use crate::notify_event::NotifyEvent;
use crate::project_settings_file::{
    ProjectKey, ProjectProblem, ProjectSettingsEvent, ProjectSettingsFile,
};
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

    /// Takes up the answer of a request made through the config port, as the module
    /// `settings_dialog` describes. An answer to a request the dialog no longer waits for is
    /// ignored.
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

    /// What the error bar is to say of the configuration, until the UI takes it: that it could not
    /// be read ([`config_failed`](Self::config_failed)), or that a host could not be paired or
    /// saved after the dialog was closed.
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

    /// Adds a new, empty host row.
    pub fn add_host(&mut self) {
        self.settings_editor.add_host();
    }

    /// Changes `part` of the host row at `index` to `value`, without validating it. The name of a
    /// host of the file does not change, nor does anything of a row that is being paired.
    pub fn edit_host(&mut self, index: usize, part: HostPart, value: String) {
        let effects = self.settings_editor.edit_host(index, part, value);
        self.perform_config(effects);
    }

    /// Stores `code` as the one the host of the row at `index` shows.
    pub fn type_host_code(&mut self, index: usize, code: TypedCode) {
        self.settings_editor.type_host_code(index, code);
    }

    /// Validates the host row at `index` and writes it when it says something the file does not. A
    /// new one is written only once it is paired.
    pub fn commit_host(&mut self, index: usize) {
        let effects = self.settings_editor.commit_host(index, &mut self.ids);
        self.perform_config(effects);
    }

    /// Pairs with the host of the row at `index`, where the typed code was shown, in the
    /// background. A new host is written once it is paired, and then connected. One that is paired
    /// already is only written.
    pub fn pair_host(&mut self, index: usize) {
        let effects = self.settings_editor.pair_host(index, &mut self.ids);
        self.perform_config(effects);
    }

    /// Drops the new host row at `index`, and what was paired for it.
    pub fn discard_host(&mut self, index: usize) {
        let effects = self.settings_editor.discard_host(index);
        self.perform_config(effects);
    }

    /// The names of the projects, open or closed, that keep `host` from being removed, in the order
    /// they were first opened.
    #[must_use]
    pub fn projects_on(&self, host: &HostId) -> Vec<String> {
        settings_view::projects_on(self.sessions.projects(), host)
    }

    /// Removes `host` from the file, and forgets that it was paired once that is written. While
    /// projects are on it its row names them instead.
    pub fn remove_host(&mut self, host: &HostId) {
        let projects = self.projects_on(host);
        let editor = &mut self.settings_editor;
        let effects = editor.remove_host(host, &projects, &mut self.ids);
        self.perform_config(effects);
    }

    /// The names of the projects whose settings name the backend `id` in `backends`, or as
    /// `<id>/…` in `models`, in the order they were first opened.
    #[must_use]
    pub fn projects_naming(&self, id: &BackendId) -> Vec<String> {
        settings_view::projects_naming(&self.settings, self.sessions.projects(), id)
    }

    /// The open projects the dialog lists, in the tree's order, each with every repository.
    #[must_use]
    pub fn settings_groups(&self) -> Vec<SettingsGroup> {
        settings_view::settings_groups(self.sessions.projects())
    }

    /// Why the file of `project`'s page does not apply: the problem its reading found, else
    /// why its `backends` and `models` do not fit the configured backends, which is checked
    /// anew on every call so a change of `config.toml` shows at once. While the project's host
    /// is not connected its backends are not known, and nothing is said of those two. A problem
    /// at a repository the project does not have lies in the file as a whole, as no page shows
    /// that repository.
    #[must_use]
    pub fn project_problem(&self, project: &ProjectId) -> Option<ProjectProblem> {
        settings_view::project_problem(
            &self.settings_editor,
            &self.settings,
            self.sessions.projects(),
            project,
        )
    }

    /// Whether `key` of `scope`'s section of `project`'s file can be edited now: everything
    /// the section may set while the file applies, only the setting its problem lies in while
    /// it does not, and nothing before it was read, while it cannot be read or while its
    /// problem lies in the file as a whole. A problem at `backends` or `models` lets both be
    /// edited, as one edit writes them together. While the project's host is not connected both
    /// can be tried, and a change of them is refused with `<host> is not connected`, as the
    /// page's failure.
    #[must_use]
    pub fn project_editable(&self, project: &ProjectId, scope: &Scope, key: ProjectKey) -> bool {
        settings_view::project_editable(
            &self.settings_editor,
            &self.settings,
            self.sessions.projects(),
            project,
            scope,
            key,
        )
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
        settings_view::project_fallback(
            &self.settings_editor,
            &self.settings,
            project,
            scope,
            field,
        )
    }

    /// The `notify` choice of `scope`'s section, the waiting edits included.
    #[must_use]
    pub fn project_notify(&self, project: &ProjectId, scope: &Scope) -> NotifyChoice {
        settings_view::project_notify(&self.settings_editor, &self.settings, project, scope)
    }

    /// The backend checklist of `project`'s page, the waiting edits included: the checked
    /// backends in the `backends` order, each once, then the unchecked configured ones in
    /// `config.toml`'s order.
    #[must_use]
    pub fn project_backend_rows(&self, project: &ProjectId) -> Vec<BackendRow> {
        settings_view::project_backend_rows(
            &self.settings_editor,
            &self.settings,
            self.sessions.projects(),
            project,
        )
    }

    /// The model blocks of `project`'s page, the waiting edits included: one per configured
    /// backend the project allows, every one while `backends` is unset, in the order of the
    /// backend rows; then one per backend `models` names that `config.toml` does not have,
    /// in the order `models` first names them, so its entries can be unchecked.
    #[must_use]
    pub fn project_model_blocks(&self, project: &ProjectId) -> Vec<ModelBlock> {
        settings_view::project_model_blocks(
            &self.settings_editor,
            &self.settings,
            self.sessions.projects(),
            &self.probes,
            self.clock.now(),
            project,
        )
    }

    /// What the open settings dialog's project pages want, as `settings_view::settings_demand`
    /// describes.
    pub(in crate::app) fn settings_demand(&self) -> Vec<ModelDemand> {
        settings_view::settings_demand(
            &self.settings_editor,
            &self.settings,
            self.sessions.projects(),
            &self.probes,
            self.clock.now(),
        )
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
            self.sessions.projects(),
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
            self.sessions.projects(),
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
            self.sessions.projects(),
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
            .read_project_pages(self.sessions.projects(), &mut self.ids);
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
            self.sessions.projects(),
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
            self.sessions.projects(),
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
            self.probes
                .cached_models(self.sessions.machine_of(project), backend, now),
            self.sessions.projects(),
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
            self.probes
                .cached_models(self.sessions.machine_of(project), backend, now),
            self.sessions.projects(),
            &self.settings,
            &mut self.ids,
        );
        self.perform_config(effects);
    }

    /// Takes up the answer of a request made through the project settings port, as the module
    /// `settings_dialog` describes. An answer to a request no page waits for is ignored.
    pub fn apply_project_settings_event(&mut self, event: ProjectSettingsEvent) {
        let effects = self.settings_editor.project_answered(
            event,
            self.sessions.projects(),
            &self.settings,
            &mut self.ids,
        );
        self.perform_config(effects);
        self.sync_probes();
    }

    /// Performs each effect of the settings editor, in order: the reads, writes and command
    /// checks on the config port and the project settings port, a file that applies on the
    /// settings, the notes of the proposal tools, the update check and the hosts, what is asked of
    /// a host on the port of the hosts, and a project's settings on the settings and the notes of
    /// the proposal tools.
    pub(in crate::app) fn perform_config(&mut self, effects: Vec<ConfigEffect>) {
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
                ConfigEffect::Apply(mut applied) => {
                    let hosts = std::mem::take(&mut applied.hosts);
                    let on = self.settings.apply(applied);
                    self.refresh_tool_notes();
                    self.set_update_check(on);
                    self.configure_hosts(hosts);
                }
                ConfigEffect::PairHost(to, code) => self.host_links.pair(to, code),
                ConfigEffect::ConnectHost(host) => self.connect_host(&host),
                ConfigEffect::ForgetHost(host) => self.host_links.forget(&host),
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
                    self.project_settings_changed(project, settings);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod hosts_tests;

#[cfg(test)]
mod project_tests;

#[cfg(test)]
mod rules_tests;
