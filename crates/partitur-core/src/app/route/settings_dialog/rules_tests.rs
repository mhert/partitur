#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use crate::machine_path::{Machine, MachinePath};
use crate::testing::at;
use std::collections::BTreeSet;
use std::path::PathBuf;

use tempfile::TempDir;

use crate::app::ChildChoice;
use crate::app::settings_dialog::{BackendRow, ModelBlock, ModelRow, SettingField, Shift};
use crate::app::test_support::{
    Fixture, attached_session, backend_id, choice, closed, connect_host_offering, fixture_on,
    host_config, lose_host, on_host, project_dir, proposal_id, proposal_settings, proposed,
    remote_project, repository, send, store_with,
};
use crate::backend::{
    AgentUpdate, BackendEvent, ConfigCategory, ConfigChoice, ConfigOption, SessionFailure,
};
use crate::clock::Clock as _;
use crate::config_file::{AppliedConfig, ConfigEvent, ConfigSnapshot, ConfigValues, Fingerprint};
use crate::ids::{BackendId, BackendInfo, ConfigId, ConfigValueId, ProjectId};
use crate::ids::{BackendSessionId, RequestId, SessionId};
use crate::project_settings_file::{
    LayerValues, ProjectEdit, ProjectKey, ProjectProblem, ProjectProblemAt, ProjectSettingsEvent,
    ProjectSnapshot, ProjectValues,
};
use crate::session::Scope;
use crate::session::{BranchChoice, BranchMode};
use crate::settings::SettingsLayer;
use crate::testing::Call;
use crate::testing::{
    ConfigCall, ProjectSettingsCall, ScriptedConfigFile, ScriptedProjectSettingsFile,
};
use crate::tool_call::ToolRole;

const PATH: &str = "/work/shop/.partitur/settings.toml";

/// Configured backends of the given ids, each named as its id.
fn configured(ids: &[&str]) -> Vec<BackendInfo> {
    ids.iter()
        .map(|&id| BackendInfo {
            id: backend_id(id),
            name: id.into(),
            command: format!("agent-{id}"),
        })
        .collect()
}

/// The two configured backends, `work` and `private`, in that order.
fn work_and_private() -> Vec<BackendInfo> {
    configured(&["work", "private"])
}

fn work() -> BackendId {
    backend_id("work")
}

fn private() -> BackendId {
    backend_id("private")
}

fn list(items: &[&str]) -> Vec<String> {
    items.iter().map(|&item| item.to_owned()).collect()
}

/// The items of `list`, borrowed.
fn strs(list: Option<&Vec<String>>) -> Option<Vec<&str>> {
    list.map(|items| items.iter().map(String::as_str).collect())
}

/// A valid read of the project's file with `fingerprint` whose `[project]` sets `backends`
/// and `models` where given.
fn snapshot(
    project: &ProjectId,
    fingerprint: u64,
    backends: Option<Vec<String>>,
    models: Option<Vec<String>>,
) -> ProjectSnapshot {
    let (b, m) = (strs(backends.as_ref()), strs(models.as_ref()));
    let applied = Ok(proposal_settings(b.as_deref(), m.as_deref()));
    ProjectSnapshot {
        project: project.clone(),
        path: PathBuf::from(PATH),
        fingerprint: Fingerprint(fingerprint),
        values: ProjectValues {
            project: LayerValues {
                backends,
                models,
                ..LayerValues::default()
            },
            ..ProjectValues::default()
        },
        applied,
    }
}

/// An app on the `work` and `private` backends with the project `api` open, the dialog
/// open on its page and both ports recording their calls.
struct Page {
    fixture: Fixture,
    port: ScriptedProjectSettingsFile,
    config: ScriptedConfigFile,
    project: ProjectId,
    _dir: TempDir,
}

/// The page opened on a file whose `[project]` sets `backends` and `models` where given.
fn opened(backends: Option<&[&str]>, models: Option<&[&str]>) -> Page {
    let mut page = unread();
    let read = snapshot(&page.project, 1, backends.map(list), models.map(list));
    page.answer_read(read);
    page
}

/// The page opened, its file not read yet.
fn unread() -> Page {
    let mut fixture = fixture_on(
        crate::testing::MemoryStore::new(),
        work_and_private(),
        work(),
    );
    let dir = project_dir(&["api"]);
    let project = fixture.open(&at(dir.path()));
    page_of(fixture, project, dir)
}

/// The page of the project `project` of `fixture`, which `dir` keeps, its file not read yet.
fn page_of(mut fixture: Fixture, project: ProjectId, dir: TempDir) -> Page {
    let port = ScriptedProjectSettingsFile::new();
    fixture
        .app
        .set_project_settings_file(Box::new(port.clone()));
    let config = ScriptedConfigFile::new();
    fixture.app.set_config_file(Box::new(config.clone()));
    fixture.app.open_settings();
    Page {
        fixture,
        port,
        config,
        project,
        _dir: dir,
    }
}

/// The page of a project on `host`, which offers the `work` and `private` backends while this
/// computer has only `job`, opened on a file whose `[project]` sets `backends` and `models`
/// where given.
fn opened_on_host(backends: Option<&[&str]>, models: Option<&[&str]>) -> Page {
    let project = remote_project();
    let mut fixture = fixture_on(
        store_with(&project, &[]),
        configured(&["job"]),
        backend_id("job"),
    );
    connect_host_offering(&mut fixture.app, &["work", "private"]);
    let mut page = page_of(fixture, project.id, project_dir(&[]));
    let read = snapshot(&page.project, 1, backends.map(list), models.map(list));
    page.answer_read(read);
    page
}

