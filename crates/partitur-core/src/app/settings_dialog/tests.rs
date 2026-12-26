#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use crate::testing::at;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use super::{BackendPart, ConfigEffect, SettingField, SettingsEditor};
use crate::app::ids::Ids;
use crate::app::settings::Settings;
use crate::app::test_support::{backend_id, repository};
use crate::config_file::{
    AppliedConfig, BackendEntry, ConfigEdit, ConfigEvent, ConfigRequestId, ConfigSnapshot,
    ConfigValues, Fingerprint, Thinking, WriteRefusal,
};
use crate::ids::{BackendInfo, ProjectId};
use crate::project::{Project, Repository};
use crate::project_settings_file::{
    LayerValues, ProjectEdit, ProjectKey, ProjectProblem, ProjectProblemAt, ProjectSettingsEvent,
    ProjectSnapshot, ProjectValues,
};
use crate::session::{Fold, Scope};
use crate::settings::{GlobalSettings, ProjectSettings, SettingsLayer};

const PATH: &str = "/home/me/.config/partitur/config.toml";
const WORKTREES: &str = "~/wt/{branch}";
const BROWSER: &str = "firefox -P work";

fn entry(command: &str) -> BackendEntry {
    BackendEntry {
        command: command.into(),
        args: Vec::new(),
        env: BTreeMap::new(),
        thinking: Thinking::Summarized,
    }
}

/// What a file with only the `claude` backend holds.
fn values() -> ConfigValues {
    ConfigValues {
        hosts: Vec::new(),
        worktree_path: None,
        link_opener: None,
        file_opener: None,
        command_check_model: None,
        notify: None,
        update_check: true,
        default: None,
        backends: vec![(backend_id("claude"), entry("claude-agent-acp"))],
        unresolved: BTreeSet::new(),
    }
}

/// What the core runs with when `values` apply; only the backends and the update check matter
/// to these tests.
fn applied(values: &ConfigValues) -> AppliedConfig {
    let backends: Vec<BackendInfo> = values
        .backends
        .iter()
        .map(|(id, entry)| BackendInfo {
            id: id.clone(),
            name: id.to_string(),
            command: entry.command.clone(),
        })
        .collect();
    AppliedConfig {
        hosts: Vec::new(),
        global: SettingsLayer::default(),
        default: backends[0].id.clone(),
        backends,
        update_check: values.update_check,
    }
}

/// A read of a valid file with `fingerprint` that holds `values`.
fn snapshot(fingerprint: u64, values: ConfigValues) -> ConfigSnapshot {
    let applied = Ok(applied(&values));
    ConfigSnapshot {
        path: PathBuf::from(PATH),
        fingerprint: Fingerprint(fingerprint),
        values,
        applied,
    }
}

/// The `Apply` of `snapshot`, which must apply.
fn apply(snapshot: &ConfigSnapshot) -> ConfigEffect {
    ConfigEffect::Apply(snapshot.applied.clone().unwrap())
}

/// The editor and the ids it draws from.
struct Editor {
    editor: SettingsEditor,
    ids: Ids,
}

impl Editor {
    fn new() -> Self {
        Self {
            editor: SettingsEditor::new(),
            ids: Ids::new(),
        }
    }

    fn open(&mut self) -> Vec<ConfigEffect> {
        self.editor.open(&mut self.ids)
    }

    fn answer(&mut self, event: ConfigEvent) -> Vec<ConfigEffect> {
        self.editor.answered(event, &mut self.ids)
    }

    /// Types `value` into `field` and commits it.
    fn type_in(&mut self, field: SettingField, value: &str) -> Vec<ConfigEffect> {
        let edited = self.editor.edit_setting(field, value.into());
        assert_eq!(edited, []);
        self.editor.commit_setting(field, &mut self.ids)
    }
}

/// An editor opened on `snapshot`, whose read was request 1.
fn opened(snapshot: ConfigSnapshot) -> Editor {
    let mut editor = Editor::new();
    editor.open();
    let effects = editor.answer(ConfigEvent::Read {
        request: ConfigRequestId(1),
        outcome: Ok(snapshot),
    });
    assert_eq!(effects.len(), 1, "{effects:?}");
    editor
}

