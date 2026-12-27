//! The settings dialog's state: what `config.toml` holds, the drafts the user types, and the
//! writes that carry them to the file. [`SettingsEditor`] owns the dialog and returns the reads,
//! writes and command checks the router performs on the config port, and the file to apply; and
//! the same for the project pages, through the project settings port.
//!
//! [`App::open_settings`] reads the file afresh. Every control has a draft: a text field keeps
//! what was typed until [`App::commit_setting`] validates it with the rules the file's loading
//! uses; an invalid draft stays a draft with its reason, a valid one is queued as a
//! [`ConfigEdit`]. Toggles, [`App::make_default`] and [`App::remove_backend`] queue at once. A
//! backend is queued only once it is complete and its command was found by the config port's
//! command check. A new host is queued only once it was paired, through the port of the hosts, and
//! connected once it is written.
//!
//! One write is in flight at a time; the edits queued meanwhile go out in order, each with the
//! fingerprint of the answer before it, so a hand edit between two writes is noticed. A write
//! refused because the file changed sets [`SettingsDialog::conflict`] and keeps what waits;
//! [`App::reload_settings`] reads again and commits every draft and queued edit afresh on top.
//! A write refused for any other reason marks the draft it came from with the reason and
//! `not saved`.
//!
//! Every read and write whose file applies is applied to the running app, through
//! [`ConfigEffect::Apply`]: the global settings layer, the backends, the default backend, the hosts
//! and the update check. A read applies before the drafts are committed afresh on top of it. A file
//! that does not apply lets only the setting its problem lies in be edited, and a file that cannot
//! be read none. Closing the dialog drops its drafts, but a write in flight and the edits behind it
//! still go out and apply, and so does a backend whose command check is out once its command is
//! found, and a host that is being paired once it is; a dialog opened again meanwhile keeps them.
//!
//! [`App::open_settings`]: crate::App::open_settings
//! [`App::commit_setting`]: crate::App::commit_setting
//! [`App::make_default`]: crate::App::make_default
//! [`App::remove_backend`]: crate::App::remove_backend
//! [`App::reload_settings`]: crate::App::reload_settings

use std::collections::HashMap;
use std::path::Path;

use super::ids::Ids;
use crate::command_check::CheckModel;
use crate::config_file::{
    AppliedConfig, BackendEntry, ConfigEdit, ConfigEvent, ConfigFileError, ConfigProblem,
    ConfigRequestId, ConfigSnapshot, ConfigValues, Fingerprint, ProblemAt, WriteRefusal,
};
use crate::file_opener::FileOpener;
use crate::host_links::{HostTarget, TypedCode};
use crate::ids::{BackendId, HostId, ProjectId};
use crate::link_opener::LinkOpener;
use crate::notify_event::NotifyEvent;
use crate::project_settings_file::ProjectEdit;
use crate::settings::ProjectSettings;
use crate::worktree_path::WorktreePattern;

mod backends;
mod hosts;
mod project;
mod rules;
mod writes;

pub use backends::{BackendDraft, BackendPart};
pub use hosts::{HostDraft, HostPart, Pairing};
pub use project::{Fallback, FallbackFrom, NotifyChoice, ProjectPage, SettingsGroup};
pub(super) use project::{
    backends_known, configured_for, default_text, editable_in, machine_in, notify_choice,
    problem_in, text_of,
};
pub use rules::{BackendRow, ModelBlock, ModelRow, Shift};
pub(super) use rules::{backend_key, entries_of, model_rows, unconfigured_blocks};
use writes::WriteQueue;

/// What follows the reason of a refused write on the draft it came from.
const NOT_SAVED: &str = " — not saved";
/// The text the error bar shows before the reason the configuration could not be read.
const CONFIG_FAILED: &str = "the configuration could not be read: ";

/// A text setting of the dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingField {
    /// The worktree path pattern, `worktree_path`.
    WorktreePath,
    /// The command links are opened with, `link_opener`.
    LinkOpener,
    /// The command files and folders are opened with, `file_opener`.
    FileOpener,
    /// The model that judges an orchestrator's commands, `command_check_model`.
    CommandCheckModel,
}

