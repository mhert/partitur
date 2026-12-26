#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use iced::keyboard::key::Named;
use partitur_core::testing::{HostCall, host};
use partitur_core::{ConfigEdit, HostEvent, HostFacts, ProblemAt};

use super::*;
use crate::app::{update as app_update, view as app_view};
use crate::settings_sheet::{Page, Section, flagged};
use crate::test_support::{HostSettings, host_settings, plain_on_another_machine, simulator};

const CODE: &str = "ABCD-EFGH";

/// The page of a file that names `pc` and `server`, on neither of which a project is.
fn two_hosts() -> HostSettings {
    host_settings(
        crate::test_support::plain(),
        &[("pc", "pc.test"), ("server", "10.0.0.7:7411")],
    )
}

fn send(page: &mut HostSettings, message: HostMessage) {
    let _task = app_update(&mut page.plain.state, msg(message));
}

fn hear(page: &mut HostSettings, event: HostEvent) {
    let _task = app_update(&mut page.plain.state, Message::Host(Box::new(event)));
}

fn shows(page: &HostSettings, text: &str) -> bool {
    simulator(app_view(&page.plain.state))
        .find(text.to_owned())
        .is_ok()
}

fn has(page: &HostSettings, id: &str) -> bool {
    simulator(app_view(&page.plain.state))
        .find(Id::from(id.to_owned()))
        .is_ok()
}

/// What a click on the widget `id` sends.
fn click(page: &HostSettings, id: &str) -> Vec<Message> {
    let mut ui = simulator(app_view(&page.plain.state));
    ui.click(Id::from(id.to_owned())).unwrap();
    ui.into_messages().collect()
}

fn connected(page: &mut HostSettings, name: &str, config_error: Option<&str>) {
    page.plain.state.app.connect_host(&host(name));
    let app = &page.plain.state.app;
    let facts = HostFacts {
        config_error: config_error.map(str::to_owned),
        home: None,
        temp_dirs: Vec::new(),
        backends: app.backends().to_vec(),
        default: app.default_backend().clone(),
    };
    let link = page.links.link(&host(name)).unwrap();
    let event = HostEvent::Connected {
        host: host(name),
        link,
        facts,
    };
    hear(page, event);
}

fn lost(page: &mut HostSettings, name: &str, reason: &str) {
    page.plain.state.app.connect_host(&host(name));
    let link = page.links.link(&host(name)).unwrap();
    let event = HostEvent::Lost {
        host: host(name),
        link,
        reason: reason.into(),
    };
    hear(page, event);
}

/// The page of a file without hosts, with the form of a new one filled in.
fn adding() -> HostSettings {
    let mut page = host_settings(crate::test_support::plain(), &[]);
    send(&mut page, HostMessage::Add);
    for (part, value) in [(HostPart::Name, "pc"), (HostPart::Address, "pc.test")] {
        send(
            &mut page,
            HostMessage::Edit(HostKey::New, part, value.into()),
        );
    }
    send(
        &mut page,
        HostMessage::Code(HostKey::New, TypedCode::new(CODE)),
    );
    page
}

fn pairings(page: &HostSettings) -> usize {
    let calls = page.links.calls().into_iter();
    calls
        .filter(|call| matches!(call, HostCall::Pair(..)))
        .count()
}

#[test]
fn the_page_lists_each_host_with_its_state() {
    let mut page = two_hosts();
    connected(&mut page, "pc", None);

    for text in ["pc", "pc.test", "connected"] {
        assert!(shows(&page, text), "{text}");
    }
    for text in ["server", "10.0.0.7:7411", "not connected"] {
        assert!(shows(&page, text), "{text}");
    }

    page.plain.state.app.connect_host(&host("server"));
    assert!(shows(&page, "connecting…"));
    assert!(!shows(&page, "not connected"));
}

#[test]
fn connect_is_offered_only_while_not_connected() {
    let mut page = two_hosts();
    connected(&mut page, "pc", None);
    assert!(!has(&page, "host-pc-connect"));

    let sent = click(&page, "host-server-connect");
    assert_eq!(sent, [msg(HostMessage::Connect(host("server")))]);

    send(&mut page, HostMessage::Connect(host("server")));
    assert!(page.links.link(&host("server")).is_some());
    assert!(!has(&page, "host-server-connect"));
}

#[test]
fn the_reason_shows_below_the_host() {
    let mut page = two_hosts();
    let reason = "server does not answer at 10.0.0.7:7411";

    lost(&mut page, "server", reason);

    assert!(shows(&page, reason));
    assert!(has(&page, "host-server-connect"));
}

