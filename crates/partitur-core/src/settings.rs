//! Settings that can be set at several levels, where the most specific level wins.
//!
//! A level is global (`config.toml`), project, repository, or a folder inside a repository.
//! Each level holds a [`SettingsLayer`]; [`ProjectSettings::layers`] orders the layers that
//! apply to a folder from most to least specific so a setting is read from the first layer
//! that has it.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

use thiserror::Error;

use crate::command_check::{AllowedCommands, CheckModel};
use crate::file_opener::{FileOpener, FileOpenerError};
use crate::ids::RepositoryId;
use crate::link_opener::{LinkOpener, LinkOpenerError};
use crate::machine_path::MachinePath;
use crate::notify_event::{NotifyEventError, NotifyEvents};
use crate::worktree_path::{PatternError, WorktreePattern};

/// Where a settings layer sits in the hierarchy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// The user's `config.toml`.
    Global,
    /// The whole project.
    Project,
    /// One repository of the project.
    Repository,
    /// A folder inside a repository.
    Folder,
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Global => "global",
            Self::Project => "project",
            Self::Repository => "repository",
            Self::Folder => "folder",
        })
    }
}

/// Why a setting could not be applied to a layer.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SettingError {
    /// No setting has this key.
    #[error("unknown setting {0}")]
    UnknownKey(String),
    /// The setting exists but may not be set at this level.
    #[error("{key} cannot be set for a {level}")]
    NotAtLevel {
        /// The setting's key.
        key: String,
        /// The level that rejected it.
        level: Level,
    },
    /// The value of `worktree_path` is not a valid pattern.
    #[error(transparent)]
    Pattern(#[from] PatternError),
    /// The value of `link_opener` is not a usable command.
    #[error(transparent)]
    LinkOpener(#[from] LinkOpenerError),
    /// The value of `file_opener` is not a usable command.
    #[error(transparent)]
    FileOpener(#[from] FileOpenerError),
    /// The setting is a list of strings and was given a single string.
    #[error("{0} must be a list of strings")]
    NotAList(String),
    /// The setting is a single string and was given a list.
    #[error("{0} must be a string")]
    NotAString(String),
    /// The value of `notify` names an event that does not exist.
    #[error(transparent)]
    Notify(#[from] NotifyEventError),
    /// An entry of `models` is not `<backend>/<model>`.
    #[error("models entry \"{0}\" must be <backend>/<model>")]
    ModelEntry(String),
    /// An entry of `allowed_commands` is not a command pattern.
    #[error("allowed_commands entry \"{0}\" is not a command pattern")]
    CommandPattern(String),
    /// The value of `command_check_model` is not `<backend>/<model>`.
    #[error("command_check_model \"{0}\" must be <backend>/<model>")]
    CheckModel(String),
}

/// Stores a setting's value in a layer.
type Setter = fn(&mut SettingsLayer, &str) -> Result<(), SettingError>;

/// Stores a setting's list of strings in a layer.
type ListSetter = fn(&mut SettingsLayer, &[String]) -> Result<(), SettingError>;

/// How a setting's value is given and stored.
enum Kind {
    /// One string.
    Text(Setter),
    /// A list of strings.
    List(ListSetter),
}

/// Every setting key, the levels it may be set at, and how it is stored.
const KEYS: &[(&str, &[Level], Kind)] = &[
    (
        "worktree_path",
        &[Level::Global, Level::Project, Level::Repository],
        Kind::Text(|layer, value| {
            layer.worktree_path = Some(WorktreePattern::parse(value)?);
            Ok(())
        }),
    ),
    (
        "link_opener",
        &[Level::Global, Level::Project, Level::Repository],
        Kind::Text(|layer, value| {
            layer.link_opener = Some(LinkOpener::parse(value)?);
            Ok(())
        }),
    ),
    (
        "file_opener",
        &[Level::Global, Level::Project, Level::Repository],
        Kind::Text(|layer, value| {
            layer.file_opener = Some(FileOpener::parse(value)?);
            Ok(())
        }),
    ),
    (
        "notify",
        &[Level::Global, Level::Project, Level::Repository],
        Kind::List(|layer, values| {
            layer.notify = Some(NotifyEvents::parse(values)?);
            Ok(())
        }),
    ),
    (
        "allowed_commands",
        &[Level::Global, Level::Project],
        Kind::List(|layer, values| {
            layer.allowed_commands = Some(Box::new(AllowedCommands::parse(values)?));
            Ok(())
        }),
    ),
    (
        "command_check_model",
        &[Level::Global, Level::Project],
        Kind::Text(|layer, value| {
            layer.command_check_model = Some(Box::new(CheckModel::parse(value)?));
            Ok(())
        }),
    ),
    (
        "backends",
        &[Level::Project],
        Kind::List(|layer, values| {
            layer.backends = Some(values.to_vec());
            Ok(())
        }),
    ),
    (
        "models",
        &[Level::Project],
        Kind::List(|layer, values| {
            for value in values {
                let valid = value
                    .split_once('/')
                    .is_some_and(|(backend, model)| !backend.is_empty() && !model.is_empty());
                if !valid {
                    return Err(SettingError::ModelEntry(value.clone()));
                }
            }
            layer.models = Some(values.to_vec());
            Ok(())
        }),
    ),
];

/// The settings one level sets; a setting it leaves unset is `None`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsLayer {
    worktree_path: Option<WorktreePattern>,
    link_opener: Option<LinkOpener>,
    file_opener: Option<FileOpener>,
    notify: Option<NotifyEvents>,
    backends: Option<Vec<String>>,
    models: Option<Vec<String>>,
    // Boxed to keep a layer, and what holds one, small.
    allowed_commands: Option<Box<AllowedCommands>>,
    command_check_model: Option<Box<CheckModel>>,
}

impl SettingsLayer {
    /// Sets the setting `key` to `value` for a layer at `level`.
    ///
    /// # Errors
    ///
    /// Returns [`SettingError::UnknownKey`] for a key no setting has,
    /// [`SettingError::NotAtLevel`] when the setting is not allowed at `level`,
    /// [`SettingError::NotAList`] for a setting that is a list, and
    /// [`SettingError::Pattern`], [`SettingError::LinkOpener`] or [`SettingError::FileOpener`] when `value` is not valid for
    /// the setting.
    pub fn set(&mut self, level: Level, key: &str, value: &str) -> Result<(), SettingError> {
        match Self::kind(level, key)? {
            Kind::Text(setter) => setter(self, value),
            Kind::List(_) => Err(SettingError::NotAList(key.to_owned())),
        }
    }

    /// Sets the list setting `key` to `values` for a layer at `level`.
    ///
    /// # Errors
    ///
    /// Returns [`SettingError::UnknownKey`] for a key no setting has,
    /// [`SettingError::NotAtLevel`] when the setting is not allowed at `level`,
    /// [`SettingError::NotAString`] for a setting that is a single string, and
    /// [`SettingError::Notify`] when `values` names an event that does not exist, and
    /// [`SettingError::ModelEntry`] when an entry of `models` is not `<backend>/<model>`, and
    /// [`SettingError::CommandPattern`] when an entry of `allowed_commands` is not a command
    /// pattern.
    pub fn set_list(
        &mut self,
        level: Level,
        key: &str,
        values: &[String],
    ) -> Result<(), SettingError> {
        match Self::kind(level, key)? {
            Kind::List(setter) => setter(self, values),
            Kind::Text(_) => Err(SettingError::NotAString(key.to_owned())),
        }
    }

    /// The way the setting `key` is stored, when it exists and is allowed at `level`.
    fn kind(level: Level, key: &str) -> Result<&'static Kind, SettingError> {
        let (_, levels, kind) = KEYS
            .iter()
            .find(|(name, _, _)| *name == key)
            .ok_or_else(|| SettingError::UnknownKey(key.to_owned()))?;
        if !levels.contains(&level) {
            return Err(SettingError::NotAtLevel {
                key: key.to_owned(),
                level,
            });
        }
        Ok(kind)
    }

    /// The worktree path pattern this layer sets, if any.
    pub fn worktree_path(&self) -> Option<&WorktreePattern> {
        self.worktree_path.as_ref()
    }

    /// The command links are opened with that this layer sets, if any.
    pub fn link_opener(&self) -> Option<&LinkOpener> {
        self.link_opener.as_ref()
    }

    /// The command files and folders are opened with that this layer sets, if any.
    pub fn file_opener(&self) -> Option<&FileOpener> {
        self.file_opener.as_ref()
    }

    /// The notification events this layer switches on, if it sets any.
    pub fn notify(&self) -> Option<&NotifyEvents> {
        self.notify.as_ref()
    }

    /// The command patterns an orchestrator may run, if this layer sets any.
    pub fn allowed_commands(&self) -> Option<&AllowedCommands> {
        self.allowed_commands.as_deref()
    }

    /// The model that judges an orchestrator's commands, if this layer sets one.
    pub fn command_check_model(&self) -> Option<&CheckModel> {
        self.command_check_model.as_deref()
    }

    /// The backends a proposal may name, as written, if this layer sets any.
    pub fn backends(&self) -> Option<&[String]> {
        self.backends.as_deref()
    }

    /// The models a proposal may name, each `<backend>/<model>`, if this layer sets any.
    pub fn models(&self) -> Option<&[String]> {
        self.models.as_deref()
    }
}

/// The settings of one repository: its own layer and one layer per folder inside it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositorySettings {
    /// The repository-level layer.
    pub layer: SettingsLayer,
    /// Folder layers, keyed by the folder's path relative to the repository.
    pub folders: BTreeMap<String, SettingsLayer>,
}

