//! The host rows of the settings dialog, through the app: over a config port and a port of the
//! hosts that record their calls.

#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::collections::BTreeSet;
use std::path::PathBuf;

use crate::app::App;
use crate::app::settings_dialog::{EditTarget, HostDraft, HostPart, Pairing};
use crate::app::test_support::{Fixture, fixture_on, remote_project, store_with};
use crate::config_file::{
    AppliedConfig, ConfigEdit, ConfigEvent, ConfigSnapshot, ConfigValues, Fingerprint, HostConfig,
    HostEntry, WriteRefusal,
};
use crate::host::{HostEvent, HostState};
use crate::host_links::{HostTarget, TypedCode};
use crate::ids::HostId;
use crate::project::Project;
use crate::testing::{
    ConfigCall, HostCall, RecordingHostLinks, ScriptedConfigFile, at_host, host, single_claude,
};

const CODE: &str = "ABCD-EFGH";

fn entry(address: &str) -> HostEntry {
    HostEntry {
        address: address.into(),
        file_opener: None,
    }
}

fn target(name: &str, address: &str) -> HostTarget {
    HostTarget {
        host: host(name),
        address: address.parse().unwrap(),
    }
}

fn pairs(name: &str, address: &str) -> HostCall {
    HostCall::Pair(target(name, address), TypedCode::new(CODE))
}

/// The app with the settings dialog open on a file it keeps itself, as the config port would.
struct Page {
    fixture: Fixture,
    port: ScriptedConfigFile,
    links: RecordingHostLinks,
    /// The hosts of the file.
    hosts: Vec<(HostId, HostEntry)>,
    fingerprint: u64,
}

impl Page {
    /// The page of a file that names `hosts`, over an app with `projects`.
    fn new(hosts: &[(&str, &str)], projects: &[Project]) -> Self {
        let (backends, default) = single_claude();
        let store = projects
            .first()
            .map_or_else(crate::testing::MemoryStore::new, |project| {
                store_with(project, &[])
            });
        crate::store::Store::save_projects(&store, projects).unwrap();
        let mut fixture = fixture_on(store, backends, default);
        let (port, links) = (ScriptedConfigFile::new(), RecordingHostLinks::new());
        fixture.app.set_config_file(Box::new(port.clone()));
        let hosts: Vec<_> = hosts
            .iter()
            .map(|(name, address)| (host(name), entry(address)))
            .collect();
        let mut page = Self {
            fixture,
            port,
            links,
            hosts,
            fingerprint: 1,
        };
        let known = page.snapshot().applied.unwrap().hosts;
        let links = page.links.clone();
        page.app().set_hosts(Box::new(links), known);
        page.app().open_settings();
        page.answer_read();
        page
    }

    /// The page of an empty file, with a new row for `host` at `host.test` and the code typed.
    fn adding() -> Self {
        let mut page = Self::new(&[], &[]);
        page.app().add_host();
        page.type_in(0, HostPart::Name, "host");
        page.type_in(0, HostPart::Address, "host.test");
        page.app().type_host_code(0, TypedCode::new(CODE));
        page
    }

    fn app(&mut self) -> &mut App {
        &mut self.fixture.app
    }

    fn type_in(&mut self, index: usize, part: HostPart, value: &str) {
        self.app().edit_host(index, part, value.into());
    }

    fn row(&self, index: usize) -> HostDraft {
        self.fixture.app.settings().unwrap().host_drafts()[index].clone()
    }

    fn rows(&self) -> usize {
        self.fixture.app.settings().unwrap().host_drafts().len()
    }

    /// The file as the config port would read it.
    fn snapshot(&self) -> ConfigSnapshot {
        let (backends, default) = single_claude();
        let hosts = self.hosts.iter().map(|(host, entry)| HostConfig {
            host: host.clone(),
            address: entry.address.parse().unwrap(),
            file_opener: None,
        });
        ConfigSnapshot {
            path: PathBuf::from("/config.toml"),
            fingerprint: Fingerprint(self.fingerprint),
            applied: Ok(AppliedConfig {
                global: crate::settings::SettingsLayer::default(),
                backends,
                default,
                update_check: true,
                hosts: hosts.collect(),
            }),
            values: ConfigValues {
                worktree_path: None,
                link_opener: None,
                file_opener: None,
                command_check_model: None,
                notify: None,
                update_check: true,
                default: None,
                backends: Vec::new(),
                unresolved: BTreeSet::new(),
                hosts: self.hosts.clone(),
            },
        }
    }