/// `values` with the worktree path set to [`WORKTREES`].
fn with_worktrees() -> ConfigValues {
    ConfigValues {
        worktree_path: Some(WORKTREES.into()),
        ..values()
    }
}

#[test]
fn opening_reads_the_file_with_the_next_config_id() {
    let mut editor = Editor::new();
    assert!(editor.editor.shown().is_none());

    let effects = editor.open();

    assert_eq!(
        effects,
        [ConfigEffect::Read {
            request: ConfigRequestId(1)
        }]
    );
    let shown = editor.editor.shown().unwrap();
    assert_eq!(shown.values(), None);
}

#[test]
fn a_read_applies_the_file_before_it_commits_the_drafts() {
    let mut editor = Editor::new();
    editor.open();
    let typed = editor
        .editor
        .edit_setting(SettingField::WorktreePath, WORKTREES.into());
    assert_eq!(typed, []);
    let read = snapshot(4, values());

    let effects = editor.answer(ConfigEvent::Read {
        request: ConfigRequestId(1),
        outcome: Ok(read.clone()),
    });

    assert_eq!(
        effects,
        [
            apply(&read),
            ConfigEffect::Write {
                request: ConfigRequestId(2),
                edit: ConfigEdit::WorktreePath(Some(WORKTREES.into())),
                fingerprint: Fingerprint(4),
            },
        ]
    );
}

#[test]
fn one_write_is_out_at_a_time() {
    let mut editor = opened(snapshot(1, values()));

    let first = editor.type_in(SettingField::WorktreePath, WORKTREES);
    let second = editor.type_in(SettingField::LinkOpener, BROWSER);

    assert_eq!(
        first,
        [ConfigEffect::Write {
            request: ConfigRequestId(2),
            edit: ConfigEdit::WorktreePath(Some(WORKTREES.into())),
            fingerprint: Fingerprint(1),
        }]
    );
    assert_eq!(second, []);

    let written = snapshot(2, with_worktrees());
    let effects = editor.answer(ConfigEvent::Written {
        request: ConfigRequestId(2),
        snapshot: written.clone(),
    });

    assert_eq!(
        effects,
        [
            apply(&written),
            ConfigEffect::Write {
                request: ConfigRequestId(3),
                edit: ConfigEdit::LinkOpener(Some(BROWSER.into())),
                fingerprint: Fingerprint(2),
            },
        ]
    );
}

#[test]
fn a_conflict_sends_nothing_until_reload() {
    let mut editor = opened(snapshot(1, values()));
    editor.type_in(SettingField::WorktreePath, WORKTREES);

    let refused = editor.answer(ConfigEvent::Refused {
        request: ConfigRequestId(2),
        reason: WriteRefusal::Conflict,
    });

    assert_eq!(refused, []);
    assert!(editor.editor.shown().unwrap().conflict());
    assert_eq!(editor.type_in(SettingField::LinkOpener, BROWSER), []);

    let reload = editor.editor.reload(&mut editor.ids);

    assert_eq!(
        reload,
        [ConfigEffect::Read {
            request: ConfigRequestId(3)
        }]
    );

    let read = snapshot(5, values());
    let effects = editor.answer(ConfigEvent::Read {
        request: ConfigRequestId(3),
        outcome: Ok(read.clone()),
    });

    assert_eq!(
        effects,
        [
            apply(&read),
            ConfigEffect::Write {
                request: ConfigRequestId(4),
                edit: ConfigEdit::WorktreePath(Some(WORKTREES.into())),
                fingerprint: Fingerprint(5),
            },
        ]
    );
    assert!(!editor.editor.shown().unwrap().conflict());
}

#[test]
fn a_closed_dialog_still_applies_the_write_in_flight() {
    let mut editor = opened(snapshot(1, values()));
    editor.type_in(SettingField::WorktreePath, WORKTREES);

    assert_eq!(editor.editor.close(), []);
    assert!(editor.editor.shown().is_none());

    let written = snapshot(2, with_worktrees());
    let effects = editor.answer(ConfigEvent::Written {
        request: ConfigRequestId(2),
        snapshot: written.clone(),
    });

    assert_eq!(effects, [apply(&written)]);
    assert!(editor.editor.shown().is_none());

    let reopened = editor.open();

    assert_eq!(
        reopened,
        [ConfigEffect::Read {
            request: ConfigRequestId(3)
        }]
    );
    let shown = editor.editor.shown().unwrap();
    assert_eq!(shown.values(), None);
    assert_eq!(shown.draft(SettingField::WorktreePath), None);
}

