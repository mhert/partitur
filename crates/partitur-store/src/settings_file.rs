//! A project's `settings.toml`: its template and how it is read.
//!
//! The file has the sections `[project]`, `[repository.<name>]` and
//! `[repository.<name>.folder."<path>"]`. Every setting value is a string, but the lists of
//! `notify`, `allowed_commands`, `backends` and `models`, which are lists of strings. Reading reports the first
//! mistake with the section it is in, so the user can find it in the file, and, for a project or
//! repository setting, as the section and key it is at.
//!
//! The settings dialog edits the file in place, keeping its comments, the template's text and
//! the folder sections, and what it writes applies at once; the file can still be edited by
//! hand, and the dialog reads it again whenever it opens.

use partitur_core::{
    Level, ProjectSettings, RepositoryId, RepositorySettings, Scope, SettingsLayer,
};
use toml::{Table, Value};

/// What a new `settings.toml` contains: comments only, so every setting stays at its default.
pub const SETTINGS_TEMPLATE: &str = r#"# Settings for this project. They override config.toml and are overridden by
# more specific sections below. Remove the leading # of a line to use it.
#
# Three kinds of section exist, from least to most specific:
#
#   [project]                                    the whole project
#   [repository.<name>]                          one repository of the project
#   [repository.<name>.folder."<path>"]          a folder inside a repository
#
# worktree_path decides where the worktree of a branch is created. It may use the
# placeholders {repo_path} (the repository's folder), {repo} (its name), {project}
# (the project's name) and {branch} (the branch name). When no section sets it, the
# pattern is {repo_path}/../{repo}-wt/{branch}. Only a leading ~ or ~/ stands for the
# home folder. worktree_path cannot be set for a folder.
#
# link_opener is the command a clicked link is opened with. It is split on spaces
# and the link is added as the last argument. When no section sets it, links open
# with the system's default handler (open on macOS, xdg-open on Linux). link_opener
# cannot be set for a folder.
#
# file_opener is the command a clicked file or folder is opened with. It is split on
# spaces. When it contains {path} and {line}, they are replaced by the absolute path and
# the line the link points at (1 when it names none); otherwise the path is added as the
# last argument. When no section sets it, files and folders open with the system's
# default handler. file_opener cannot be set for a folder.
#
# notify lists the events a desktop notification is sent for: permission, question,
# gate, proposal, running, idle, failed and interrupted, and, for the children of an
# orchestrator, child_permission, child_question, child_gate, child_running, child_idle,
# child_failed and child_interrupted. When no section sets it, every event notifies. A
# list replaces the one of a less specific section, and [] turns notifications off.
# notify cannot be set for a folder.
#
# allowed_commands lists command patterns an orchestrator may run without asking, besides
# its built-in read-only commands. Each is one command, matched word by word; a * as the
# last word matches any remaining words and a * inside a word any run of characters. A
# list replaces the one of config.toml. It can only be set in [project].
#
# command_check_model names the model that judges an orchestrator's commands that no list
# allows, as "<backend>/<model>"; without one the user is asked. It overrides config.toml's
# and can only be set in [project].
#
# backends and models restrict what an agent may suggest for a proposed session and what its
# proposal card offers. backends lists backends of config.toml by name; models lists
# "<backend>/<model>" entries, and a backend named there offers only those models. When
# unset, every backend and every model is allowed. They can only be set in [project].
#
# [project]
# worktree_path = "~/worktrees/{project}/{repo}/{branch}"
# link_opener = "firefox -P work"
# file_opener = "code -g {path}:{line}"
# notify = ["permission", "question", "gate", "proposal"]
# allowed_commands = ["jira issue move *"]
# command_check_model = "claude-main/haiku"
# backends = ["claude-work"]
# models = ["claude-work/opus", "claude-work/sonnet"]
#
# [repository.api]
# worktree_path = "{repo_path}/../api-trees/{branch}"
# link_opener = "chromium --new-window"
"#;

/// A mistake in a `settings.toml`.
///
/// Its text is the whole sentence, for example
/// `[repository.api] worktree_path cannot be set for a folder`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{text}")]
pub struct SettingsParseError {
    /// The whole sentence, with the label of its section.
    pub text: String,
    /// The sentence without the label; the same as `text` when the mistake has no place.
    pub detail: String,
    /// The section and the key, as written, of the setting at fault. A mistake in a folder
    /// section, in the structure of the file or in its TOML has none.
    pub at: Option<(Scope, String)>,
}

