#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use crate::testing::at;
use std::path::Path;
use std::path::PathBuf;
use tempfile::TempDir;

use crate::app::App;
use crate::app::settings_dialog::{
    Draft, Fallback, FallbackFrom, NotifyChoice, ProjectPage, SettingField, SettingsGroup,
};
use crate::app::test_support::{Fixture, backend_id, fixture, project_dir, repository};
use crate::config_file::{
    AppliedConfig, ConfigFileError, ConfigRequestId, Fingerprint, WriteRefusal,
};
use crate::file_opener::FileOpener;
use crate::ids::ProjectId;
use crate::notify_event::NotifyEvent;
use crate::project_settings_file::{
    LayerValues, ProjectEdit, ProjectKey, ProjectProblem, ProjectProblemAt, ProjectSettingsEvent,
    ProjectSnapshot, ProjectValues,
};
use crate::session::Scope;
use crate::settings::{Level, ProjectSettings, RepositorySettings, SettingsLayer};
use crate::testing::{ProjectSettingsCall, ScriptedProjectSettingsFile};
use crate::worktree_path::WorktreePattern;

const PATH: &str = "/work/shop/.partitur/settings.toml";

fn api() -> Scope {
    Scope::Repository(repository("api"))
}

fn web() -> Scope {
    Scope::Repository(repository("web"))
}

/// The layer `values` make at `level`.
fn layer_of(level: Level, values: &LayerValues) -> SettingsLayer {
    let mut layer = SettingsLayer::default();
    for (key, value) in [
        ("worktree_path", &values.worktree_path),
        ("link_opener", &values.link_opener),
        ("file_opener", &values.file_opener),
        ("command_check_model", &values.command_check_model),
    ] {
        if let Some(value) = value {
            layer.set(level, key, value).unwrap();
        }
    }
    for (key, names) in [
        ("notify", &values.notify),
        ("backends", &values.backends),
        ("models", &values.models),
    ] {
        if let Some(names) = names {
            layer.set_list(level, key, names).unwrap();
        }
    }
    layer
}

/// What the core runs with when `values` apply.
fn settings_of(values: &ProjectValues) -> ProjectSettings {
    ProjectSettings {
        project: layer_of(Level::Project, &values.project),
        repositories: values
            .repositories
            .iter()
            .map(|(name, layer)| {
                (
                    repository(name),
                    RepositorySettings {
                        layer: layer_of(Level::Repository, layer),
                        ..RepositorySettings::default()
                    },
                )
            })
            .collect(),
    }
}

/// A read of a valid file of `project` with `fingerprint` that holds `values`.
fn snapshot(project: &ProjectId, fingerprint: u64, values: ProjectValues) -> ProjectSnapshot {
    let applied = Ok(settings_of(&values));
    ProjectSnapshot {
        project: project.clone(),
        path: PathBuf::from(PATH),
        fingerprint: Fingerprint(fingerprint),
        values,
        applied,
    }
}

/// The problem of a file that does not apply because of what lies `at`.
fn problem(at: ProjectProblemAt) -> ProjectProblem {
    ProjectProblem {
        at,
        message: "it is broken".into(),
        reason: format!("{PATH} is corrupt: it is broken"),
    }
}

/// A read of a file of `project` with `fingerprint` that holds `values` and does not apply.
fn broken(
    project: &ProjectId,
    fingerprint: u64,
    values: ProjectValues,
    at: ProjectProblemAt,
) -> ProjectSnapshot {
    ProjectSnapshot {
        project: project.clone(),
        path: PathBuf::from(PATH),
        fingerprint: Fingerprint(fingerprint),
        values,
        applied: Err(problem(at)),
    }
}

/// Values whose `[project]` section is `project`.
fn at_project(project: LayerValues) -> ProjectValues {
    ProjectValues {
        project,
        ..ProjectValues::default()
    }
}

/// Values whose `[repository.api]` section is `api`.
fn at_api(api: LayerValues) -> ProjectValues {
    let mut values = ProjectValues::default();
    values.repositories.insert("api".into(), api);
    values
}

fn names(events: &[&str]) -> Vec<String> {
    events.iter().map(|&name| name.to_owned()).collect()
}

fn every_name() -> Vec<String> {
    NotifyEvent::ALL
        .into_iter()
        .map(|event| event.name().to_owned())
        .collect()
}

/// Makes `layer` the app's global settings layer, as a `config.toml` that applies with the
/// backends the app has does.
fn set_global_layer(app: &mut App, layer: SettingsLayer) {
    let applied = AppliedConfig {
        hosts: Vec::new(),
        global: layer,
        backends: app.backends().to_vec(),
        default: app.default_backend().clone(),
        update_check: true,
    };
    app.settings.apply(applied);
}

fn layer_with(key: &str, value: &str) -> SettingsLayer {
    let mut layer = SettingsLayer::default();
    layer.set(Level::Global, key, value).unwrap();
    layer
}

/// An app with the project `api`/`web` open and a project settings port that records its
/// calls.
struct Pages {
    fixture: Fixture,
    port: ScriptedProjectSettingsFile,
    project: ProjectId,
    dirs: Vec<TempDir>,
}

fn pages() -> Pages {
    let mut fixture = fixture();
    let port = ScriptedProjectSettingsFile::new();
    fixture
        .app
        .set_project_settings_file(Box::new(port.clone()));
    let dir = project_dir(&["api", "web"]);
    let project = fixture.open(&at(dir.path()));
    Pages {
        fixture,
        port,
        project,
        dirs: vec![dir],
    }
}

/// The dialog opened on the project's file as `snapshot`.
fn opened_on(values: ProjectValues) -> Pages {
    let mut pages = pages();
    pages.app().open_settings();
    let read = snapshot(&pages.project.clone(), 1, values);
    pages.answer_read(read);
    pages
}

impl Pages {
    fn app(&mut self) -> &mut App {
        &mut self.fixture.app
    }

    /// Opens another project of `repositories`; its id.
    fn open_another(&mut self, repositories: &[&str]) -> ProjectId {
        let dir = project_dir(repositories);
        let project = self.fixture.open(&at(dir.path()));
        self.dirs.push(dir);
        project
    }

    fn page(&self) -> &ProjectPage {
        self.fixture
            .app
            .settings()
            .unwrap()
            .project(&self.project)
            .unwrap()
    }

    fn reads(&self) -> Vec<(ConfigRequestId, ProjectId)> {
        self.port
            .calls()
            .into_iter()
            .filter_map(|call| match call {
                ProjectSettingsCall::Read(request, project) => Some((request, project)),
                ProjectSettingsCall::Write(..) => None,
            })
            .collect()
    }

