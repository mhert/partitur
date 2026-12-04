//! The backend rows of the settings dialog: a backend of the file, or a new one, as it is
//! being edited, and what the dialog does with them.
//!
//! A row is written only once it is complete and valid as a whole: its name is a valid id no
//! other backend has, its command is not empty, each variable has a name of its own, and
//! [`ConfigFile::check_command`](crate::ConfigFile::check_command) found the command. Blank
//! arguments and variables are left out of what is written.

use std::collections::BTreeSet;

use super::{EditTarget, Waiting, editable, next_request, shown};
use crate::app::App;
use crate::config_file::{BackendEntry, ConfigEdit, ConfigRequestId, ConfigValues, Thinking};
use crate::ids::BackendId;

/// The mark of a backend whose command was not found.
const NOT_FOUND: &str = "not found on PATH — not saved";
/// The mark of a backend without a command.
const NO_COMMAND: &str = "a backend needs a command";
/// The mark of a backend with a variable that has a value and no name.
const NO_VARIABLE_NAME: &str = "an environment variable needs a name";
/// The mark of the default backend when it is to be removed.
const REMOVE_DEFAULT: &str = "make another backend the default first";
/// The mark of the only backend when it is to be removed.
const REMOVE_LAST: &str = "the last backend cannot be removed";

/// A part of a backend draft that [`App::edit_backend`] changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendPart {
    /// The backend's name, its id.
    Name,
    /// The adapter command.
    Command,
    /// The argument at this position.
    Args(usize),
    /// A new argument at the end.
    AddArg,
    /// Removes the argument at this position.
    RemoveArg(usize),
    /// The name of the variable at this position.
    EnvKey(usize),
    /// The value of the variable at this position.
    EnvValue(usize),
    /// A new variable at the end, with this name.
    AddEnv,
    /// Removes the variable at this position.
    RemoveEnv(usize),
}

/// One backend row of the dialog: a backend of the file, or a new one, as it is being edited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendDraft {
    /// The backend of the file this row edits, and what the file says for it.
    pub(super) original: Option<(BackendId, BackendEntry)>,
    /// The name, which becomes the id.
    pub name: String,
    /// The adapter command.
    pub command: String,
    /// The arguments, blank ones included.
    pub args: Vec<String>,
    /// The environment variables as name and value, blank rows included.
    pub env: Vec<(String, String)>,
    /// Whether the agent's thinking is summarized or omitted.
    pub thinking: Thinking,
    /// Why the row is not saved, when it is incomplete, invalid or was refused.
    pub error: Option<String>,
    /// The command check in flight for the row.
    pub(super) check: Option<ConfigRequestId>,
    /// The ids the row's queued writes give the backend, oldest first, so the row follows
    /// each once its write is answered, even when the user typed on meanwhile.
    pub(super) written_as: Vec<BackendId>,
}

impl BackendDraft {
    /// A new, empty row.
    pub(super) fn blank() -> Self {
        Self {
            original: None,
            name: String::new(),
            command: String::new(),
            args: Vec::new(),
            env: Vec::new(),
            thinking: Thinking::Summarized,
            error: None,
            check: None,
            written_as: Vec::new(),
        }
    }

    /// The row of the file's backend `id`.
    pub(super) fn of(id: &BackendId, entry: &BackendEntry) -> Self {
        Self {
            original: Some((id.clone(), entry.clone())),
            name: id.to_string(),
            command: entry.command.clone(),
            args: entry.args.clone(),
            env: entry
                .env
                .iter()
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
            thinking: entry.thinking,
            ..Self::blank()
        }
    }

    /// The id of the file's backend this row edits; `None` for a new one.
    #[must_use]
    pub fn original(&self) -> Option<&BackendId> {
        self.original.as_ref().map(|(id, _)| id)
    }

    /// Whether the row says something the file does not: it is new, or differs from its
    /// backend.
    #[must_use]
    pub fn changed(&self) -> bool {
        self.original
            .as_ref()
            .is_none_or(|(id, entry)| id.as_str() != self.name || *entry != self.entry())
    }

