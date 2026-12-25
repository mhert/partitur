#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use crate::testing::at;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::path::PathBuf;

use crate::app::App;
use crate::app::settings_dialog::{
    BackendDraft, BackendPart, Draft, EditTarget, SettingField, SettingsDialog,
};
use crate::app::test_support::{Fixture, backend_id, fixture, fixture_with, proposal_settings};
use crate::app::updates::FIRST_CHECK_AFTER;
use crate::config_file::{
    AppliedConfig, BackendEntry, ConfigEdit, ConfigEvent, ConfigFileError, ConfigProblem,
    ConfigRequestId, ConfigSnapshot, ConfigValues, Fingerprint, ProblemAt, Thinking, WriteRefusal,
};
use crate::file_opener::FileOpenerError;
use crate::ids::{BackendId, BackendInfo};
use crate::notify_event::NotifyEvent;
use crate::session::Scope;
use crate::settings::{Level, SettingError, SettingsLayer};
use crate::store::Store;
use crate::testing::{ConfigCall, MemoryStore, RecordingUpdates, ScriptedConfigFile};
use crate::worktree_path::PatternError;

const PATH: &str = "/home/me/.config/partitur/config.toml";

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

/// What a file with the `claude` and `work` backends holds, `work` the default.
fn two_backends() -> ConfigValues {
    ConfigValues {
        default: Some(backend_id("work")),
        backends: vec![
            (backend_id("claude"), entry("claude-agent-acp")),
            (backend_id("work"), entry("work-agent")),
        ],
        ..values()
    }
}

