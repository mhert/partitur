#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;

use partitur_core::{
    ConfigFileError, Fingerprint, LayerValues, ProjectId, ProjectKey, ProjectProblem,
    ProjectProblemAt, ProjectSettings, RepositoryId, Scope,
};

use super::project_snapshot;
use crate::toml_text::fingerprint;

fn path() -> PathBuf {
    PathBuf::from("/data/p/settings.toml")
}

fn api() -> Scope {
    Scope::Repository(RepositoryId::try_from("api").unwrap())
}

/// The problem of a file that parses as TOML.
fn problem_of(text: &str) -> ProjectProblem {
    project_snapshot(&ProjectId::new(), &path(), Some(text))
        .unwrap()
        .applied
        .unwrap_err()
}

#[test]
fn a_missing_file_falls_back_everywhere() {
    let project = ProjectId::new();

    let snap = project_snapshot(&project, &path(), None).unwrap();

    assert_eq!(snap.project, project);
    assert_eq!(snap.path, path());
    assert_eq!(snap.fingerprint, Fingerprint::MISSING);
    assert!(snap.values.project == LayerValues::default() && snap.values.repositories.is_empty());
    assert_eq!(snap.applied, Ok(ProjectSettings::default()));
}

#[test]
fn a_valid_file_gives_values_and_settings() {
    let text = "[project]\nlink_opener = \"a\"\ncommand_check_model = \"claude/haiku\"\nbackends = [\"claude\"]\nmodels = [\"claude/opus\"]\n\
                [repository.api]\nnotify = [\"done\"]\nfile_opener = \"code\"\n\
                worktree_path = \"w\"\n";

    let snap = project_snapshot(&ProjectId::new(), &path(), Some(text)).unwrap();

    assert_eq!(snap.fingerprint, fingerprint(Some(text.as_bytes())));
    assert_eq!(snap.values.project.link_opener.as_deref(), Some("a"));
    assert_eq!(
        snap.values.project.command_check_model.as_deref(),
        Some("claude/haiku")
    );
    assert_eq!(
        snap.values.project.backends,
        Some(vec!["claude".to_owned()])
    );
    assert_eq!(
        snap.values.project.models,
        Some(vec!["claude/opus".to_owned()])
    );
    let layer = snap.values.repositories.get("api").unwrap();
    assert_eq!(layer.notify, Some(vec!["done".to_owned()]));
    assert_eq!(layer.file_opener.as_deref(), Some("code"));
    assert_eq!(layer.worktree_path.as_deref(), Some("w"));
    assert_eq!(layer.backends, None);
    assert!(snap.applied.is_ok());
}

#[test]
fn values_are_read_leniently_from_an_invalid_file() {
    let text = "[project]\nlink_opener = \"a\"\nnotify = [\"nope\"]\n";

    let snap = project_snapshot(&ProjectId::new(), &path(), Some(text)).unwrap();

    assert_eq!(snap.values.project.link_opener.as_deref(), Some("a"));
    assert!(snap.applied.is_err());
}

#[test]
fn a_bad_setting_is_a_problem_at_it() {
    let problem = problem_of("[repository.api]\nnotify = [\"nope\"]\n");

    assert_eq!(
        problem.at,
        ProjectProblemAt::Setting {
            scope: api(),
            key: ProjectKey::Notify,
        }
    );
    assert_eq!(problem.message, "unknown notification event nope");
    assert_eq!(
        problem.reason,
        "/data/p/settings.toml is corrupt: [repository.api] unknown notification event nope"
    );
}

#[test]
fn a_bad_project_setting_is_a_problem_at_the_project() {
    let problem = problem_of("[project]\nnotify = [\"nope\"]\n");

    assert_eq!(
        problem.at,
        ProjectProblemAt::Setting {
            scope: Scope::Project,
            key: ProjectKey::Notify,
        }
    );
}

#[test]
fn backends_in_a_repository_and_unknown_keys_are_file_problems() {
    assert_eq!(
        problem_of("[repository.api]\nbackends = [\"x\"]\n").at,
        ProjectProblemAt::File
    );
    assert_eq!(
        problem_of("[project]\ncolour = \"red\"\n").at,
        ProjectProblemAt::File
    );
}

#[test]
fn a_malformed_check_model_is_a_problem_at_it_and_a_repository_has_none() {
    let problem = problem_of("[project]\ncommand_check_model = \"haiku\"\n");
    assert_eq!(
        problem.at,
        ProjectProblemAt::Setting {
            scope: Scope::Project,
            key: ProjectKey::CommandCheckModel,
        }
    );
    let snap = project_snapshot(
        &ProjectId::new(),
        &path(),
        Some("[repository.api]\ncommand_check_model = \"a/b\"\n"),
    )
    .unwrap();
    assert_eq!(
        snap.values
            .repositories
            .get("api")
            .unwrap()
            .command_check_model,
        None
    );
    assert!(snap.applied.is_err());
}

#[test]
fn a_syntax_error_has_line_and_column() {
    let error =
        project_snapshot(&ProjectId::new(), &path(), Some("[project]\nnotify = \n")).unwrap_err();

    assert!(
        matches!(
            error,
            ConfigFileError::Syntax {
                line: 2,
                column: 10,
                ..
            }
        ),
        "{error:?}"
    );
}

#[test]
fn folder_sections_are_not_values() {
    let text = "[repository.api]\nlink_opener = \"a\"\n\
                [repository.api.folder.\"web\"]\nlink_opener = \"b\"\n";

    let snap = project_snapshot(&ProjectId::new(), &path(), Some(text)).unwrap();

    let layer = snap.values.repositories.get("api").unwrap();
    assert_eq!(layer.link_opener.as_deref(), Some("a"));
    assert_eq!(snap.values.repositories.len(), 1);
}