#[test]
fn an_incomplete_backend_checks_no_command() {
    let mut editor = opened(snapshot(1, values()));
    assert_eq!(editor.editor.add_backend(), []);
    assert_eq!(
        editor
            .editor
            .edit_backend(1, BackendPart::Name, "new".into()),
        []
    );

    let effects = editor.editor.commit_backend(1, &mut editor.ids);

    assert_eq!(effects, []);
    let row = &editor.editor.shown().unwrap().backend_drafts()[1];
    assert_eq!(row.error.as_deref(), Some("a backend needs a command"));
    assert!(!row.checking());
}

#[test]
fn a_complete_backend_checks_its_command_then_writes_once_found() {
    let mut editor = opened(snapshot(1, values()));
    editor.editor.add_backend();
    editor
        .editor
        .edit_backend(1, BackendPart::Name, "new".into());
    editor
        .editor
        .edit_backend(1, BackendPart::Command, "new-agent".into());

    let checks = editor.editor.commit_backend(1, &mut editor.ids);

    assert_eq!(
        checks,
        [ConfigEffect::CheckCommand {
            request: ConfigRequestId(2),
            command: "new-agent".into(),
        }]
    );

    let effects = editor.answer(ConfigEvent::CommandChecked {
        request: ConfigRequestId(2),
        command: "new-agent".into(),
        found: true,
    });

    assert_eq!(
        effects,
        [ConfigEffect::Write {
            request: ConfigRequestId(3),
            edit: ConfigEdit::PutBackend {
                previous: None,
                id: backend_id("new"),
                entry: entry("new-agent"),
            },
            fingerprint: Fingerprint(1),
        }]
    );
}

#[test]
fn an_answer_nobody_waits_for_does_nothing() {
    let unknown = ConfigRequestId(99);
    let answers = || {
        [
            ConfigEvent::Read {
                request: unknown,
                outcome: Ok(snapshot(7, with_worktrees())),
            },
            ConfigEvent::Written {
                request: unknown,
                snapshot: snapshot(7, with_worktrees()),
            },
            ConfigEvent::Refused {
                request: unknown,
                reason: WriteRefusal::Conflict,
            },
            ConfigEvent::CommandChecked {
                request: unknown,
                command: "claude-agent-acp".into(),
                found: true,
            },
        ]
    };

    let mut closed = Editor::new();
    for answer in answers() {
        assert_eq!(closed.answer(answer), []);
    }
    assert!(closed.editor.shown().is_none());

    let mut editor = opened(snapshot(1, values()));
    for answer in answers() {
        assert_eq!(editor.answer(answer), []);
    }
    let shown = editor.editor.shown().unwrap();
    assert_eq!(shown.values(), Some(&values()));
    assert!(!shown.conflict());
}

/// A project named `name` with the one repository `api`, open unless `closed`.
fn project(name: &str, closed: bool) -> Project {
    let root = at(format!("/work/{name}"));
    Project {
        id: ProjectId::new(),
        repositories: vec![Repository {
            id: repository("api"),
            path: root.join("api"),
            name: "api".into(),
            instruction_files: Vec::new(),
            is_root: false,
        }],
        root,
        name: name.into(),
        instruction_files: Vec::new(),
        closed,
        fold: Fold::default(),
    }
}

/// A read or written file of `project` with `fingerprint` that holds nothing and applies.
fn project_snapshot(project: &ProjectId, fingerprint: u64) -> ProjectSnapshot {
    ProjectSnapshot {
        project: project.clone(),
        path: PathBuf::from(format!("/work/{project}/.partitur/settings.toml")),
        fingerprint: Fingerprint(fingerprint),
        values: ProjectValues::default(),
        applied: Ok(ProjectSettings::default()),
    }
}

/// A file of `project` with `fingerprint` whose problem lies at `key` of its `[project]`
/// section, so it does not apply.
fn broken_project(project: &ProjectId, fingerprint: u64, key: ProjectKey) -> ProjectSnapshot {
    ProjectSnapshot {
        applied: Err(ProjectProblem {
            at: ProjectProblemAt::Setting {
                scope: Scope::Project,
                key,
            },
            message: "it is broken".into(),
            reason: "settings.toml is corrupt: it is broken".into(),
        }),
        ..project_snapshot(project, fingerprint)
    }
}

