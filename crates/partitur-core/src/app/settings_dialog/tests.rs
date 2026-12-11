#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use super::{BackendPart, ConfigEffect, SettingField, SettingsEditor};
use crate::app::ids::Ids;
use crate::app::test_support::backend_id;
use crate::config_file::{
    AppliedConfig, BackendEntry, ConfigEdit, ConfigEvent, ConfigRequestId, ConfigSnapshot,
    ConfigValues, Fingerprint, Thinking, WriteRefusal,
};
use crate::ids::BackendInfo;
use crate::settings::SettingsLayer;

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
        worktree_path: None,
        link_opener: None,
        file_opener: None,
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

    assert!(effects.contains(&apply(&written)), "{effects:?}");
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