    /// Answers the read that was asked last.
    fn answer_read(&mut self) {
        let Some(ConfigCall::Read(request)) = self.port.calls().pop() else {
            panic!("no read: {:?}", self.port.calls());
        };
        let outcome = Ok(self.snapshot());
        self.app()
            .apply_config_event(ConfigEvent::Read { request, outcome });
    }

    /// The edits that were sent.
    fn writes(&self) -> Vec<ConfigEdit> {
        let calls = self.port.calls().into_iter();
        calls
            .filter_map(|call| match call {
                ConfigCall::Write(_, edit, _) => Some(edit),
                _ => None,
            })
            .collect()
    }

    /// Carries out the write that was sent last.
    fn answer_write(&mut self) {
        let Some(ConfigCall::Write(request, edit, _)) = self.port.calls().pop() else {
            panic!("no write: {:?}", self.port.calls());
        };
        match edit {
            ConfigEdit::PutHost { id, entry } => {
                match self.hosts.iter_mut().find(|(name, _)| *name == id) {
                    Some((_, old)) => *old = entry,
                    None => self.hosts.push((id, entry)),
                }
            }
            ConfigEdit::RemoveHost(id) => self.hosts.retain(|(name, _)| *name != id),
            other => panic!("not of a host: {other:?}"),
        }
        self.fingerprint += 1;
        let snapshot = self.snapshot();
        self.app()
            .apply_config_event(ConfigEvent::Written { request, snapshot });
    }

    /// Refuses the write that was sent last because of `reason`.
    fn refuse_write(&mut self, reason: WriteRefusal) {
        let Some(ConfigCall::Write(request, ..)) = self.port.calls().pop() else {
            panic!("no write: {:?}", self.port.calls());
        };
        self.app()
            .apply_config_event(ConfigEvent::Refused { request, reason });
    }

    fn paired(&mut self) {
        let event = HostEvent::Paired { host: host("host") };
        self.app().apply_host_event(event);
    }

    fn not_paired(&mut self) {
        self.app().apply_host_event(HostEvent::PairingFailed {
            host: host("host"),
            reason: "the code is wrong".into(),
        });
    }

    /// The pairings that were asked for.
    fn pairings(&self) -> usize {
        let calls = self.links.calls().into_iter();
        calls
            .filter(|call| matches!(call, HostCall::Pair(..)))
            .count()
    }
}

/// The edit that writes `host` at `address`.
fn puts_host(address: &str) -> ConfigEdit {
    ConfigEdit::PutHost {
        id: host("host"),
        entry: entry(address),
    }
}

#[test]
fn a_new_host_is_paired_then_written_then_connected() {
    let mut page = Page::adding();
    assert_eq!(page.row(0).original(), None);

    page.app().pair_host(0);

    assert_eq!(page.links.calls(), [pairs("host", "host.test")]);
    assert_eq!(page.row(0).pairing, Pairing::Running);
    assert!(page.writes().is_empty());
    // Once is enough, and nothing changes meanwhile.
    page.app().pair_host(0);
    page.type_in(0, HostPart::Address, "other.test");
    page.app().type_host_code(0, TypedCode::new("other"));
    assert_eq!(page.pairings(), 1);
    assert_eq!(page.row(0).address, "host.test");
    assert_eq!(page.row(0).code, TypedCode::new(CODE));

    page.paired();

    assert_eq!(page.writes(), [puts_host("host.test")]);
    assert_eq!(page.row(0).pairing, Pairing::Done);
    assert_eq!(page.row(0).code, TypedCode::default());
    assert_eq!(page.links.calls().len(), 1);
    // Its name is what the file is about to say.
    page.type_in(0, HostPart::Name, "other");
    assert_eq!(page.row(0).name, "host");

    page.answer_write();

    assert_eq!(page.rows(), 1);
    let row = page.row(0);
    assert_eq!(row.original(), Some(&host("host")));
    assert_eq!((row.pairing.clone(), row.changed()), (Pairing::None, false));
    let calls = page.links.calls();
    assert!(
        matches!(&calls[1..], [HostCall::Connect(_, to)] if *to == target("host", "host.test")),
        "{calls:?}"
    );
    assert_eq!(page.app().hosts()[0].state, HostState::Connecting);
}