impl Page {
    fn rows(&self) -> Vec<BackendRow> {
        self.fixture.app.project_backend_rows(&self.project)
    }

    fn blocks(&self) -> Vec<ModelBlock> {
        self.fixture.app.project_model_blocks(&self.project)
    }

    fn toggle(&mut self, entry: &str) {
        let project = self.project.clone();
        self.fixture.app.toggle_project_backend(&project, entry);
    }

    fn shift(&mut self, entry: &str, shift: Shift) {
        let project = self.project.clone();
        self.fixture
            .app
            .move_project_backend(&project, entry, shift);
    }

    fn toggle_model(&mut self, backend: &BackendId, model: &str) {
        let project = self.project.clone();
        self.fixture
            .app
            .toggle_project_model(&project, backend, model);
    }

    fn add_model(&mut self, backend: &BackendId, model: &str) {
        let project = self.project.clone();
        self.fixture.app.add_project_model(&project, backend, model);
    }

    fn problem(&self) -> Option<ProjectProblem> {
        self.fixture.app.project_problem(&self.project)
    }

    fn editable(&self, scope: &Scope, key: ProjectKey) -> bool {
        self.fixture.app.project_editable(&self.project, scope, key)
    }

    fn failure(&self) -> Option<String> {
        self.fixture
            .app
            .settings()
            .unwrap()
            .project(&self.project)
            .unwrap()
            .failure()
            .map(str::to_owned)
    }

    fn writes(&self) -> Vec<ProjectEdit> {
        self.port
            .calls()
            .into_iter()
            .filter_map(|call| match call {
                ProjectSettingsCall::Write(_, _, edit, _) => Some(edit),
                ProjectSettingsCall::Read(..) => None,
            })
            .collect()
    }

    /// Answers the last read of the project with `snapshot`.
    fn answer_read(&mut self, snapshot: ProjectSnapshot) {
        let request = self
            .port
            .calls()
            .into_iter()
            .rev()
            .find_map(|call| match call {
                ProjectSettingsCall::Read(request, _) => Some(request),
                ProjectSettingsCall::Write(..) => None,
            })
            .unwrap();
        self.fixture
            .app
            .apply_project_settings_event(ProjectSettingsEvent::Read {
                request,
                project: self.project.clone(),
                path: snapshot.path.clone(),
                outcome: Ok(snapshot),
            });
    }

    /// Answers the last write with the file it makes, a valid one.
    fn answer_write(&mut self) {
        let (request, edit, Fingerprint(before)) = self
            .port
            .calls()
            .into_iter()
            .rev()
            .find_map(|call| match call {
                ProjectSettingsCall::Write(request, _, edit, expected) => {
                    Some((request, edit, expected))
                }
                ProjectSettingsCall::Read(..) => None,
            })
            .unwrap();
        let ProjectEdit::Rules { backends, models } = edit else {
            panic!("not a rules edit: {edit:?}");
        };
        let snapshot = snapshot(&self.project, before + 1, backends, models);
        self.fixture
            .app
            .apply_project_settings_event(ProjectSettingsEvent::Written { request, snapshot });
    }

    /// Chooses the project's own events instead of the inherited ones.
    fn choose_notify(&mut self) {
        let project = self.project.clone();
        self.fixture
            .app
            .set_project_notify_inherited(&project, &Scope::Project, false);
    }

    /// Answers the last write, one of the events, with a file whose rules are still the ones
    /// the page was opened on: `work` alone.
    fn answer_notify_write(&mut self) {
        let request = self
            .port
            .calls()
            .into_iter()
            .rev()
            .find_map(|call| match call {
                ProjectSettingsCall::Write(request, ..) => Some(request),
                ProjectSettingsCall::Read(..) => None,
            })
            .unwrap();
        let snapshot = snapshot(&self.project, 2, Some(list(&["work"])), None);
        self.fixture
            .app
            .apply_project_settings_event(ProjectSettingsEvent::Written { request, snapshot });
    }

    /// Opens the dialog again and answers its read of the project with `snapshot`.
    fn read_again(&mut self, snapshot: ProjectSnapshot) {
        self.fixture.app.close_settings();
        self.fixture.app.open_settings();
        self.answer_read(snapshot);
    }

    /// Makes the `work` backend report the models `choices`, as `(id, name)`.
    fn cache_work_models(&mut self, choices: &[(&str, &str)]) {
        let project = self.project.clone();
        let session = attached_session(&mut self.fixture, &project, Scope::Project);
        send(
            &mut self.fixture,
            &session,
            AgentUpdate::ConfigOptions(vec![ConfigOption {
                id: ConfigId::new("model"),
                name: "Model".into(),
                category: ConfigCategory::Model,
                current: ConfigValueId::new(choices[0].0),
                choices: choices
                    .iter()
                    .map(|&(id, name)| ConfigChoice {
                        id: ConfigValueId::new(id),
                        name: name.into(),
                    })
                    .collect(),
            }]),
        );
    }
}

fn rules(backends: Option<&[&str]>, models: Option<&[&str]>) -> ProjectEdit {
    ProjectEdit::Rules {
        backends: backends.map(list),
        models: models.map(list),
    }
}

fn checked(entry: &str, name: &str) -> BackendRow {
    BackendRow {
        entry: entry.into(),
        name: name.into(),
        checked: true,
        configured: true,
    }
}

fn unchecked(id: &str) -> BackendRow {
    BackendRow {
        entry: id.into(),
        name: id.into(),
        checked: false,
        configured: true,
    }
}