    fn writes(&self) -> Vec<(ProjectEdit, Fingerprint)> {
        self.port
            .calls()
            .into_iter()
            .filter_map(|call| match call {
                ProjectSettingsCall::Write(_, _, edit, expected) => Some((edit, expected)),
                ProjectSettingsCall::Read(..) => None,
            })
            .collect()
    }

    /// The request of the last write.
    fn write_request(&self) -> ConfigRequestId {
        self.port
            .calls()
            .into_iter()
            .rev()
            .find_map(|call| match call {
                ProjectSettingsCall::Write(request, ..) => Some(request),
                ProjectSettingsCall::Read(..) => None,
            })
            .unwrap()
    }

    /// The request of the last read of `project`.
    fn read_request(&self, project: &ProjectId) -> ConfigRequestId {
        self.reads()
            .into_iter()
            .rev()
            .find(|(_, read)| read == project)
            .unwrap()
            .0
    }

    /// Answers the last read of the snapshot's project with it.
    fn answer_read(&mut self, snapshot: ProjectSnapshot) {
        let project = snapshot.project.clone();
        let request = self.read_request(&project);
        self.app()
            .apply_project_settings_event(ProjectSettingsEvent::Read {
                request,
                project,
                path: PathBuf::from(PATH),
                outcome: Ok(snapshot),
            });
    }

    /// Answers the last write with `snapshot`.
    fn answer_written(&mut self, snapshot: ProjectSnapshot) {
        let request = self.write_request();
        self.app()
            .apply_project_settings_event(ProjectSettingsEvent::Written { request, snapshot });
    }

    /// Refuses the last write for `reason`.
    fn refuse(&mut self, reason: WriteRefusal) {
        let request = self.write_request();
        let project = self.project.clone();
        self.app()
            .apply_project_settings_event(ProjectSettingsEvent::Refused {
                request,
                project,
                reason,
            });
    }

    fn edit(&mut self, scope: Scope, field: SettingField, value: &str) {
        let project = self.project.clone();
        self.app()
            .edit_project_setting(&project, scope, field, value.into());
    }

    fn commit(&mut self, scope: &Scope, field: SettingField) {
        let project = self.project.clone();
        self.app().commit_project_setting(&project, scope, field);
    }

    /// Types `value` into `field` of `scope` and commits it.
    fn set(&mut self, scope: &Scope, field: SettingField, value: &str) {
        self.edit(scope.clone(), field, value);
        self.commit(scope, field);
    }

    fn editable(&self, scope: &Scope, key: ProjectKey) -> bool {
        self.fixture.app.project_editable(&self.project, scope, key)
    }

    fn fallback(&self, scope: &Scope, field: SettingField) -> Fallback {
        self.fixture
            .app
            .project_fallback(&self.project, scope, field)
    }

    fn notify(&self, scope: &Scope) -> NotifyChoice {
        self.fixture.app.project_notify(&self.project, scope)
    }

    fn choose(&mut self, scope: &Scope, inherited: bool) {
        let project = self.project.clone();
        self.app()
            .set_project_notify_inherited(&project, scope, inherited);
    }

    fn toggle(&mut self, scope: &Scope, event: NotifyEvent) {
        let project = self.project.clone();
        self.app().toggle_project_notify(&project, scope, event);
    }

    /// The link opener a new session of `scope` would open links with.
    fn link_opener_of(&mut self, scope: Scope) -> Result<String, String> {
        let project = self.project.clone();
        let session = self.app().new_session(project, scope).unwrap();
        self.fixture
            .app
            .link_opener(&session)
            .map(|opener| opener.to_string())
            .map_err(|error| error.to_string())
    }

    /// The settings `App`'s settings component keeps for the project.
    fn kept(&self) -> Option<Result<ProjectSettings, String>> {
        self.fixture.app.settings.project(&self.project).cloned()
    }
}

fn text(scope: Scope, field: SettingField, value: Option<&str>) -> ProjectEdit {
    ProjectEdit::Text {
        scope,
        field,
        value: value.map(str::to_owned),
    }
}

#[test]
fn opening_reads_every_open_projects_file() {
    let mut pages = pages();
    let second = pages.open_another(&["lib"]);
    let closed = pages.open_another(&["old"]);
    pages.app().close_project(closed.clone()).unwrap();
    assert!(pages.reads().is_empty());

    pages.app().open_settings();

    let reads = pages.reads();
    let projects: Vec<&ProjectId> = reads.iter().map(|(_, project)| project).collect();
    assert_eq!(projects, [&pages.project, &second]);
    assert_ne!(reads[0].0, reads[1].0);
    let dialog = pages.fixture.app.settings().unwrap();
    assert!(dialog.project(&second).is_some());
    assert!(dialog.project(&closed).is_none());
    let page = pages.page();
    assert_eq!(page.path(), None);
    assert_eq!(page.values(), None);
    assert_eq!(page.unsaved(), 0);
}

#[test]
fn groups_follow_the_tree_and_list_every_repository() {
    let mut pages = pages();
    let rooted = pages.open_another(&[".", "lib"]);
    let closed = pages.open_another(&["old"]);
    pages.app().close_project(closed).unwrap();

    let groups = pages.fixture.app.settings_groups();

    let tree = pages.fixture.app.tree();
    let expected: Vec<SettingsGroup> = tree
        .projects
        .iter()
        .map(|node| {
            let project = pages.fixture.app.sessions.project(&node.id).unwrap();
            SettingsGroup {
                project: project.id.clone(),
                name: project.name.clone(),
                repositories: project
                    .repositories
                    .iter()
                    .map(|repository| repository.id.clone())
                    .collect(),
            }
        })
        .collect();
    assert_eq!(groups, expected);
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].project, pages.project);
    assert_eq!(
        groups[0].repositories,
        [repository("api"), repository("web")]
    );
    assert_eq!(groups[1].project, rooted);
    // The root repository is listed too.
    assert_eq!(groups[1].repositories.len(), 1);
}

#[test]
fn a_valid_commit_writes_with_the_snapshot_fingerprint() {
    let mut pages = pages();
    pages.app().open_settings();
    let read = snapshot(&pages.project.clone(), 7, ProjectValues::default());
    pages.answer_read(read);
    assert_eq!(pages.page().path(), Some(Path::new(PATH)));
    assert_eq!(pages.page().values(), Some(&ProjectValues::default()));

    pages.set(&api(), SettingField::LinkOpener, "firefox");

    assert_eq!(
        pages.port.calls().last(),
        Some(&ProjectSettingsCall::Write(
            pages.write_request(),
            pages.project.clone(),
            text(api(), SettingField::LinkOpener, Some("firefox")),
            Fingerprint(7),
        ))
    );
    // The draft stays until the write is answered.
    assert_eq!(
        pages.page().draft(&api(), SettingField::LinkOpener),
        Some(&Draft {
            value: "firefox".into(),
            error: None
        })
    );
    assert_eq!(pages.page().draft(&web(), SettingField::LinkOpener), None);
}