#[test]
fn a_host_that_could_not_be_saved_needs_no_second_code() {
    let mut page = Page::adding();
    page.app().pair_host(0);
    page.paired();

    page.refuse_write(WriteRefusal::Io("the disk is full".into()));

    let row = page.row(0);
    assert_eq!(row.pairing, Pairing::Done);
    assert_eq!(row.error.as_deref(), Some("the disk is full — not saved"));

    page.app().pair_host(0);

    assert_eq!(page.pairings(), 1);
    assert_eq!(
        page.writes(),
        [puts_host("host.test"), puts_host("host.test")]
    );
    assert_eq!(page.row(0).error, None);
    page.answer_write();
    assert_eq!(page.row(0).original(), Some(&host("host")));
}

#[test]
fn a_paired_host_is_saved_after_a_file_that_changed_is_read_again() {
    let mut page = Page::adding();
    page.app().pair_host(0);
    page.paired();
    page.refuse_write(WriteRefusal::Conflict);

    page.hosts = vec![(host("server"), entry("10.0.0.7"))];
    page.fingerprint = 9;
    page.app().reload_settings();
    page.answer_read();

    assert_eq!(page.writes().last(), Some(&puts_host("host.test")));
    page.answer_write();
    assert_eq!(page.pairings(), 1);
    let names: Vec<_> = (0..page.rows()).map(|at| page.row(at).name).collect();
    assert_eq!(names, ["server", "host"]);
}

#[test]
fn a_new_address_after_the_pairing_pairs_again() {
    let mut page = Page::adding();
    page.app().pair_host(0);
    page.paired();
    page.refuse_write(WriteRefusal::Io("the disk is full".into()));

    page.type_in(0, HostPart::Address, "10.0.0.8");
    assert_eq!(page.row(0).pairing, Pairing::None);
    page.app().type_host_code(0, TypedCode::new(CODE));
    page.app().pair_host(0);

    assert_eq!(
        page.links.calls(),
        [pairs("host", "host.test"), pairs("host", "10.0.0.8")]
    );
    page.paired();
    assert_eq!(page.writes().last(), Some(&puts_host("10.0.0.8")));
}

#[test]
fn what_was_paired_under_another_name_is_forgotten() {
    let mut page = Page::adding();
    page.app().pair_host(0);
    page.paired();
    page.refuse_write(WriteRefusal::Io("the disk is full".into()));

    page.type_in(0, HostPart::Name, "pc2");
    page.type_in(0, HostPart::Name, "pc3");

    assert_eq!(page.row(0).pairing, Pairing::None);
    let forgets = HostCall::Forget(host("host"));
    assert_eq!(page.links.calls()[1..], [forgets]);
}

#[test]
fn a_name_that_is_taken_or_malformed_is_not_paired() {
    let mut page = Page::new(&[("server", "10.0.0.7")], &[]);
    page.app().add_host();
    page.type_in(1, HostPart::Address, "host.test");
    page.app().type_host_code(1, TypedCode::new(CODE));

    for (name, reason) in [
        ("server", "a host named server already exists"),
        (
            "my host",
            "a host is named with 1 to 32 letters, digits, '-', '_' and '.'",
        ),
    ] {
        page.type_in(1, HostPart::Name, name);
        page.app().pair_host(1);
        assert_eq!(page.row(1).error.as_deref(), Some(reason));
    }

    // Nor one that another new row is being paired under.
    page.type_in(1, HostPart::Name, "host");
    page.app().pair_host(1);
    assert_eq!(page.row(1).error, None);
    page.app().add_host();
    page.type_in(2, HostPart::Name, "host");
    page.type_in(2, HostPart::Address, "10.0.0.9");
    page.app().type_host_code(2, TypedCode::new(CODE));
    page.app().pair_host(2);
    let reason = "a host named host already exists";
    assert_eq!(page.row(2).error.as_deref(), Some(reason));
    assert_eq!(page.links.calls(), [pairs("host", "host.test")]);
}