fn row(model: &str, label: &str, checked: bool) -> ModelRow {
    ModelRow {
        model: model.into(),
        label: label.into(),
        checked,
    }
}

/// The backends of the blocks, in order.
fn block_backends(blocks: &[ModelBlock]) -> Vec<BackendId> {
    blocks.iter().map(|block| block.backend.clone()).collect()
}

#[test]
fn rows_list_checked_backends_in_order_then_the_rest() {
    let unset = opened(None, None);
    assert_eq!(unset.rows(), vec![unchecked("work"), unchecked("private")]);

    let one = opened(Some(&["PRIVATE"]), None);
    assert_eq!(
        one.rows(),
        vec![checked("PRIVATE", "private"), unchecked("work")]
    );

    let both = opened(Some(&["private", "Work", "private"]), None);
    assert_eq!(
        both.rows(),
        vec![checked("private", "private"), checked("Work", "work")]
    );
}

#[test]
fn an_unconfigured_backend_shows_checked_with_a_warning() {
    let mut page = opened(Some(&["ghost", "work"]), None);

    assert_eq!(
        page.rows(),
        vec![
            BackendRow {
                entry: "ghost".into(),
                name: "ghost".into(),
                checked: true,
                configured: false,
            },
            checked("work", "work"),
            unchecked("private"),
        ]
    );
    assert_eq!(
        page.problem().map(|problem| problem.at),
        Some(ProjectProblemAt::Setting {
            scope: Scope::Project,
            key: ProjectKey::Backends,
        })
    );

    // Still not valid, but a step towards the fix.
    page.toggle("work");
    assert_eq!(page.writes(), vec![rules(Some(&["ghost"]), None)]);
    page.answer_write();
    page.toggle("GHOST");
    assert_eq!(page.writes()[1], rules(None, None));
    assert_eq!(page.failure(), None);
}

#[test]
fn checking_appends_and_unchecking_the_last_removes_the_key() {
    let mut page = opened(Some(&["work"]), None);

    page.toggle("private");
    assert_eq!(page.writes(), vec![rules(Some(&["work", "private"]), None)]);
    assert_eq!(
        page.rows(),
        vec![checked("work", "work"), checked("private", "private")]
    );
    page.answer_write();
    page.toggle("work");
    page.answer_write();
    page.toggle("private");

    assert_eq!(
        page.writes(),
        vec![
            rules(Some(&["work", "private"]), None),
            rules(Some(&["private"]), None),
            rules(None, None),
        ]
    );
}

#[test]
fn moving_reorders_the_checked_backends() {
    let mut page = opened(Some(&["work", "private"]), None);

    page.shift("work", Shift::Up);
    page.shift("private", Shift::Down);
    page.shift("ghost", Shift::Up);
    assert_eq!(page.writes(), vec![]);

    page.shift("private", Shift::Up);
    assert_eq!(page.writes(), vec![rules(Some(&["private", "work"]), None)]);
    assert_eq!(
        page.rows(),
        vec![checked("private", "private"), checked("work", "work")]
    );
    page.answer_write();
    page.shift("PRIVATE", Shift::Down);
    assert_eq!(page.writes()[1], rules(Some(&["work", "private"]), None));
}

#[test]
fn unchecking_a_backend_removes_its_models_in_the_same_write() {
    let mut page = opened(
        Some(&["work", "private"]),
        Some(&["work/a", "WORK/b", "private/x"]),
    );

    page.toggle("work");

    assert_eq!(
        page.writes(),
        vec![rules(Some(&["private"]), Some(&["private/x"]))]
    );
    page.answer_write();
    page.toggle("work");
    assert_eq!(
        page.writes()[1],
        rules(Some(&["private", "work"]), Some(&["private/x"]))
    );
}

#[test]
fn restricting_backends_drops_models_of_backends_no_longer_allowed() {
    let mut page = opened(None, Some(&["work/a", "private/b"]));

    page.toggle("work");

    assert_eq!(
        page.writes(),
        vec![rules(Some(&["work"]), Some(&["work/a"]))]
    );
}

#[test]
fn model_blocks_follow_the_allowed_backends() {
    let unset = opened(None, None);
    assert_eq!(block_backends(&unset.blocks()), vec![work(), private()]);
    assert_eq!(
        unset.blocks()[1],
        ModelBlock {
            backend: private(),
            name: "private".into(),
            rows: Vec::new(),
            cached: false,
            configured: true,
            loading: true,
        }
    );

    let one = opened(Some(&["private"]), None);
    assert_eq!(block_backends(&one.blocks()), vec![private()]);

    let ordered = opened(Some(&["Private", "ghost", "work"]), None);
    assert_eq!(block_backends(&ordered.blocks()), vec![private(), work()]);

    let none = opened(Some(&[]), None);
    assert_eq!(none.blocks(), vec![]);
}

#[test]
fn a_cached_model_is_written_by_its_id() {
    let mut page = opened(None, None);
    page.cache_work_models(&[("opus-id", "Opus"), ("sonnet-id", "Sonnet")]);

    assert_eq!(
        page.blocks()[0],
        ModelBlock {
            backend: work(),
            name: "work".into(),
            rows: vec![
                row("opus-id", "Opus", false),
                row("sonnet-id", "Sonnet", false),
            ],
            cached: true,
            configured: true,
            loading: false,
        }
    );
    page.toggle_model(&work(), "opus-id");

    assert_eq!(page.writes(), vec![rules(None, Some(&["work/opus-id"]))]);
    assert_eq!(
        page.blocks()[0].rows,
        vec![
            row("opus-id", "Opus", true),
            row("sonnet-id", "Sonnet", false)
        ]
    );
}