impl SettingField {
    /// The key the setting has in `config.toml`.
    #[must_use]
    pub fn key(self) -> &'static str {
        match self {
            Self::WorktreePath => "worktree_path",
            Self::LinkOpener => "link_opener",
            Self::FileOpener => "file_opener",
            Self::CommandCheckModel => "command_check_model",
        }
    }

    /// What the file says for the setting.
    fn current(self, values: Option<&ConfigValues>) -> Option<&String> {
        values.and_then(|values| match self {
            Self::WorktreePath => values.worktree_path.as_ref(),
            Self::LinkOpener => values.link_opener.as_ref(),
            Self::FileOpener => values.file_opener.as_ref(),
            Self::CommandCheckModel => values.command_check_model.as_ref(),
        })
    }

    /// Checks `value` with the rule the file's loading uses.
    pub(super) fn validate(self, value: &str) -> Result<(), String> {
        match self {
            Self::WorktreePath => checked(WorktreePattern::parse(value)),
            Self::LinkOpener => checked(LinkOpener::parse(value)),
            Self::FileOpener => checked(FileOpener::parse(value)),
            Self::CommandCheckModel => checked(CheckModel::parse(value)),
        }
    }

    /// The edit that sets the setting to `value`, or removes it for `None`.
    fn edit(self, value: Option<String>) -> ConfigEdit {
        match self {
            Self::WorktreePath => ConfigEdit::WorktreePath(value),
            Self::LinkOpener => ConfigEdit::LinkOpener(value),
            Self::FileOpener => ConfigEdit::FileOpener(value),
            Self::CommandCheckModel => ConfigEdit::CommandCheckModel(value),
        }
    }

    /// Whether `edit`, when it is an edit of this setting, sets it to `value`; `None` for an
    /// edit of anything else.
    fn writes(self, edit: &ConfigEdit, value: Option<&str>) -> Option<bool> {
        match (self, edit) {
            (Self::WorktreePath, ConfigEdit::WorktreePath(written))
            | (Self::LinkOpener, ConfigEdit::LinkOpener(written))
            | (Self::FileOpener, ConfigEdit::FileOpener(written))
            | (Self::CommandCheckModel, ConfigEdit::CommandCheckModel(written)) => {
                Some(written.as_deref() == value)
            }
            _ => None,
        }
    }
}

/// A value typed into a text field and not saved yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    /// What was typed.
    pub value: String,
    /// Why it is not saved, when it is invalid or its write was refused.
    pub error: Option<String>,
}

/// An edit waiting to be written, or being written.
#[derive(Debug, Clone)]
struct Waiting {
    /// The edit.
    edit: ConfigEdit,
    /// Whether a reload makes the edit afresh from the draft or row it came from, which the
    /// dialog still shows; a closed dialog's edits stay as they are.
    redone: bool,
}

impl Waiting {
    /// `edit`, queued from the dialog that shows.
    fn new(edit: ConfigEdit) -> Self {
        let redone = from_draft(&edit);
        Self { edit, redone }
    }
}

/// What a control of the dialog edits, to ask whether it can be edited now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditTarget {
    /// A setting, by its key: `"worktree_path"`, `"link_opener"`, `"file_opener"` or `"notify"`.
    Setting(&'static str),
    /// The backends and the default one.
    Backends,
    /// The hosts.
    Hosts,
    /// The check for updates.
    UpdateCheck,
}

/// The settings dialog's state.
#[derive(Debug)]
pub struct SettingsDialog {
    /// Whether the dialog shows. A closed dialog is kept only while its writes go out.
    open: bool,
    /// The read in flight, the latest only.
    reading: Option<ConfigRequestId>,
    /// The file as last read or written; `None` before the first answer and while the file
    /// cannot be read.
    snapshot: Option<ConfigSnapshot>,
    /// Why the file could not be read.
    file_error: Option<ConfigFileError>,
    /// The worktree path typed and not saved.
    worktree_path: Option<Draft>,
    /// The link opener typed and not saved.
    link_opener: Option<Draft>,
    /// The file opener typed and not saved.
    file_opener: Option<Draft>,
    /// The command check model typed and not saved.
    command_check_model: Option<Draft>,
    /// One row per backend of the file, in its order, then the new ones.
    backends: Vec<BackendDraft>,
    /// The rows of a closed dialog whose command check is out; each is written once its
    /// command is found.
    checking: Vec<BackendDraft>,
    /// One row per host of the file, in its order, then the new ones; of a closed dialog those that
    /// are being paired.
    hosts: Vec<HostDraft>,
    /// The new hosts whose row was discarded while they were being paired.
    discarded: Vec<HostId>,
    /// The write in flight and the edits waiting for it.
    writes: WriteQueue<Waiting>,
    /// Why the last write of a change without a draft was not saved.
    failure: Option<String>,
    /// One page per open project, and the pages of closed projects or a closed dialog
    /// while their write is in flight.
    projects: HashMap<ProjectId, ProjectPage>,
}

impl SettingsDialog {
    /// A dialog that shows and has read nothing yet.
    fn new() -> Self {
        Self {
            open: true,
            reading: None,
            snapshot: None,
            file_error: None,
            worktree_path: None,
            link_opener: None,
            file_opener: None,
            command_check_model: None,
            backends: Vec::new(),
            checking: Vec::new(),
            hosts: Vec::new(),
            discarded: Vec::new(),
            writes: WriteQueue::new(),
            failure: None,
            projects: HashMap::new(),
        }
    }

