//! The port Partitur reads and edits a project's `settings.toml` through, and the vocabulary
//! it speaks.
//!
//! [`ProjectSettingsFile`] is a command port like [`ConfigFile`](crate::ConfigFile): each
//! method queues a request and returns at once, and the outcome arrives later as one
//! [`ProjectSettingsEvent`] naming the same [`ConfigRequestId`], so the core never waits on the
//! disk.
//!
//! A read answers with a [`ProjectSnapshot`]: the file's path, the [`Fingerprint`] of its bytes,
//! the [`ProjectValues`] it holds per layer (the project's own and each repository's), and the
//! [`ProjectSettings`] the core would run with, or the [`ProjectProblem`] that keeps them from
//! applying; a read that fails still names the file's path, so the user can find the file to
//! fix it by hand. A write applies one [`ProjectEdit`], but only while the file still has the
//! fingerprint the caller last saw; otherwise it is refused with [`WriteRefusal::Conflict`].

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::app::settings_dialog::SettingField;
use crate::config_file::{ConfigFileError, ConfigRequestId, Fingerprint, WriteRefusal};
use crate::ids::ProjectId;
use crate::session::Scope;
use crate::settings::ProjectSettings;

/// A command port to a project's `settings.toml`: every method queues a request and returns at
/// once; the outcome arrives later as one [`ProjectSettingsEvent`] naming the same `request`.
pub trait ProjectSettingsFile: Send {
    /// Queues a read of the settings file of `project`, answered with
    /// [`ProjectSettingsEvent::Read`].
    fn read(&self, request: ConfigRequestId, project: ProjectId);

    /// Queues `edit` of the settings file of `project`, to be applied only if the file still
    /// has the `expected` fingerprint. It is answered with [`ProjectSettingsEvent::Written`],
    /// or with [`ProjectSettingsEvent::Refused`] when nothing was written.
    fn write(
        &self,
        request: ConfigRequestId,
        project: ProjectId,
        edit: ProjectEdit,
        expected: Fingerprint,
    );
}

/// A [`ProjectSettingsFile`] that answers nothing: the port an [`App`](crate::App) has until it
/// is given a real one.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoProjectSettingsFile;

impl ProjectSettingsFile for NoProjectSettingsFile {
    fn read(&self, _request: ConfigRequestId, _project: ProjectId) {}

    fn write(
        &self,
        _request: ConfigRequestId,
        _project: ProjectId,
        _edit: ProjectEdit,
        _expected: Fingerprint,
    ) {
    }
}

/// A key of `settings.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProjectKey {
    /// The worktree path pattern, `worktree_path`.
    WorktreePath,
    /// The command links are opened with, `link_opener`.
    LinkOpener,
    /// The command files and folders are opened with, `file_opener`.
    FileOpener,
    /// The notification events, `notify`.
    Notify,
    /// The model that judges an orchestrator's commands, `command_check_model`; only at the
    /// project's level, as the global one is set in `config.toml`.
    CommandCheckModel,
    /// The backends proposals may use, `backends`; only in the project's own section.
    Backends,
    /// The models proposals may use, `models`; only in the project's own section.
    Models,
}

impl ProjectKey {
    /// The key as the file spells it.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::WorktreePath => "worktree_path",
            Self::LinkOpener => "link_opener",
            Self::FileOpener => "file_opener",
            Self::Notify => "notify",
            Self::CommandCheckModel => "command_check_model",
            Self::Backends => "backends",
            Self::Models => "models",
        }
    }

    /// The key the file spells `name`, or `None` for a name that is no key.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        [
            Self::WorktreePath,
            Self::LinkOpener,
            Self::FileOpener,
            Self::Notify,
            Self::CommandCheckModel,
            Self::Backends,
            Self::Models,
        ]
        .into_iter()
        .find(|key| key.name() == name)
    }

    /// Whether a repository's section may set the key; `command_check_model`, `backends` and
    /// `models` belong to the project alone.
    #[must_use]
    pub fn at_repository(self) -> bool {
        !matches!(
            self,
            Self::CommandCheckModel | Self::Backends | Self::Models
        )
    }

    /// The key of a text setting of the dialog.
    #[must_use]
    pub fn of(field: SettingField) -> Self {
        match field {
            SettingField::WorktreePath => Self::WorktreePath,
            SettingField::LinkOpener => Self::LinkOpener,
            SettingField::FileOpener => Self::FileOpener,
            SettingField::CommandCheckModel => Self::CommandCheckModel,
        }
    }
}

/// One change to `settings.toml`, applied by [`ProjectSettingsFile::write`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectEdit {
    /// Sets a text setting of `scope`'s section, or removes the key for `None`.
    Text {
        /// The section the key is in.
        scope: Scope,
        /// The setting.
        field: SettingField,
        /// The new value, `None` to remove the key.
        value: Option<String>,
    },
    /// Sets the notification events of `scope`'s section: `None` removes the key, `Some` of an
    /// empty list writes an empty list.
    Notify {
        /// The section the key is in.
        scope: Scope,
        /// The new events.
        events: Option<Vec<String>>,
    },
    /// Sets the rules of the `[project]` section, both keys in one write; `None` removes the
    /// key.
    Rules {
        /// The allowed backends.
        backends: Option<Vec<String>>,
        /// The allowed models.
        models: Option<Vec<String>>,
    },
}

/// What one section of `settings.toml` holds; a key the section does not set is `None`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LayerValues {
    /// The worktree path pattern.
    pub worktree_path: Option<String>,
    /// The link opener command.
    pub link_opener: Option<String>,
    /// The file opener command.
    pub file_opener: Option<String>,
    /// The command check model; only the project's section sets it.
    pub command_check_model: Option<String>,
    /// The notification events.
    pub notify: Option<Vec<String>>,
    /// The backends proposals may use; only the project's section sets it.
    pub backends: Option<Vec<String>>,
    /// The models proposals may use; only the project's section sets it.
    pub models: Option<Vec<String>>,
}