/// The editor with the projects and the settings it reads, for the project pages.
struct Pages {
    editor: Editor,
    projects: Vec<Project>,
    settings: Settings,
}

impl Pages {
    /// The editor over `projects`, with the one backend `claude`, opened on a global file that
    /// applies (request 1) and every open project's page read (requests 2 on) with an empty
    /// file that applies.
    fn opened(projects: Vec<Project>) -> Self {
        let backends = applied(&values()).backends;
        let settings = Settings::new(GlobalSettings::default(), backends, backend_id("claude"));
        let mut pages = Self {
            editor: opened(snapshot(1, values())),
            projects,
            settings,
        };
        let reads = pages
            .editor
            .editor
            .read_project_pages(&pages.projects, &mut pages.editor.ids);
        for read in reads {
            let ConfigEffect::ReadProject { request, project } = read else {
                panic!("not a read: {read:?}");
            };
            let effects = pages.answer(ProjectSettingsEvent::Read {
                request,
                project: project.clone(),
                path: PathBuf::from(format!("/work/{project}/.partitur/settings.toml")),
                outcome: Ok(project_snapshot(&project, 1)),
            });
            assert_eq!(
                effects,
                [ConfigEffect::ApplyProject {
                    project,
                    settings: Ok(ProjectSettings::default()),
                }]
            );
        }
        pages
    }

    /// The id of the project at `index`.
    fn id(&self, index: usize) -> ProjectId {
        self.projects[index].id.clone()
    }

    fn answer(&mut self, event: ProjectSettingsEvent) -> Vec<ConfigEffect> {
        self.editor.editor.project_answered(
            event,
            &self.projects,
            &self.settings,
            &mut self.editor.ids,
        )
    }

    /// Types `value` into the link opener of `project`'s own section and commits it.
    fn type_link_opener(&mut self, project: &ProjectId, value: &str) -> Vec<ConfigEffect> {
        let edited = self.editor.editor.edit_project_setting(
            project,
            Scope::Project,
            SettingField::LinkOpener,
            value.into(),
        );
        assert_eq!(edited, []);
        self.editor.editor.commit_project_setting(
            project,
            &Scope::Project,
            SettingField::LinkOpener,
            &self.projects,
            &self.settings,
            &mut self.editor.ids,
        )
    }

    /// Makes `project`'s own section choose its events instead of inheriting them.
    fn choose_events(&mut self, project: &ProjectId) -> Vec<ConfigEffect> {
        self.editor.editor.set_project_notify_inherited(
            project,
            &Scope::Project,
            false,
            &self.projects,
            &self.settings,
            &mut self.editor.ids,
        )
    }
}

/// The edit that sets the link opener of the `[project]` section to `value`.
fn link_opener(value: &str) -> ProjectEdit {
    ProjectEdit::Text {
        scope: Scope::Project,
        field: SettingField::LinkOpener,
        value: Some(value.into()),
    }
}

#[test]
fn opening_reads_every_open_project_after_the_global_file() {
    let projects = vec![
        project("shop", false),
        project("old", true),
        project("blog", false),
    ];
    let mut editor = Editor::new();

    let global = editor.open();
    let pages = editor.editor.read_project_pages(&projects, &mut editor.ids);

    assert_eq!(
        global,
        [ConfigEffect::Read {
            request: ConfigRequestId(1)
        }]
    );
    assert_eq!(
        pages,
        [
            ConfigEffect::ReadProject {
                request: ConfigRequestId(2),
                project: projects[0].id.clone(),
            },
            ConfigEffect::ReadProject {
                request: ConfigRequestId(3),
                project: projects[2].id.clone(),
            },
        ]
    );
    let shown = editor.editor.shown().unwrap();
    assert!(shown.project(&projects[0].id).is_some());
    assert!(shown.project(&projects[1].id).is_none());
}