    /// The path of `config.toml`, once it was read.
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        self.snapshot
            .as_ref()
            .map(|snapshot| snapshot.path.as_path())
    }

    /// What the file holds, once it was read.
    #[must_use]
    pub fn values(&self) -> Option<&ConfigValues> {
        self.snapshot.as_ref().map(|snapshot| &snapshot.values)
    }

    /// Why the file could not be read.
    #[must_use]
    pub fn file_error(&self) -> Option<&ConfigFileError> {
        self.file_error.as_ref()
    }

    /// Why the file that was read does not apply.
    #[must_use]
    pub fn problem(&self) -> Option<&ConfigProblem> {
        self.snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.applied.as_ref().err())
    }

    /// The draft of `field`, while it holds something the file does not.
    #[must_use]
    pub fn draft(&self, field: SettingField) -> Option<&Draft> {
        match field {
            SettingField::WorktreePath => self.worktree_path.as_ref(),
            SettingField::LinkOpener => self.link_opener.as_ref(),
            SettingField::FileOpener => self.file_opener.as_ref(),
            SettingField::CommandCheckModel => self.command_check_model.as_ref(),
        }
    }

    /// The backend rows.
    #[must_use]
    pub fn backend_drafts(&self) -> &[BackendDraft] {
        &self.backends
    }

    /// Whether a write was refused because the file changed outside Partitur; nothing is
    /// written until [`App::reload_settings`].
    ///
    /// [`App::reload_settings`]: crate::App::reload_settings
    #[must_use]
    pub fn conflict(&self) -> bool {
        self.writes.conflict()
    }

    /// Why the last write of a toggle or checkbox was not saved.
    #[must_use]
    pub fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    /// How many changes are not saved: the text drafts, the changed backend and host rows and the
    /// waiting edits of toggles, checkboxes and backend actions, then those of every project
    /// page.
    #[must_use]
    pub fn unsaved(&self) -> usize {
        let texts = usize::from(self.worktree_path.is_some())
            + usize::from(self.link_opener.is_some())
            + usize::from(self.file_opener.is_some())
            + usize::from(self.command_check_model.is_some());
        let rows = self.backends.iter().filter(|row| row.changed()).count()
            + self.hosts.iter().filter(|row| row.changed()).count();
        let waiting = self
            .writes
            .waiting()
            .filter(|waiting| !waiting.redone)
            .count();
        let pages: usize = self.projects.values().map(ProjectPage::unsaved).sum();
        texts + rows + waiting + pages
    }

    /// Whether `target` can be edited now: everything while the file applies, only the
    /// setting its problem lies in while it does not, and nothing before it was read, while
    /// it cannot be read or while its problem lies in the file as a whole.
    #[must_use]
    pub fn editable(&self, target: EditTarget) -> bool {
        let Some(snapshot) = &self.snapshot else {
            return false;
        };
        match &snapshot.applied {
            Ok(_) => true,
            Err(problem) => match problem.at {
                ProblemAt::Setting(key) => target == EditTarget::Setting(key),
                ProblemAt::Backends => target == EditTarget::Backends,
                ProblemAt::Hosts => target == EditTarget::Hosts,
                ProblemAt::File => false,
            },
        }
    }

    /// Whether updates are checked for, the waiting toggles included.
    #[must_use]
    pub fn update_check(&self) -> bool {
        self.pending(|edit| match edit {
            ConfigEdit::UpdateCheck(on) => Some(*on),
            _ => None,
        })
        .or_else(|| self.values().map(|values| values.update_check))
        .unwrap_or(true)
    }

    /// Whether `event` is notified, the waiting checkboxes included.
    #[must_use]
    pub fn notifies(&self, event: NotifyEvent) -> bool {
        self.notified().contains(&event)
    }

    /// The newest waiting or written value an edit `pick` finds.
    fn pending<T>(&self, pick: impl Fn(&ConfigEdit) -> Option<T>) -> Option<T> {
        self.writes
            .newest_first()
            .find_map(|waiting| pick(&waiting.edit))
    }

    /// The events notified, the waiting checkboxes included, in [`NotifyEvent::ALL`] order;
    /// every event while the file has no `notify`.
    #[must_use]
    pub fn notified(&self) -> Vec<NotifyEvent> {
        let names = self
            .pending(|edit| match edit {
                ConfigEdit::Notify(names) => Some(names.clone()),
                _ => None,
            })
            .or_else(|| self.values().map(|values| values.notify.clone()))
            .flatten();
        NotifyEvent::ALL
            .into_iter()
            .filter(|event| {
                names.as_ref().is_none_or(|names| {
                    names
                        .iter()
                        .any(|name| name.parse::<NotifyEvent>() == Ok(*event))
                })
            })
            .collect()
    }

    /// The text draft of `field`.
    fn draft_mut(&mut self, field: SettingField) -> &mut Option<Draft> {
        match field {
            SettingField::WorktreePath => &mut self.worktree_path,
            SettingField::LinkOpener => &mut self.link_opener,
            SettingField::FileOpener => &mut self.file_opener,
            SettingField::CommandCheckModel => &mut self.command_check_model,
        }
    }

    /// Validates the draft of `field`: one the newest pending edit of it already writes needs
    /// nothing more, one the file holds while no edit of it is pending is dropped, an invalid
    /// one gets its reason, and a valid one gives the edit that writes it.
    fn commit_text(&mut self, field: SettingField) -> Option<ConfigEdit> {
        let value = typed(&self.draft(field)?.value);
        let filed = field
            .current(self.snapshot.as_ref().map(|snapshot| &snapshot.values))
            .map(String::as_str)
            == value.as_deref();
        let pending = self.pending(|edit| field.writes(edit, value.as_deref()));
        let slot = self.draft_mut(field);
        let draft = slot.as_mut()?;
        match held(pending, filed) {
            Held::Filed => {
                *slot = None;
                return None;
            }
            Held::Pending => {
                draft.error = None;
                return None;
            }
            Held::Nowhere => {}
        }
        let checked = value
            .as_deref()
            .map_or(Ok(()), |value| field.validate(value));
        draft.error = checked.err();
        draft.error.is_none().then(|| field.edit(value))
    }

    /// Takes `snapshot` as the file: drops the drafts it holds and makes the backend rows its
    /// backends again, keeping the changed rows of backends it still has and every other
    /// changed row as a new one, and the host rows its hosts, as [`hosts::rows_of`] says. A closed
    /// dialog keeps only the host rows that are being paired.
    fn take(&mut self, snapshot: ConfigSnapshot) {
        let values = &snapshot.values;
        for field in [
            SettingField::WorktreePath,
            SettingField::LinkOpener,
            SettingField::FileOpener,
            SettingField::CommandCheckModel,
        ] {
            let current = field.current(Some(values)).cloned();
            let slot = self.draft_mut(field);
            if slot
                .as_ref()
                .is_some_and(|draft| typed(&draft.value) == current)
            {
                *slot = None;
            }
        }
        let mut kept: Vec<BackendDraft> = std::mem::take(&mut self.backends)
            .into_iter()
            .filter(|row| row.changed() && !row.held(values))
            .collect();
        let mut rows: Vec<BackendDraft> = values
            .backends
            .iter()
            .map(
                |(id, entry)| match kept.iter().position(|row| row.original() == Some(id)) {
                    Some(index) => BackendDraft {
                        original: Some((id.clone(), entry.clone())),
                        ..kept.remove(index)
                    },
                    None => BackendDraft::of(id, entry),
                },
            )
            .collect();
        rows.extend(kept.into_iter().map(|row| BackendDraft {
            original: None,
            ..row
        }));
        self.backends = rows;
        self.hosts = hosts::rows_of(values, std::mem::take(&mut self.hosts));
        if !self.open {
            self.hosts.retain(HostDraft::running);
        }
        self.snapshot = Some(snapshot);
    }

    /// The next edit to write and the fingerprint to write it with, unless a write is in
    /// flight, a conflict waits for reload or the file is not known.
    fn next_write(&mut self) -> Option<(Waiting, Fingerprint)> {
        let fingerprint = self.snapshot.as_ref().map(|snapshot| snapshot.fingerprint);
        self.writes.next(fingerprint)
    }

    /// Marks what `edit` came from with `message`: its text draft or backend row, else the
    /// dialog's failure.
    fn refuse(&mut self, edit: &ConfigEdit, message: String) {
        let error = match edit {
            ConfigEdit::WorktreePath(_) => {
                self.worktree_path.as_mut().map(|draft| &mut draft.error)
            }
            ConfigEdit::LinkOpener(_) => self.link_opener.as_mut().map(|draft| &mut draft.error),
            ConfigEdit::FileOpener(_) => self.file_opener.as_mut().map(|draft| &mut draft.error),
            ConfigEdit::CommandCheckModel(_) => self
                .command_check_model
                .as_mut()
                .map(|draft| &mut draft.error),
            ConfigEdit::PutBackend { id, .. } => self
                .backends
                .iter_mut()
                .find(|row| row.name == id.as_str())
                .map(|row| &mut row.error),
            ConfigEdit::RemoveBackend(id) | ConfigEdit::SetDefault(id) => self
                .backends
                .iter_mut()
                .find(|row| row.original() == Some(id))
                .map(|row| &mut row.error),
            ConfigEdit::PutHost { id, .. } | ConfigEdit::RemoveHost(id) => self
                .hosts
                .iter_mut()
                .find(|row| row.name == id.as_str())
                .map(|row| &mut row.error),
            ConfigEdit::Notify(_) | ConfigEdit::UpdateCheck(_) => None,
        };
        match error {
            Some(error) => *error = Some(message),
            None => self.failure = Some(message),
        }
    }

    /// Makes the row that wrote the backend `id` a row of that backend, so a row renamed or
    /// added, and edited further while its write was out, stays one backend of the file.
    fn written_backend(&mut self, id: &BackendId, entry: &BackendEntry) {
        for row in &mut self.backends {
            if let Some(at) = row.written_as.iter().position(|written| written == id) {
                row.written_as.drain(..=at);
                row.original = Some((id.clone(), entry.clone()));
            }
        }
    }

    /// Forgets that a row's write gives its backend the id `id`, as that write will not be
    /// made.
    fn unwritten_backend(&mut self, id: &BackendId) {
        for row in &mut self.backends {
            row.written_as.retain(|written| written != id);
        }
    }

    /// Takes up the refusal of `edit`, a backend's write: the write that waits to rename the
    /// backend from the id `edit` would have given it renames it from the one it had instead.
    fn refused_backend(&mut self, edit: &ConfigEdit) {
        let ConfigEdit::PutBackend { previous, id, .. } = edit else {
            return;
        };
        self.unwritten_backend(id);
        for waiting in self.writes.all_mut() {
            if let ConfigEdit::PutBackend { previous: from, .. } = &mut waiting.edit
                && from.as_ref() == Some(id)
            {
                from.clone_from(previous);
            }
        }
    }

    /// Whether the file, as it was last read or written, names `host`.
    fn names_host(&self, host: &HostId) -> bool {
        let values = self.snapshot.as_ref().map(|snapshot| &snapshot.values);
        values.is_some_and(|values| values.hosts.iter().any(|(id, _)| id == host))
    }

    /// Drops what the closed dialog showed: its drafts, rows and failure. Its waiting edits
    /// and the rows whose command check is out or whose host is being paired are kept as they are.
    fn close(&mut self) {
        self.open = false;
        self.worktree_path = None;
        self.link_opener = None;
        self.file_opener = None;
        self.command_check_model = None;
        let checking = std::mem::take(&mut self.backends)
            .into_iter()
            .filter(BackendDraft::checking);
        self.checking.extend(checking);
        self.hosts.retain(HostDraft::running);
        for waiting in self.writes.all_mut() {
            waiting.redone = false;
        }
        self.failure = None;
        self.close_pages();
    }
}