#[test]
fn an_invalid_draft_is_not_written() {
    let mut pages = opened_on(ProjectValues::default());
    pages.edit(Scope::Project, SettingField::WorktreePath, "/wt/{repo}");

    pages.set(&Scope::Project, SettingField::WorktreePath, "{nope}");

    assert!(pages.writes().is_empty());
    let reason = WorktreePattern::parse("{nope}").unwrap_err().to_string();
    assert_eq!(
        pages
            .page()
            .draft(&Scope::Project, SettingField::WorktreePath),
        Some(&Draft {
            value: "{nope}".into(),
            error: Some(reason)
        })
    );
}

#[test]
fn an_emptied_field_removes_the_key() {
    let mut pages = opened_on(at_project(LayerValues {
        link_opener: Some("firefox".into()),
        ..LayerValues::default()
    }));

    pages.set(&Scope::Project, SettingField::LinkOpener, "  ");

    assert_eq!(
        pages.writes(),
        [(
            text(Scope::Project, SettingField::LinkOpener, None),
            Fingerprint(1)
        )]
    );
}

#[test]
fn a_project_check_model_is_written_to_the_project_section() {
    let mut pages = opened_on(ProjectValues::default());

    pages.set(
        &Scope::Project,
        SettingField::CommandCheckModel,
        "claude-main/haiku",
    );

    assert_eq!(
        pages.writes(),
        [(
            text(
                Scope::Project,
                SettingField::CommandCheckModel,
                Some("claude-main/haiku")
            ),
            Fingerprint(1)
        )]
    );
    assert!(pages.editable(&Scope::Project, ProjectKey::CommandCheckModel));
    assert!(!pages.editable(&api(), ProjectKey::CommandCheckModel));
    let written = at_project(LayerValues {
        command_check_model: Some("claude-main/haiku".into()),
        ..LayerValues::default()
    });
    pages.answer_written(snapshot(&pages.project.clone(), 2, written.clone()));
    assert_eq!(pages.page().values(), Some(&written));
    assert_eq!(
        pages
            .page()
            .draft(&Scope::Project, SettingField::CommandCheckModel),
        None
    );
    assert_eq!(pages.kept(), Some(Ok(settings_of(&written))));
}

#[test]
fn a_malformed_project_check_model_is_refused_in_the_page() {
    let mut pages = opened_on(ProjectValues::default());

    pages.set(&Scope::Project, SettingField::CommandCheckModel, "haiku");

    assert!(pages.writes().is_empty());
    assert_eq!(
        pages
            .page()
            .draft(&Scope::Project, SettingField::CommandCheckModel)
            .and_then(|draft| draft.error.as_deref()),
        Some("command_check_model \"haiku\" must be <backend>/<model>")
    );
}

#[test]
fn a_value_the_file_holds_drops_the_draft() {
    let mut pages = opened_on(at_api(LayerValues {
        file_opener: Some("code".into()),
        ..LayerValues::default()
    }));

    pages.set(&api(), SettingField::FileOpener, "code");

    assert!(pages.writes().is_empty());
    assert_eq!(pages.page().draft(&api(), SettingField::FileOpener), None);
    assert_eq!(pages.page().unsaved(), 0);
}

#[test]
fn emptying_a_field_while_its_value_is_written_removes_it_again() {
    let mut pages = opened_on(ProjectValues::default());
    pages.set(&api(), SettingField::LinkOpener, "firefox");

    pages.set(&api(), SettingField::LinkOpener, "");

    // The draft is only queued behind the write in flight.
    assert_eq!(pages.writes().len(), 1);
    assert_eq!(pages.page().unsaved(), 1);
    let firefox = at_api(LayerValues {
        link_opener: Some("firefox".into()),
        ..LayerValues::default()
    });
    pages.answer_written(snapshot(&pages.project.clone(), 2, firefox));
    assert_eq!(
        pages.writes(),
        [
            (
                text(api(), SettingField::LinkOpener, Some("firefox")),
                Fingerprint(1)
            ),
            (text(api(), SettingField::LinkOpener, None), Fingerprint(2)),
        ]
    );
    assert_eq!(
        pages.page().draft(&api(), SettingField::LinkOpener),
        Some(&Draft {
            value: String::new(),
            error: None
        })
    );
    let emptied = at_api(LayerValues::default());
    pages.answer_written(snapshot(&pages.project.clone(), 3, emptied.clone()));
    assert_eq!(pages.page().values(), Some(&emptied));
    assert_eq!(pages.page().draft(&api(), SettingField::LinkOpener), None);
    assert_eq!(pages.kept(), Some(Ok(settings_of(&emptied))));
}

#[test]
fn changing_a_field_back_while_its_change_is_written_writes_it_back() {
    let code = at_project(LayerValues {
        file_opener: Some("code".into()),
        ..LayerValues::default()
    });
    let mut pages = opened_on(code.clone());
    pages.set(&Scope::Project, SettingField::FileOpener, "zed");

    pages.set(&Scope::Project, SettingField::FileOpener, "code");

    let zed = at_project(LayerValues {
        file_opener: Some("zed".into()),
        ..LayerValues::default()
    });
    pages.answer_written(snapshot(&pages.project.clone(), 2, zed));
    assert_eq!(
        pages.writes().last(),
        Some(&(
            text(Scope::Project, SettingField::FileOpener, Some("code")),
            Fingerprint(2)
        ))
    );
    pages.answer_written(snapshot(&pages.project.clone(), 3, code.clone()));
    assert_eq!(pages.page().values(), Some(&code));
    assert_eq!(
        pages
            .page()
            .draft(&Scope::Project, SettingField::FileOpener),
        None
    );
    assert_eq!(pages.writes().len(), 2);
}