#[test]
fn an_address_that_is_none_is_not_paired() {
    let mut page = Page::adding();
    page.type_in(0, HostPart::Address, "http://host");

    page.app().pair_host(0);

    let reason = crate::net_address::InvalidAddress.to_string();
    assert_eq!(page.row(0).error, Some(reason));
    assert!(page.links.calls().is_empty());
}

#[test]
fn an_empty_code_is_not_paired() {
    let mut page = Page::adding();
    page.app().type_host_code(0, TypedCode::new("  "));

    page.app().pair_host(0);

    let reason = "enter the code that \"partitur pair\" shows on that computer";
    assert_eq!(page.row(0).error.as_deref(), Some(reason));
    assert!(page.links.calls().is_empty());
}

#[test]
fn a_failed_pairing_says_why_and_keeps_the_fields() {
    let mut page = Page::adding();
    page.app().pair_host(0);

    page.not_paired();

    let row = page.row(0);
    assert_eq!(row.pairing, Pairing::Failed("the code is wrong".into()));
    assert_eq!(
        (row.name.as_str(), row.address.as_str()),
        ("host", "host.test")
    );
    assert_eq!(row.code, TypedCode::default());
    assert!(page.writes().is_empty());

    page.app().type_host_code(0, TypedCode::new(CODE));
    page.app().pair_host(0);
    assert_eq!(page.pairings(), 2);
}

#[test]
fn closing_the_dialog_during_a_pairing_still_saves_the_host() {
    let mut page = Page::adding();
    page.app().pair_host(0);
    page.app().close_settings();

    page.paired();
    assert_eq!(page.writes(), [puts_host("host.test")]);
    page.answer_write();

    assert_eq!(page.app().hosts()[0].state, HostState::Connecting);
    assert!(!page.fixture.app.settings_editor.kept());
    assert_eq!(page.app().take_config_error(), None);
}

#[test]
fn a_dialog_opened_again_shows_the_pairing_under_way() {
    let mut page = Page::adding();
    page.app().add_host();
    page.app().pair_host(0);
    page.app().close_settings();
    page.app().open_settings();
    page.answer_read();

    assert_eq!(page.rows(), 1);
    assert_eq!(page.row(0).pairing, Pairing::Running);

    page.paired();
    page.answer_write();
    assert_eq!(page.row(0).original(), Some(&host("host")));
}

#[test]
fn a_failure_without_the_dialog_goes_to_the_error_bar() {
    let mut page = Page::adding();
    page.app().pair_host(0);
    page.app().close_settings();
    page.not_paired();

    let told = page.app().take_config_error();
    assert_eq!(
        told.as_deref(),
        Some("host was not paired: the code is wrong")
    );
    assert!(!page.fixture.app.settings_editor.kept());

    let mut page = Page::adding();
    page.app().pair_host(0);
    page.app().close_settings();
    page.paired();
    page.refuse_write(WriteRefusal::Io("the disk is full".into()));

    let told = page.app().take_config_error();
    let expected = "host was paired, but the configuration could not be written: the disk is full";
    assert_eq!(told.as_deref(), Some(expected));
}

/// Nobody can press Reload there, so the file is not waited for.
#[test]
fn a_file_changed_outside_without_the_dialog_goes_to_the_error_bar() {
    let mut page = Page::adding();
    page.app().pair_host(0);
    page.app().close_settings();
    page.paired();
    page.refuse_write(WriteRefusal::Conflict);

    let told = page.app().take_config_error();
    let expected = "host was paired, but the configuration could not be written: \
                    config.toml changed outside Partitur";
    assert_eq!(told.as_deref(), Some(expected));
    assert!(!page.fixture.app.settings_editor.kept());
}

#[test]
fn a_change_that_is_refused_without_the_dialog_is_not_called_a_pairing() {
    for refusal in [WriteRefusal::Conflict, WriteRefusal::Io("full".into())] {
        let mut page = Page::new(&[("host", "host.test")], &[]);
        page.type_in(0, HostPart::Address, "10.0.0.8");
        page.app().commit_host(0);
        page.app().close_settings();
        let expected = format!("the change to host could not be saved: {refusal}");
        page.refuse_write(refusal);

        assert_eq!(page.app().take_config_error(), Some(expected));
    }
}

