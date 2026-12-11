//! Routes the settings dialog's global file: hands the UI's input and the config port's answers
//! to [`SettingsEditor`], performs the reads, writes and command checks it returns on the config
//! port, and passes a file that applies on to the settings and the update check.
//!
//! [`SettingsEditor`]: crate::app::settings_dialog::SettingsEditor

use crate::app::App;
use crate::app::settings_dialog::{BackendPart, ConfigEffect, SettingField, SettingsDialog};
use crate::config_file::{ConfigEvent, ConfigFile, Thinking};
use crate::ids::BackendId;
use crate::notify_event::NotifyEvent;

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

    /// Performs each effect of the settings editor, in order: the reads, writes and command
    /// checks on the config port, and a file that applies on the settings and the update check.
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
            }
        }
    }
}

#[cfg(test)]
mod tests;