#[test]
fn an_existing_entry_keeps_its_spelling() {
    let mut page = opened(None, Some(&["Work/opus"]));
    page.cache_work_models(&[("opus-id", "Opus"), ("sonnet-id", "Sonnet")]);
    assert_eq!(
        page.blocks()[0].rows,
        vec![
            row("opus-id", "Opus", true),
            row("sonnet-id", "Sonnet", false)
        ]
    );

    page.toggle_model(&work(), "sonnet-id");
    page.answer_write();
    page.toggle_model(&work(), "opus-id");

    assert_eq!(
        page.writes(),
        vec![
            rules(None, Some(&["Work/opus", "work/sonnet-id"])),
            rules(None, Some(&["work/sonnet-id"])),
        ]
    );
}

#[test]
fn an_uncached_entry_stays_a_checked_row() {
    let mut page = opened(None, Some(&["work/legacy", "private/legacy"]));
    page.cache_work_models(&[("opus-id", "Opus")]);

    assert_eq!(
        page.blocks()[0].rows,
        vec![row("opus-id", "Opus", false), row("legacy", "legacy", true)]
    );
    assert_eq!(
        page.blocks()[1],
        ModelBlock {
            backend: private(),
            name: "private".into(),
            rows: vec![row("legacy", "legacy", true)],
            cached: false,
            configured: true,
            loading: true,
        }
    );
    page.toggle_model(&work(), "LEGACY");
    assert_eq!(page.writes(), vec![rules(None, Some(&["private/legacy"]))]);
}

#[test]
fn nothing_cached_offers_only_add_model() {
    let mut page = opened(None, None);

    let block = &page.blocks()[1];
    assert!(!block.cached);
    assert_eq!(block.rows, vec![]);

    page.add_model(&private(), " gpt-5 ");
    assert_eq!(page.writes(), vec![rules(None, Some(&["private/gpt-5"]))]);
}

#[test]
fn adding_a_blank_model_writes_nothing() {
    let mut page = opened(None, Some(&["work/opus-id"]));
    page.cache_work_models(&[("opus-id", "Opus")]);

    page.add_model(&work(), "  ");
    page.add_model(&work(), "OPUS");
    page.add_model(&work(), "opus-id");
    assert_eq!(page.writes(), vec![]);

    page.add_model(&work(), "haiku");
    assert_eq!(
        page.writes(),
        vec![rules(None, Some(&["work/opus-id", "work/haiku"]))]
    );
}

/// A `config.toml` snapshot whose backends are `ids`, the first the default, and whose host is `host`.
fn config_with(fingerprint: u64, ids: &[&str]) -> ConfigSnapshot {
    let backends = configured(ids);
    ConfigSnapshot {
        path: PathBuf::from("/home/me/.config/partitur/config.toml"),
        fingerprint: Fingerprint(fingerprint),
        values: ConfigValues {
            hosts: Vec::new(),
            worktree_path: None,
            link_opener: None,
            file_opener: None,
            command_check_model: None,
            notify: None,
            update_check: true,
            default: None,
            backends: Vec::new(),
            unresolved: BTreeSet::new(),
        },
        applied: Ok(AppliedConfig {
            hosts: vec![host_config()],
            global: SettingsLayer::default(),
            default: backends[0].id.clone(),
            backends,
            update_check: true,
        }),
    }
}

impl Page {
    /// Answers the dialog's read of `config.toml` with the `work` and `private` backends.
    fn answer_config_read(&mut self) {
        let read = self
            .config
            .calls()
            .into_iter()
            .find_map(|call| match call {
                ConfigCall::Read(request) => Some(request),
                _ => None,
            })
            .unwrap();
        self.fixture.app.apply_config_event(ConfigEvent::Read {
            request: read,
            outcome: Ok(config_with(1, &["work", "private"])),
        });
    }

    /// Renames the `work` backend to `job` through a write of `config.toml`.
    fn rename_work_to_job(&mut self) {
        self.fixture.app.toggle_update_check();
        let written = self
            .config
            .calls()
            .into_iter()
            .find_map(|call| match call {
                ConfigCall::Write(request, ..) => Some(request),
                _ => None,
            })
            .unwrap();
        self.fixture.app.apply_config_event(ConfigEvent::Written {
            request: written,
            snapshot: config_with(2, &["job", "private"]),
        });
    }
}

#[test]
fn a_config_change_revalidates_project_rules() {
    let mut page = opened(Some(&["work"]), None);
    page.answer_config_read();
    assert_eq!(page.problem(), None);
    assert!(page.editable(&Scope::Project, ProjectKey::LinkOpener));

    page.rename_work_to_job();

    let message = "backends names work, which is not a configured backend";
    assert_eq!(
        page.problem(),
        Some(ProjectProblem {
            at: ProjectProblemAt::Setting {
                scope: Scope::Project,
                key: ProjectKey::Backends,
            },
            message: message.into(),
            reason: message.into(),
        })
    );
    assert!(!page.editable(&Scope::Project, ProjectKey::LinkOpener));
    assert!(page.editable(&Scope::Project, ProjectKey::Backends));
    assert!(page.editable(&Scope::Project, ProjectKey::Models));
    assert_eq!(
        page.rows(),
        vec![
            BackendRow {
                entry: "work".into(),
                name: "work".into(),
                checked: true,
                configured: false,
            },
            unchecked("job"),
            unchecked("private"),
        ]
    );
}