#[test]
fn a_changed_address_is_written_and_used_at_the_next_connect() {
    let mut page = Page::new(&[("host", "host.test")], &[]);
    page.app().connect_host(&host("host"));
    let asked = page.links.calls().len();
    // A host of the file keeps its name.
    page.type_in(0, HostPart::Name, "other");
    assert_eq!(page.row(0).name, "host");
    page.app().commit_host(0);
    assert!(page.writes().is_empty());

    page.type_in(0, HostPart::Address, "10.0.0.8");
    assert!(page.row(0).changed());
    page.app().commit_host(0);
    page.app().commit_host(0);

    assert_eq!(page.writes(), [puts_host("10.0.0.8")]);
    page.answer_write();
    assert!(!page.row(0).changed());
    assert_eq!(page.writes().len(), 1, "it is written once");
    // The connection there is goes on.
    assert_eq!(page.links.calls().len(), asked);
    let link = page.links.link(&host("host")).unwrap();
    page.app().apply_host_event(HostEvent::Lost {
        host: host("host"),
        link,
        reason: "gone".into(),
    });
    page.app().connect_host(&host("host"));
    let calls = page.links.calls();
    assert!(
        matches!(calls.last(), Some(HostCall::Connect(_, to)) if *to == target("host", "10.0.0.8")),
        "{calls:?}"
    );
}

#[test]
fn a_file_opener_is_checked_and_written() {
    let mut page = Page::new(&[("host", "host.test")], &[]);

    page.type_in(0, HostPart::FileOpener, "code {file}");
    page.app().commit_host(0);
    assert!(page.row(0).error.is_some());
    assert!(page.writes().is_empty());
    // Nothing is asked of a host whose row cannot be saved.
    page.app().type_host_code(0, TypedCode::new(CODE));
    page.app().pair_host(0);
    assert!(page.links.calls().is_empty());

    let opener = "code --remote ssh-remote+host {path}";
    page.type_in(0, HostPart::FileOpener, opener);
    page.app().commit_host(0);
    assert_eq!(page.row(0).error, None);
    let file_opener = Some(opener.to_owned());
    let written = ConfigEdit::PutHost {
        id: host("host"),
        entry: HostEntry {
            file_opener,
            ..entry("host.test")
        },
    };
    assert_eq!(page.writes(), std::slice::from_ref(&written));
    page.answer_write();
    assert_eq!(page.row(0).file_opener, opener);
    assert!(!page.row(0).changed());

    page.type_in(0, HostPart::FileOpener, " ");
    page.app().commit_host(0);
    assert_eq!(page.writes(), [written, puts_host("host.test")]);
}

#[test]
fn a_host_of_the_file_is_paired_again() {
    let mut page = Page::new(&[("host", "host.test")], &[]);
    page.type_in(0, HostPart::Address, "10.0.0.8");
    page.app().type_host_code(0, TypedCode::new(CODE));

    page.app().pair_host(0);

    assert_eq!(page.writes(), [puts_host("10.0.0.8")]);
    assert_eq!(page.links.calls(), [pairs("host", "10.0.0.8")]);
    page.answer_write();
    assert_eq!(page.row(0).pairing, Pairing::Running);

    page.paired();

    assert_eq!(page.row(0).pairing, Pairing::None);
    assert_eq!(page.row(0).code, TypedCode::default());
    assert_eq!(page.writes().len(), 1);
    let calls = page.links.calls();
    assert!(
        matches!(&calls[1..], [HostCall::Connect(_, to)] if *to == target("host", "10.0.0.8")),
        "{calls:?}"
    );
}

#[test]
fn a_new_row_that_is_discarded_is_gone() {
    let mut page = Page::adding();
    // One that was paired is forgotten.
    page.app().pair_host(0);
    page.paired();
    page.refuse_write(WriteRefusal::Io("the disk is full".into()));
    page.app().discard_host(0);
    assert_eq!(page.rows(), 0);
    assert_eq!(page.links.calls()[1..], [HostCall::Forget(host("host"))]);

    // One that is being paired is, once that is over.
    let mut page = Page::adding();
    page.app().pair_host(0);
    page.app().discard_host(0);
    assert_eq!(page.rows(), 0);
    assert_eq!(page.links.calls().len(), 1);
    // Until then its name is taken.
    page.app().add_host();
    page.type_in(0, HostPart::Name, "host");
    page.type_in(0, HostPart::Address, "host.test");
    page.app().type_host_code(0, TypedCode::new(CODE));
    page.app().pair_host(0);
    assert_eq!(page.pairings(), 1);
    page.paired();
    assert_eq!(page.links.calls()[1..], [HostCall::Forget(host("host"))]);
    assert!(page.writes().is_empty());
    page.app().pair_host(0);
    assert_eq!(page.pairings(), 2);

    // A failure of one that is gone is not told, and holds no closed dialog.
    let mut page = Page::adding();
    page.app().pair_host(0);
    page.app().discard_host(0);
    page.app().close_settings();
    page.not_paired();
    assert_eq!(page.app().take_config_error(), None);
    assert!(!page.fixture.app.settings_editor.kept());
}