/// The settings of one project.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectSettings {
    /// The project-level layer.
    pub project: SettingsLayer,
    /// Per-repository settings.
    pub repositories: BTreeMap<RepositoryId, RepositorySettings>,
}

impl ProjectSettings {
    /// The layers that apply to `folder` of `repository`, most specific first: the matching
    /// folder layers (deepest first), the repository, the project, then `global`.
    ///
    /// A folder layer matches when its key is `folder` or a parent of it, compared by path
    /// component, so `services` matches `services/auth` but not `servicesx`.
    pub fn layers<'a>(
        &'a self,
        global: &'a SettingsLayer,
        repository: &RepositoryId,
        folder: &str,
    ) -> Vec<&'a SettingsLayer> {
        let mut layers = Vec::new();
        let repo_settings = self.repositories.get(repository);
        if let Some(settings) = repo_settings {
            let folder = std::path::Path::new(folder);
            let mut matching: Vec<_> = settings
                .folders
                .iter()
                .filter(|(key, _)| folder.starts_with(key))
                .collect();
            matching.sort_by_key(|(key, _)| {
                std::cmp::Reverse(std::path::Path::new(key).components().count())
            });
            layers.extend(matching.into_iter().map(|(_, layer)| layer));
            layers.push(&settings.layer);
        }
        layers.push(&self.project);
        layers.push(global);
        layers
    }

    /// The worktree path pattern at `repository`'s own level, falling back to the default.
    pub fn worktree_path(
        &self,
        global: &SettingsLayer,
        repository: &RepositoryId,
    ) -> WorktreePattern {
        self.layers(global, repository, "")
            .into_iter()
            .find_map(SettingsLayer::worktree_path)
            .cloned()
            .unwrap_or_default()
    }

    /// The command patterns an orchestrator of this project may run: the project's list when it
    /// sets one, else `global`'s, else none. The lists replace each other and are not merged.
    pub fn allowed_commands(&self, global: &SettingsLayer) -> AllowedCommands {
        self.project
            .allowed_commands()
            .or_else(|| global.allowed_commands())
            .cloned()
            .unwrap_or_default()
    }

    /// The model that judges this project's orchestrator commands: the project's when it sets
    /// one, else `global`'s, else none (the user is asked).
    pub fn command_check_model(&self, global: &SettingsLayer) -> Option<CheckModel> {
        self.project
            .command_check_model()
            .or_else(|| global.command_check_model())
            .cloned()
    }

    /// The command links are opened with for a session at `repository`'s level, or at the
    /// project's when `repository` is `None`, falling back to `global` and then to the default.
    pub fn link_opener(
        &self,
        global: &SettingsLayer,
        repository: Option<&RepositoryId>,
    ) -> LinkOpener {
        let repository = repository.and_then(|id| self.repositories.get(id));
        [
            repository.map(|settings| &settings.layer),
            Some(&self.project),
            Some(global),
        ]
        .into_iter()
        .flatten()
        .find_map(SettingsLayer::link_opener)
        .cloned()
        .unwrap_or_default()
    }

    /// The command files and folders are opened with for a session at `repository`'s level, or
    /// at the project's when `repository` is `None`, falling back to `global` and then to the
    /// default.
    pub fn file_opener(
        &self,
        global: &SettingsLayer,
        repository: Option<&RepositoryId>,
    ) -> FileOpener {
        self.own_file_opener(repository)
            .or_else(|| global.file_opener())
            .cloned()
            .unwrap_or_default()
    }

    /// The command files and folders are opened with as `repository` sets it, or else the
    /// project; `None` when neither does.
    pub(crate) fn own_file_opener(&self, repository: Option<&RepositoryId>) -> Option<&FileOpener> {
        repository
            .and_then(|id| self.repositories.get(id)?.layer.file_opener())
            .or_else(|| self.project.file_opener())
    }

    /// The notification events switched on for a session at `repository`'s level, or at the
    /// project's when `repository` is `None`, falling back to `global` and then to every event.
    pub fn notify(
        &self,
        global: &SettingsLayer,
        repository: Option<&RepositoryId>,
    ) -> NotifyEvents {
        let repository = repository.and_then(|id| self.repositories.get(id));
        [
            repository.map(|settings| &settings.layer),
            Some(&self.project),
            Some(global),
        ]
        .into_iter()
        .flatten()
        .find_map(SettingsLayer::notify)
        .cloned()
        .unwrap_or_default()
    }
}