/// What the router performs after a call to [`SettingsEditor`], in the order given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ConfigEffect {
    /// Read `config.toml` as `request`.
    Read {
        /// The request the answer carries.
        request: ConfigRequestId,
    },
    /// Write `edit` to `config.toml` as `request`, unless the file no longer has `fingerprint`.
    Write {
        /// The request the answer carries.
        request: ConfigRequestId,
        /// The change to make.
        edit: ConfigEdit,
        /// The fingerprint the file must still have.
        fingerprint: Fingerprint,
    },
    /// Look for `command` on the `PATH` as `request`.
    CheckCommand {
        /// The request the answer carries.
        request: ConfigRequestId,
        /// The command to look for.
        command: String,
    },
    /// Run the app with the file a read or write answered, which applies: its global settings
    /// layer, backends, default backend, hosts and update check.
    Apply(AppliedConfig),
    /// Pair with the host, where the code was shown.
    PairHost(HostTarget, TypedCode),
    /// Connect the host.
    ConnectHost(HostId),
    /// Close the connection to the host, and forget that it was paired.
    ForgetHost(HostId),
    /// Read `project`'s `settings.toml` as `request`.
    ReadProject {
        /// The request the answer carries.
        request: ConfigRequestId,
        /// The project whose file to read.
        project: ProjectId,
    },
    /// Write `edit` to `project`'s `settings.toml` as `request`, unless the file no longer has
    /// `fingerprint`.
    WriteProject {
        /// The request the answer carries.
        request: ConfigRequestId,
        /// The project whose file to write.
        project: ProjectId,
        /// The change to make.
        edit: ProjectEdit,
        /// The fingerprint the file must still have.
        fingerprint: Fingerprint,
    },
    /// Run the app with `settings` as `project`'s, from a file of it that was read and applies
    /// or was written, or the reason a written file cannot be used.
    ApplyProject {
        /// The project the file is of.
        project: ProjectId,
        /// Its settings, or the reason they cannot be used.
        settings: Result<ProjectSettings, String>,
    },
}