#[test]
fn a_pending_write_of_another_setting_does_not_hold_a_draft() {
    let mut pages = opened_on(ProjectValues::default());
    pages.set(&api(), SettingField::LinkOpener, "zed");

    // The same value for another setting of the section, and for the same setting of
    // another section, still has to be written.
    pages.set(&api(), SettingField::FileOpener, "zed");
    pages.set(&Scope::Project, SettingField::LinkOpener, "zed");

    let first = at_api(LayerValues {
        link_opener: Some("zed".into()),
        ..LayerValues::default()
    });
    pages.answer_written(snapshot(&pages.project.clone(), 2, first));
    let second = at_api(LayerValues {
        link_opener: Some("zed".into()),
        file_opener: Some("zed".into()),
        ..LayerValues::default()
    });
    pages.answer_written(snapshot(&pages.project.clone(), 3, second));
    let edits: Vec<ProjectEdit> = pages.writes().into_iter().map(|(edit, _)| edit).collect();
    assert_eq!(
        edits,
        [
            text(api(), SettingField::LinkOpener, Some("zed")),
            text(api(), SettingField::FileOpener, Some("zed")),
            text(Scope::Project, SettingField::LinkOpener, Some("zed")),
        ]
    );
}

#[test]
fn a_draft_a_pending_write_already_carries_is_not_written_twice() {
    let mut pages = opened_on(ProjectValues::default());
    pages.set(&api(), SettingField::WorktreePath, "/wt/{repo}");
    pages.set(&api(), SettingField::WorktreePath, "{nope}");
    assert!(
        pages
            .page()
            .draft(&api(), SettingField::WorktreePath)
            .unwrap()
            .error
            .is_some()
    );

    pages.set(&api(), SettingField::WorktreePath, "/wt/{repo}");

    // The field keeps showing what is being written, without the old reason.
    assert_eq!(
        pages.page().draft(&api(), SettingField::WorktreePath),
        Some(&Draft {
            value: "/wt/{repo}".into(),
            error: None
        })
    );
    let written = at_api(LayerValues {
        worktree_path: Some("/wt/{repo}".into()),
        ..LayerValues::default()
    });
    pages.answer_written(snapshot(&pages.project.clone(), 2, written));
    assert_eq!(pages.writes().len(), 1);
}

#[test]
fn a_written_file_replaces_the_projects_settings() {
    let mut pages = opened_on(ProjectValues::default());
    pages.set(&api(), SettingField::LinkOpener, "firefox");
    let values = at_api(LayerValues {
        link_opener: Some("firefox".into()),
        ..LayerValues::default()
    });

    pages.answer_written(snapshot(&pages.project.clone(), 8, values.clone()));

    assert_eq!(pages.link_opener_of(api()).unwrap(), "firefox");
    assert_eq!(pages.kept(), Some(Ok(settings_of(&values))));
    assert_eq!(pages.page().values(), Some(&values));
    assert_eq!(pages.page().draft(&api(), SettingField::LinkOpener), None);
    // The next write expects the written file.
    pages.set(&api(), SettingField::FileOpener, "code");
    assert_eq!(
        pages.writes().last().unwrap(),
        &(
            text(api(), SettingField::FileOpener, Some("code")),
            Fingerprint(8)
        )
    );
}

#[test]
fn a_written_file_rewrites_the_tool_notes_of_the_projects_sessions() {
    let mut pages = opened_on(ProjectValues::default());
    let project = pages.project.clone();
    let session = pages.app().new_session(project, Scope::Project).unwrap();
    let notes = crate::ToolNotes::default();
    pages.app().set_tool_notes(notes.clone());
    let before = notes.note(&session);
    pages.set(&Scope::Project, SettingField::LinkOpener, "firefox");
    let values = at_project(LayerValues {
        models: Some(names(&["claude/opus"])),
        ..LayerValues::default()
    });

    pages.answer_written(snapshot(&pages.project.clone(), 8, values));

    let after = notes.note(&session);
    assert_ne!(after, before);
    assert_eq!(
        after.as_deref(),
        Some("Backends you may suggest: claude. Models you may suggest on claude: opus.")
    );
}

#[test]
fn an_invalid_written_file_replaces_them_with_its_reason() {
    let mut pages = opened_on(ProjectValues::default());
    pages.set(&Scope::Project, SettingField::LinkOpener, "firefox");
    let written = broken(
        &pages.project.clone(),
        2,
        ProjectValues::default(),
        ProjectProblemAt::File,
    );

    pages.answer_written(written);

    let reason = format!("{PATH} is corrupt: it is broken");
    assert_eq!(pages.kept(), Some(Err(reason.clone())));
    assert!(
        pages
            .link_opener_of(Scope::Project)
            .unwrap_err()
            .contains(&reason)
    );
}

#[test]
fn a_valid_hand_edit_found_on_open_is_applied() {
    let mut pages = pages();
    pages.app().open_settings();
    let values = at_project(LayerValues {
        link_opener: Some("hand-open".into()),
        ..LayerValues::default()
    });

    pages.answer_read(snapshot(&pages.project.clone(), 3, values));

    assert_eq!(pages.link_opener_of(Scope::Project).unwrap(), "hand-open");
}

#[test]
fn an_invalid_one_is_not() {
    let mut pages = pages();
    let before = pages.kept();
    pages.app().open_settings();
    let read = broken(
        &pages.project.clone(),
        3,
        at_project(LayerValues {
            link_opener: Some("hand-open".into()),
            ..LayerValues::default()
        }),
        ProjectProblemAt::File,
    );

    pages.answer_read(read);

    assert_eq!(pages.kept(), before);
    assert!(pages.kept().unwrap().is_ok());
    let project = pages.project.clone();
    assert_eq!(
        pages.fixture.app.project_problem(&project),
        Some(problem(ProjectProblemAt::File))
    );
    assert!(!pages.editable(&Scope::Project, ProjectKey::LinkOpener));
}

#[test]
fn a_conflict_waits_for_reload_and_reload_keeps_valid_drafts() {
    let mut pages = opened_on(ProjectValues::default());
    pages.set(&api(), SettingField::LinkOpener, "firefox");
    pages.set(&api(), SettingField::FileOpener, "code");
    pages.set(&Scope::Project, SettingField::WorktreePath, "{nope}");
    assert_eq!(pages.writes().len(), 1);

    pages.refuse(WriteRefusal::Conflict);

    assert!(pages.page().conflict());
    assert_eq!(pages.writes().len(), 1);
    pages.set(&web(), SettingField::LinkOpener, "chromium");
    pages.choose(&Scope::Project, false);
    assert_eq!(pages.writes().len(), 1);

    let project = pages.project.clone();
    let reads = pages.reads().len();
    pages.app().reload_project_settings(&project);
    assert_eq!(pages.reads().len(), reads + 1);
    pages.answer_read(snapshot(&project, 2, ProjectValues::default()));

    assert!(!pages.page().conflict());
    assert!(
        pages
            .page()
            .draft(&Scope::Project, SettingField::WorktreePath)
            .unwrap()
            .error
            .is_some()
    );
    // The waiting choice goes out first, then every valid draft once, each in turn.
    for fingerprint in 3..6 {
        pages.answer_written(snapshot(&project, fingerprint, ProjectValues::default()));
    }
    assert_eq!(
        pages.writes()[1..],
        [
            (
                ProjectEdit::Notify {
                    scope: Scope::Project,
                    events: Some(every_name())
                },
                Fingerprint(2)
            ),
            (
                text(api(), SettingField::LinkOpener, Some("firefox")),
                Fingerprint(3)
            ),
            (
                text(api(), SettingField::FileOpener, Some("code")),
                Fingerprint(4)
            ),
            (
                text(web(), SettingField::LinkOpener, Some("chromium")),
                Fingerprint(5)
            ),
        ]
    );
}

