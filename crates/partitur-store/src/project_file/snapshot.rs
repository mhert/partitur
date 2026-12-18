//! Snapshots of a project's `settings.toml`: what the settings dialog shows of the file and
//! what the core runs with when the file applies.
//!
//! [`project_snapshot`] reads the file's text twice. As a TOML document it gives the
//! [`ProjectValues`], leniently: every key that has the right type, so that the dialog still
//! shows a file Partitur refuses. Validated as the store validates it, it gives the
//! [`ProjectSettings`], or the [`ProjectProblem`] that keeps the file from applying.

use std::path::Path;

use crate::{SettingsParseError, parse_settings};
use partitur_core::{
    ConfigFileError, Fingerprint, LayerValues, ProjectId, ProjectKey, ProjectProblem,
    ProjectProblemAt, ProjectSettings, ProjectSnapshot, ProjectValues, RepositoryId, Scope,
    StoreError,
};
use toml_edit::{DocumentMut, Item};

use crate::toml_text::{fingerprint, syntax};

/// The snapshot of the settings file of `project` at `path` with the text `text`; `None` is a
/// file that does not exist, which holds nothing and applies the defaults.
///
/// A text that is valid TOML always gives a snapshot: its values are every key with the right
/// type, and it applies unless it fails the validation of the store, in which case `applied`
/// holds the problem.
///
/// # Errors
///
/// Returns [`ConfigFileError::Syntax`] when `text` is not valid TOML, with the line and column
/// (both counted from one) the parser objected at.
pub fn project_snapshot(
    project: &ProjectId,
    path: &Path,
    text: Option<&str>,
) -> Result<ProjectSnapshot, ConfigFileError> {
    let Some(text) = text else {
        return Ok(ProjectSnapshot {
            project: project.clone(),
            path: path.to_path_buf(),
            fingerprint: Fingerprint::MISSING,
            values: ProjectValues::default(),
            applied: Ok(ProjectSettings::default()),
        });
    };
    let doc: DocumentMut = text.parse().map_err(|error| syntax(text, &error))?;
    Ok(ProjectSnapshot {
        project: project.clone(),
        path: path.to_path_buf(),
        fingerprint: fingerprint(Some(text.as_bytes())),
        values: values(&doc),
        applied: parse_settings(text).map_err(|error| problem(path, error)),
    })
}

/// The problem `error` of the file at `path` is to the settings dialog.
fn problem(path: &Path, error: SettingsParseError) -> ProjectProblem {
    let at = error
        .at
        .as_ref()
        .and_then(|(scope, key)| {
            let key = ProjectKey::named(key)?;
            let allowed = match scope {
                Scope::Project => true,
                Scope::Repository(_) => key.at_repository(),
            };
            allowed.then(|| ProjectProblemAt::Setting {
                scope: scope.clone(),
                key,
            })
        })
        .unwrap_or(ProjectProblemAt::File);
    ProjectProblem {
        at,
        message: error.detail,
        reason: StoreError::Corrupt {
            path: path.to_path_buf(),
            detail: error.text,
        }
        .to_string(),
    }
}

/// The values of the document `doc`: every key with the right type of `[project]` and of each
/// `[repository.<name>]`; folder sections are skipped.
fn values(doc: &DocumentMut) -> ProjectValues {
    let project = doc
        .get("project")
        .and_then(Item::as_table_like)
        .map(|section| layer(section, true))
        .unwrap_or_default();
    let repositories = doc
        .get("repository")
        .and_then(Item::as_table_like)
        .map(|table| {
            table
                .iter()
                .filter(|(name, _)| RepositoryId::try_from(*name).is_ok())
                .filter_map(|(name, item)| {
                    Some((name.to_owned(), layer(item.as_table_like()?, false)))
                })
                .collect()
        })
        .unwrap_or_default();
    ProjectValues {
        project,
        repositories,
    }
}

/// The values of the section `section`; `rules` tells whether it may set the keys of the
/// project alone: `command_check_model`, `backends` and `models`.
fn layer(section: &dyn toml_edit::TableLike, rules: bool) -> LayerValues {
    let string = |key: &str| section.get(key).and_then(Item::as_str).map(str::to_owned);
    let strings = |key: &str| {
        section.get(key).and_then(|item| {
            item.as_array()?
                .iter()
                .map(|value| value.as_str().map(str::to_owned))
                .collect::<Option<Vec<_>>>()
        })
    };
    LayerValues {
        worktree_path: string("worktree_path"),
        link_opener: string("link_opener"),
        file_opener: string("file_opener"),
        command_check_model: if rules {
            string("command_check_model")
        } else {
            None
        },
        notify: strings("notify"),
        backends: if rules { strings("backends") } else { None },
        models: if rules { strings("models") } else { None },
    }
}

#[cfg(test)]
mod tests;