/// The settings dialog while it shows or its writes are still out, and what the error bar is to
/// say.
#[derive(Debug)]
pub(super) struct SettingsEditor {
    /// The settings dialog, while it shows or its writes are still out.
    dialog: Option<SettingsDialog>,
    /// The error bar text of a configuration that could not be read, or of a host that could not be
    /// paired or saved after the dialog was closed, until the UI takes it.
    config_error: Option<String>,
}

impl SettingsEditor {
    /// An editor with no dialog and no error.
    pub(super) fn new() -> Self {
        Self {
            dialog: None,
            config_error: None,
        }
    }

    /// The settings dialog, while it shows.
    pub(super) fn shown(&self) -> Option<&SettingsDialog> {
        self.dialog.as_ref().filter(|dialog| dialog.open)
    }

    /// Whether a dialog is kept, showing or closed with its writes or checks still out; only
    /// the tests ask.
    #[cfg(test)]
    pub(super) fn kept(&self) -> bool {
        self.dialog.is_some()
    }

    /// The project pages a kept dialog holds, showing or kept while their writes are out; only
    /// the tests ask.
    #[cfg(test)]
    pub(super) fn kept_pages(&self) -> Option<&HashMap<ProjectId, ProjectPage>> {
        self.dialog.as_ref().map(|dialog| &dialog.projects)
    }