#[test]
fn only_the_problem_is_editable_in_an_invalid_file() {
    let mut pages = pages();
    let project = pages.project.clone();
    pages.app().open_settings();
    let at = ProjectProblemAt::Setting {
        scope: api(),
        key: ProjectKey::LinkOpener,
    };
    pages.answer_read(broken(&project, 4, ProjectValues::default(), at.clone()));

    assert_eq!(
        pages.fixture.app.project_problem(&project),
        Some(problem(at))
    );
    assert!(pages.editable(&api(), ProjectKey::LinkOpener));
    assert!(!pages.editable(&api(), ProjectKey::FileOpener));
    assert!(!pages.editable(&Scope::Project, ProjectKey::LinkOpener));
    assert!(!pages.editable(&web(), ProjectKey::LinkOpener));

    pages.set(&api(), SettingField::FileOpener, "code");
    assert!(pages.writes().is_empty());
    pages.choose(&api(), false);
    assert!(pages.writes().is_empty());
    pages.set(&api(), SettingField::LinkOpener, "firefox");
    assert_eq!(
        pages.writes(),
        [(
            text(api(), SettingField::LinkOpener, Some("firefox")),
            Fingerprint(4)
        )]
    );
}

#[test]
fn a_problem_in_an_unknown_repository_locks_the_file() {
    let mut pages = pages();
    let project = pages.project.clone();
    pages.app().open_settings();
    let gone = Scope::Repository(repository("gone"));
    let at = ProjectProblemAt::Setting {
        scope: gone.clone(),
        key: ProjectKey::LinkOpener,
    };
    pages.answer_read(broken(&project, 4, ProjectValues::default(), at));

    assert_eq!(
        pages.fixture.app.project_problem(&project),
        Some(problem(ProjectProblemAt::File))
    );
    assert!(!pages.editable(&gone, ProjectKey::LinkOpener));
    assert!(!pages.editable(&Scope::Project, ProjectKey::LinkOpener));
    assert!(!pages.editable(&api(), ProjectKey::LinkOpener));
}

#[test]
fn nothing_is_editable_in_an_unreadable_file() {
    let mut pages = pages();
    let project = pages.project.clone();
    assert!(!pages.editable(&Scope::Project, ProjectKey::LinkOpener));
    pages.app().open_settings();
    assert!(!pages.editable(&Scope::Project, ProjectKey::LinkOpener));
    let error = ConfigFileError::Syntax {
        message: "expected `=`".into(),
        line: 3,
        column: 5,
    };
    let request = pages.read_request(&project);

    pages
        .app()
        .apply_project_settings_event(ProjectSettingsEvent::Read {
            request,
            project: project.clone(),
            path: PathBuf::from(PATH),
            outcome: Err(error.clone()),
        });

    assert_eq!(pages.page().file_error(), Some(&error));
    assert_eq!(pages.page().values(), None);
    // The user has to fix the file by hand, so the page names it.
    assert_eq!(pages.page().path(), Some(Path::new(PATH)));
    assert_eq!(pages.fixture.app.project_problem(&project), None);
    assert!(!pages.editable(&Scope::Project, ProjectKey::LinkOpener));
    assert!(!pages.editable(&api(), ProjectKey::Notify));
    // A readable file again lets everything be edited.
    pages.app().reload_project_settings(&project);
    pages.answer_read(snapshot(&project, 1, ProjectValues::default()));
    assert_eq!(pages.page().file_error(), None);
    assert!(pages.editable(&api(), ProjectKey::Notify));
    assert!(pages.editable(&Scope::Project, ProjectKey::Backends));
    assert!(!pages.editable(&api(), ProjectKey::Backends));
    assert!(!pages.editable(&Scope::Repository(repository("gone")), ProjectKey::Notify));
}

#[test]
fn the_fallback_names_where_it_comes_from() {
    let mut pages = opened_on(at_project(LayerValues {
        link_opener: Some("project-open".into()),
        ..LayerValues::default()
    }));
    set_global_layer(pages.app(), layer_with("link_opener", "global-open"));

    assert_eq!(
        pages.fallback(&api(), SettingField::LinkOpener),
        Fallback {
            value: "project-open".into(),
            from: FallbackFrom::Project
        }
    );
    assert_eq!(
        pages.fallback(&Scope::Project, SettingField::LinkOpener),
        Fallback {
            value: "global-open".into(),
            from: FallbackFrom::Config
        }
    );
    assert_eq!(
        pages.fallback(&api(), SettingField::WorktreePath),
        Fallback {
            value: "{repo_path}/../{repo}-wt/{branch}".into(),
            from: FallbackFrom::Default
        }
    );
    assert_eq!(
        pages.fallback(&Scope::Project, SettingField::FileOpener),
        Fallback {
            value: FileOpener::default().to_string(),
            from: FallbackFrom::Default
        }
    );
    set_global_layer(
        pages.app(),
        layer_with("worktree_path", "/wt/{repo}/{branch}"),
    );
    assert_eq!(
        pages.fallback(&api(), SettingField::WorktreePath),
        Fallback {
            value: "/wt/{repo}/{branch}".into(),
            from: FallbackFrom::Config
        }
    );
    assert_eq!(
        pages.fallback(&api(), SettingField::LinkOpener),
        Fallback {
            value: "project-open".into(),
            from: FallbackFrom::Project
        }
    );
    assert_eq!(
        pages.fallback(&web(), SettingField::LinkOpener).from,
        FallbackFrom::Project
    );
    assert_eq!(
        pages.fallback(&Scope::Project, SettingField::LinkOpener),
        Fallback {
            value: crate::link_opener::LinkOpener::default().to_string(),
            from: FallbackFrom::Default
        }
    );
    set_global_layer(pages.app(), layer_with("file_opener", "code"));
    assert_eq!(
        pages.fallback(&api(), SettingField::FileOpener),
        Fallback {
            value: "code".into(),
            from: FallbackFrom::Config
        }
    );
}