#[test]
fn a_host_of_the_file_is_not_discarded() {
    let mut page = Page::new(&[("host", "host.test")], &[]);

    page.app().discard_host(0);
    page.app().discard_host(7);

    assert_eq!(page.rows(), 1);
}

#[test]
fn a_host_with_projects_is_not_removed() {
    let named = |name: &str, closed| Project {
        id: crate::ids::ProjectId::new(),
        name: name.into(),
        root: at_host("host", format!("/{name}")),
        closed,
        ..remote_project()
    };
    let elsewhere = Project {
        root: at_host("server", "/w"),
        ..named("other", false)
    };
    let projects = [named("api", false), elsewhere, named("web", true)];
    let mut page = Page::new(&[("host", "host.test")], &projects);
    assert_eq!(page.app().projects_on(&host("host")), ["api", "web"]);

    page.app().remove_host(&host("host"));

    let reason = "host still has projects: api, web";
    assert_eq!(page.row(0).error.as_deref(), Some(reason));
    assert!(page.writes().is_empty());
}

#[test]
fn a_removed_host_is_forgotten_after_the_write() {
    let mut page = Page::new(&[("host", "host.test")], &[]);

    page.app().remove_host(&host("host"));

    assert_eq!(page.writes(), [ConfigEdit::RemoveHost(host("host"))]);
    assert!(page.links.calls().is_empty());

    page.answer_write();

    let gone = [
        HostCall::Disconnect(host("host")),
        HostCall::Forget(host("host")),
    ];
    assert_eq!(page.links.calls(), gone);
    assert_eq!(page.rows(), 0);
    assert!(page.app().hosts().is_empty());
}

#[test]
fn a_removal_that_is_refused_marks_its_row() {
    let mut page = Page::new(&[("host", "host.test")], &[]);
    page.app().remove_host(&host("host"));

    page.refuse_write(WriteRefusal::Io("the disk is full".into()));

    let reason = "the disk is full — not saved";
    assert_eq!(page.row(0).error.as_deref(), Some(reason));
    assert!(page.links.calls().is_empty());
}

#[test]
fn what_is_typed_stays_while_another_row_is_saved() {
    let mut page = Page::new(&[("host", "host.test"), ("server", "server.test")], &[]);
    page.type_in(0, HostPart::Address, "10.0.0.8");
    page.type_in(1, HostPart::Address, "10.0.0.9");

    page.app().commit_host(1);
    // The write of the one does not count for the other.
    page.app().commit_host(0);
    page.type_in(0, HostPart::Address, "10.0.0.88");
    page.answer_write();

    assert_eq!(page.row(1).address, "10.0.0.9");
    assert!(!page.row(1).changed());
    let row = page.row(0);
    assert_eq!(row.address, "10.0.0.88");
    assert!(row.changed());
    assert_eq!(row.original(), Some(&host("host")));
    assert_eq!(page.writes().last(), Some(&puts_host("10.0.0.8")));
}

#[test]
fn a_row_nothing_was_typed_in_follows_the_file() {
    let mut page = Page::new(&[("host", "host.test"), ("server", "server.test")], &[]);
    page.app().type_host_code(0, TypedCode::new(CODE));
    page.type_in(1, HostPart::Address, "10.0.0.9");
    page.app().commit_host(1);
    page.hosts[0].1 = entry("moved.test");

    page.answer_write();

    assert_eq!(page.row(0).address, "moved.test");
    assert_eq!(page.row(0).code, TypedCode::new(CODE));

    // What was typed is compared with what the file says now.
    page.type_in(0, HostPart::Address, "typed.test");
    page.type_in(1, HostPart::Address, "10.0.0.10");
    page.app().commit_host(1);
    page.hosts[0].1 = entry("moved.again");
    page.answer_write();
    assert_eq!(page.row(0).address, "typed.test");
    page.type_in(0, HostPart::Address, "moved.again");
    assert!(!page.row(0).changed());
}