    /// The error bar text there is, until the UI takes it.
    pub(super) fn take_config_error(&mut self) -> Option<String> {
        self.config_error.take()
    }

    /// Opens the dialog, a fresh one unless one is kept, and reads the file afresh with the
    /// next config id.
    pub(super) fn open(&mut self, ids: &mut Ids) -> Vec<ConfigEffect> {
        let request = ids.config();
        let dialog = self.dialog.get_or_insert_with(SettingsDialog::new);
        dialog.open = true;
        dialog.reading = Some(request);
        vec![ConfigEffect::Read { request }]
    }

    /// Closes the dialog and drops its drafts, the project pages' included. A write in flight
    /// and the edits waiting behind it still go out.
    pub(super) fn close(&mut self) -> Vec<ConfigEffect> {
        if let Some(dialog) = &mut self.dialog {
            dialog.close();
        }
        self.forget_closed_dialog();
        Vec::new()
    }

    /// Reads the file again, while the dialog shows; its answer commits every draft and
    /// waiting edit afresh.
    pub(super) fn reload(&mut self, ids: &mut Ids) -> Vec<ConfigEffect> {
        let Some(dialog) = shown(&mut self.dialog) else {
            return Vec::new();
        };
        let request = ids.config();
        dialog.reading = Some(request);
        vec![ConfigEffect::Read { request }]
    }

    /// Stores `value` as the draft of `field`, without validating it.
    pub(super) fn edit_setting(&mut self, field: SettingField, value: String) -> Vec<ConfigEffect> {
        if let Some(dialog) = shown(&mut self.dialog) {
            *dialog.draft_mut(field) = Some(Draft { value, error: None });
        }
        Vec::new()
    }

    /// Validates the draft of `field`: an invalid one stays a draft with its reason, a valid
    /// one is queued. An emptied field removes its key. Then sends the next waiting edit.
    pub(super) fn commit_setting(
        &mut self,
        field: SettingField,
        ids: &mut Ids,
    ) -> Vec<ConfigEffect> {
        let Some(dialog) = editable(&mut self.dialog, EditTarget::Setting(field.key())) else {
            return Vec::new();
        };
        if let Some(edit) = dialog.commit_text(field) {
            dialog.writes.push(Waiting::new(edit));
        }
        self.pump(ids).into_iter().collect()
    }

    /// Turns the check for updates over and queues it, then sends the next waiting edit.
    pub(super) fn toggle_update_check(&mut self, ids: &mut Ids) -> Vec<ConfigEffect> {
        let Some(dialog) = editable(&mut self.dialog, EditTarget::UpdateCheck) else {
            return Vec::new();
        };
        let on = !dialog.update_check();
        dialog
            .writes
            .push(Waiting::new(ConfigEdit::UpdateCheck(on)));
        self.pump(ids).into_iter().collect()
    }