#[test]
fn a_models_problem_is_found_too() {
    let page = opened(Some(&["work"]), Some(&["private/x"]));

    assert_eq!(
        page.problem().map(|problem| problem.at),
        Some(ProjectProblemAt::Setting {
            scope: Scope::Project,
            key: ProjectKey::Models,
        })
    );
    assert!(page.editable(&Scope::Project, ProjectKey::Backends));
    assert!(!page.editable(&Scope::Project, ProjectKey::Notify));
}

#[test]
fn an_invalid_rules_edit_is_not_written() {
    let mut page = opened(None, None);

    page.add_model(&backend_id("ghost"), "x");
    assert_eq!(page.writes(), vec![]);
    assert_eq!(
        page.failure().as_deref(),
        Some("models entry \"ghost/x\" names ghost, which is not a configured backend — not saved")
    );

    page.toggle("nope");
    assert_eq!(page.writes(), vec![]);
    assert_eq!(
        page.failure().as_deref(),
        Some("backends names nope, which is not a configured backend — not saved")
    );
}

#[test]
fn a_problem_at_one_rules_key_lets_the_rules_edit_be_written() {
    let mut page = unread();
    let mut broken = snapshot(&page.project, 1, Some(list(&["work"])), None);
    broken.applied = Err(ProjectProblem {
        at: ProjectProblemAt::Setting {
            scope: Scope::Project,
            key: ProjectKey::Models,
        },
        message: "it is broken".into(),
        reason: "it is broken".into(),
    });
    page.answer_read(broken);

    assert!(page.editable(&Scope::Project, ProjectKey::Models));
    assert!(page.editable(&Scope::Project, ProjectKey::Backends));
    assert!(!page.editable(&Scope::Project, ProjectKey::LinkOpener));
    page.toggle("private");
    assert_eq!(page.writes(), vec![rules(Some(&["work", "private"]), None)]);
}

#[test]
fn rules_are_not_edited_where_the_file_does_not_let_them() {
    let mut page = unread();
    let mut broken = snapshot(&page.project, 1, None, None);
    broken.applied = Err(ProjectProblem {
        at: ProjectProblemAt::Setting {
            scope: Scope::Project,
            key: ProjectKey::LinkOpener,
        },
        message: "it is broken".into(),
        reason: "it is broken".into(),
    });
    page.answer_read(broken);
    let api = Scope::Repository(repository("api"));

    page.toggle("work");
    page.add_model(&work(), "opus");
    assert_eq!(page.writes(), vec![]);
    assert!(!page.editable(&Scope::Project, ProjectKey::Backends));

    let valid = opened(None, None);
    assert!(valid.editable(&Scope::Project, ProjectKey::Backends));
    assert!(!valid.editable(&api, ProjectKey::Backends));
    assert!(!valid.editable(&api, ProjectKey::Models));
}

#[test]
fn a_closed_page_has_no_rows_and_takes_no_edit() {
    let mut page = opened(Some(&["work"]), None);
    page.fixture.app.close_settings();

    page.toggle("private");
    page.add_model(&work(), "opus");
    assert_eq!(page.writes(), vec![]);
    assert_eq!(page.rows(), vec![unchecked("work"), unchecked("private")]);
    assert_eq!(block_backends(&page.blocks()), vec![work(), private()]);
}

#[test]
fn a_change_that_changes_nothing_writes_nothing() {
    let mut page = opened(Some(&["work"]), None);

    // A model of a backend the project does not allow is dropped at once.
    page.toggle_model(&private(), "x");

    assert_eq!(page.writes(), vec![]);
    assert_eq!(page.failure(), None);
}

#[test]
fn unchecking_a_renamed_backend_removes_its_models() {
    let mut page = opened(Some(&["work"]), Some(&["work/a"]));
    page.answer_config_read();
    page.rename_work_to_job();

    page.toggle("work");

    assert_eq!(page.writes(), vec![rules(None, None)]);
}

#[test]
fn unchecking_the_last_backend_removes_its_models() {
    let mut page = opened(Some(&["work"]), Some(&["WORK/a"]));

    page.toggle("work");

    assert_eq!(page.writes(), vec![rules(None, None)]);
}

#[test]
fn a_models_entry_of_a_renamed_backend_gets_a_block_to_uncheck() {
    let mut page = opened(None, Some(&["work/a"]));
    page.answer_config_read();
    page.rename_work_to_job();

    assert_eq!(
        block_backends(&page.blocks()),
        vec![backend_id("job"), private(), work()]
    );
    assert_eq!(
        page.blocks()[2],
        ModelBlock {
            backend: work(),
            name: "work".into(),
            rows: vec![row("a", "a", true)],
            cached: false,
            configured: false,
            loading: false,
        }
    );
    page.toggle_model(&work(), "a");

    assert_eq!(page.writes(), vec![rules(None, None)]);
}

#[test]
fn unconfigured_blocks_follow_in_the_order_models_names_them() {
    let page = opened(
        None,
        Some(&["Ghost/x", "work/a", "phantom/p", "GHOST/y", "a\\b/z"]),
    );

    let blocks = page.blocks();
    assert_eq!(
        block_backends(&blocks),
        vec![
            work(),
            private(),
            backend_id("ghost"),
            backend_id("phantom")
        ]
    );
    assert_eq!(blocks[2].name, "Ghost");
    assert_eq!(
        blocks[2].rows,
        vec![row("x", "x", true), row("y", "y", true)]
    );
    assert!(!blocks[2].configured);
    assert!(blocks[0].configured);
}