#[test]
fn two_hosts_with_the_same_address_are_both_written() {
    let mut page = Page::new(&[("host", "host.test"), ("server", "server.test")], &[]);
    page.type_in(0, HostPart::Address, "10.0.0.9");
    page.type_in(1, HostPart::Address, "10.0.0.9");

    page.app().commit_host(0);
    page.app().commit_host(1);
    page.answer_write();

    let server = ConfigEdit::PutHost {
        id: host("server"),
        entry: entry("10.0.0.9"),
    };
    assert_eq!(page.writes(), [puts_host("10.0.0.9"), server]);
}

#[test]
fn two_new_hosts_are_paired_at_the_same_time() {
    let mut page = Page::adding();
    page.app().pair_host(0);
    page.app().add_host();
    page.type_in(1, HostPart::Name, "attic");
    page.type_in(1, HostPart::Address, "attic.test");
    page.app().type_host_code(1, TypedCode::new(CODE));

    page.app().pair_host(1);

    assert_eq!(page.row(1).error, None);
    let asked = [pairs("host", "host.test"), pairs("attic", "attic.test")];
    assert_eq!(page.links.calls(), asked);
}

#[test]
fn a_row_that_is_not_there_changes_nothing() {
    let mut page = Page::new(&[("host", "host.test")], &[]);
    let before = page.row(0);

    page.app().commit_host(7);
    page.app().pair_host(7);
    page.app().remove_host(&host("other"));
    page.paired();
    page.not_paired();

    assert_eq!((page.rows(), page.row(0)), (1, before));
    assert!(page.writes().is_empty());
    assert_eq!(page.pairings(), 0);
}

#[test]
fn a_host_is_not_changed_without_the_dialog() {
    let mut page = Page::new(&[("host", "host.test")], &[]);
    page.app().close_settings();

    page.app().add_host();
    page.app().commit_host(0);
    page.app().pair_host(0);
    page.app().discard_host(0);
    page.app().remove_host(&host("host"));
    page.paired();
    page.not_paired();

    assert!(page.app().settings().is_none());
    assert!(page.writes().is_empty());
    let calls = page.links.calls();
    assert!(
        !calls
            .iter()
            .any(|call| matches!(call, HostCall::Pair(..) | HostCall::Forget(_)))
    );
}

#[test]
fn a_new_host_that_is_being_written_is_not_discarded() {
    let mut page = Page::adding();
    page.app().pair_host(0);
    page.paired();

    page.app().discard_host(0);

    assert_eq!(page.rows(), 1);
    page.answer_write();
    assert_eq!(page.row(0).original(), Some(&host("host")));
}

#[test]
fn only_the_hosts_can_be_changed_while_one_of_them_is_the_problem() {
    let mut page = Page::new(&[("host", "host.test")], &[]);
    page.app().close_settings();
    page.app().open_settings();
    let Some(ConfigCall::Read(request)) = page.port.calls().pop() else {
        panic!("no read: {:?}", page.port.calls());
    };
    let mut snapshot = page.snapshot();
    snapshot.applied = Err(crate::config_file::ConfigProblem {
        at: crate::config_file::ProblemAt::Hosts,
        message: "host: not an address".into(),
    });
    page.app().apply_config_event(ConfigEvent::Read {
        request,
        outcome: Ok(snapshot),
    });

    let dialog = page.app().settings().unwrap();
    assert!(dialog.editable(EditTarget::Hosts));
    assert!(!dialog.editable(EditTarget::Backends));
}

#[test]
fn a_row_with_changes_counts_as_unsaved() {
    let mut page = Page::new(&[("host", "host.test")], &[]);
    let unsaved = |page: &Page| page.fixture.app.settings().unwrap().unsaved();
    assert_eq!(unsaved(&page), 0);

    page.type_in(0, HostPart::Address, "10.0.0.8");
    assert_eq!(unsaved(&page), 1);
    page.app().add_host();
    assert_eq!(unsaved(&page), 2);
    assert!(page.app().settings().unwrap().editable(EditTarget::Hosts));
}