    /// Turns `event` over in the notified events and queues them: every event removes the
    /// key, any other choice lists the events in [`NotifyEvent::ALL`] order. Then sends the
    /// next waiting edit.
    pub(super) fn toggle_notify(&mut self, event: NotifyEvent, ids: &mut Ids) -> Vec<ConfigEffect> {
        let Some(dialog) = editable(&mut self.dialog, EditTarget::Setting("notify")) else {
            return Vec::new();
        };
        let notified = dialog.notified();
        let names: Vec<String> = NotifyEvent::ALL
            .into_iter()
            .filter(|each| (*each == event) != notified.contains(each))
            .map(|each| each.name().to_owned())
            .collect();
        let edit = (names.len() < NotifyEvent::ALL.len()).then_some(names);
        dialog.writes.push(Waiting::new(ConfigEdit::Notify(edit)));
        self.pump(ids).into_iter().collect()
    }

    /// Keeps the error bar text that the configuration could not be read, for `error`, and
    /// opens the dialog to show it.
    pub(super) fn config_failed(&mut self, error: &str, ids: &mut Ids) -> Vec<ConfigEffect> {
        self.config_error = Some(format!("{CONFIG_FAILED}{error}"));
        self.open(ids)
    }

    /// Takes up the answer of a request made through the config port, as the module
    /// describes, then sends the next waiting edit and forgets a closed dialog that has nothing
    /// out any more. An answer to a request the dialog no longer waits for is ignored.
    pub(super) fn answered(&mut self, event: ConfigEvent, ids: &mut Ids) -> Vec<ConfigEffect> {
        let mut effects = match event {
            ConfigEvent::Read { request, outcome } => self.config_read(request, outcome, ids),
            ConfigEvent::Written { request, snapshot } => self.config_written(request, snapshot),
            ConfigEvent::Refused { request, reason } => {
                self.config_refused(request, reason);
                Vec::new()
            }
            ConfigEvent::CommandChecked {
                request,
                command,
                found,
            } => {
                self.command_checked(request, &command, found);
                Vec::new()
            }
        };
        effects.extend(self.pump(ids));
        self.forget_closed_dialog();
        effects
    }

    /// The write of the next waiting edit, when it can go out, with the next config id; the
    /// edit is then in flight.
    fn pump(&mut self, ids: &mut Ids) -> Option<ConfigEffect> {
        let dialog = self.dialog.as_mut()?;
        let (waiting, fingerprint) = dialog.next_write()?;
        let request = ids.config();
        let edit = waiting.edit.clone();
        dialog.writes.sent(request, waiting);
        Some(ConfigEffect::Write {
            request,
            edit,
            fingerprint,
        })
    }

    /// Forgets the project pages that no longer show once nothing they wrote is in flight,
    /// and a closed dialog once nothing it wrote or checked is.
    fn forget_closed_dialog(&mut self) {
        if let Some(dialog) = &mut self.dialog {
            dialog.projects.retain(|_, page| !page.forgettable());
        }
        if self.dialog.as_ref().is_some_and(|dialog| {
            !dialog.open
                && dialog.writes.idle()
                && dialog.checking.is_empty()
                && dialog.hosts.is_empty()
                && dialog.discarded.is_empty()
                && dialog.projects.is_empty()
        }) {
            self.dialog = None;
        }
    }

    /// Takes up a read: the file applies, when it does, and becomes the dialog's, and every
    /// draft and waiting edit is committed afresh on top of it.
    fn config_read(
        &mut self,
        request: ConfigRequestId,
        outcome: Result<ConfigSnapshot, ConfigFileError>,
        ids: &mut Ids,
    ) -> Vec<ConfigEffect> {
        let Some(dialog) = self
            .dialog
            .as_mut()
            .filter(|dialog| dialog.reading == Some(request))
        else {
            return Vec::new();
        };
        let mut effects = Vec::new();
        if let Ok(Ok(applied)) = outcome.as_ref().map(|snapshot| &snapshot.applied) {
            effects.push(ConfigEffect::Apply(applied.clone()));
        }
        dialog.reading = None;
        dialog.writes.resolve();
        dialog.failure = None;
        let (redone, kept) = dialog
            .writes
            .take_waiting()
            .into_iter()
            .partition(|waiting| waiting.redone);
        dialog.writes.set_waiting(kept);
        for waiting in redone {
            if let ConfigEdit::PutBackend { id, .. } = &waiting.edit {
                dialog.unwritten_backend(id);
            }
        }
        match outcome {
            Ok(snapshot) => {
                dialog.file_error = None;
                dialog.take(snapshot);
            }
            Err(error) => {
                dialog.file_error = Some(error);
                dialog.snapshot = None;
            }
        }
        let (rows, hosts) = (dialog.backends.len(), dialog.hosts.len());
        effects.extend(self.commit_setting(SettingField::WorktreePath, ids));
        effects.extend(self.commit_setting(SettingField::LinkOpener, ids));
        effects.extend(self.commit_setting(SettingField::FileOpener, ids));
        effects.extend(self.commit_setting(SettingField::CommandCheckModel, ids));
        for index in 0..rows {
            effects.extend(self.commit_backend(index, ids));
        }
        for index in 0..hosts {
            effects.extend(self.commit_host(index, ids));
        }
        effects
    }