    /// Whether the row's command is being looked for.
    #[must_use]
    pub fn checking(&self) -> bool {
        self.check.is_some()
    }

    /// The variables that are not blank.
    fn variables(&self) -> impl Iterator<Item = &(String, String)> {
        self.env
            .iter()
            .filter(|(key, value)| !key.is_empty() || !value.is_empty())
    }

    /// The backend as the file would spell it; blank arguments and variables are left out.
    fn entry(&self) -> BackendEntry {
        BackendEntry {
            command: self.command.clone(),
            args: self
                .args
                .iter()
                .filter(|arg| !arg.is_empty())
                .cloned()
                .collect(),
            env: self.variables().cloned().collect(),
            thinking: self.thinking,
        }
    }

    /// Changes `part` to `value`; a position the row does not have changes nothing.
    fn edit(&mut self, part: BackendPart, value: String) {
        match part {
            BackendPart::Name => self.name = value,
            BackendPart::Command => self.command = value,
            BackendPart::Args(index) => {
                if let Some(arg) = self.args.get_mut(index) {
                    *arg = value;
                }
            }
            BackendPart::AddArg => self.args.push(value),
            BackendPart::RemoveArg(index) => {
                if index < self.args.len() {
                    self.args.remove(index);
                }
            }
            BackendPart::EnvKey(index) => {
                if let Some((key, _)) = self.env.get_mut(index) {
                    *key = value;
                }
            }
            BackendPart::EnvValue(index) => {
                if let Some((_, old)) = self.env.get_mut(index) {
                    *old = value;
                }
            }
            BackendPart::AddEnv => self.env.push((value, String::new())),
            BackendPart::RemoveEnv(index) => {
                if index < self.env.len() {
                    self.env.remove(index);
                }
            }
        }
    }

    /// The edit that writes the row, or why it cannot be written: its name must be a valid id
    /// that no other backend of `values` has, its command must not be empty, and each variable
    /// needs a name of its own. The edit renames the backend from the id the row's latest
    /// queued write gives it, else from the backend the row edits.
    pub(super) fn put(&self, values: Option<&ConfigValues>) -> Result<ConfigEdit, String> {
        let id = BackendId::try_from(self.name.as_str()).map_err(|error| error.to_string())?;
        let previous = self.written_as.last().or(self.original()).cloned();
        let own =
            |other: &BackendId| Some(other) == self.original() || self.written_as.contains(other);
        let taken = values.is_some_and(|values| {
            values
                .backends
                .iter()
                .any(|(other, _)| *other == id && !own(other))
        });
        if taken {
            return Err(format!("a backend named {id} already exists"));
        }
        if self.command.trim().is_empty() {
            return Err(NO_COMMAND.to_owned());
        }
        let mut names = BTreeSet::new();
        for (key, _) in self.variables() {
            if key.is_empty() {
                return Err(NO_VARIABLE_NAME.to_owned());
            }
            if !names.insert(key) {
                return Err(format!("the environment variable {key} is set twice"));
            }
        }
        Ok(ConfigEdit::PutBackend {
            previous,
            id,
            entry: self.entry(),
        })
    }

    /// Whether `values` has a backend that says exactly what the row says.
    pub(super) fn held(&self, values: &ConfigValues) -> bool {
        let entry = self.entry();
        values
            .backends
            .iter()
            .any(|(id, held)| id.as_str() == self.name && *held == entry)
    }
}

impl App {
    /// Adds a new, empty backend row.
    pub fn add_backend(&mut self) {
        if let Some(dialog) = shown(&mut self.settings_dialog) {
            dialog.backends.push(BackendDraft::blank());
        }
    }

    /// Changes `part` of the backend row at `index` to `value`, without validating it.
    pub fn edit_backend(&mut self, index: usize, part: BackendPart, value: String) {
        if let Some(row) =
            shown(&mut self.settings_dialog).and_then(|dialog| dialog.backends.get_mut(index))
        {
            row.edit(part, value);
        }
    }