impl SettingsParseError {
    /// A mistake that no setting of `[project]` or `[repository.<name>]` is at fault for.
    fn elsewhere(text: String) -> Self {
        Self {
            detail: text.clone(),
            text,
            at: None,
        }
    }

    /// A mistake in the setting `key` of the section `label`, which is `scope` when it is a
    /// project or repository section and `None` for a folder.
    fn in_setting(label: &str, scope: Option<&Scope>, key: &str, detail: String) -> Self {
        let text = format!("{label} {detail}");
        match scope {
            Some(scope) => Self {
                text,
                detail,
                at: Some((scope.clone(), key.to_owned())),
            },
            None => Self::elsewhere(text),
        }
    }
}

/// Reads the text of a `settings.toml`.
///
/// # Errors
///
/// Returns the first mistake, naming the section it is in, for example
/// `[repository.api] worktree_path cannot be set for a folder`.
pub fn parse_settings(text: &str) -> Result<ProjectSettings, SettingsParseError> {
    let table: Table = text
        .parse()
        .map_err(|error: toml::de::Error| SettingsParseError::elsewhere(error.to_string()))?;
    let mut settings = ProjectSettings::default();
    for (name, value) in &table {
        match name.as_str() {
            "project" => {
                let section = section_table("[project]", value)?;
                fill(
                    &mut settings.project,
                    Level::Project,
                    "[project]",
                    Some(&Scope::Project),
                    section,
                )?;
            }
            "repository" => {
                for (repo, value) in section_table("[repository]", value)? {
                    let path = format!("repository.{repo}");
                    let label = format!("[{path}]");
                    let id = RepositoryId::try_from(repo.as_str()).map_err(|error| {
                        SettingsParseError::elsewhere(format!("{label} {error}"))
                    })?;
                    let section = section_table(&label, value)?;
                    let read = repository(&path, &id, section)?;
                    settings.repositories.insert(id, read);
                }
            }
            other => {
                return Err(SettingsParseError::elsewhere(format!(
                    "unknown section [{other}]"
                )));
            }
        }
    }
    Ok(settings)
}

/// Reads the section `[path]` of the repository `id` and the folder sections below it.
fn repository(
    path: &str,
    id: &RepositoryId,
    section: &Table,
) -> Result<RepositorySettings, SettingsParseError> {
    let mut settings = RepositorySettings::default();
    fill(
        &mut settings.layer,
        Level::Repository,
        &format!("[{path}]"),
        Some(&Scope::Repository(id.clone())),
        section,
    )?;
    if let Some(folders) = section.get("folder") {
        let folders = section_table(&format!("[{path}.folder]"), folders)?;
        for (folder, value) in folders {
            let label = format!("[{path}.folder.\"{folder}\"]");
            let mut layer = SettingsLayer::default();
            fill(
                &mut layer,
                Level::Folder,
                &label,
                None,
                section_table(&label, value)?,
            )?;
            settings.folders.insert(folder.clone(), layer);
        }
    }
    Ok(settings)
}

/// Sets every setting of `section` in `layer`; a repository's `folder` table is not a setting.
/// `scope` is where the section is, `None` for a folder.
fn fill(
    layer: &mut SettingsLayer,
    level: Level,
    label: &str,
    scope: Option<&Scope>,
    section: &Table,
) -> Result<(), SettingsParseError> {
    for (key, value) in section {
        if level == Level::Repository && key == "folder" {
            continue;
        }
        let mistake = |detail: String| SettingsParseError::in_setting(label, scope, key, detail);
        match value {
            Value::String(value) => layer.set(level, key, value),
            Value::Array(items) => {
                let strings: Option<Vec<String>> = items
                    .iter()
                    .map(|item| item.as_str().map(str::to_owned))
                    .collect();
                let Some(strings) = strings else {
                    return Err(mistake(format!("{key} must be a list of strings")));
                };
                layer.set_list(level, key, &strings)
            }
            _ => return Err(mistake(format!("{key} must be a string"))),
        }
        .map_err(|error| mistake(error.to_string()))?;
    }
    Ok(())
}