    /// Takes up a written file: it becomes the dialog's, and applies when it does. A host it names
    /// since this write is connected, and one it does not name any more is forgotten.
    fn config_written(
        &mut self,
        request: ConfigRequestId,
        snapshot: ConfigSnapshot,
    ) -> Vec<ConfigEffect> {
        let Some(dialog) = &mut self.dialog else {
            return Vec::new();
        };
        let Some(waiting) = dialog.writes.answered(request) else {
            return Vec::new();
        };
        if let ConfigEdit::PutBackend { id, entry, .. } = &waiting.edit {
            dialog.written_backend(id, entry);
        }
        let host = match waiting.edit {
            ConfigEdit::PutHost { id, .. } if !dialog.names_host(&id) => {
                Some(ConfigEffect::ConnectHost(id))
            }
            ConfigEdit::RemoveHost(id) => Some(ConfigEffect::ForgetHost(id)),
            _ => None,
        };
        let applied = snapshot.applied.clone().ok();
        dialog.take(snapshot);
        let applied = applied.map(ConfigEffect::Apply);
        applied.into_iter().chain(host).collect()
    }

    /// Takes up a refused write: a conflict keeps the edit waiting for reload, any other
    /// refusal marks what it came from. That of a host whose dialog is closed goes to the error
    /// bar whatever it is, since nobody can reload there and the code it was paired with is spent.
    fn config_refused(&mut self, request: ConfigRequestId, reason: WriteRefusal) {
        let Some(dialog) = &mut self.dialog else {
            return;
        };
        let Some(waiting) = dialog.writes.answered(request) else {
            return;
        };
        if let (false, ConfigEdit::PutHost { id, .. }) = (dialog.open, &waiting.edit) {
            let failed = if dialog.names_host(id) {
                format!("the change to {id} could not be saved")
            } else {
                format!("{id} was paired, but the configuration could not be written")
            };
            self.config_error = Some(format!("{failed}: {reason}"));
            return;
        }
        match reason {
            WriteRefusal::Conflict => {
                dialog.writes.conflicted(waiting);
            }
            WriteRefusal::Invalid(reason) | WriteRefusal::Io(reason) => {
                dialog.refuse(&waiting.edit, format!("{reason}{NOT_SAVED}"));
                dialog.refused_backend(&waiting.edit);
            }
        }
    }
}

/// The dialog in `slot`, while it shows.
fn shown(slot: &mut Option<SettingsDialog>) -> Option<&mut SettingsDialog> {
    slot.as_mut().filter(|dialog| dialog.open)
}

/// The dialog in `slot`, while it shows and `target` can be edited.
fn editable(slot: &mut Option<SettingsDialog>, target: EditTarget) -> Option<&mut SettingsDialog> {
    shown(slot).filter(|dialog| dialog.editable(target))
}

/// What a typed text sets: `None`, which removes the key, when it is blank.
fn typed(value: &str) -> Option<String> {
    (!value.trim().is_empty()).then(|| value.to_owned())
}

/// Where the value of a committed text draft already is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    /// Nowhere: it has to be written.
    Nowhere,
    /// In the newest pending edit of its setting, which writes it; the draft stays until
    /// that edit is answered.
    Pending,
    /// In the file, and no edit of its setting is pending; the draft is dropped.
    Filed,
}

/// Where the value of a committed text draft already is, given whether the newest edit of
/// its setting waiting or in flight writes it (`pending`, `None` while there is none) and
/// whether the file holds it (`filed`). A pending edit wins over the file, so changing a value
/// back while it is written writes the old value again.
fn held(pending: Option<bool>, filed: bool) -> Held {
    match pending {
        Some(true) => Held::Pending,
        None if filed => Held::Filed,
        _ => Held::Nowhere,
    }
}

/// The reason a validation failed.
fn checked<T, E: std::fmt::Display>(result: Result<T, E>) -> Result<(), String> {
    result.map(drop).map_err(|error| error.to_string())
}

/// Whether `edit` is made from a draft, so a reload makes it afresh from that draft.
fn from_draft(edit: &ConfigEdit) -> bool {
    matches!(
        edit,
        ConfigEdit::WorktreePath(_)
            | ConfigEdit::LinkOpener(_)
            | ConfigEdit::FileOpener(_)
            | ConfigEdit::CommandCheckModel(_)
            | ConfigEdit::PutBackend { .. }
            | ConfigEdit::PutHost { .. }
    )
}

#[cfg(test)]
mod tests;