/// The user's global settings from `config.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GlobalSettings {
    /// The global layer.
    pub layer: SettingsLayer,
    /// The user's home folder, used to expand a leading `~` in a worktree path.
    pub home: Option<MachinePath>,
    /// The temporary folder in every spelling a path may name it by: as the system names it
    /// and, when that differs, with its symbolic links resolved. A file an agent touches
    /// there never counts as outside its session's folder. Whoever composes the app resolves
    /// them, since the core reads no disk.
    pub temp_dirs: Vec<MachinePath>,
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::notify_event::NotifyEvent;

    fn commands_layer(level: Level, patterns: &[&str]) -> SettingsLayer {
        let patterns: Vec<String> = patterns.iter().map(|p| (*p).to_owned()).collect();
        let mut layer = SettingsLayer::default();
        layer
            .set_list(level, "allowed_commands", &patterns)
            .unwrap();
        layer
    }

    #[test]
    fn allowed_commands_is_a_global_and_project_list() {
        let mut layer = SettingsLayer::default();
        let patterns = vec!["jira *".to_owned()];
        for level in [Level::Global, Level::Project] {
            assert!(layer.set_list(level, "allowed_commands", &patterns).is_ok());
        }
        for level in [Level::Repository, Level::Folder] {
            assert_eq!(
                layer.set_list(level, "allowed_commands", &patterns),
                Err(SettingError::NotAtLevel {
                    key: "allowed_commands".into(),
                    level
                })
            );
        }
        assert_eq!(
            layer.set(Level::Global, "allowed_commands", "jira *"),
            Err(SettingError::NotAList("allowed_commands".into()))
        );
        assert!(matches!(
            layer.set_list(Level::Global, "allowed_commands", &["a; b".to_owned()]),
            Err(SettingError::CommandPattern(_))
        ));
        assert_eq!(SettingsLayer::default().allowed_commands(), None);
        assert!(layer.allowed_commands().is_some());
    }

    #[test]
    fn the_project_list_replaces_the_global_one() {
        let global = commands_layer(Level::Global, &["g *"]);
        let project = ProjectSettings {
            project: commands_layer(Level::Project, &["p *"]),
            ..ProjectSettings::default()
        };
        let none = ProjectSettings::default();
        let expected = |patterns: &[&str]| {
            let patterns: Vec<String> = patterns.iter().map(|p| (*p).to_owned()).collect();
            AllowedCommands::parse(&patterns).unwrap()
        };
        assert_eq!(project.allowed_commands(&global), expected(&["p *"]));
        assert_eq!(none.allowed_commands(&global), expected(&["g *"]));
        assert_eq!(
            project.allowed_commands(&SettingsLayer::default()),
            expected(&["p *"])
        );
        assert_eq!(
            none.allowed_commands(&SettingsLayer::default()),
            AllowedCommands::default()
        );
    }

    fn check_model_layer(level: Level, value: &str) -> SettingsLayer {
        let mut layer = SettingsLayer::default();
        layer.set(level, "command_check_model", value).unwrap();
        layer
    }

    #[test]
    fn a_check_model_is_backend_slash_model() {
        assert_eq!(
            CheckModel::parse("claude-main/haiku"),
            Ok(CheckModel {
                backend: "claude-main".into(),
                model: "haiku".into()
            })
        );
        assert_eq!(CheckModel::parse("a/b/c").unwrap().model, "b/c");
        assert_eq!(CheckModel::parse("a/b").unwrap().to_string(), "a/b");
        for bad in ["haiku", "/haiku", "claude-main/", ""] {
            assert_eq!(
                CheckModel::parse(bad),
                Err(SettingError::CheckModel(bad.into()))
            );
        }
        assert_eq!(
            SettingError::CheckModel("x".into()).to_string(),
            "command_check_model \"x\" must be <backend>/<model>"
        );
        let mut layer = SettingsLayer::default();
        for level in [Level::Global, Level::Project] {
            assert!(layer.set(level, "command_check_model", "a/b").is_ok());
        }
        for level in [Level::Repository, Level::Folder] {
            assert_eq!(
                layer.set(level, "command_check_model", "a/b"),
                Err(SettingError::NotAtLevel {
                    key: "command_check_model".into(),
                    level
                })
            );
        }
        assert_eq!(
            layer.set(Level::Global, "command_check_model", "x"),
            Err(SettingError::CheckModel("x".into()))
        );
        assert_eq!(
            layer.set_list(Level::Global, "command_check_model", &[]),
            Err(SettingError::NotAString("command_check_model".into()))
        );
        assert_eq!(SettingsLayer::default().command_check_model(), None);
        assert_eq!(layer.command_check_model().unwrap().backend, "a");
    }

    #[test]
    fn the_project_check_model_replaces_the_global_one() {
        let global = check_model_layer(Level::Global, "g/m");
        let project = ProjectSettings {
            project: check_model_layer(Level::Project, "p/m"),
            ..ProjectSettings::default()
        };
        let none = ProjectSettings::default();
        let backend = |model: Option<CheckModel>| model.map(|m| m.backend);
        assert_eq!(
            backend(project.command_check_model(&global)),
            Some("p".into())
        );
        assert_eq!(backend(none.command_check_model(&global)), Some("g".into()));
        assert_eq!(none.command_check_model(&SettingsLayer::default()), None);
    }

    fn layer_with(pattern: &str) -> SettingsLayer {
        let mut layer = SettingsLayer::default();
        layer.set(Level::Project, "worktree_path", pattern).unwrap();
        layer
    }

    fn id(name: &str) -> RepositoryId {
        RepositoryId::try_from(name).unwrap()
    }

    #[test]
    fn worktree_path_is_allowed_everywhere_but_in_a_folder() {
        let mut layer = SettingsLayer::default();
        for level in [Level::Global, Level::Project, Level::Repository] {
            assert!(layer.set(level, "worktree_path", "{repo}").is_ok());
        }
        assert_eq!(
            layer.set(Level::Folder, "worktree_path", "{repo}"),
            Err(SettingError::NotAtLevel {
                key: "worktree_path".into(),
                level: Level::Folder
            })
        );
        assert_eq!(
            layer.set(Level::Project, "colour", "x"),
            Err(SettingError::UnknownKey("colour".into()))
        );
        assert_eq!(
            layer.set(Level::Project, "worktree_path", "{nope}"),
            Err(SettingError::Pattern(PatternError::UnknownPlaceholder(
                "nope".into()
            )))
        );
    }

    fn opener_with(value: &str) -> SettingsLayer {
        let mut layer = SettingsLayer::default();
        layer.set(Level::Project, "link_opener", value).unwrap();
        layer
    }

    #[test]
    fn link_opener_is_allowed_everywhere_but_in_a_folder_and_must_name_a_program() {
        let mut layer = SettingsLayer::default();
        for level in [Level::Global, Level::Project, Level::Repository] {
            assert!(layer.set(level, "link_opener", "firefox").is_ok());
        }
        assert_eq!(
            layer.set(Level::Folder, "link_opener", "firefox"),
            Err(SettingError::NotAtLevel {
                key: "link_opener".into(),
                level: Level::Folder
            })
        );
        assert_eq!(
            layer.set(Level::Project, "link_opener", " "),
            Err(SettingError::LinkOpener(LinkOpenerError::Empty))
        );
        assert_eq!(layer.link_opener().unwrap().to_string(), "firefox");
        assert!(layer.worktree_path().is_none());
        assert!(SettingsLayer::default().link_opener().is_none());
    }

    #[test]
    fn the_link_opener_comes_from_the_repository_then_the_project_then_global() {
        let global = opener_with("g");
        let mut settings = ProjectSettings {
            project: opener_with("p"),
            ..ProjectSettings::default()
        };
        settings.repositories.insert(
            id("api"),
            RepositorySettings {
                layer: opener_with("r"),
                folders: BTreeMap::new(),
            },
        );
        settings
            .repositories
            .insert(id("web"), RepositorySettings::default());
        let opener = |settings: &ProjectSettings, global, repository: Option<&str>| {
            let repository = repository.map(id);
            settings
                .link_opener(global, repository.as_ref())
                .to_string()
        };

        assert_eq!(opener(&settings, &global, Some("api")), "r");
        assert_eq!(opener(&settings, &global, Some("web")), "p");
        assert_eq!(opener(&settings, &global, Some("docs")), "p");
        assert_eq!(opener(&settings, &global, None), "p");
        let unset = ProjectSettings::default();
        assert_eq!(opener(&unset, &global, Some("api")), "g");
        assert_eq!(
            opener(&unset, &SettingsLayer::default(), None),
            "the system's default handler"
        );
    }

    fn file_opener_with(value: &str) -> SettingsLayer {
        let mut layer = SettingsLayer::default();
        layer.set(Level::Project, "file_opener", value).unwrap();
        layer
    }

    #[test]
    fn file_opener_is_allowed_everywhere_but_in_a_folder() {
        let mut layer = SettingsLayer::default();
        for level in [Level::Global, Level::Project, Level::Repository] {
            assert!(layer.set(level, "file_opener", "code").is_ok());
        }
        assert_eq!(
            layer.set(Level::Folder, "file_opener", "code"),
            Err(SettingError::NotAtLevel {
                key: "file_opener".into(),
                level: Level::Folder
            })
        );
        assert_eq!(
            layer.set(Level::Project, "file_opener", " "),
            Err(SettingError::FileOpener(FileOpenerError::Empty))
        );
        assert_eq!(layer.file_opener().unwrap().to_string(), "code");
        assert!(layer.link_opener().is_none());
        assert!(SettingsLayer::default().file_opener().is_none());
    }

    #[test]
    fn file_opener_resolves_repository_then_project_then_global() {
        let global = file_opener_with("g");
        let mut settings = ProjectSettings {
            project: file_opener_with("p"),
            ..ProjectSettings::default()
        };
        settings.repositories.insert(
            id("api"),
            RepositorySettings {
                layer: file_opener_with("r"),
                folders: BTreeMap::new(),
            },
        );
        settings
            .repositories
            .insert(id("web"), RepositorySettings::default());
        let opener = |settings: &ProjectSettings, global, repository: Option<&str>| {
            let repository = repository.map(id);
            settings
                .file_opener(global, repository.as_ref())
                .to_string()
        };

        assert_eq!(opener(&settings, &global, Some("api")), "r");
        assert_eq!(opener(&settings, &global, Some("web")), "p");
        assert_eq!(opener(&settings, &global, Some("docs")), "p");
        assert_eq!(opener(&settings, &global, None), "p");
        let unset = ProjectSettings::default();
        assert_eq!(opener(&unset, &global, Some("api")), "g");
        assert_eq!(
            opener(&unset, &SettingsLayer::default(), None),
            "the system's default handler"
        );
    }

    fn notify_with(names: &[&str]) -> SettingsLayer {
        let mut layer = SettingsLayer::default();
        let names: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
        layer.set_list(Level::Project, "notify", &names).unwrap();
        layer
    }

    #[test]
    fn notify_is_a_list_setting() {
        let mut layer = SettingsLayer::default();
        layer
            .set_list(Level::Project, "notify", &["idle".into()])
            .unwrap();
        let events = layer.notify().unwrap();
        assert!(events.contains(NotifyEvent::Idle));
        assert!(!events.contains(NotifyEvent::Running));
        assert_eq!(
            layer.set(Level::Project, "notify", "idle"),
            Err(SettingError::NotAList("notify".into()))
        );
        assert_eq!(
            layer.set_list(Level::Global, "link_opener", &[]),
            Err(SettingError::NotAString("link_opener".into()))
        );
        assert_eq!(
            layer.set_list(Level::Project, "colour", &[]),
            Err(SettingError::UnknownKey("colour".into()))
        );
        assert_eq!(
            layer.set_list(Level::Project, "notify", &["nope".into()]),
            Err(SettingError::Notify(NotifyEventError::Unknown(
                "nope".into()
            )))
        );
        assert!(SettingsLayer::default().notify().is_none());
        assert_eq!(
            SettingError::NotAList("notify".into()).to_string(),
            "notify must be a list of strings"
        );
        assert_eq!(
            SettingError::NotAString("link_opener".into()).to_string(),
            "link_opener must be a string"
        );
    }

    #[test]
    fn backends_and_models_are_project_lists() {
        let mut layer = SettingsLayer::default();
        assert!(layer.backends().is_none());
        assert!(layer.models().is_none());
        layer
            .set_list(Level::Project, "backends", &["claude-work".into()])
            .unwrap();
        assert_eq!(layer.backends(), Some(&["claude-work".to_owned()][..]));
        layer
            .set_list(Level::Project, "models", &["claude-work/opus".into()])
            .unwrap();
        assert_eq!(layer.models(), Some(&["claude-work/opus".to_owned()][..]));
        for key in ["backends", "models"] {
            for level in [Level::Global, Level::Repository, Level::Folder] {
                assert_eq!(
                    layer.set_list(level, key, &[]),
                    Err(SettingError::NotAtLevel {
                        key: key.into(),
                        level
                    })
                );
            }
            assert_eq!(
                layer.set(Level::Project, key, "x"),
                Err(SettingError::NotAList(key.into()))
            );
        }
        for bad in ["opus", "claude/", "/opus"] {
            assert_eq!(
                layer.set_list(Level::Project, "models", &[bad.into()]),
                Err(SettingError::ModelEntry(bad.into()))
            );
        }
        assert_eq!(
            SettingError::ModelEntry("opus".into()).to_string(),
            "models entry \"opus\" must be <backend>/<model>"
        );
    }

    #[test]
    fn notify_cannot_be_set_for_a_folder() {
        let mut layer = SettingsLayer::default();
        for level in [Level::Global, Level::Project, Level::Repository] {
            assert!(layer.set_list(level, "notify", &[]).is_ok());
        }
        assert_eq!(
            layer.set_list(Level::Folder, "notify", &[]),
            Err(SettingError::NotAtLevel {
                key: "notify".into(),
                level: Level::Folder
            })
        );
        assert_eq!(
            layer.set(Level::Folder, "notify", "idle"),
            Err(SettingError::NotAtLevel {
                key: "notify".into(),
                level: Level::Folder
            })
        );
    }

    #[test]
    fn notify_resolves_like_link_opener() {
        let only = |events: &NotifyEvents, wanted: NotifyEvent| {
            NotifyEvent::ALL
                .into_iter()
                .all(|event| events.contains(event) == (event == wanted))
        };
        let global = notify_with(&["running"]);
        let mut settings = ProjectSettings {
            project: notify_with(&["idle"]),
            ..ProjectSettings::default()
        };
        settings.repositories.insert(
            id("api"),
            RepositorySettings {
                layer: notify_with(&["failed"]),
                folders: BTreeMap::new(),
            },
        );
        settings
            .repositories
            .insert(id("web"), RepositorySettings::default());

        assert!(only(
            &settings.notify(&global, Some(&id("api"))),
            NotifyEvent::Failed
        ));
        assert!(only(&settings.notify(&global, None), NotifyEvent::Idle));
        assert!(only(
            &settings.notify(&global, Some(&id("web"))),
            NotifyEvent::Idle
        ));
        let unset = ProjectSettings::default();
        assert!(only(
            &unset.notify(&global, Some(&id("api"))),
            NotifyEvent::Running
        ));
        assert_eq!(
            unset.notify(&SettingsLayer::default(), None),
            NotifyEvents::default()
        );
    }

    #[test]
    fn a_rejected_value_leaves_the_layer_unchanged() {
        let mut layer = layer_with("/a/{branch}");
        layer.set(Level::Project, "worktree_path", "{").unwrap_err();
        assert_eq!(layer.worktree_path().unwrap().as_str(), "/a/{branch}");
        assert!(SettingsLayer::default().worktree_path().is_none());
    }

    #[test]
    fn errors_and_levels_read_as_sentences() {
        assert_eq!(
            SettingError::UnknownKey("colour".into()).to_string(),
            "unknown setting colour"
        );
        assert_eq!(
            SettingError::NotAtLevel {
                key: "worktree_path".into(),
                level: Level::Folder
            }
            .to_string(),
            "worktree_path cannot be set for a folder"
        );
        let names: Vec<_> = [
            Level::Global,
            Level::Project,
            Level::Repository,
            Level::Folder,
        ]
        .iter()
        .map(ToString::to_string)
        .collect();
        assert_eq!(names, ["global", "project", "repository", "folder"]);
    }

    #[test]
    fn the_most_specific_layer_wins() {
        let global = layer_with("/g/{branch}");
        let mut settings = ProjectSettings {
            project: layer_with("/p/{branch}"),
            ..ProjectSettings::default()
        };
        settings.repositories.insert(
            id("api"),
            RepositorySettings {
                layer: layer_with("/r/{branch}"),
                folders: BTreeMap::new(),
            },
        );
        assert_eq!(
            settings.worktree_path(&global, &id("api")).as_str(),
            "/r/{branch}"
        );
        assert_eq!(
            settings.worktree_path(&global, &id("web")).as_str(),
            "/p/{branch}"
        );
        assert_eq!(
            ProjectSettings::default()
                .worktree_path(&global, &id("web"))
                .as_str(),
            "/g/{branch}"
        );
        assert_eq!(
            ProjectSettings::default().worktree_path(&SettingsLayer::default(), &id("web")),
            WorktreePattern::default()
        );
    }

    #[test]
    fn a_repository_without_a_pattern_falls_through_to_the_project() {
        let mut settings = ProjectSettings {
            project: layer_with("/p/{branch}"),
            ..ProjectSettings::default()
        };
        settings
            .repositories
            .insert(id("api"), RepositorySettings::default());
        assert_eq!(
            settings
                .worktree_path(&SettingsLayer::default(), &id("api"))
                .as_str(),
            "/p/{branch}"
        );
    }

    #[test]
    fn a_deeper_folder_comes_before_a_shallower_one() {
        let global = SettingsLayer::default();
        let services = layer_with("/s");
        let auth = layer_with("/a");
        let repo = layer_with("/r");
        let project = layer_with("/p");
        let mut folders = BTreeMap::new();
        folders.insert("services".to_owned(), services.clone());
        folders.insert("services/auth".to_owned(), auth.clone());
        let mut settings = ProjectSettings {
            project: project.clone(),
            ..ProjectSettings::default()
        };
        settings.repositories.insert(
            id("api"),
            RepositorySettings {
                layer: repo.clone(),
                folders,
            },
        );

        let layers = settings.layers(&global, &id("api"), "services/auth/db");
        assert_eq!(layers, vec![&auth, &services, &repo, &project, &global]);
        let layers = settings.layers(&global, &id("api"), "services");
        assert_eq!(layers, vec![&services, &repo, &project, &global]);
        let layers = settings.layers(&global, &id("api"), "servicesx");
        assert_eq!(layers, vec![&repo, &project, &global]);
        let layers = settings.layers(&global, &id("web"), "services");
        assert_eq!(layers, vec![&project, &global]);
    }
}