#[test]
fn an_entry_that_names_no_model_is_not_written_back() {
    let mut page = unread();
    let odd = ProjectSnapshot {
        project: page.project.clone(),
        path: PathBuf::from(PATH),
        fingerprint: Fingerprint(1),
        values: ProjectValues {
            project: LayerValues {
                models: Some(list(&["nomodel"])),
                ..LayerValues::default()
            },
            ..ProjectValues::default()
        },
        applied: Ok(crate::settings::ProjectSettings::default()),
    };
    page.answer_read(odd);

    page.add_model(&work(), "sonnet");

    assert_eq!(page.writes(), vec![]);
    let failure = page.failure().unwrap();
    assert!(failure.ends_with(" — not saved"), "{failure}");
    assert!(failure.contains("nomodel"), "{failure}");
}

/// The creates the backend received: request, session, backend and folder, and the role.
fn creates(page: &Page) -> Vec<(RequestId, SessionId, String, MachinePath, ToolRole)> {
    page.fixture
        .backend
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            Call::NewSession {
                request,
                session,
                backend,
                cwd,
                role,
            } => Some((request, session, backend.as_str().to_owned(), cwd, role)),
            _ => None,
        })
        .collect()
}

/// The backends of the creates, in order.
fn created_on(page: &Page) -> Vec<String> {
    creates(page).into_iter().map(|create| create.2).collect()
}

/// The probe the last create on `backend` started.
fn probe_of(page: &Page, backend: &str) -> (RequestId, SessionId) {
    let (request, session, ..) = creates(page)
        .into_iter()
        .rfind(|create| create.2 == backend)
        .unwrap();
    (request, session)
}

/// Options of an agent that offers the models `ids`, the first in use.
fn model_options(ids: &[&str]) -> Vec<ConfigOption> {
    vec![ConfigOption {
        id: ConfigId::new("model"),
        name: "Model".into(),
        category: ConfigCategory::Model,
        current: ConfigValueId::new(ids[0]),
        choices: ids
            .iter()
            .map(|id| ConfigChoice {
                id: ConfigValueId::new(*id),
                name: (*id).into(),
            })
            .collect(),
    }]
}

impl Page {
    /// Answers the last create on `backend` with `config`.
    fn answer_create(&mut self, backend: &str, config: Vec<ConfigOption>) {
        let (request, session) = probe_of(self, backend);
        self.fixture
            .app
            .apply_event(BackendEvent::SessionCreated {
                request,
                session,
                backend_session: BackendSessionId::new("probe"),
                config,
            })
            .unwrap();
    }

    /// Fails the last create on `backend`.
    fn fail_create(&mut self, backend: &str) {
        let (request, session) = probe_of(self, backend);
        self.fixture
            .app
            .apply_event(BackendEvent::RequestFailed {
                request,
                session,
                error: SessionFailure::RequestFailed("no agent".into()),
            })
            .unwrap();
    }

    /// Answers the dialog's last read of `config.toml` with the backends `ids`.
    fn config_changes_to(&mut self, ids: &[&str]) {
        let request = self
            .config
            .calls()
            .into_iter()
            .rev()
            .find_map(|call| match call {
                ConfigCall::Read(request) => Some(request),
                _ => None,
            })
            .unwrap();
        self.fixture.app.apply_config_event(ConfigEvent::Read {
            request,
            outcome: Ok(config_with(2, ids)),
        });
    }

    /// Lets a checked row on `backend` of a proposer in the project want its models.
    fn card_wants(&mut self, backend: &str) {
        let project = self.project.clone();
        let session = attached_session(&mut self.fixture, &project, Scope::Project);
        self.fixture
            .app
            .record_proposal(&session, vec![proposed("api", "Do it", "")])
            .unwrap();
        let proposal = proposal_id(&self.fixture.app, &session);
        let row = ChildChoice {
            backend: backend_id(backend),
            branch: BranchChoice {
                mode: BranchMode::CheckedOut,
                ..BranchChoice::default()
            },
            ..choice("api", "Do it", "", false)
        };
        self.fixture
            .app
            .check_split(&session, &proposal, &[row])
            .unwrap();
    }

    fn closed(&self) -> Vec<SessionId> {
        closed(&self.fixture.backend)
    }
}

#[test]
fn an_open_page_starts_a_probe_per_allowed_backend() {
    let page = opened(Some(&["work"]), None);

    let started = creates(&page);
    assert_eq!(started.len(), 1);
    let (_, _, backend, cwd, role) = &started[0];
    assert_eq!(backend, "work");
    assert!(cwd.as_path().ends_with("api"));
    assert_eq!(*role, ToolRole::Plain);
}

#[test]
fn every_configured_backend_is_probed_while_backends_is_unset() {
    let page = opened(None, None);

    assert_eq!(created_on(&page), vec!["work", "private"]);
}

#[test]
fn an_unread_page_starts_nothing() {
    let page = unread();

    assert_eq!(creates(&page), vec![]);
}

#[test]
fn ticking_a_backend_starts_its_probe_at_once() {
    let mut page = opened(Some(&["work"]), None);

    page.toggle("private");

    assert_eq!(page.writes().len(), 1);
    assert_eq!(created_on(&page), vec!["work", "private"]);
}

#[test]
fn unticking_a_backend_closes_its_probe() {
    let mut page = opened(Some(&["work", "private"]), None);
    let (_, private_probe) = probe_of(&page, "private");

    page.toggle("private");

    assert_eq!(page.closed(), vec![private_probe]);
}

#[test]
fn a_cached_backend_starts_no_probe() {
    let mut page = unread();
    let now = page.fixture.clock.now();
    page.fixture
        .app
        .probes
        .remember(&Machine::Local, &work(), &model_options(&["opus"]), now);
    let read = snapshot(&page.project, 1, Some(list(&["work"])), None);

    page.answer_read(read);

    assert_eq!(creates(&page), vec![]);
}