/// What the core runs with when `values` apply.
fn applied(values: &ConfigValues) -> AppliedConfig {
    let mut global = SettingsLayer::default();
    for (key, value) in [
        ("worktree_path", &values.worktree_path),
        ("link_opener", &values.link_opener),
        ("file_opener", &values.file_opener),
        ("command_check_model", &values.command_check_model),
    ] {
        if let Some(value) = value {
            global.set(Level::Global, key, value).unwrap();
        }
    }
    if let Some(names) = &values.notify {
        global.set_list(Level::Global, "notify", names).unwrap();
    }
    let backends: Vec<BackendInfo> = values
        .backends
        .iter()
        .map(|(id, entry)| BackendInfo {
            id: id.clone(),
            name: id.to_string(),
            command: entry.command.clone(),
        })
        .collect();
    let default = values
        .default
        .clone()
        .unwrap_or_else(|| backends[0].id.clone());
    AppliedConfig {
        global,
        backends,
        default,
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

/// A read of a file with `fingerprint` that holds `values` and does not apply.
fn broken(fingerprint: u64, values: ConfigValues, at: ProblemAt) -> ConfigSnapshot {
    ConfigSnapshot {
        path: PathBuf::from(PATH),
        fingerprint: Fingerprint(fingerprint),
        values,
        applied: Err(ConfigProblem {
            at,
            message: "it is broken".into(),
        }),
    }
}

/// An app whose config port records its calls.
struct Dialog {
    fixture: Fixture,
    port: ScriptedConfigFile,
}

fn dialog() -> Dialog {
    dialog_on(fixture())
}

fn dialog_on(mut fixture: Fixture) -> Dialog {
    let port = ScriptedConfigFile::new();
    fixture.app.set_config_file(Box::new(port.clone()));
    Dialog { fixture, port }
}

/// A dialog opened on `snapshot`.
fn opened(snapshot: ConfigSnapshot) -> Dialog {
    let mut dialog = dialog();
    dialog.open_on(snapshot);
    dialog
}

impl Dialog {
    fn app(&mut self) -> &mut App {
        &mut self.fixture.app
    }

    fn shown(&self) -> &SettingsDialog {
        self.fixture.app.settings().unwrap()
    }

    fn calls(&self) -> Vec<ConfigCall> {
        self.port.calls()
    }

    fn last(&self) -> ConfigCall {
        self.calls().last().cloned().unwrap()
    }

    fn writes(&self) -> Vec<(ConfigEdit, Fingerprint)> {
        self.calls()
            .into_iter()
            .filter_map(|call| match call {
                ConfigCall::Write(_, edit, expected) => Some((edit, expected)),
                _ => None,
            })
            .collect()
    }

    /// The request of the last call, which must be a read.
    fn read_request(&self) -> ConfigRequestId {
        match self.last() {
            ConfigCall::Read(request) => request,
            other => panic!("expected a read, got {other:?}"),
        }
    }

    /// The last call, which must be a write.
    fn written(&self) -> (ConfigRequestId, ConfigEdit, Fingerprint) {
        match self.last() {
            ConfigCall::Write(request, edit, expected) => (request, edit, expected),
            other => panic!("expected a write, got {other:?}"),
        }
    }

    /// The last call, which must be a command check.
    fn checked(&self) -> (ConfigRequestId, String) {
        match self.last() {
            ConfigCall::Check(request, command) => (request, command),
            other => panic!("expected a check, got {other:?}"),
        }
    }

    fn open_on(&mut self, snapshot: ConfigSnapshot) {
        self.app().open_settings();
        self.answer_read(snapshot);
    }

    fn answer_read(&mut self, snapshot: ConfigSnapshot) {
        let request = self.read_request();
        self.app().apply_config_event(ConfigEvent::Read {
            request,
            outcome: Ok(snapshot),
        });
    }

    /// The request of the latest write.
    fn write_request(&self) -> ConfigRequestId {
        self.calls()
            .into_iter()
            .rev()
            .find_map(|call| match call {
                ConfigCall::Write(request, _, _) => Some(request),
                _ => None,
            })
            .unwrap()
    }

    /// Answers the latest write as written with `snapshot`.
    fn answer_written(&mut self, snapshot: ConfigSnapshot) {
        let request = self.write_request();
        self.app()
            .apply_config_event(ConfigEvent::Written { request, snapshot });
    }

    /// Answers the latest write as refused for `reason`.
    fn answer_refused(&mut self, reason: WriteRefusal) {
        let request = self.write_request();
        self.app()
            .apply_config_event(ConfigEvent::Refused { request, reason });
    }

    /// Answers the last call, which must be a command check, with `found`.
    fn answer_check(&mut self, found: bool) {
        let (request, command) = self.checked();
        self.app().apply_config_event(ConfigEvent::CommandChecked {
            request,
            command,
            found,
        });
    }

    fn type_in(&mut self, field: SettingField, value: &str) {
        self.app().edit_setting(field, value.into());
        self.app().commit_setting(field);
    }

    fn backend(&self, index: usize) -> &BackendDraft {
        &self.shown().backend_drafts()[index]
    }
}

fn draft(value: &str, error: Option<&str>) -> Draft {
    Draft {
        value: value.into(),
        error: error.map(str::to_owned),
    }
}

fn names(events: &[NotifyEvent]) -> Vec<String> {
    events.iter().map(|event| event.name().to_owned()).collect()
}

#[test]
fn opening_reads_the_file() {
    let mut dialog = dialog();
    assert!(dialog.fixture.app.settings().is_none());

    dialog.app().open_settings();

    assert_eq!(dialog.calls(), vec![ConfigCall::Read(ConfigRequestId(1))]);
    let shown = dialog.shown();
    assert_eq!(shown.path(), None);
    assert_eq!(shown.values(), None);
    assert!(!shown.editable(EditTarget::Setting("worktree_path")));
    assert!(!shown.editable(EditTarget::UpdateCheck));

    // An answer to another read is not this one.
    dialog.app().apply_config_event(ConfigEvent::Read {
        request: ConfigRequestId(7),
        outcome: Ok(snapshot(3, two_backends())),
    });
    assert_eq!(dialog.shown().values(), None);
    assert_eq!(dialog.fixture.app.default_backend().as_str(), "claude");

    dialog.answer_read(snapshot(3, two_backends()));

    let shown = dialog.shown();
    assert_eq!(shown.path(), Some(Path::new(PATH)));
    assert_eq!(shown.values(), Some(&two_backends()));
    assert_eq!(shown.file_error(), None);
    assert_eq!(shown.problem(), None);
    assert!(!shown.conflict());
    assert_eq!(shown.unsaved(), 0);
    assert_eq!(shown.failure(), None);
    for target in [
        EditTarget::Setting("worktree_path"),
        EditTarget::Setting("link_opener"),
        EditTarget::Setting("file_opener"),
        EditTarget::Setting("notify"),
        EditTarget::Backends,
        EditTarget::UpdateCheck,
    ] {
        assert!(shown.editable(target), "{target:?}");
    }
    let rows: Vec<_> = shown
        .backend_drafts()
        .iter()
        .map(|row| (row.original().cloned(), row.name.clone(), row.changed()))
        .collect();
    assert_eq!(
        rows,
        vec![
            (Some(backend_id("claude")), "claude".to_owned(), false),
            (Some(backend_id("work")), "work".to_owned(), false),
        ]
    );
    // A read that applies is applied, as if the dialog had made it.
    assert_eq!(dialog.fixture.app.default_backend().as_str(), "work");

    dialog.app().close_settings();

    assert!(dialog.fixture.app.settings().is_none());
    // Reading again opens a fresh dialog with the next request.
    dialog.app().open_settings();
    assert_eq!(dialog.read_request(), ConfigRequestId(2));
}

#[test]
fn an_app_without_a_config_port_still_opens_the_dialog() {
    let mut fixture = fixture();

    fixture.app.open_settings();
    fixture.app.reload_settings();

    assert_eq!(fixture.app.settings().unwrap().values(), None);
}

#[test]
fn a_closed_dialog_ignores_every_call() {
    let mut dialog = dialog();

    dialog.app().reload_settings();
    dialog.app().close_settings();
    dialog
        .app()
        .edit_setting(SettingField::WorktreePath, "x".into());
    dialog.app().commit_setting(SettingField::WorktreePath);
    dialog.app().toggle_update_check();
    dialog.app().toggle_notify(NotifyEvent::Idle);
    dialog.app().add_backend();
    dialog.app().edit_backend(0, BackendPart::Name, "x".into());
    dialog.app().set_backend_thinking(0, Thinking::Omitted);
    dialog.app().commit_backend(0);
    dialog.app().make_default(&backend_id("claude"));
    dialog.app().remove_backend(&backend_id("claude"));
    for event in [
        ConfigEvent::Read {
            request: ConfigRequestId(1),
            outcome: Ok(snapshot(1, two_backends())),
        },
        ConfigEvent::Written {
            request: ConfigRequestId(1),
            snapshot: snapshot(1, two_backends()),
        },
        ConfigEvent::Refused {
            request: ConfigRequestId(1),
            reason: WriteRefusal::Conflict,
        },
        ConfigEvent::CommandChecked {
            request: ConfigRequestId(1),
            command: "agent".into(),
            found: true,
        },
    ] {
        dialog.app().apply_config_event(event);
    }

    assert!(dialog.calls().is_empty());
    assert!(dialog.fixture.app.settings().is_none());
    assert_eq!(dialog.fixture.app.default_backend().as_str(), "claude");
}

#[test]
fn a_valid_text_commit_writes_with_the_snapshot_fingerprint() {
    let mut dialog = opened(snapshot(7, values()));

    dialog
        .app()
        .edit_setting(SettingField::WorktreePath, "~/wt/{branch}".into());

    assert!(dialog.writes().is_empty());
    assert_eq!(
        dialog.shown().draft(SettingField::WorktreePath),
        Some(&draft("~/wt/{branch}", None))
    );
    assert_eq!(dialog.shown().unsaved(), 1);

    dialog.app().commit_setting(SettingField::WorktreePath);

    let (_, edit, expected) = dialog.written();
    assert_eq!(edit, ConfigEdit::WorktreePath(Some("~/wt/{branch}".into())));
    assert_eq!(expected, Fingerprint(7));

    let written = ConfigValues {
        worktree_path: Some("~/wt/{branch}".into()),
        link_opener: Some("firefox".into()),
        ..values()
    };
    dialog.answer_written(snapshot(8, written));

    // The snapshot holds the draft now, so it is gone.
    assert_eq!(dialog.shown().draft(SettingField::WorktreePath), None);
    assert_eq!(dialog.shown().unsaved(), 0);

    // Emptying a field removes its key, with the fingerprint the write answered.
    dialog.type_in(SettingField::LinkOpener, "  ");

    let (_, edit, expected) = dialog.written();
    assert_eq!(edit, ConfigEdit::LinkOpener(None));
    assert_eq!(expected, Fingerprint(8));

    // A draft that says what the file says needs no write.
    dialog.type_in(SettingField::WorktreePath, "~/wt/{branch}");

    assert_eq!(dialog.writes().len(), 2);
    assert_eq!(dialog.shown().draft(SettingField::WorktreePath), None);
}

#[test]
fn an_invalid_worktree_path_stays_a_draft() {
    let mut dialog = opened(snapshot(1, values()));

    dialog.type_in(SettingField::WorktreePath, "{nope}/x");

    let reason = PatternError::UnknownPlaceholder("nope".into()).to_string();
    assert_eq!(
        dialog.shown().draft(SettingField::WorktreePath),
        Some(&draft("{nope}/x", Some(&reason)))
    );
    assert!(dialog.writes().is_empty());
    assert_eq!(dialog.shown().unsaved(), 1);

    // Committing a field without a draft does nothing.
    dialog.app().commit_setting(SettingField::LinkOpener);

    assert!(dialog.writes().is_empty());
    assert_eq!(dialog.shown().draft(SettingField::LinkOpener), None);
}

#[test]
fn a_file_opener_is_written_and_emptied_like_a_link_opener() {
    let mut dialog = opened(snapshot(3, values()));

    dialog.type_in(SettingField::FileOpener, "code -g {path}:{line}");

    let (_, edit, expected) = dialog.written();
    assert_eq!(
        edit,
        ConfigEdit::FileOpener(Some("code -g {path}:{line}".into()))
    );
    assert_eq!(expected, Fingerprint(3));
    assert_eq!(dialog.shown().unsaved(), 1);

    let written = ConfigValues {
        file_opener: Some("code -g {path}:{line}".into()),
        ..values()
    };
    dialog.answer_written(snapshot(4, written));

    assert_eq!(dialog.shown().draft(SettingField::FileOpener), None);
    assert_eq!(dialog.shown().unsaved(), 0);
    assert_eq!(
        dialog
            .fixture
            .app
            .settings
            .global()
            .layer
            .file_opener()
            .unwrap()
            .to_string(),
        "code -g {path}:{line}"
    );

    dialog.type_in(SettingField::FileOpener, "  ");

    let (_, edit, expected) = dialog.written();
    assert_eq!(edit, ConfigEdit::FileOpener(None));
    assert_eq!(expected, Fingerprint(4));
    dialog.answer_written(snapshot(5, values()));

    // A draft that says what the file says needs no write.
    dialog.type_in(SettingField::FileOpener, "  ");

    assert_eq!(dialog.writes().len(), 2);
    assert_eq!(dialog.shown().draft(SettingField::FileOpener), None);
}

#[test]
fn a_check_model_is_written_and_emptied_like_a_link_opener() {
    let mut dialog = opened(snapshot(3, values()));

    dialog.type_in(SettingField::CommandCheckModel, "claude-main/haiku");

    let (_, edit, expected) = dialog.written();
    assert_eq!(
        edit,
        ConfigEdit::CommandCheckModel(Some("claude-main/haiku".into()))
    );
    assert_eq!(expected, Fingerprint(3));
    assert_eq!(dialog.shown().unsaved(), 1);

    let written = ConfigValues {
        command_check_model: Some("claude-main/haiku".into()),
        ..values()
    };
    dialog.answer_written(snapshot(4, written));

    assert_eq!(dialog.shown().draft(SettingField::CommandCheckModel), None);
    assert_eq!(dialog.shown().unsaved(), 0);
    assert_eq!(
        dialog
            .fixture
            .app
            .settings
            .global()
            .layer
            .command_check_model()
            .unwrap()
            .to_string(),
        "claude-main/haiku"
    );

    dialog.type_in(SettingField::CommandCheckModel, "  ");

    let (_, edit, expected) = dialog.written();
    assert_eq!(edit, ConfigEdit::CommandCheckModel(None));
    assert_eq!(expected, Fingerprint(4));
    dialog.answer_written(snapshot(5, values()));

    dialog.type_in(SettingField::CommandCheckModel, "  ");

    assert_eq!(dialog.writes().len(), 2);
    assert_eq!(dialog.shown().draft(SettingField::CommandCheckModel), None);
}

#[test]
fn a_malformed_check_model_is_refused_in_the_dialog() {
    let mut dialog = opened(snapshot(1, values()));

    dialog.type_in(SettingField::CommandCheckModel, "haiku");

    let reason = SettingError::CheckModel("haiku".into()).to_string();
    assert_eq!(
        dialog.shown().draft(SettingField::CommandCheckModel),
        Some(&draft("haiku", Some(&reason)))
    );
    assert!(dialog.writes().is_empty());
    assert_eq!(dialog.shown().unsaved(), 1);

    dialog.type_in(SettingField::CommandCheckModel, "claude-main/");

    assert_eq!(
        dialog
            .shown()
            .draft(SettingField::CommandCheckModel)
            .and_then(|draft| draft.error.as_deref()),
        Some("command_check_model \"claude-main/\" must be <backend>/<model>")
    );

    dialog.type_in(SettingField::CommandCheckModel, "claude-main/haiku");

    assert_eq!(dialog.writes().len(), 1);
}

#[test]
fn a_bad_file_opener_stays_a_draft_and_is_never_written() {
    let mut dialog = opened(snapshot(1, values()));

    dialog.type_in(SettingField::FileOpener, "code {file}");

    let reason = FileOpenerError::UnknownPlaceholder("file".into()).to_string();
    assert_eq!(
        dialog.shown().draft(SettingField::FileOpener),
        Some(&draft("code {file}", Some(&reason)))
    );
    assert!(dialog.writes().is_empty());
    assert_eq!(dialog.shown().unsaved(), 1);

    dialog.type_in(SettingField::FileOpener, "code {path");

    assert_eq!(
        dialog
            .shown()
            .draft(SettingField::FileOpener)
            .and_then(|draft| draft.error.as_deref()),
        Some("unclosed { in file_opener")
    );
    assert!(dialog.writes().is_empty());

    // A valid command with its placeholders is written.
    dialog.type_in(SettingField::FileOpener, "code -g {path}:{line}");
    assert_eq!(
        dialog.writes(),
        vec![(
            ConfigEdit::FileOpener(Some("code -g {path}:{line}".into())),
            Fingerprint(1)
        )]
    );
}

#[test]
fn a_file_opener_draft_survives_a_conflict_and_a_refusal_marks_it() {
    let mut dialog = opened(snapshot(1, values()));
    dialog.type_in(SettingField::FileOpener, "code");
    dialog.answer_refused(WriteRefusal::Conflict);

    dialog.app().reload_settings();
    dialog.answer_read(snapshot(2, values()));

    assert_eq!(
        dialog.writes()[1],
        (ConfigEdit::FileOpener(Some("code".into())), Fingerprint(2))
    );
    dialog.answer_refused(WriteRefusal::Io("disk full".into()));
    assert_eq!(
        dialog.shown().draft(SettingField::FileOpener),
        Some(&draft("code", Some("disk full — not saved")))
    );

    // A draft the reloaded file already holds is gone.
    dialog.app().reload_settings();
    dialog.answer_read(snapshot(
        3,
        ConfigValues {
            file_opener: Some("code".into()),
            ..values()
        },
    ));

    assert_eq!(dialog.writes().len(), 2);
    assert_eq!(dialog.shown().draft(SettingField::FileOpener), None);
}

#[test]
fn closing_the_dialog_drops_a_file_opener_draft() {
    let mut dialog = opened(snapshot(1, values()));
    dialog.type_in(SettingField::FileOpener, "code {file}");
    assert_eq!(dialog.shown().unsaved(), 1);

    dialog.app().close_settings();
    assert!(dialog.fixture.app.settings().is_none());
    dialog.app().open_settings();

    assert_eq!(dialog.shown().draft(SettingField::FileOpener), None);
    assert_eq!(dialog.shown().unsaved(), 0);
}

#[test]
fn a_file_opener_problem_can_be_fixed_in_the_dialog() {
    let bad = ConfigValues {
        file_opener: Some("code {nope}".into()),
        ..values()
    };
    let mut dialog = opened(broken(1, bad, ProblemAt::Setting("file_opener")));

    let shown = dialog.shown();
    assert!(shown.editable(EditTarget::Setting("file_opener")));
    assert!(!shown.editable(EditTarget::Setting("link_opener")));
    assert!(!shown.editable(EditTarget::Backends));

    dialog.type_in(SettingField::FileOpener, "code {path}");

    assert_eq!(
        dialog.writes(),
        vec![(
            ConfigEdit::FileOpener(Some("code {path}".into())),
            Fingerprint(1)
        )]
    );
}

#[test]
fn a_commit_during_a_write_waits_for_it() {
    let mut dialog = opened(snapshot(1, values()));

    dialog.type_in(SettingField::WorktreePath, "~/wt/{branch}");
    dialog.type_in(SettingField::LinkOpener, "firefox -P work");

    assert_eq!(
        dialog.writes(),
        vec![(
            ConfigEdit::WorktreePath(Some("~/wt/{branch}".into())),
            Fingerprint(1)
        )]
    );
    assert_eq!(dialog.shown().unsaved(), 2);

    // An answer to another write is not this one.
    dialog.app().apply_config_event(ConfigEvent::Written {
        request: ConfigRequestId(99),
        snapshot: snapshot(5, values()),
    });
    assert_eq!(dialog.writes().len(), 1);
    dialog.app().apply_config_event(ConfigEvent::Refused {
        request: ConfigRequestId(99),
        reason: WriteRefusal::Conflict,
    });
    assert!(!dialog.shown().conflict());

    let written = ConfigValues {
        worktree_path: Some("~/wt/{branch}".into()),
        ..values()
    };
    dialog.answer_written(snapshot(2, written));

    assert_eq!(
        dialog.writes()[1],
        (
            ConfigEdit::LinkOpener(Some("firefox -P work".into())),
            Fingerprint(2)
        )
    );
    assert_eq!(dialog.shown().unsaved(), 1);
}

#[test]
fn emptying_a_field_while_its_value_is_written_removes_it_again() {
    let mut dialog = opened(snapshot(1, values()));
    dialog.type_in(SettingField::LinkOpener, "firefox");

    dialog.type_in(SettingField::LinkOpener, "");

    assert_eq!(dialog.writes().len(), 1);
    assert_eq!(dialog.shown().unsaved(), 1);
    let firefox = ConfigValues {
        link_opener: Some("firefox".into()),
        ..values()
    };
    dialog.answer_written(snapshot(2, firefox));
    assert_eq!(
        dialog.writes(),
        vec![
            (
                ConfigEdit::LinkOpener(Some("firefox".into())),
                Fingerprint(1)
            ),
            (ConfigEdit::LinkOpener(None), Fingerprint(2)),
        ]
    );
    assert_eq!(
        dialog.shown().draft(SettingField::LinkOpener),
        Some(&draft("", None))
    );
    dialog.answer_written(snapshot(3, values()));
    assert_eq!(dialog.shown().draft(SettingField::LinkOpener), None);
    assert_eq!(dialog.shown().values().unwrap().link_opener, None::<String>);
    assert!(
        dialog
            .fixture
            .app
            .settings
            .global()
            .layer
            .link_opener()
            .is_none()
    );
}

#[test]
fn changing_a_field_back_while_its_change_is_written_writes_it_back() {
    let code = ConfigValues {
        file_opener: Some("code".into()),
        ..values()
    };
    let mut dialog = opened(snapshot(1, code.clone()));
    dialog.type_in(SettingField::FileOpener, "zed");

    dialog.type_in(SettingField::FileOpener, "code");

    let zed = ConfigValues {
        file_opener: Some("zed".into()),
        ..values()
    };
    dialog.answer_written(snapshot(2, zed));
    assert_eq!(
        dialog.writes().last(),
        Some(&(ConfigEdit::FileOpener(Some("code".into())), Fingerprint(2)))
    );
    dialog.answer_written(snapshot(3, code));
    assert_eq!(dialog.shown().draft(SettingField::FileOpener), None);
    assert_eq!(dialog.writes().len(), 2);
}

#[test]
fn a_draft_a_pending_write_already_carries_is_not_written_twice() {
    let mut dialog = opened(snapshot(1, values()));
    dialog.type_in(SettingField::WorktreePath, "~/wt/{branch}");
    dialog.type_in(SettingField::WorktreePath, "{nope}");
    assert!(
        dialog
            .shown()
            .draft(SettingField::WorktreePath)
            .unwrap()
            .error
            .is_some()
    );

    dialog.type_in(SettingField::WorktreePath, "~/wt/{branch}");

    // The field keeps showing what is being written, without the old reason.
    assert_eq!(
        dialog.shown().draft(SettingField::WorktreePath),
        Some(&draft("~/wt/{branch}", None))
    );
    let written = ConfigValues {
        worktree_path: Some("~/wt/{branch}".into()),
        ..values()
    };
    dialog.answer_written(snapshot(2, written));
    assert_eq!(dialog.writes().len(), 1);
}

#[test]
fn a_written_snapshot_updates_global_backends_and_default() {
    let dir = crate::app::test_support::project_dir(&[]);
    let mut dialog = dialog();
    let project = dialog.fixture.open(&at(dir.path()));
    let session = dialog.app().new_session(project, Scope::Project).unwrap();
    let updates = RecordingUpdates::new();
    dialog
        .app()
        .set_updates(Box::new(updates.clone()), semver::Version::new(0, 7, 0));
    dialog.open_on(snapshot(1, values()));

    dialog.app().toggle_update_check();

    let (_, edit, _) = dialog.written();
    assert_eq!(edit, ConfigEdit::UpdateCheck(false));
    assert!(!dialog.shown().update_check());

    let written = ConfigValues {
        link_opener: Some("firefox".into()),
        update_check: false,
        ..two_backends()
    };
    dialog.answer_written(snapshot(2, written));

    let app = &mut dialog.fixture.app;
    assert_eq!(app.link_opener(&session).unwrap().to_string(), "firefox");
    let ids: Vec<&str> = app.backends().iter().map(|info| info.id.as_str()).collect();
    assert_eq!(ids, ["claude", "work"]);
    assert_eq!(app.default_backend().as_str(), "work");
    dialog.fixture.clock.advance(FIRST_CHECK_AFTER);
    dialog.app().tick();
    assert_eq!(updates.checks(), 0, "the check was switched off");
    assert!(!dialog.shown().update_check());
}

#[test]
fn a_changed_global_file_rewrites_the_tool_notes() {
    let dir = crate::app::test_support::project_dir(&[]);
    let mut dialog = dialog();
    let project = dialog.fixture.open(&at(dir.path()));
    let session = dialog.app().new_session(project, Scope::Project).unwrap();
    dialog.open_on(snapshot(1, values()));
    let notes = crate::ToolNotes::default();
    dialog.app().set_tool_notes(notes.clone());
    let before = notes.note(&session);
    assert_eq!(before.as_deref(), Some("Backends you may suggest: claude."));
    dialog.type_in(SettingField::LinkOpener, "firefox");

    dialog.answer_written(snapshot(2, two_backends()));

    assert_eq!(
        notes.note(&session).as_deref(),
        Some("Backends you may suggest: claude, work.")
    );
}

#[test]
fn a_conflict_waits_for_reload() {
    let mut dialog = opened(snapshot(1, values()));
    dialog.type_in(SettingField::WorktreePath, "~/wt/{branch}");
    dialog.type_in(SettingField::LinkOpener, "firefox");

    dialog.answer_refused(WriteRefusal::Conflict);

    assert!(dialog.shown().conflict());
    dialog.app().toggle_update_check();
    assert_eq!(dialog.writes().len(), 1, "nothing is written until reload");
    assert_eq!(dialog.shown().unsaved(), 3);
    assert!(!dialog.shown().update_check());

    dialog.app().reload_settings();
    dialog.answer_read(snapshot(9, values()));

    assert!(!dialog.shown().conflict());
    assert_eq!(
        dialog.writes()[1],
        (ConfigEdit::UpdateCheck(false), Fingerprint(9))
    );
    dialog.answer_written(snapshot(
        10,
        ConfigValues {
            update_check: false,
            ..values()
        },
    ));
    assert_eq!(
        dialog.writes()[2],
        (
            ConfigEdit::WorktreePath(Some("~/wt/{branch}".into())),
            Fingerprint(10)
        )
    );
    dialog.answer_written(snapshot(
        11,
        ConfigValues {
            update_check: false,
            worktree_path: Some("~/wt/{branch}".into()),
            ..values()
        },
    ));
    assert_eq!(
        dialog.writes()[3],
        (
            ConfigEdit::LinkOpener(Some("firefox".into())),
            Fingerprint(11)
        )
    );
    assert_eq!(dialog.writes().len(), 4);
}

#[test]
fn reload_keeps_valid_drafts() {
    let mut dialog = opened(snapshot(1, values()));
    dialog.type_in(SettingField::WorktreePath, "{x}");
    dialog.type_in(SettingField::LinkOpener, "firefox");
    dialog.answer_refused(WriteRefusal::Conflict);

    dialog.app().reload_settings();
    let edited = ConfigValues {
        worktree_path: Some("~/x".into()),
        ..values()
    };
    dialog.answer_read(snapshot(2, edited.clone()));

    assert_eq!(
        dialog.writes(),
        vec![
            (
                ConfigEdit::LinkOpener(Some("firefox".into())),
                Fingerprint(1)
            ),
            (
                ConfigEdit::LinkOpener(Some("firefox".into())),
                Fingerprint(2)
            ),
        ]
    );
    assert_eq!(dialog.shown().values(), Some(&edited));
    let reason = PatternError::UnknownPlaceholder("x".into()).to_string();
    assert_eq!(
        dialog.shown().draft(SettingField::WorktreePath),
        Some(&draft("{x}", Some(&reason)))
    );

    // A draft the reloaded file already holds is gone.
    dialog.answer_refused(WriteRefusal::Conflict);
    dialog.app().reload_settings();
    dialog.answer_read(snapshot(
        3,
        ConfigValues {
            link_opener: Some("firefox".into()),
            ..edited
        },
    ));

    assert_eq!(dialog.writes().len(), 2);
    assert_eq!(dialog.shown().draft(SettingField::LinkOpener), None);
}

#[test]
fn a_refused_write_marks_what_it_came_from() {
    let mut dialog = opened(snapshot(1, two_backends()));
    dialog.type_in(SettingField::WorktreePath, "/wt/{branch}");

    dialog.answer_refused(WriteRefusal::Invalid("worktree_path is bad".into()));

    assert_eq!(
        dialog.shown().draft(SettingField::WorktreePath),
        Some(&draft(
            "/wt/{branch}",
            Some("worktree_path is bad — not saved")
        ))
    );

    dialog.type_in(SettingField::LinkOpener, "firefox");
    dialog.answer_refused(WriteRefusal::Io("disk full".into()));

    assert_eq!(
        dialog.shown().draft(SettingField::LinkOpener),
        Some(&draft("firefox", Some("disk full — not saved")))
    );

    dialog.app().toggle_notify(NotifyEvent::Idle);
    dialog.answer_refused(WriteRefusal::Io("disk full".into()));

    assert_eq!(dialog.shown().failure(), Some("disk full — not saved"));

    dialog.app().make_default(&backend_id("claude"));
    dialog.answer_refused(WriteRefusal::Invalid("no".into()));

    assert_eq!(dialog.backend(0).error.as_deref(), Some("no — not saved"));

    dialog
        .app()
        .edit_backend(1, BackendPart::Command, "other".into());
    dialog.app().commit_backend(1);
    dialog.answer_check(true);
    dialog.answer_refused(WriteRefusal::Io("denied".into()));

    assert_eq!(
        dialog.backend(1).error.as_deref(),
        Some("denied — not saved")
    );

    // A refusal whose draft is gone goes to the dialog's failure: here a reload found the
    // draft's value in the file while its write was in flight.
    dialog.type_in(SettingField::WorktreePath, "/other");
    dialog.app().reload_settings();
    let other = ConfigValues {
        worktree_path: Some("/other".into()),
        ..two_backends()
    };
    dialog.answer_read(snapshot(1, other));
    assert_eq!(dialog.shown().draft(SettingField::WorktreePath), None);
    dialog.answer_refused(WriteRefusal::Io("gone".into()));

    assert_eq!(dialog.shown().failure(), Some("gone — not saved"));

    // Each refusal let the next write go out with the same fingerprint.
    assert!(
        dialog
            .writes()
            .iter()
            .all(|(_, expected)| *expected == Fingerprint(1))
    );
    // A new read forgets the failure.
    dialog.app().reload_settings();
    dialog.answer_read(snapshot(2, two_backends()));
    assert_eq!(dialog.shown().failure(), None);
}

#[test]
fn only_the_problem_is_editable_in_an_invalid_file() {
    let notify = ConfigValues {
        notify: Some(vec!["nope".into()]),
        ..two_backends()
    };
    let mut dialog = opened(broken(1, notify, ProblemAt::Setting("notify")));

    let shown = dialog.shown();
    assert_eq!(shown.problem().unwrap().message, "it is broken");
    assert!(shown.editable(EditTarget::Setting("notify")));
    for target in [
        EditTarget::Setting("worktree_path"),
        EditTarget::Setting("link_opener"),
        EditTarget::Setting("file_opener"),
        EditTarget::Backends,
        EditTarget::UpdateCheck,
    ] {
        assert!(!shown.editable(target), "{target:?}");
    }
    // A file that does not apply is not applied.
    assert_eq!(dialog.fixture.app.default_backend().as_str(), "claude");

    dialog.type_in(SettingField::WorktreePath, "/wt");
    dialog.app().toggle_update_check();
    dialog.app().make_default(&backend_id("claude"));
    dialog.app().remove_backend(&backend_id("claude"));
    dialog
        .app()
        .edit_backend(0, BackendPart::Command, "other".into());
    dialog.app().commit_backend(0);
    assert!(dialog.calls().len() == 1, "{:?}", dialog.calls());

    dialog.app().toggle_notify(NotifyEvent::Permission);

    let (_, edit, _) = dialog.written();
    assert_eq!(edit, ConfigEdit::Notify(Some(vec!["permission".into()])));

    let mut backends = dialog_on(fixture());
    backends.open_on(broken(1, values(), ProblemAt::Backends));
    assert!(backends.shown().editable(EditTarget::Backends));
    assert!(!backends.shown().editable(EditTarget::Setting("notify")));

    let mut file = dialog_on(fixture());
    file.open_on(broken(1, values(), ProblemAt::File));
    assert!(!file.shown().editable(EditTarget::Backends));
    assert!(!file.shown().editable(EditTarget::UpdateCheck));

    let mut syntax = dialog_on(fixture());
    syntax.app().open_settings();
    let request = syntax.read_request();
    let error = ConfigFileError::Syntax {
        message: "expected `=`".into(),
        line: 2,
        column: 3,
    };
    syntax.app().apply_config_event(ConfigEvent::Read {
        request,
        outcome: Err(error.clone()),
    });
    let shown = syntax.shown();
    assert_eq!(shown.file_error(), Some(&error));
    assert_eq!(shown.values(), None);
    assert_eq!(shown.problem(), None);
    assert!(!shown.editable(EditTarget::Setting("notify")));
}

#[test]
fn a_backend_is_written_only_once_its_command_is_found() {
    let mut dialog = opened(snapshot(4, values()));

    dialog.app().add_backend();

    assert_eq!(dialog.shown().backend_drafts().len(), 2);
    let blank = dialog.backend(1);
    assert_eq!(blank.original(), None);
    assert!(blank.changed());
    assert_eq!(blank.thinking, Thinking::Summarized);
    assert_eq!(dialog.shown().unsaved(), 1);

    dialog.app().commit_backend(1);
    assert_eq!(
        dialog.backend(1).error.as_deref(),
        Some("backend id must be non-empty and contain no path separators")
    );

    dialog
        .app()
        .edit_backend(1, BackendPart::Name, "claude".into());
    dialog.app().commit_backend(1);
    assert_eq!(
        dialog.backend(1).error.as_deref(),
        Some("a backend named claude already exists")
    );

    dialog
        .app()
        .edit_backend(1, BackendPart::Name, "work".into());
    dialog.app().commit_backend(1);
    assert_eq!(
        dialog.backend(1).error.as_deref(),
        Some("a backend needs a command")
    );
    assert!(dialog.calls().len() == 1, "{:?}", dialog.calls());

    dialog
        .app()
        .edit_backend(1, BackendPart::Command, "work-agent".into());
    dialog
        .app()
        .edit_backend(1, BackendPart::AddArg, "--acp".into());
    dialog
        .app()
        .edit_backend(1, BackendPart::AddEnv, "TOKEN".into());
    dialog
        .app()
        .edit_backend(1, BackendPart::EnvValue(0), "x".into());
    dialog.app().commit_backend(1);

    assert_eq!(dialog.checked().1, "work-agent");
    assert!(dialog.backend(1).checking());
    assert_eq!(dialog.backend(1).error, None);

    dialog.answer_check(false);

    assert_eq!(
        dialog.backend(1).error.as_deref(),
        Some("not found on PATH — not saved")
    );
    assert!(!dialog.backend(1).checking());
    assert!(dialog.writes().is_empty());

    // An answer for a command the draft no longer has is stale.
    dialog.app().commit_backend(1);
    dialog
        .app()
        .edit_backend(1, BackendPart::Command, "other".into());
    dialog.answer_check(true);
    assert!(dialog.writes().is_empty());
    // An answer to no check is ignored.
    dialog
        .app()
        .apply_config_event(ConfigEvent::CommandChecked {
            request: ConfigRequestId(99),
            command: "other".into(),
            found: true,
        });
    assert!(dialog.writes().is_empty());

    dialog.app().commit_backend(1);
    dialog.answer_check(true);

    let added = BackendEntry {
        command: "other".into(),
        args: vec!["--acp".into()],
        env: BTreeMap::from([("TOKEN".into(), "x".into())]),
        thinking: Thinking::Summarized,
    };
    assert_eq!(
        dialog.writes(),
        vec![(
            ConfigEdit::PutBackend {
                previous: None,
                id: backend_id("work"),
                entry: added,
            },
            Fingerprint(4)
        )]
    );
}

#[test]
fn a_renamed_backend_names_the_one_it_had() {
    let mut dialog = opened(snapshot(4, values()));
    dialog.app().add_backend();
    dialog
        .app()
        .edit_backend(1, BackendPart::Name, "work".into());
    dialog
        .app()
        .edit_backend(1, BackendPart::Command, "work-agent".into());
    dialog.app().commit_backend(1);
    dialog.answer_check(true);
    let added = entry("work-agent");

    // A switch commits at once.
    dialog
        .app()
        .edit_backend(0, BackendPart::Name, "claude-work".into());
    dialog.app().set_backend_thinking(0, Thinking::Omitted);
    assert_eq!(dialog.checked().1, "claude-agent-acp");
    dialog.answer_check(true);
    assert_eq!(dialog.writes().len(), 1, "it waits for the first write");

    let with_work = ConfigValues {
        backends: vec![
            (backend_id("claude"), entry("claude-agent-acp")),
            (backend_id("work"), added),
        ],
        ..values()
    };
    dialog.answer_written(snapshot(5, with_work));

    assert_eq!(
        dialog.writes()[1],
        (
            ConfigEdit::PutBackend {
                previous: Some(backend_id("claude")),
                id: backend_id("claude-work"),
                entry: BackendEntry {
                    thinking: Thinking::Omitted,
                    ..entry("claude-agent-acp")
                },
            },
            Fingerprint(5)
        )
    );
    // The written backend is a row of the file now; the renamed one still waits.
    let rows: Vec<_> = dialog
        .shown()
        .backend_drafts()
        .iter()
        .map(|row| (row.original().cloned(), row.name.clone(), row.changed()))
        .collect();
    assert_eq!(
        rows,
        vec![
            (Some(backend_id("claude")), "claude-work".to_owned(), true),
            (Some(backend_id("work")), "work".to_owned(), false),
        ]
    );
}

#[test]
fn a_check_that_finds_a_draft_gone_invalid_marks_it() {
    let mut dialog = opened(snapshot(1, values()));
    dialog.app().add_backend();
    dialog
        .app()
        .edit_backend(1, BackendPart::Name, "work".into());
    dialog
        .app()
        .edit_backend(1, BackendPart::Command, "agent".into());
    dialog.app().commit_backend(1);

    dialog
        .app()
        .edit_backend(1, BackendPart::Name, "a/b".into());
    dialog.answer_check(true);

    assert_eq!(
        dialog.backend(1).error.as_deref(),
        Some("backend id must be non-empty and contain no path separators")
    );
    assert!(dialog.writes().is_empty());
}

#[test]
fn backend_parts_edit_the_draft() {
    let with_env = ConfigValues {
        backends: vec![(
            backend_id("claude"),
            BackendEntry {
                env: BTreeMap::from([("Z".into(), "9".into())]),
                ..entry("claude-agent-acp")
            },
        )],
        ..values()
    };
    let mut dialog = opened(snapshot(1, with_env));
    assert_eq!(dialog.backend(0).env, [("Z".to_owned(), "9".to_owned())]);
    let part = |dialog: &mut Dialog, part, value: &str| {
        dialog.app().edit_backend(0, part, value.into());
    };

    part(&mut dialog, BackendPart::AddArg, "a");
    part(&mut dialog, BackendPart::AddArg, "b");
    part(&mut dialog, BackendPart::AddArg, "c");
    part(&mut dialog, BackendPart::Args(1), "B");
    part(&mut dialog, BackendPart::Args(9), "nowhere");
    part(&mut dialog, BackendPart::RemoveArg(0), "");
    part(&mut dialog, BackendPart::RemoveArg(2), "");
    part(&mut dialog, BackendPart::AddEnv, "A");
    part(&mut dialog, BackendPart::AddEnv, "B");
    part(&mut dialog, BackendPart::EnvKey(1), "C");
    part(&mut dialog, BackendPart::EnvValue(1), "3");
    part(&mut dialog, BackendPart::EnvKey(9), "nowhere");
    part(&mut dialog, BackendPart::EnvValue(9), "nowhere");
    part(&mut dialog, BackendPart::RemoveEnv(0), "");
    part(&mut dialog, BackendPart::RemoveEnv(2), "");
    // Parts of a row that does not exist change nothing.
    dialog.app().edit_backend(5, BackendPart::Name, "x".into());
    dialog.app().commit_backend(5);
    dialog.app().set_backend_thinking(5, Thinking::Omitted);

    let row = dialog.backend(0);
    assert_eq!(row.args, ["B", "c"]);
    assert_eq!(
        row.env,
        [
            ("C".to_owned(), "3".to_owned()),
            ("B".to_owned(), String::new())
        ]
    );
    assert_eq!(dialog.shown().backend_drafts().len(), 1);
    assert!(dialog.calls().len() == 1);
}

#[test]
fn blank_rows_are_left_out_and_bad_variables_are_refused() {
    let mut dialog = opened(snapshot(1, values()));

    // A blank argument and a blank variable change nothing.
    dialog
        .app()
        .edit_backend(0, BackendPart::AddArg, String::new());
    dialog
        .app()
        .edit_backend(0, BackendPart::AddEnv, String::new());
    assert!(!dialog.backend(0).changed());
    dialog.app().commit_backend(0);
    assert!(
        dialog.calls().len() == 1,
        "an unchanged backend is not checked"
    );
    assert_eq!(dialog.backend(0).error, None);

    dialog
        .app()
        .edit_backend(0, BackendPart::EnvValue(0), "x".into());
    dialog.app().commit_backend(0);
    assert_eq!(
        dialog.backend(0).error.as_deref(),
        Some("an environment variable needs a name")
    );

    dialog
        .app()
        .edit_backend(0, BackendPart::EnvKey(0), "A".into());
    dialog
        .app()
        .edit_backend(0, BackendPart::AddEnv, "A".into());
    dialog.app().commit_backend(0);
    assert_eq!(
        dialog.backend(0).error.as_deref(),
        Some("the environment variable A is set twice")
    );
    assert!(dialog.calls().len() == 1);

    // Going back to what the file says clears the mark without a check.
    dialog
        .app()
        .edit_backend(0, BackendPart::RemoveEnv(1), String::new());
    dialog
        .app()
        .edit_backend(0, BackendPart::RemoveEnv(0), String::new());
    dialog.app().commit_backend(0);
    assert_eq!(dialog.backend(0).error, None);
    assert!(dialog.calls().len() == 1);
}

#[test]
fn the_default_and_the_last_backend_cannot_be_removed() {
    let mut single = opened(snapshot(1, values()));

    single.app().remove_backend(&backend_id("claude"));

    assert_eq!(
        single.backend(0).error.as_deref(),
        Some("the last backend cannot be removed")
    );
    assert!(single.writes().is_empty());

    let mut dialog = opened(snapshot(1, two_backends()));

    dialog.app().remove_backend(&backend_id("work"));

    assert_eq!(
        dialog.backend(1).error.as_deref(),
        Some("make another backend the default first")
    );
    assert!(dialog.writes().is_empty());

    dialog.app().remove_backend(&backend_id("nope"));
    assert!(dialog.writes().is_empty());

    dialog.app().make_default(&backend_id("claude"));

    assert_eq!(
        dialog.writes(),
        vec![(ConfigEdit::SetDefault(backend_id("claude")), Fingerprint(1))]
    );

    dialog.answer_written(snapshot(
        2,
        ConfigValues {
            default: Some(backend_id("claude")),
            ..two_backends()
        },
    ));
    dialog.app().remove_backend(&backend_id("work"));

    assert_eq!(
        dialog.writes()[1],
        (
            ConfigEdit::RemoveBackend(backend_id("work")),
            Fingerprint(2)
        )
    );
}

#[test]
fn projects_naming_a_backend_are_listed() {
    let dirs = [
        crate::app::test_support::project_dir(&[]),
        crate::app::test_support::project_dir(&[]),
        crate::app::test_support::project_dir(&[]),
        crate::app::test_support::project_dir(&[]),
    ];
    let projects: Vec<_> = dirs
        .iter()
        .take(3)
        .map(|dir| crate::testing::discovered(&at(dir.path())))
        .collect();
    let store = MemoryStore::new();
    store.save_projects(&projects).unwrap();
    store.set_settings(
        projects[0].id.clone(),
        proposal_settings(Some(&["work"]), None),
    );
    store.set_settings(
        projects[1].id.clone(),
        proposal_settings(None, Some(&["work/opus"])),
    );
    store.set_settings(
        projects[2].id.clone(),
        proposal_settings(Some(&["claude"]), Some(&["workx/opus"])),
    );
    let mut dialog = dialog_on(fixture_with(store.clone()));
    // A project whose settings cannot be read names nothing.
    store.fail_next_settings_load();
    dialog.fixture.open(&at(dirs[3].path()));
    let names = |id: &str| dialog.fixture.app.projects_naming(&backend_id(id));

    assert_eq!(
        names("work"),
        vec![projects[0].name.clone(), projects[1].name.clone()]
    );
    assert_eq!(names("claude"), vec![projects[2].name.clone()]);
    assert_eq!(names("workx"), vec![projects[2].name.clone()]);
    assert!(names("opus").is_empty());
}

#[test]
fn all_notify_events_remove_the_key() {
    let all_but_idle: Vec<NotifyEvent> = NotifyEvent::ALL
        .into_iter()
        .filter(|event| *event != NotifyEvent::Idle)
        .collect();
    let mut dialog = opened(snapshot(
        1,
        ConfigValues {
            notify: Some(names(&all_but_idle)),
            ..values()
        },
    ));
    assert!(!dialog.shown().notifies(NotifyEvent::Idle));
    assert!(dialog.shown().notifies(NotifyEvent::Running));

    dialog.app().toggle_notify(NotifyEvent::Idle);

    assert_eq!(dialog.written().1, ConfigEdit::Notify(None));
    assert!(dialog.shown().notifies(NotifyEvent::Idle));

    // A toggle while the first waits builds on it.
    dialog.app().toggle_notify(NotifyEvent::Permission);
    dialog.answer_written(snapshot(2, values()));

    let all_but_permission: Vec<NotifyEvent> = NotifyEvent::ALL
        .into_iter()
        .filter(|event| *event != NotifyEvent::Permission)
        .collect();
    assert_eq!(
        dialog.written().1,
        ConfigEdit::Notify(Some(names(&all_but_permission)))
    );

    // Unchecking the only event writes an empty list.
    let mut only_idle = opened(snapshot(
        1,
        ConfigValues {
            notify: Some(vec!["idle".into()]),
            ..values()
        },
    ));
    only_idle.app().toggle_notify(NotifyEvent::Idle);
    assert_eq!(only_idle.written().1, ConfigEdit::Notify(Some(Vec::new())));
}

#[test]
fn the_former_done_word_is_read_and_written_as_idle() {
    let mut dialog = opened(snapshot(
        1,
        ConfigValues {
            notify: Some(vec!["done".into()]),
            ..values()
        },
    ));
    assert_eq!(dialog.shown().notified(), [NotifyEvent::Idle]);

    dialog.app().toggle_notify(NotifyEvent::Permission);

    let ConfigEdit::Notify(Some(written)) = dialog.written().1 else {
        panic!("a notify list is written");
    };
    assert_eq!(written.iter().filter(|name| *name == "idle").count(), 1);
    assert!(!written.iter().any(|name| name == "done"));
}

#[test]
fn config_failed_opens_the_dialog_and_reports() {
    let mut dialog = dialog();
    assert_eq!(dialog.app().take_config_error(), None);

    dialog
        .app()
        .config_failed("expected `=` (line 1, column 3)");

    assert_eq!(
        dialog.app().take_config_error().as_deref(),
        Some("the configuration could not be read: expected `=` (line 1, column 3)")
    );
    assert_eq!(dialog.app().take_config_error(), None);
    assert!(dialog.fixture.app.settings().is_some());
    assert_eq!(dialog.read_request(), ConfigRequestId(1));
}

#[test]
fn a_closed_dialog_finishes_its_writes() {
    let mut dialog = opened(snapshot(1, values()));
    dialog.type_in(SettingField::WorktreePath, "{bad}");
    dialog.app().toggle_update_check();
    dialog.app().toggle_notify(NotifyEvent::Idle);

    dialog.app().close_settings();

    assert!(dialog.fixture.app.settings().is_none());
    dialog.answer_written(snapshot(
        2,
        ConfigValues {
            update_check: false,
            default: Some(backend_id("claude")),
            ..values()
        },
    ));
    let (request, edit, expected) = dialog.written();
    assert!(matches!(edit, ConfigEdit::Notify(Some(_))));
    assert_eq!(expected, Fingerprint(2));

    // Opening again while the write is out shows a fresh dialog.
    dialog.app().open_settings();
    let read = dialog.read_request();
    assert_eq!(dialog.shown().draft(SettingField::WorktreePath), None);
    dialog.app().close_settings();

    let last = snapshot(
        3,
        ConfigValues {
            update_check: false,
            link_opener: Some("firefox".into()),
            ..values()
        },
    );
    dialog.app().apply_config_event(ConfigEvent::Written {
        request,
        snapshot: last,
    });

    assert!(dialog.fixture.app.settings().is_none());
    // The written file applies all the same.
    assert_eq!(
        dialog
            .fixture
            .app
            .settings
            .global()
            .layer
            .link_opener()
            .unwrap()
            .to_string(),
        "firefox"
    );
    // The dialog is gone: a late read answer does nothing.
    dialog.app().apply_config_event(ConfigEvent::Read {
        request: read,
        outcome: Ok(snapshot(4, two_backends())),
    });
    assert_eq!(dialog.fixture.app.default_backend().as_str(), "claude");
}

#[test]
fn a_closed_dialog_drops_what_waits_behind_a_refusal() {
    let mut dialog = opened(snapshot(1, values()));
    dialog.app().toggle_update_check();
    dialog.app().toggle_notify(NotifyEvent::Idle);
    dialog.app().close_settings();

    dialog.answer_refused(WriteRefusal::Conflict);

    assert_eq!(dialog.writes().len(), 1);
    dialog.app().open_settings();
    dialog.answer_read(snapshot(2, values()));
    assert_eq!(dialog.writes().len(), 1, "nothing waits any more");
    assert_eq!(dialog.shown().unsaved(), 0);
}

#[test]
fn a_reload_keeps_backend_drafts_on_their_rows() {
    let mut dialog = opened(snapshot(1, two_backends()));
    dialog
        .app()
        .edit_backend(1, BackendPart::Command, "work-agent-2".into());
    dialog.app().add_backend();
    dialog
        .app()
        .edit_backend(2, BackendPart::Name, "new".into());
    dialog
        .app()
        .edit_backend(0, BackendPart::Name, "renamed".into());

    dialog.app().reload_settings();
    // By hand, `claude` was removed and `work` changed its arguments.
    let edited = ConfigValues {
        default: None,
        backends: vec![(
            backend_id("work"),
            BackendEntry {
                args: vec!["--x".into()],
                ..entry("work-agent")
            },
        )],
        ..values()
    };
    dialog.answer_read(snapshot(2, edited));

    let rows: Vec<_> = dialog
        .shown()
        .backend_drafts()
        .iter()
        .map(|row| {
            (
                row.original().cloned(),
                row.name.clone(),
                row.command.clone(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        vec![
            (
                Some(backend_id("work")),
                "work".to_owned(),
                "work-agent-2".to_owned()
            ),
            (None, "renamed".to_owned(), "claude-agent-acp".to_owned()),
            (None, "new".to_owned(), String::new()),
        ]
    );
    // The changed rows were committed again: the valid one is checked.
    assert_eq!(dialog.checked().1, "claude-agent-acp");
    assert_eq!(
        dialog.backend(2).error.as_deref(),
        Some("a backend needs a command")
    );
}

#[test]
fn a_hand_edit_of_a_backend_replaces_its_unchanged_row() {
    let mut dialog = opened(snapshot(1, two_backends()));
    dialog
        .app()
        .edit_backend(0, BackendPart::Command, "edited".into());
    let by_hand = BackendEntry {
        args: vec!["--x".into()],
        thinking: Thinking::Omitted,
        ..entry("work-agent")
    };
    let edited = ConfigValues {
        backends: vec![
            (
                backend_id("claude"),
                BackendEntry {
                    args: vec!["--y".into()],
                    ..entry("claude-agent-acp")
                },
            ),
            (backend_id("work"), by_hand),
        ],
        ..two_backends()
    };

    dialog.app().reload_settings();
    dialog.answer_read(snapshot(2, edited));

    // The untouched row shows the file's new arguments.
    assert_eq!(dialog.backend(1).args, ["--x"]);
    assert_eq!(dialog.backend(1).thinking, Thinking::Omitted);
    assert!(!dialog.backend(1).changed());
    // The changed row is kept, and compared with what the file says now.
    assert_eq!(dialog.backend(0).command, "edited");
    dialog
        .app()
        .edit_backend(0, BackendPart::Command, "claude-agent-acp".into());
    assert!(dialog.backend(0).changed(), "the file has --y now");
    dialog
        .app()
        .edit_backend(0, BackendPart::AddArg, "--y".into());
    assert!(!dialog.backend(0).changed());
}

#[test]
fn a_fix_of_the_problem_setting_is_written() {
    assert_eq!(SettingField::WorktreePath.key(), "worktree_path");
    assert_eq!(SettingField::LinkOpener.key(), "link_opener");
    assert_eq!(SettingField::FileOpener.key(), "file_opener");
    for (field, value) in [
        (SettingField::WorktreePath, "/wt/{branch}"),
        (SettingField::LinkOpener, "firefox"),
        (SettingField::FileOpener, "code -g {path}:{line}"),
    ] {
        let mut dialog = opened(broken(1, values(), ProblemAt::Setting(field.key())));

        dialog.type_in(field, value);

        assert_eq!(dialog.writes().len(), 1, "{field:?}");
    }
}

/// The rows as `(original, name)`.
fn row_names(dialog: &Dialog) -> Vec<(Option<BackendId>, String)> {
    dialog
        .shown()
        .backend_drafts()
        .iter()
        .map(|row| (row.original().cloned(), row.name.clone()))
        .collect()
}

#[test]
fn a_rename_edited_on_while_written_stays_one_backend() {
    let mut dialog = opened(snapshot(1, values()));
    dialog.app().edit_backend(0, BackendPart::Name, "ab".into());
    dialog.app().commit_backend(0);
    dialog.answer_check(true);
    assert_eq!(
        dialog.written().1,
        ConfigEdit::PutBackend {
            previous: Some(backend_id("claude")),
            id: backend_id("ab"),
            entry: entry("claude-agent-acp"),
        }
    );

    dialog
        .app()
        .edit_backend(0, BackendPart::Name, "abc".into());
    dialog.answer_written(snapshot(
        2,
        ConfigValues {
            backends: vec![(backend_id("ab"), entry("claude-agent-acp"))],
            ..values()
        },
    ));

    assert_eq!(
        row_names(&dialog),
        vec![(Some(backend_id("ab")), "abc".to_owned())]
    );
    dialog.app().commit_backend(0);
    dialog.answer_check(true);
    let (_, edit, expected) = dialog.written();
    assert_eq!(
        edit,
        ConfigEdit::PutBackend {
            previous: Some(backend_id("ab")),
            id: backend_id("abc"),
            entry: entry("claude-agent-acp"),
        }
    );
    assert_eq!(expected, Fingerprint(2));
}

#[test]
fn a_new_backend_edited_on_while_written_stays_one_backend() {
    let mut dialog = opened(snapshot(1, values()));
    dialog.app().add_backend();
    dialog
        .app()
        .edit_backend(1, BackendPart::Name, "work".into());
    dialog
        .app()
        .edit_backend(1, BackendPart::Command, "agent".into());
    dialog.app().commit_backend(1);
    dialog.answer_check(true);

    dialog
        .app()
        .edit_backend(1, BackendPart::Name, "workx".into());
    dialog.answer_written(snapshot(
        2,
        ConfigValues {
            backends: vec![
                (backend_id("claude"), entry("claude-agent-acp")),
                (backend_id("work"), entry("agent")),
            ],
            ..values()
        },
    ));

    assert_eq!(
        row_names(&dialog),
        vec![
            (Some(backend_id("claude")), "claude".to_owned()),
            (Some(backend_id("work")), "workx".to_owned()),
        ]
    );
}

#[test]
fn a_running_session_keeps_its_backend_after_a_rename() {
    let dir = crate::app::test_support::project_dir(&[]);
    let project = crate::testing::discovered(&at(dir.path()));
    let stored = crate::app::test_support::stored_session(&project, "old", 1);
    let store = crate::app::test_support::store_with(&project, std::slice::from_ref(&stored));
    let mut dialog = dialog_on(fixture_with(store));
    let opened = dialog.fixture.open(&at(dir.path()));
    let running =
        crate::app::test_support::attached_session(&mut dialog.fixture, &opened, Scope::Project);
    dialog
        .app()
        .submit_prepared(&running, "one", Vec::new())
        .unwrap();
    crate::app::test_support::send(
        &mut dialog.fixture,
        &running,
        crate::backend::AgentUpdate::TurnEnded(crate::backend::StopReason::EndTurn),
    );

    dialog.open_on(snapshot(
        1,
        ConfigValues {
            backends: vec![(backend_id("work"), entry("claude-agent-acp"))],
            ..values()
        },
    ));

    dialog
        .app()
        .submit_prepared(&running, "two", Vec::new())
        .unwrap();
    assert_eq!(
        crate::app::test_support::prompts(&dialog.fixture.backend, &running),
        ["one", "two"]
    );
    let refused = dialog.app().submit_prepared(&stored.id, "hi", Vec::new());
    assert!(
        matches!(refused, Err(crate::app::AppError::UnknownBackend(id)) if id == backend_id("claude"))
    );
}

#[test]
fn a_backend_checked_after_the_dialog_closed_is_still_written() {
    let mut dialog = opened(snapshot(1, values()));
    dialog
        .app()
        .edit_backend(0, BackendPart::Command, "other-agent".into());
    dialog.app().commit_backend(0);

    dialog.app().close_settings();
    dialog.answer_check(true);

    assert!(dialog.fixture.app.settings().is_none());
    let (_, edit, expected) = dialog.written();
    assert_eq!(
        edit,
        ConfigEdit::PutBackend {
            previous: Some(backend_id("claude")),
            id: backend_id("claude"),
            entry: entry("other-agent"),
        }
    );
    assert_eq!(expected, Fingerprint(1));
    dialog.answer_written(snapshot(
        2,
        ConfigValues {
            backends: vec![(backend_id("claude"), entry("other-agent"))],
            ..values()
        },
    ));
    assert!(!dialog.fixture.app.settings_editor.kept());
}

#[test]
fn a_closed_dialog_waits_for_its_checks_and_drops_what_was_not_found() {
    let mut dialog = opened(snapshot(1, values()));
    dialog
        .app()
        .edit_backend(0, BackendPart::Command, "missing".into());
    dialog.app().commit_backend(0);
    dialog.app().close_settings();
    assert!(dialog.fixture.app.settings_editor.kept());

    dialog.answer_check(false);

    assert!(dialog.writes().is_empty());
    assert!(!dialog.fixture.app.settings_editor.kept());
}

#[test]
fn a_check_of_a_closed_dialog_answered_after_reopening_is_written() {
    let mut dialog = opened(snapshot(1, values()));
    dialog
        .app()
        .edit_backend(0, BackendPart::Command, "other-agent".into());
    dialog.app().commit_backend(0);
    let (request, command) = dialog.checked();
    dialog.app().close_settings();
    dialog.open_on(snapshot(1, values()));
    assert_eq!(dialog.backend(0).command, "claude-agent-acp");

    dialog
        .app()
        .apply_config_event(ConfigEvent::CommandChecked {
            request,
            command,
            found: true,
        });

    let (_, edit, _) = dialog.written();
    assert!(
        matches!(edit, ConfigEdit::PutBackend { entry, .. } if entry == entry_of("other-agent"))
    );
    assert_eq!(dialog.shown().unsaved(), 0);
}

/// [`entry`] under another name, for patterns that bind `entry`.
fn entry_of(command: &str) -> BackendEntry {
    entry(command)
}

#[test]
fn reopening_while_a_write_is_out_keeps_the_queued_draft_edits() {
    let mut dialog = opened(snapshot(1, values()));
    dialog.app().toggle_update_check();
    dialog.type_in(SettingField::WorktreePath, "~/w/{branch}");
    dialog.app().close_settings();

    dialog.open_on(snapshot(1, values()));
    assert_eq!(dialog.shown().unsaved(), 1, "the queued worktree path");
    dialog.answer_written(snapshot(
        2,
        ConfigValues {
            update_check: false,
            ..values()
        },
    ));

    let (_, edit, expected) = dialog.written();
    assert_eq!(edit, ConfigEdit::WorktreePath(Some("~/w/{branch}".into())));
    assert_eq!(expected, Fingerprint(2));
}

/// A dialog on `values()` whose `claude` row was renamed to `a1` and then to `a2` while an
/// update check toggle was written, each rename's command found.
fn renamed_twice() -> Dialog {
    let mut dialog = opened(snapshot(1, values()));
    dialog.app().toggle_update_check();
    for name in ["a1", "a2"] {
        dialog.app().edit_backend(0, BackendPart::Name, name.into());
        dialog.app().commit_backend(0);
        dialog.answer_check(true);
    }
    dialog.answer_written(snapshot(
        2,
        ConfigValues {
            update_check: false,
            ..values()
        },
    ));
    dialog
}

/// What `values()` holds with its only backend named `name`.
fn named(name: &str) -> ConfigValues {
    ConfigValues {
        update_check: false,
        backends: vec![(backend_id(name), entry("claude-agent-acp"))],
        ..values()
    }
}

#[test]
fn a_second_rename_before_the_first_is_answered_follows_it() {
    let mut dialog = renamed_twice();
    let (_, first, _) = dialog.written();
    assert_eq!(
        first,
        ConfigEdit::PutBackend {
            previous: Some(backend_id("claude")),
            id: backend_id("a1"),
            entry: entry("claude-agent-acp"),
        }
    );

    dialog.answer_written(snapshot(3, named("a1")));

    let (_, second, expected) = dialog.written();
    assert_eq!(
        second,
        ConfigEdit::PutBackend {
            previous: Some(backend_id("a1")),
            id: backend_id("a2"),
            entry: entry("claude-agent-acp"),
        }
    );
    assert_eq!(expected, Fingerprint(3));
    dialog.answer_written(snapshot(4, named("a2")));
    assert_eq!(
        row_names(&dialog),
        vec![(Some(backend_id("a2")), "a2".to_owned())]
    );
    assert_eq!(dialog.shown().unsaved(), 0);
}

#[test]
fn a_refused_rename_hands_its_backend_on_to_the_next_one() {
    let mut dialog = renamed_twice();

    dialog.answer_refused(WriteRefusal::Io("disk full".into()));

    let (_, second, _) = dialog.written();
    assert_eq!(
        second,
        ConfigEdit::PutBackend {
            previous: Some(backend_id("claude")),
            id: backend_id("a2"),
            entry: entry("claude-agent-acp"),
        }
    );
    dialog.answer_written(snapshot(3, named("a2")));
    assert_eq!(
        row_names(&dialog),
        vec![(Some(backend_id("a2")), "a2".to_owned())]
    );
}

#[test]
fn a_reload_after_a_conflict_renames_from_the_file_again() {
    let mut dialog = opened(snapshot(1, values()));
    dialog.app().edit_backend(0, BackendPart::Name, "a1".into());
    dialog.app().commit_backend(0);
    dialog.answer_check(true);
    dialog.answer_refused(WriteRefusal::Conflict);

    dialog.app().reload_settings();
    dialog.answer_read(snapshot(2, values()));
    dialog.answer_check(true);

    let (_, edit, expected) = dialog.written();
    assert_eq!(
        edit,
        ConfigEdit::PutBackend {
            previous: Some(backend_id("claude")),
            id: backend_id("a1"),
            entry: entry("claude-agent-acp"),
        }
    );
    assert_eq!(expected, Fingerprint(2));
}