#[test]
fn choosing_events_writes_the_inherited_set() {
    let mut pages = opened_on(ProjectValues::default());
    set_global_layer(pages.app(), {
        let mut layer = SettingsLayer::default();
        layer
            .set_list(Level::Global, "notify", &names(&["idle"]))
            .unwrap();
        layer
    });
    assert_eq!(
        pages.notify(&Scope::Project),
        NotifyChoice {
            inherited: true,
            events: vec![NotifyEvent::Idle]
        }
    );
    assert_eq!(pages.page().notify(&Scope::Project), None);

    pages.choose(&Scope::Project, false);

    assert_eq!(
        pages.writes(),
        [(
            ProjectEdit::Notify {
                scope: Scope::Project,
                events: Some(names(&["idle"]))
            },
            Fingerprint(1)
        )]
    );
    assert_eq!(
        pages.notify(&Scope::Project),
        NotifyChoice {
            inherited: false,
            events: vec![NotifyEvent::Idle]
        }
    );
    assert_eq!(pages.page().notify(&Scope::Project), Some(names(&["idle"])));
    // A repository inherits what the project chose, its waiting choice included.
    assert_eq!(
        pages.notify(&api()),
        NotifyChoice {
            inherited: true,
            events: vec![NotifyEvent::Idle]
        }
    );
    // Choosing again changes nothing.
    pages.choose(&Scope::Project, false);
    assert_eq!(pages.writes().len(), 1);
}

#[test]
fn a_repository_inherits_the_projects_events_then_every_event() {
    let mut pages = opened_on(at_project(LayerValues {
        notify: Some(names(&["gate", "question"])),
        ..LayerValues::default()
    }));
    assert_eq!(
        pages.notify(&api()),
        NotifyChoice {
            inherited: true,
            events: vec![NotifyEvent::Question, NotifyEvent::Gate]
        }
    );
    pages.choose(&api(), false);
    assert_eq!(
        pages.writes(),
        [(
            ProjectEdit::Notify {
                scope: api(),
                events: Some(names(&["question", "gate"]))
            },
            Fingerprint(1)
        )]
    );

    let pages = opened_on(ProjectValues::default());
    assert_eq!(
        pages.notify(&api()),
        NotifyChoice {
            inherited: true,
            events: NotifyEvent::ALL.to_vec()
        }
    );
}

#[test]
fn every_event_checked_writes_the_full_list_not_none() {
    let all_but_idle: Vec<String> = every_name()
        .into_iter()
        .filter(|name| name != "idle")
        .collect();
    let mut pages = opened_on(at_project(LayerValues {
        notify: Some(all_but_idle),
        ..LayerValues::default()
    }));

    pages.toggle(&Scope::Project, NotifyEvent::Idle);

    assert_eq!(
        pages.writes(),
        [(
            ProjectEdit::Notify {
                scope: Scope::Project,
                events: Some(every_name())
            },
            Fingerprint(1)
        )]
    );
}

#[test]
fn no_event_writes_an_empty_list() {
    let mut pages = opened_on(at_project(LayerValues {
        notify: Some(names(&["idle"])),
        ..LayerValues::default()
    }));
    // A toggle while the scope inherits does nothing.
    pages.toggle(&api(), NotifyEvent::Idle);
    assert!(pages.writes().is_empty());

    pages.toggle(&Scope::Project, NotifyEvent::Idle);

    assert_eq!(
        pages.writes(),
        [(
            ProjectEdit::Notify {
                scope: Scope::Project,
                events: Some(Vec::new())
            },
            Fingerprint(1)
        )]
    );
    assert_eq!(
        pages.notify(&Scope::Project),
        NotifyChoice {
            inherited: false,
            events: Vec::new()
        }
    );
}

#[test]
fn a_sections_former_done_word_is_read_and_written_as_idle() {
    let mut pages = opened_on(at_project(LayerValues {
        notify: Some(names(&["done"])),
        ..LayerValues::default()
    }));
    assert_eq!(
        pages.notify(&Scope::Project),
        NotifyChoice {
            inherited: false,
            events: vec![NotifyEvent::Idle]
        }
    );

    pages.toggle(&Scope::Project, NotifyEvent::Permission);

    assert_eq!(
        pages.writes(),
        [(
            ProjectEdit::Notify {
                scope: Scope::Project,
                events: Some(names(&["permission", "idle"]))
            },
            Fingerprint(1)
        )]
    );
}

#[test]
fn inheriting_removes_the_key() {
    let mut pages = opened_on(at_project(LayerValues {
        notify: Some(names(&["idle"])),
        ..LayerValues::default()
    }));

    pages.choose(&Scope::Project, true);

    assert_eq!(
        pages.writes(),
        [(
            ProjectEdit::Notify {
                scope: Scope::Project,
                events: None
            },
            Fingerprint(1)
        )]
    );
    // Inheriting again changes nothing.
    pages.choose(&Scope::Project, true);
    assert_eq!(pages.writes().len(), 1);
}

#[test]
fn a_refused_write_marks_its_draft_or_the_page() {
    let mut pages = opened_on(ProjectValues::default());
    pages.edit(web(), SettingField::LinkOpener, "chromium");
    pages.edit(api(), SettingField::FileOpener, "code");
    pages.set(&api(), SettingField::LinkOpener, "firefox");

    pages.refuse(WriteRefusal::Invalid("no good".into()));

    assert_eq!(
        pages.page().draft(&api(), SettingField::LinkOpener),
        Some(&Draft {
            value: "firefox".into(),
            error: Some("no good — not saved".into())
        })
    );
    assert_eq!(pages.page().failure(), None);
    assert!(!pages.page().conflict());
    for (scope, field) in [
        (web(), SettingField::LinkOpener),
        (api(), SettingField::FileOpener),
    ] {
        assert_eq!(pages.page().draft(&scope, field).unwrap().error, None);
    }

    pages.choose(&Scope::Project, false);
    pages.refuse(WriteRefusal::Io("disk full".into()));

    assert_eq!(pages.page().failure(), Some("disk full — not saved"));
    // A reload clears the failure.
    let project = pages.project.clone();
    pages.app().reload_project_settings(&project);
    pages.answer_read(snapshot(&project, 1, ProjectValues::default()));
    assert_eq!(pages.page().failure(), None);
}