    /// Validates the backend row at `index` and looks for its command; the row is written
    /// once the command is found. A row that says what the file says is only unmarked.
    pub fn commit_backend(&mut self, index: usize) {
        let Some(dialog) = editable(&mut self.settings_dialog, EditTarget::Backends) else {
            return;
        };
        let values = dialog.snapshot.as_ref().map(|snapshot| &snapshot.values);
        let Some(row) = dialog.backends.get_mut(index) else {
            return;
        };
        row.check = None;
        row.error = None;
        if !row.changed() {
            return;
        }
        if let Err(reason) = row.put(values) {
            row.error = Some(reason);
            return;
        }
        let request = next_request(&mut self.next_config);
        row.check = Some(request);
        self.config.check_command(request, row.command.clone());
    }

    /// Sets the thinking of the backend row at `index` and commits the row.
    pub fn set_backend_thinking(&mut self, index: usize, thinking: Thinking) {
        if let Some(row) =
            shown(&mut self.settings_dialog).and_then(|dialog| dialog.backends.get_mut(index))
        {
            row.thinking = thinking;
        }
        self.commit_backend(index);
    }

    /// Makes `id` the default backend.
    pub fn make_default(&mut self, id: &BackendId) {
        let Some(dialog) = editable(&mut self.settings_dialog, EditTarget::Backends) else {
            return;
        };
        dialog
            .queue
            .push_back(Waiting::new(ConfigEdit::SetDefault(id.clone())));
        self.pump();
    }

    /// Removes the backend `id`, unless it is the default or the last one; then its row is
    /// marked with the reason instead.
    pub fn remove_backend(&mut self, id: &BackendId) {
        let Some(dialog) = editable(&mut self.settings_dialog, EditTarget::Backends) else {
            return;
        };
        let (default, count) = dialog.values().map_or((None, 0), |values| {
            (values.default.clone(), values.backends.len())
        });
        let Some(row) = dialog
            .backends
            .iter_mut()
            .find(|row| row.original() == Some(id))
        else {
            return;
        };
        if default.as_ref() == Some(id) {
            row.error = Some(REMOVE_DEFAULT.to_owned());
        } else if count < 2 {
            row.error = Some(REMOVE_LAST.to_owned());
        } else {
            dialog
                .queue
                .push_back(Waiting::new(ConfigEdit::RemoveBackend(id.clone())));
        }
        self.pump();
    }

    /// The names of the projects whose settings name the backend `id` in `backends`, or as
    /// `<id>/…` in `models`, in the order they were first opened.
    #[must_use]
    pub fn projects_naming(&self, id: &BackendId) -> Vec<String> {
        self.projects
            .iter()
            .filter(|project| {
                self.settings
                    .get(&project.id)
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

    /// Takes up a command check: a found command queues the row's write, a missing one marks
    /// the row. An answer for a command the row no longer has is stale. The row of a closed
    /// dialog is dropped with the answer: its write is queued as it is, and a missing command
    /// or an invalid row has nowhere left to be shown.
    pub(super) fn command_checked(&mut self, request: ConfigRequestId, command: &str, found: bool) {
        let Some(dialog) = &mut self.settings_dialog else {
            return;
        };
        let asked = |row: &BackendDraft| row.check == Some(request) && row.command == command;
        if let Some(at) = dialog.checking.iter().position(asked) {
            let row = dialog.checking.remove(at);
            let values = dialog.snapshot.as_ref().map(|snapshot| &snapshot.values);
            if let (true, Ok(edit)) = (found, row.put(values)) {
                dialog.queue.push_back(Waiting {
                    edit,
                    redone: false,
                });
            }
            return;
        }
        let values = dialog.snapshot.as_ref().map(|snapshot| &snapshot.values);
        let Some(row) = dialog.backends.iter_mut().find(|row| asked(row)) else {
            return;
        };
        row.check = None;
        if !found {
            row.error = Some(NOT_FOUND.to_owned());
            return;
        }
        match row.put(values) {
            Ok(edit) => {
                if let ConfigEdit::PutBackend { id, .. } = &edit {
                    row.written_as.push(id.clone());
                }
                dialog.queue.push_back(Waiting::new(edit));
            }
            Err(reason) => row.error = Some(reason),
        }
    }
}