/// What `settings.toml` holds, section by section.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectValues {
    /// The `[project]` section.
    pub project: LayerValues,
    /// The repository sections, by repository id.
    pub repositories: BTreeMap<String, LayerValues>,
}

impl ProjectValues {
    /// The values of `scope`'s section, `None` for a repository the file has no section for.
    #[must_use]
    pub fn layer(&self, scope: &Scope) -> Option<&LayerValues> {
        match scope {
            Scope::Project => Some(&self.project),
            Scope::Repository(id) => self.repositories.get(id.as_str()),
        }
    }
}

/// Where in `settings.toml` a [`ProjectProblem`] lies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectProblemAt {
    /// One key of one section.
    Setting {
        /// The section.
        scope: Scope,
        /// The key.
        key: ProjectKey,
    },
    /// The file as a whole: an unknown key or section, or a value of the wrong type.
    File,
}

/// Why a file that parses does not apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectProblem {
    /// Where the problem lies.
    pub at: ProjectProblemAt,
    /// What is wrong, as shown at the setting: no section label, no path.
    pub message: String,
    /// What the app keeps as the settings' error: the path, "is corrupt" and the labelled text.
    pub reason: String,
}

/// A read of `settings.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectSnapshot {
    /// The project the file belongs to.
    pub project: ProjectId,
    /// The path of the file.
    pub path: PathBuf,
    /// The fingerprint of its bytes, [`Fingerprint::MISSING`] when there is no file.
    pub fingerprint: Fingerprint,
    /// What the file holds.
    pub values: ProjectValues,
    /// What the core runs with, or why the file does not apply.
    pub applied: Result<ProjectSettings, ProjectProblem>,
}

/// The outcome of one request queued through [`ProjectSettingsFile`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectSettingsEvent {
    /// The answer to [`ProjectSettingsFile::read`].
    Read {
        /// The request it answers.
        request: ConfigRequestId,
        /// The project that was read.
        project: ProjectId,
        /// The path of the project's `settings.toml`, also when it could not be read, so the
        /// user can find the file to fix it by hand.
        path: PathBuf,
        /// The file as read, or why it could not be.
        outcome: Result<ProjectSnapshot, ConfigFileError>,
    },
    /// A [`ProjectSettingsFile::write`] was applied.
    Written {
        /// The request it answers.
        request: ConfigRequestId,
        /// The file as it is now.
        snapshot: ProjectSnapshot,
    },
    /// A [`ProjectSettingsFile::write`] changed nothing.
    Refused {
        /// The request it answers.
        request: ConfigRequestId,
        /// The project whose file was meant.
        project: ProjectId,
        /// Why.
        reason: WriteRefusal,
    },
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::ids::RepositoryId;

    const KEYS: [ProjectKey; 7] = [
        ProjectKey::WorktreePath,
        ProjectKey::LinkOpener,
        ProjectKey::FileOpener,
        ProjectKey::Notify,
        ProjectKey::CommandCheckModel,
        ProjectKey::Backends,
        ProjectKey::Models,
    ];

    #[test]
    fn project_keys_have_their_names_and_levels() {
        for key in KEYS {
            assert_eq!(ProjectKey::named(key.name()), Some(key));
        }
        assert_eq!(ProjectKey::WorktreePath.name(), "worktree_path");
        assert_eq!(ProjectKey::Models.name(), "models");
        assert_eq!(ProjectKey::named("colour"), None);
        assert!(!ProjectKey::Backends.at_repository());
        assert!(!ProjectKey::Models.at_repository());
        assert!(!ProjectKey::CommandCheckModel.at_repository());
        assert_eq!(ProjectKey::CommandCheckModel.name(), "command_check_model");
        assert_eq!(
            ProjectKey::of(SettingField::CommandCheckModel),
            ProjectKey::CommandCheckModel
        );
        assert!(ProjectKey::Notify.at_repository());
        assert!(ProjectKey::WorktreePath.at_repository());
        assert_eq!(
            ProjectKey::of(SettingField::WorktreePath),
            ProjectKey::WorktreePath
        );
        assert_eq!(
            ProjectKey::of(SettingField::LinkOpener),
            ProjectKey::LinkOpener
        );
        assert_eq!(
            ProjectKey::of(SettingField::FileOpener),
            ProjectKey::FileOpener
        );
    }

    #[test]
    fn values_find_the_layer_of_a_scope() {
        let api = RepositoryId::try_from("api".to_owned()).unwrap();
        let web = RepositoryId::try_from("web".to_owned()).unwrap();
        let mut values = ProjectValues::default();
        values.project.worktree_path = Some("p".into());
        values.repositories.insert(
            "api".into(),
            LayerValues {
                file_opener: Some("code".into()),
                ..LayerValues::default()
            },
        );
        assert_eq!(values.layer(&Scope::Project), Some(&values.project));
        assert_eq!(
            values.layer(&Scope::Repository(api)),
            values.repositories.get("api")
        );
        assert_eq!(values.layer(&Scope::Repository(web)), None);
    }

    #[test]
    fn no_project_settings_file_does_nothing() {
        let port = NoProjectSettingsFile;
        let project = ProjectId::new();
        port.read(ConfigRequestId(1), project.clone());
        port.write(
            ConfigRequestId(2),
            project,
            ProjectEdit::Rules {
                backends: None,
                models: None,
            },
            Fingerprint::MISSING,
        );
    }
}