#[test]
fn answers_to_other_requests_are_ignored() {
    let mut pages = opened_on(ProjectValues::default());
    let project = pages.project.clone();
    pages.set(&api(), SettingField::LinkOpener, "firefox");
    let stale = ConfigRequestId(999);
    let values = at_project(LayerValues {
        link_opener: Some("stale".into()),
        ..LayerValues::default()
    });
    let before = pages.kept();

    for event in [
        ProjectSettingsEvent::Read {
            request: stale,
            project: project.clone(),
            path: PathBuf::from(PATH),
            outcome: Ok(snapshot(&project, 5, values.clone())),
        },
        ProjectSettingsEvent::Written {
            request: stale,
            snapshot: snapshot(&project, 5, values.clone()),
        },
        ProjectSettingsEvent::Refused {
            request: stale,
            project: project.clone(),
            reason: WriteRefusal::Conflict,
        },
        ProjectSettingsEvent::Read {
            request: stale,
            project: ProjectId::new(),
            path: PathBuf::from(PATH),
            outcome: Ok(snapshot(&project, 5, values.clone())),
        },
        ProjectSettingsEvent::Written {
            request: stale,
            snapshot: snapshot(&ProjectId::new(), 5, values.clone()),
        },
        ProjectSettingsEvent::Refused {
            request: stale,
            project: ProjectId::new(),
            reason: WriteRefusal::Conflict,
        },
    ] {
        pages.app().apply_project_settings_event(event);
    }

    assert_eq!(pages.kept(), before);
    assert_eq!(pages.page().values(), Some(&ProjectValues::default()));
    assert!(!pages.page().conflict());
}