#[test]
fn a_broken_configuration_of_a_host_shows() {
    let mut page = two_hosts();

    connected(&mut page, "pc", Some("no backend"));

    assert!(shows(
        &page,
        "the configuration of pc cannot be used, so its built-in agent runs: no backend"
    ));
}

#[test]
fn a_row_unfolds_and_folds() {
    let mut page = two_hosts();
    assert!(!has(&page, "host-pc-address"));
    let sent = click(&page, "host-pc");
    assert_eq!(sent, [msg(HostMessage::Expand(Some(host("pc"))))]);

    send(&mut page, HostMessage::Expand(Some(host("pc"))));

    assert!(has(&page, "host-pc-address"));
    assert!(!has(&page, "host-server-address"));
    assert_eq!(click(&page, "host-pc"), [msg(HostMessage::Expand(None))]);
}

#[test]
fn a_changed_address_is_written_once_its_typing_rested() {
    let mut page = two_hosts();
    let key = HostKey::Filed(host("pc"));
    send(&mut page, HostMessage::Expand(Some(host("pc"))));
    let edit = HostMessage::Edit(key.clone(), HostPart::Address, "pc.lan".into());
    let task = app_update(&mut page.plain.state, msg(edit));
    assert_eq!(task.units(), 1, "the commit is scheduled");
    assert!(page.writes().is_empty());

    let generation = page.plain.state.settings_ui.generation;
    send(&mut page, HostMessage::Commit(key.clone(), generation));

    let writes = page.writes();
    assert!(
        matches!(&writes[..], [ConfigEdit::PutHost { id, entry }]
            if *id == host("pc") && entry.address == "pc.lan"),
        "{writes:?}"
    );

    // What was typed into the opener is written when the user goes on to something else.
    page.answer_write();
    let edit = HostMessage::Edit(key, HostPart::FileOpener, "code".into());
    send(&mut page, edit);
    send(&mut page, HostMessage::Expand(None));
    assert_eq!(page.writes().len(), 2);
}

#[test]
fn adding_a_host_by_keyboard() {
    let mut page = host_settings(crate::test_support::plain(), &[]);
    let sent = click(&page, "host-add");
    assert_eq!(sent, [msg(HostMessage::Add)]);
    let task = app_update(&mut page.plain.state, msg(HostMessage::Add));
    assert_eq!(task.units(), 1, "the name gets the focus");

    // Tab goes through the three fields, and Enter in the last pairs.
    let mut ui = simulator(app_view(&page.plain.state));
    ui.click(Id::from("host-new-name")).unwrap();
    let _ = ui.typewrite("a");
    crate::settings_sheet::tests::step(&mut ui, false);
    let _ = ui.typewrite("b");
    crate::settings_sheet::tests::step(&mut ui, false);
    let _ = ui.typewrite("c");
    let _ = ui.tap_key(Named::Enter);
    crate::settings_sheet::tests::step(&mut ui, true);
    let _ = ui.typewrite("d");
    let edit = |part, value: &str| msg(HostMessage::Edit(HostKey::New, part, value.into()));
    let sent: Vec<_> = ui.into_messages().collect();
    assert_eq!(
        sent,
        [
            edit(HostPart::Name, "a"),
            edit(HostPart::Address, "b"),
            msg(HostMessage::Code(HostKey::New, TypedCode::new("c"))),
            msg(HostMessage::Pair(HostKey::New)),
            edit(HostPart::Address, "bd"),
        ]
    );
}

#[test]
fn while_a_host_is_paired_its_form_is_off_and_the_rest_answers() {
    let mut page = adding();
    assert!(shows(&page, "Pair and add"));
    assert!(!has(&page, "host-add"), "one new host at a time");

    send(&mut page, HostMessage::Pair(HostKey::New));

    assert_eq!(pairings(&page), 1);
    assert!(shows(&page, "Pairing…"));
    assert!(click(&page, "host-new-pair").is_empty());
    let mut ui = simulator(app_view(&page.plain.state));
    ui.click(Id::from("host-new-name")).unwrap();
    let _ = ui.typewrite("x");
    assert_eq!(ui.into_messages().count(), 0);
    let cancel = click(&page, "host-new-cancel");
    assert_eq!(cancel, [msg(HostMessage::Discard)]);
    let mut ui = simulator(app_view(&page.plain.state));
    ui.click("Backends").unwrap();
    let to = SettingsMessage::Page(Page::App(Section::Backends));
    assert_eq!(
        ui.into_messages().collect::<Vec<_>>(),
        [Message::Settings(to)]
    );
}

#[test]
fn a_paired_host_becomes_a_row() {
    let mut page = adding();
    send(&mut page, HostMessage::Pair(HostKey::New));

    hear(&mut page, HostEvent::Paired { host: host("pc") });
    page.answer_write();

    assert!(shows(&page, "connecting…"));
    assert!(!has(&page, "host-new-name"));
    assert!(has(&page, "host-add"));
}