#[test]
fn a_project_write_applies_that_project_only() {
    let mut pages = Pages::opened(vec![project("shop", false), project("blog", false)]);
    let shop = pages.id(0);

    let sent = pages.type_link_opener(&shop, BROWSER);

    assert_eq!(
        sent,
        [ConfigEffect::WriteProject {
            request: ConfigRequestId(4),
            project: shop.clone(),
            edit: link_opener(BROWSER),
            fingerprint: Fingerprint(1),
        }]
    );

    let written = ProjectSnapshot {
        values: ProjectValues {
            project: LayerValues {
                link_opener: Some(BROWSER.into()),
                ..LayerValues::default()
            },
            ..ProjectValues::default()
        },
        ..project_snapshot(&shop, 2)
    };
    let effects = pages.answer(ProjectSettingsEvent::Written {
        request: ConfigRequestId(4),
        snapshot: written,
    });

    assert_eq!(
        effects,
        [ConfigEffect::ApplyProject {
            project: shop,
            settings: Ok(ProjectSettings::default()),
        }]
    );
}

#[test]
fn a_waiting_edit_that_is_no_longer_allowed_is_not_sent() {
    let mut pages = Pages::opened(vec![project("shop", false)]);
    let shop = pages.id(0);
    assert_eq!(pages.type_link_opener(&shop, BROWSER).len(), 1);
    assert_eq!(pages.choose_events(&shop), []);

    // The write leaves a file broken at its link opener, which no longer lets `notify` be
    // edited.
    let effects = pages.answer(ProjectSettingsEvent::Written {
        request: ConfigRequestId(3),
        snapshot: broken_project(&shop, 2, ProjectKey::LinkOpener),
    });

    assert_eq!(
        effects,
        [ConfigEffect::ApplyProject {
            project: shop.clone(),
            settings: Err("settings.toml is corrupt: it is broken".into()),
        }]
    );
    let page = pages.editor.editor.shown().unwrap().project(&shop).unwrap();
    assert_eq!(
        page.failure(),
        Some("settings.toml changed and no longer lets this change be made — not saved")
    );
}

#[test]
fn a_page_that_is_dropped_keeps_its_write_in_flight_until_answered() {
    let mut pages = Pages::opened(vec![project("shop", false)]);
    let shop = pages.id(0);
    assert_eq!(pages.type_link_opener(&shop, BROWSER).len(), 1);
    assert_eq!(pages.choose_events(&shop), []);

    assert_eq!(pages.editor.editor.drop_project_page(&shop), []);

    assert!(
        pages
            .editor
            .editor
            .shown()
            .unwrap()
            .project(&shop)
            .is_none()
    );
    assert!(
        pages
            .editor
            .editor
            .kept_pages()
            .unwrap()
            .contains_key(&shop)
    );

    let effects = pages.answer(ProjectSettingsEvent::Written {
        request: ConfigRequestId(3),
        snapshot: project_snapshot(&shop, 2),
    });

    // The write applies, nothing that waited behind it goes out, and the page is gone.
    assert_eq!(
        effects,
        [ConfigEffect::ApplyProject {
            project: shop,
            settings: Ok(ProjectSettings::default()),
        }]
    );
    assert!(pages.editor.editor.kept_pages().unwrap().is_empty());
}

#[test]
fn a_bad_project_file_applies_its_error_text() {
    let mut pages = Pages::opened(vec![project("shop", false)]);
    let shop = pages.id(0);
    pages.type_link_opener(&shop, BROWSER);

    let written = pages.answer(ProjectSettingsEvent::Written {
        request: ConfigRequestId(3),
        snapshot: broken_project(&shop, 2, ProjectKey::FileOpener),
    });

    assert_eq!(
        written,
        [ConfigEffect::ApplyProject {
            project: shop.clone(),
            settings: Err("settings.toml is corrupt: it is broken".into()),
        }]
    );

    // A read of a bad file keeps what applied before.
    let reload = pages
        .editor
        .editor
        .reload_project_settings(&shop, &mut pages.editor.ids);
    assert_eq!(
        reload,
        [ConfigEffect::ReadProject {
            request: ConfigRequestId(4),
            project: shop.clone(),
        }]
    );
    let read = pages.answer(ProjectSettingsEvent::Read {
        request: ConfigRequestId(4),
        project: shop.clone(),
        path: PathBuf::from("settings.toml"),
        outcome: Ok(broken_project(&shop, 3, ProjectKey::FileOpener)),
    });
    assert_eq!(read, []);
}