#[test]
fn a_write_in_flight_outlives_its_closed_project() {
    let mut pages = opened_on(ProjectValues::default());
    let project = pages.project.clone();
    pages.set(&api(), SettingField::LinkOpener, "firefox");
    pages.set(&api(), SettingField::FileOpener, "code");
    pages.choose(&Scope::Project, false);
    assert_eq!(pages.writes().len(), 1);

    pages.app().close_project(project.clone()).unwrap();

    let dialog = pages.fixture.app.settings().unwrap();
    assert!(dialog.project(&project).is_none());
    assert_eq!(dialog.unsaved(), 0);
    assert!(pages.fixture.app.settings_groups().is_empty());
    let values = at_api(LayerValues {
        link_opener: Some("firefox".into()),
        ..LayerValues::default()
    });
    pages.answer_written(snapshot(&project, 2, values.clone()));

    assert_eq!(pages.kept(), Some(Ok(settings_of(&values))));
    // Nothing waiting behind it goes out, and the page is gone.
    assert_eq!(pages.writes().len(), 1);
    assert!(
        pages
            .fixture
            .app
            .settings_editor
            .kept_pages()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_closed_project_without_a_write_loses_its_page_at_once() {
    let mut pages = opened_on(ProjectValues::default());
    let project = pages.project.clone();
    pages.edit(api(), SettingField::LinkOpener, "firefox");

    pages.app().close_project(project).unwrap();

    assert!(
        pages
            .fixture
            .app
            .settings_editor
            .kept_pages()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn closing_the_dialog_keeps_only_the_pages_with_a_write_in_flight() {
    let mut pages = opened_on(ProjectValues::default());
    let project = pages.project.clone();
    let second = pages.open_another(&["lib"]);
    pages.app().open_settings();
    pages.answer_read(snapshot(&second, 1, ProjectValues::default()));
    pages.answer_read(snapshot(&project, 1, ProjectValues::default()));
    pages.set(&api(), SettingField::LinkOpener, "firefox");
    pages.edit(web(), SettingField::LinkOpener, "chromium");
    let lib = Scope::Repository(repository("lib"));
    pages
        .app()
        .edit_project_setting(&second, lib, SettingField::FileOpener, "code".into());

    pages.app().close_settings();

    assert!(pages.fixture.app.settings().is_none());
    let kept = pages.fixture.app.settings_editor.kept_pages().unwrap();
    assert_eq!(kept.keys().collect::<Vec<_>>(), [&project]);
    assert_eq!(kept[&project].unsaved(), 0);
    let values = at_api(LayerValues {
        link_opener: Some("firefox".into()),
        ..LayerValues::default()
    });
    pages.answer_written(snapshot(&project, 2, values.clone()));

    assert_eq!(pages.kept(), Some(Ok(settings_of(&values))));
    assert!(!pages.fixture.app.settings_editor.kept());
    // Edits to a closed dialog do nothing.
    pages.set(&api(), SettingField::FileOpener, "code");
    pages.choose(&api(), false);
    pages.toggle(&api(), NotifyEvent::Idle);
    assert_eq!(pages.writes().len(), 1);
    let reads = pages.reads().len();
    pages.app().reload_project_settings(&project);
    assert_eq!(pages.reads().len(), reads);
}

#[test]
fn a_dialog_opened_again_keeps_the_write_in_flight() {
    let mut pages = opened_on(ProjectValues::default());
    let project = pages.project.clone();
    pages.set(&api(), SettingField::LinkOpener, "firefox");
    let request = pages.write_request();
    pages.app().close_settings();

    pages.app().open_settings();
    pages.answer_read(snapshot(&project, 1, ProjectValues::default()));
    let values = at_api(LayerValues {
        link_opener: Some("firefox".into()),
        ..LayerValues::default()
    });
    pages
        .app()
        .apply_project_settings_event(ProjectSettingsEvent::Written {
            request,
            snapshot: snapshot(&project, 2, values.clone()),
        });

    assert_eq!(pages.kept(), Some(Ok(settings_of(&values))));
    assert_eq!(pages.page().values(), Some(&values));
}

#[test]
fn a_project_opened_while_the_dialog_shows_gets_its_page() {
    let mut pages = pages();
    let project = pages.project.clone();
    // Opened while the dialog is closed, a project reads nothing.
    let quiet = pages.open_another(&["quiet"]);
    assert!(pages.reads().is_empty());
    pages.app().close_project(quiet).unwrap();
    pages.app().open_settings();
    assert_eq!(pages.reads().len(), 1);

    let second = pages.open_another(&["lib"]);

    assert_eq!(pages.reads().last().unwrap().1, second);
    assert!(
        pages
            .fixture
            .app
            .settings()
            .unwrap()
            .project(&second)
            .is_some()
    );
    // A project that has its page reads nothing more.
    pages.app().read_project_page(&project);
    assert_eq!(pages.reads().len(), 2);
    // A closed project opened again gets its page back.
    pages.app().close_project(project.clone()).unwrap();
    let root = pages
        .fixture
        .app
        .sessions
        .project(&project)
        .unwrap()
        .root
        .clone();
    pages.fixture.open(&root);
    assert_eq!(pages.reads().last().unwrap().1, project);
    assert!(
        pages
            .fixture
            .app
            .settings()
            .unwrap()
            .project(&project)
            .is_some()
    );
}

#[test]
fn the_unsaved_count_covers_every_page() {
    let mut pages = opened_on(ProjectValues::default());
    let second = pages.open_another(&["lib"]);
    pages.answer_read(snapshot(&second, 1, ProjectValues::default()));
    pages.app().edit_project_setting(
        &second,
        Scope::Project,
        SettingField::LinkOpener,
        "x".into(),
    );
    pages.set(&api(), SettingField::LinkOpener, "firefox");
    pages.choose(&Scope::Project, false);
    pages
        .app()
        .edit_setting(SettingField::FileOpener, "code".into());

    assert_eq!(pages.page().unsaved(), 2);
    assert_eq!(pages.fixture.app.settings().unwrap().unsaved(), 4);
}

#[test]
fn backends_and_models_include_waiting_rules() {
    let mut pages = opened_on(at_project(LayerValues {
        backends: Some(names(&["claude"])),
        ..LayerValues::default()
    }));
    assert_eq!(pages.page().backends(), Some(names(&["claude"])));
    assert_eq!(pages.page().models(), None);
    let project = pages.project.clone();

    // Unchecking the backend goes out; the model checked and the events chosen meanwhile wait.
    pages.app().toggle_project_backend(&project, "claude");
    pages
        .app()
        .toggle_project_model(&project, &backend_id("claude"), "opus");
    pages.choose(&Scope::Project, false);
    assert_eq!(pages.writes().len(), 1);

    assert_eq!(pages.page().backends(), None);
    assert_eq!(pages.page().models(), Some(names(&["claude/opus"])));
    assert_eq!(pages.page().unsaved(), 2);
}

/// The failure of a waiting edit the file no longer lets be made.
const NOT_EDITABLE: &str =
    "settings.toml changed and no longer lets this change be made — not saved";

#[test]
fn a_reload_onto_a_broken_file_drops_the_waiting_edits_it_locks() {
    let mut pages = opened_on(ProjectValues::default());
    let project = pages.project.clone();
    let before = pages.kept();
    pages.set(&api(), SettingField::LinkOpener, "firefox");
    pages.choose(&Scope::Project, false);
    pages.refuse(WriteRefusal::Conflict);

    pages.app().reload_project_settings(&project);
    let at = ProjectProblemAt::Setting {
        scope: api(),
        key: ProjectKey::FileOpener,
    };
    pages.answer_read(broken(&project, 2, ProjectValues::default(), at));

    assert_eq!(pages.writes().len(), 1);
    assert_eq!(pages.kept(), before);
    assert!(pages.kept().unwrap().is_ok());
    assert_eq!(pages.page().failure(), Some(NOT_EDITABLE));
    assert!(pages.notify(&Scope::Project).inherited);
    assert_eq!(pages.page().unsaved(), 1);
}

#[test]
fn a_dialog_opened_again_onto_a_broken_file_drops_the_waiting_edits_it_locks() {
    let mut pages = opened_on(ProjectValues::default());
    let project = pages.project.clone();
    let before = pages.kept();
    pages.set(&api(), SettingField::LinkOpener, "firefox");
    let request = pages.write_request();
    pages.choose(&Scope::Project, false);
    pages.app().close_settings();
    pages.app().open_settings();
    let at = ProjectProblemAt::Setting {
        scope: api(),
        key: ProjectKey::FileOpener,
    };
    pages.answer_read(broken(&project, 2, ProjectValues::default(), at));

    pages
        .app()
        .apply_project_settings_event(ProjectSettingsEvent::Refused {
            request,
            project: project.clone(),
            reason: WriteRefusal::Invalid("no good".into()),
        });

    assert_eq!(pages.writes().len(), 1);
    assert_eq!(pages.kept(), before);
    assert_eq!(pages.page().failure(), Some(NOT_EDITABLE));
    // The edits of a closed dialog still go out while the file lets them be made.
    let mut pages = opened_on(ProjectValues::default());
    pages.set(&api(), SettingField::LinkOpener, "firefox");
    pages.choose(&Scope::Project, false);
    pages.app().close_settings();
    let written = snapshot(&pages.project.clone(), 2, ProjectValues::default());
    pages.answer_written(written);
    assert_eq!(pages.writes().len(), 2);
}

#[test]
fn a_waiting_rules_edit_goes_out_while_the_file_lets_its_keys_be_edited() {
    let rules = || ProjectEdit::Rules {
        backends: Some(names(&["claude"])),
        models: None,
    };
    let pages = waiting_rules_answered(|project| snapshot(project, 2, ProjectValues::default()));
    assert_eq!(pages.writes().len(), 2);
    assert_eq!(pages.writes()[1], (rules(), Fingerprint(2)));

    // A problem at either key lets the edit that writes both go out, as it may fix it.
    for key in [ProjectKey::Backends, ProjectKey::Models] {
        let pages = waiting_rules_answered(|project| broken_at(project, key));
        assert_eq!(pages.writes().len(), 2);
        assert_eq!(pages.writes()[1], (rules(), Fingerprint(2)));
    }

    let pages = waiting_rules_answered(|project| broken_at(project, ProjectKey::LinkOpener));
    assert_eq!(pages.writes().len(), 1);
    assert_eq!(pages.page().failure(), Some(NOT_EDITABLE));
}

/// The dialog opened on a valid file, with a `notify` write in flight and the edit that
/// checks `claude` in the project's backends waiting behind it, after the write was answered
/// with what `written` makes of the project.
fn waiting_rules_answered(written: impl FnOnce(&ProjectId) -> ProjectSnapshot) -> Pages {
    let mut pages = opened_on(ProjectValues::default());
    let project = pages.project.clone();
    pages.choose(&Scope::Project, false);
    pages.app().toggle_project_backend(&project, "claude");
    assert_eq!(pages.writes().len(), 1);
    pages.answer_written(written(&project));
    pages
}

/// A write's answer for `project` with fingerprint 2 that leaves the file broken at `key` of
/// the project's section.
fn broken_at(project: &ProjectId, key: ProjectKey) -> ProjectSnapshot {
    let at = ProjectProblemAt::Setting {
        scope: Scope::Project,
        key,
    };
    broken(project, 2, ProjectValues::default(), at)
}