#[test]
fn a_failed_pairing_says_why() {
    let mut page = adding();
    send(&mut page, HostMessage::Pair(HostKey::New));

    let failed = HostEvent::PairingFailed {
        host: host("pc"),
        reason: "the code is wrong".into(),
    };
    hear(&mut page, failed);

    assert!(shows(&page, "not paired: the code is wrong"));
    assert!(shows(&page, "Pair and add"));
    assert!(flagged(&page.plain.state.app, &Page::App(Section::Hosts)));
}

#[test]
fn a_host_that_was_only_not_saved_needs_no_code() {
    let mut page = adding();
    send(&mut page, HostMessage::Pair(HostKey::New));
    hear(&mut page, HostEvent::Paired { host: host("pc") });

    page.refuse_write("the disk is full");

    assert!(!has(&page, "host-new-code"));
    assert!(shows(&page, "the disk is full — not saved"));
    assert!(shows(&page, "Add"));
    send(&mut page, HostMessage::Pair(HostKey::New));
    assert_eq!(pairings(&page), 1);
    assert_eq!(page.writes().len(), 2);
}

#[test]
fn cancel_drops_the_form() {
    let mut page = adding();

    send(&mut page, HostMessage::Discard);

    assert!(!has(&page, "host-new-name"));
    assert!(has(&page, "host-add"));
}

#[test]
fn a_host_is_paired_again_from_its_row() {
    let mut page = two_hosts();
    let key = HostKey::Filed(host("pc"));
    send(&mut page, HostMessage::Expand(Some(host("pc"))));
    let sent = click(&page, "host-pc-pair");
    assert_eq!(sent, [msg(HostMessage::Pair(key.clone()))]);

    send(&mut page, HostMessage::Pair(key.clone()));
    assert_eq!(pairings(&page), 0, "there is no code");
    assert!(shows(
        &page,
        "enter the code that \"partitur pair\" shows on that computer"
    ));

    send(
        &mut page,
        HostMessage::Code(key.clone(), TypedCode::new(CODE)),
    );
    send(&mut page, HostMessage::Pair(key));
    assert_eq!(pairings(&page), 1);
    assert!(shows(&page, "Pairing…"));
    assert!(click(&page, "host-pc-remove").is_empty());
}

#[test]
fn a_code_is_not_in_the_debug_text_of_its_message() {
    let message = msg(HostMessage::Code(HostKey::New, TypedCode::new(CODE)));

    assert!(!format!("{message:?}").contains(CODE));
}

#[test]
fn remove_names_the_projects_that_keep_it() {
    let mut page = host_settings(plain_on_another_machine(), &[("pc", "pc.test")]);
    let projects = page.plain.state.app.projects_on(&host("pc"));
    assert_eq!(projects.len(), 1);
    send(&mut page, HostMessage::Expand(Some(host("pc"))));
    let sent = click(&page, "host-pc-remove");
    assert_eq!(sent, [msg(HostMessage::Remove(host("pc")))]);

    send(&mut page, HostMessage::Remove(host("pc")));

    let told = format!("pc still has projects: {}", projects[0]);
    assert!(shows(&page, &told));
    assert!(!has(&page, "host-pc-confirm-remove"));
    assert!(page.writes().is_empty());
}

#[test]
fn remove_asks_once_more_without_projects() {
    let mut page = two_hosts();
    send(&mut page, HostMessage::Expand(Some(host("pc"))));

    send(&mut page, HostMessage::Remove(host("pc")));

    assert!(page.writes().is_empty());
    let sent = click(&page, "host-pc-confirm-remove");
    assert_eq!(sent, [msg(HostMessage::ConfirmRemove(host("pc")))]);
    send(&mut page, HostMessage::ConfirmRemove(host("pc")));
    assert_eq!(page.writes(), [ConfigEdit::RemoveHost(host("pc"))]);
    page.answer_write();
    assert!(!has(&page, "host-pc"));

    // Another row does not inherit the question.
    send(&mut page, HostMessage::Remove(host("server")));
    send(&mut page, HostMessage::Expand(Some(host("server"))));
    assert!(!has(&page, "host-server-confirm-remove"));
}

#[test]
fn a_problem_at_the_hosts_flags_the_page() {
    let mut page = two_hosts();
    let app = |page: &HostSettings, section| flagged(&page.plain.state.app, &Page::App(section));
    assert!(!app(&page, Section::Hosts));

    page.read_broken(ProblemAt::Hosts);

    assert!(app(&page, Section::Hosts));
    assert!(!app(&page, Section::General));
}