fn section_table<'a>(label: &str, value: &'a Value) -> Result<&'a Table, SettingsParseError> {
    value
        .as_table()
        .ok_or_else(|| SettingsParseError::elsewhere(format!("{label} must be a section")))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use partitur_core::{NotifyEvent, Scope, WorktreePattern};

    use super::*;

    #[test]
    fn every_level_of_the_file_is_read() {
        let s = parse_settings(
            "[project]\nworktree_path = \"~/wt/{project}/{repo}/{branch}\"\n\
             [repository.api]\nworktree_path = \"{repo_path}/../api-trees/{branch}\"\n\
             [repository.api.folder.\"services/auth\"]\n\
             [repository.web]\nworktree_path = \"/trees/{branch}\"\n",
        )
        .unwrap();
        assert_eq!(
            s.project.worktree_path().map(WorktreePattern::as_str),
            Some("~/wt/{project}/{repo}/{branch}")
        );
        let api = &s.repositories[&RepositoryId::try_from("api").unwrap()];
        assert_eq!(
            api.layer.worktree_path().map(WorktreePattern::as_str),
            Some("{repo_path}/../api-trees/{branch}")
        );
        assert!(api.folders.contains_key("services/auth"));
        let web = &s.repositories[&RepositoryId::try_from("web").unwrap()];
        assert_eq!(
            web.layer.worktree_path().map(WorktreePattern::as_str),
            Some("/trees/{branch}")
        );
        assert!(web.folders.is_empty());
    }

    #[test]
    fn file_opener_is_read_for_the_project_and_a_repository() {
        let s = parse_settings(
            "[project]\nfile_opener = \"code -g {path}:{line}\"\n\
             [repository.api]\nfile_opener = \"zed\"\n",
        )
        .unwrap();
        assert_eq!(
            s.project.file_opener().map(ToString::to_string).as_deref(),
            Some("code -g {path}:{line}")
        );
        let api = &s.repositories[&RepositoryId::try_from("api").unwrap()];
        assert_eq!(
            api.layer.file_opener().map(ToString::to_string).as_deref(),
            Some("zed")
        );
        for (text, detail) in [
            (
                "[project]\nfile_opener = \"\"\n",
                "[project] file_opener names no program",
            ),
            (
                "[project]\nfile_opener = \"x {nope}\"\n",
                "[project] unknown placeholder {nope} in file_opener; use {path} or {line}",
            ),
            (
                "[repository.api.folder.\"a\"]\nfile_opener = \"x\"\n",
                "[repository.api.folder.\"a\"] file_opener cannot be set for a folder",
            ),
        ] {
            assert_eq!(parse_settings(text).unwrap_err().to_string(), detail);
        }
    }

    #[test]
    fn link_opener_is_read_for_the_project_and_a_repository() {
        let s = parse_settings(
            "[project]\nlink_opener = \"firefox -P work\"\n\
             [repository.api]\nlink_opener = \"chromium\"\n",
        )
        .unwrap();
        assert_eq!(
            s.project.link_opener().map(ToString::to_string).as_deref(),
            Some("firefox -P work")
        );
        let api = &s.repositories[&RepositoryId::try_from("api").unwrap()];
        assert_eq!(
            api.layer.link_opener().map(ToString::to_string).as_deref(),
            Some("chromium")
        );
        for (text, detail) in [
            (
                "[project]\nlink_opener = \"\"\n",
                "[project] link_opener names no program",
            ),
            (
                "[repository.api.folder.\"a\"]\nlink_opener = \"x\"\n",
                "[repository.api.folder.\"a\"] link_opener cannot be set for a folder",
            ),
        ] {
            assert_eq!(parse_settings(text).unwrap_err().to_string(), detail);
        }
    }

    #[test]
    fn notify_is_read_as_a_list() {
        // The former word `done` is still read, as `idle`.
        let s = parse_settings("[project]\nnotify = [\"done\", \"idle\"]\n").unwrap();
        let events = s.project.notify().unwrap();
        assert!(events.contains(NotifyEvent::Idle));
        assert!(!events.contains(NotifyEvent::Running));
        let s = parse_settings("[repository.api]\nnotify = []\n").unwrap();
        let api = &s.repositories[&RepositoryId::try_from("api").unwrap()];
        assert!(!api.layer.notify().unwrap().contains(NotifyEvent::Idle));
    }

    #[test]
    fn allowed_commands_is_read_as_a_list() {
        let s = parse_settings("[project]\nallowed_commands = [\"jira issue move *\"]\n").unwrap();
        let allowed = s.project.allowed_commands().unwrap();
        assert!(partitur_core::passes("jira issue move A-1 Done", allowed));
        assert!(!partitur_core::passes("jira issue delete A-1", allowed));
        assert_eq!(
            parse_settings("[project]\nallowed_commands = [\"a; b\"]\n")
                .unwrap_err()
                .to_string(),
            "[project] allowed_commands entry \"a; b\" is not a command pattern"
        );
        assert!(parse_settings("[repository.api]\nallowed_commands = []\n").is_err());
    }

    #[test]
    fn a_notify_that_is_not_a_list_says_where() {
        assert_eq!(
            parse_settings("[repository.api]\nnotify = \"idle\"\n")
                .unwrap_err()
                .to_string(),
            "[repository.api] notify must be a list of strings"
        );
    }

    #[test]
    fn a_list_of_non_strings_says_where() {
        assert_eq!(
            parse_settings("[project]\nnotify = [1]\n")
                .unwrap_err()
                .to_string(),
            "[project] notify must be a list of strings"
        );
    }

    #[test]
    fn a_list_for_a_string_setting_and_an_unknown_event_say_where() {
        assert_eq!(
            parse_settings("[project]\nlink_opener = [\"x\"]\n")
                .unwrap_err()
                .to_string(),
            "[project] link_opener must be a string"
        );
        assert_eq!(
            parse_settings("[project]\nnotify = [\"child_proposal\"]\n")
                .unwrap_err()
                .to_string(),
            "[project] unknown notification event child_proposal"
        );
    }

    #[test]
    fn a_bad_file_says_where() {
        for (text, detail) in [
            ("[projekt]\n", "unknown section [projekt]"),
            (
                "[project]\nworktree_path = 3\n",
                "[project] worktree_path must be a string",
            ),
            (
                "[project]\nnope = \"x\"\n",
                "[project] unknown setting nope",
            ),
            (
                "[repository.api.folder.\"a\"]\nworktree_path = \"x\"\n",
                "[repository.api.folder.\"a\"] worktree_path cannot be set for a folder",
            ),
            (
                "[repository.api]\nworktree_path = 3\n",
                "[repository.api] worktree_path must be a string",
            ),
            (
                "[project]\nworktree_path = \"{title}\"\n",
                "[project] unknown placeholder {title}",
            ),
            ("project = 3\n", "[project] must be a section"),
            ("repository = 3\n", "[repository] must be a section"),
            (
                "[repository]\napi = 3\n",
                "[repository.api] must be a section",
            ),
            (
                "[repository.api]\nfolder = 3\n",
                "[repository.api.folder] must be a section",
            ),
            (
                "[repository.api.folder]\na = 3\n",
                "[repository.api.folder.\"a\"] must be a section",
            ),
            (
                "[repository.\"a/b\"]\n",
                "[repository.a/b] repository id must be",
            ),
            ("[project\n", ""),
        ] {
            let error = parse_settings(text).unwrap_err().to_string();
            assert!(error.starts_with(detail), "{text}: {error}");
            assert!(!detail.is_empty() || !error.is_empty(), "{text}");
        }
    }

    #[test]
    fn a_mistake_in_a_setting_names_its_section_and_key() {
        let error = parse_settings("[repository.api]\nworktree_path = 3\n").unwrap_err();
        assert_eq!(
            error.to_string(),
            "[repository.api] worktree_path must be a string"
        );
        assert_eq!(error.detail, "worktree_path must be a string");
        assert_eq!(
            error.at,
            Some((
                Scope::Repository(RepositoryId::try_from("api").unwrap()),
                "worktree_path".into()
            ))
        );
        assert_eq!(
            parse_settings("[project]\nnope = \"x\"\n").unwrap_err().at,
            Some((Scope::Project, "nope".into()))
        );
    }

    #[test]
    fn a_mistake_outside_a_setting_has_no_place() {
        for text in [
            "[projekt]\n",
            "[repository.api.folder.\"a\"]\nlink_opener = \"x\"\n",
            "[project\n",
        ] {
            let error = parse_settings(text).unwrap_err();
            assert_eq!(
                (error.at, error.detail.as_str()),
                (None, error.text.as_str()),
                "{text}"
            );
        }
    }

    #[test]
    fn the_template_parses_to_nothing() {
        assert_eq!(
            parse_settings(SETTINGS_TEMPLATE).unwrap(),
            ProjectSettings::default()
        );
        assert!(
            SETTINGS_TEMPLATE
                .lines()
                .all(|line| line.is_empty() || line.starts_with('#'))
        );
        for key in ["backends", "models"] {
            assert!(
                SETTINGS_TEMPLATE
                    .lines()
                    .any(|line| line.starts_with(&format!("# {key} = [")))
                    && SETTINGS_TEMPLATE.contains(&format!("{key} ")),
                "{key}"
            );
        }
    }
}