#[test]
fn the_settings_ask_no_efforts() {
    let mut page = opened(Some(&["work"]), None);

    page.answer_create("work", model_options(&["opus", "haiku"]));

    let switches = page
        .fixture
        .backend
        .calls()
        .into_iter()
        .filter(|call| matches!(call, Call::SetConfig { .. }))
        .count();
    assert_eq!(switches, 0);
    assert_eq!(
        page.blocks()[0].rows,
        vec![row("opus", "opus", false), row("haiku", "haiku", false)]
    );
}

#[test]
fn closing_the_dialog_closes_its_probes_and_reopening_retries() {
    let mut page = opened(Some(&["work"]), None);
    page.fail_create("work");
    let again = snapshot(&page.project, 1, Some(list(&["work"])), None);
    page.answer_read(again.clone());
    assert_eq!(creates(&page).len(), 1);

    page.fixture.app.close_settings();
    page.fixture.app.open_settings();
    page.answer_read(again);

    assert_eq!(created_on(&page), vec!["work", "work"]);
}

#[test]
fn closing_the_dialog_closes_a_running_probe() {
    let mut page = opened(Some(&["work"]), None);
    let (_, probe) = probe_of(&page, "work");

    page.fixture.app.close_settings();

    assert_eq!(page.closed(), vec![probe]);
}

#[test]
fn closing_the_project_closes_its_probes() {
    let mut page = opened(Some(&["work"]), None);
    let (_, probe) = probe_of(&page, "work");

    page.fixture
        .app
        .close_project(page.project.clone())
        .unwrap();

    assert_eq!(page.closed(), vec![probe]);
}

#[test]
fn a_config_change_ends_a_removed_backends_probe() {
    let mut page = opened(None, None);
    let (_, private_probe) = probe_of(&page, "private");

    page.config_changes_to(&["work"]);

    assert_eq!(page.closed(), vec![private_probe]);
}

#[test]
fn closing_the_dialog_keeps_a_probe_a_card_wants() {
    let mut page = opened(Some(&["work"]), None);
    let (_, probe) = probe_of(&page, "work");
    page.card_wants("work");

    page.fixture.app.close_settings();

    assert!(!page.closed().contains(&probe));
}

#[test]
fn a_row_whose_backend_leaves_config_closes_its_probe() {
    let mut page = opened(Some(&["work"]), None);
    page.card_wants("private");
    let (_, private_probe) = probe_of(&page, "private");
    page.fixture.app.close_settings();
    assert!(!page.closed().contains(&private_probe));
    page.fixture.app.open_settings();

    page.config_changes_to(&["work"]);

    assert!(page.closed().contains(&private_probe));
}

#[test]
fn a_probed_backend_is_loading_until_its_models_arrive() {
    let mut page = opened(None, None);

    let blocks = page.blocks();
    assert!(blocks.iter().all(|block| block.loading && !block.cached));

    page.answer_create("work", model_options(&["opus"]));

    let blocks = page.blocks();
    assert!(!blocks[0].loading);
    assert!(blocks[0].cached);
    assert!(blocks[1].loading);
}

#[test]
fn a_failed_probe_is_not_loading() {
    let mut page = opened(None, None);

    page.fail_create("private");

    let block = &page.blocks()[1];
    assert!(!block.loading);
    assert!(!block.cached);
}

#[test]
fn cached_models_show_while_a_probe_runs() {
    let mut page = opened(None, None);
    let now = page.fixture.clock.now();
    page.fixture
        .app
        .probes
        .remember(&Machine::Local, &work(), &model_options(&["opus"]), now);

    let block = &page.blocks()[0];
    assert!(block.cached);
    assert!(!block.loading);
}

#[test]
fn an_unconfigured_block_is_never_loading() {
    let page = opened(Some(&["work"]), Some(&["ghost/x"]));

    let blocks = page.blocks();
    let ghost = blocks
        .iter()
        .find(|block| block.backend.as_str() == "ghost")
        .unwrap();
    assert!(!ghost.configured);
    assert!(!ghost.loading);
}

#[test]
fn a_remote_projects_page_is_about_its_hosts_backends() {
    let mut page = opened_on_host(Some(&["work"]), Some(&["work/opus"]));

    assert_eq!(page.problem(), None);
    assert!(page.editable(&Scope::Project, ProjectKey::LinkOpener));
    assert_eq!(
        page.rows(),
        vec![checked("work", "work"), unchecked("private")]
    );
    assert_eq!(block_backends(&page.blocks()), vec![work()]);

    page.toggle("private");
    page.answer_write();
    page.shift("private", Shift::Up);

    assert_eq!(
        page.writes(),
        vec![
            rules(Some(&["work", "private"]), Some(&["work/opus"])),
            rules(Some(&["private", "work"]), Some(&["work/opus"])),
        ]
    );
}

#[test]
fn a_remote_projects_models_are_the_ones_its_host_reported() {
    let mut page = opened_on_host(Some(&["work"]), Some(&["work/opus"]));
    let now = page.fixture.clock.now();
    let mut on_the_host = model_options(&["opus-id"]);
    on_the_host[0].choices[0].name = "Opus".into();
    let the_host = on_host("/w").machine().clone();
    let probes = &mut page.fixture.app.probes;
    probes.remember(&Machine::Local, &work(), &model_options(&["here"]), now);
    probes.remember(&the_host, &work(), &on_the_host, now);

    assert_eq!(page.blocks()[0].rows, vec![row("opus-id", "Opus", true)]);

    // Only the host's list tells that the id names the model the entry does.
    page.add_model(&work(), "opus-id");
    assert!(page.writes().is_empty());
    page.toggle_model(&work(), "opus-id");
    assert_eq!(page.writes(), vec![rules(Some(&["work"]), None)]);
}

#[test]
fn a_changed_config_file_leaves_a_remote_projects_page() {
    let mut page = opened_on_host(Some(&["work"]), None);
    page.answer_config_read();
    page.rename_work_to_job();

    assert_eq!(page.problem(), None);
    assert_eq!(
        page.rows(),
        vec![checked("work", "work"), unchecked("private")]
    );
}

/// What a page says about a change of its rules while its host `host` is not connected.
const HOST_NOT_CONNECTED: &str = "host is not connected — not saved";

#[test]
fn a_page_of_a_host_that_is_not_connected_has_no_configured_backend_and_no_problem() {
    let mut page = opened_on_host(Some(&["work"]), Some(&["work/opus"]));

    lose_host(&mut page.fixture.app);

    assert_eq!(
        page.rows(),
        vec![BackendRow {
            configured: false,
            ..checked("work", "work")
        }]
    );
    assert_eq!(page.problem(), None);
    for key in [
        ProjectKey::LinkOpener,
        ProjectKey::Notify,
        ProjectKey::Backends,
        ProjectKey::Models,
    ] {
        assert!(page.editable(&Scope::Project, key), "{key:?}");
    }
}

#[test]
fn the_rules_of_a_host_are_judged_again_once_it_is_connected() {
    let mut page = opened_on_host(Some(&["work"]), None);
    lose_host(&mut page.fixture.app);
    assert_eq!(page.problem(), None);

    connect_host_offering(&mut page.fixture.app, &["private"]);

    assert!(page.problem().is_some());
    assert!(!page.editable(&Scope::Project, ProjectKey::LinkOpener));
}

#[test]
fn a_change_of_the_rules_is_refused_while_the_host_is_not_connected() {
    let changes: [fn(&mut Page); 5] = [
        |page| page.toggle("work"),
        |page| page.toggle("ghost"),
        |page| page.shift("private", Shift::Up),
        |page| page.toggle_model(&work(), "opus"),
        |page| page.add_model(&work(), "sonnet"),
    ];
    for change in changes {
        let mut page = opened_on_host(Some(&["work", "private"]), Some(&["work/opus"]));
        lose_host(&mut page.fixture.app);

        change(&mut page);

        assert!(page.writes().is_empty());
        assert_eq!(page.failure().as_deref(), Some(HOST_NOT_CONNECTED));

        connect_host_offering(&mut page.fixture.app, &["work", "private"]);
        page.toggle("private");
        assert_eq!(
            page.writes(),
            vec![rules(Some(&["work"]), Some(&["work/opus"]))]
        );
    }
}

#[test]
fn another_key_waiting_for_a_write_goes_out_though_the_host_was_lost() {
    let mut page = opened_on_host(Some(&["work"]), None);
    page.toggle("private");
    page.choose_notify();
    assert_eq!(page.writes().len(), 1);
    lose_host(&mut page.fixture.app);

    page.answer_write();

    let writes = page.writes();
    assert_eq!(writes.len(), 2);
    assert!(
        matches!(&writes[1], ProjectEdit::Notify { .. }),
        "{writes:?}"
    );
    assert_eq!(page.failure(), None);
}

#[test]
fn another_key_is_written_while_the_host_is_not_connected() {
    let mut page = opened_on_host(Some(&["work"]), None);
    lose_host(&mut page.fixture.app);

    page.choose_notify();
    let project = page.project.clone();
    let app = &mut page.fixture.app;
    app.edit_project_setting(
        &project,
        Scope::Project,
        SettingField::LinkOpener,
        "firefox".into(),
    );
    app.commit_project_setting(&project, &Scope::Project, SettingField::LinkOpener);
    assert_eq!(page.writes().len(), 1);
    page.answer_notify_write();

    let writes = page.writes();
    assert!(
        matches!(
            &writes[..],
            [ProjectEdit::Notify { .. }, ProjectEdit::Text { .. }]
        ),
        "{writes:?}"
    );
    assert_eq!(page.failure(), None);
}

#[test]
fn a_change_of_the_rules_that_waited_is_refused_when_the_host_was_lost() {
    let mut page = opened_on_host(Some(&["work"]), None);
    page.toggle("private");
    page.toggle_model(&work(), "opus");
    assert_eq!(page.writes().len(), 1);
    lose_host(&mut page.fixture.app);

    page.answer_write();

    assert_eq!(page.writes().len(), 1);
    assert_eq!(page.failure().as_deref(), Some(HOST_NOT_CONNECTED));
}

#[test]
fn a_broken_file_keeps_its_problem_while_the_host_is_not_connected() {
    let mut page = opened_on_host(Some(&["work"]), None);
    lose_host(&mut page.fixture.app);
    let problem = ProjectProblem {
        at: ProjectProblemAt::File,
        message: "it is broken".into(),
        reason: "it is broken".into(),
    };

    page.read_again(ProjectSnapshot {
        applied: Err(problem.clone()),
        ..snapshot(&page.project, 2, Some(list(&["work"])), None)
    });

    assert_eq!(page.problem(), Some(problem));
    assert!(!page.editable(&Scope::Project, ProjectKey::LinkOpener));
    page.toggle("work");
    assert!(page.writes().is_empty());
    assert_eq!(page.failure(), None);
}
