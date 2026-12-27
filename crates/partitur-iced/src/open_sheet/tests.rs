#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use iced::keyboard::key::Named;
use partitur_core::testing::{at_host, host};

use super::*;
use crate::app::{update as app_update, view as app_view};
use crate::test_support::{OnHost, on_host, simulator};

/// The sheet of `host`, which has some folders and is not connected yet.
fn sheet() -> OnHost {
    let mut on = on_host();
    for folder in ["work/shop/.git", "work/Api", "work/notes", "music"] {
        on.files
            .add_folder(at_host("host", format!("/home/host/{folder}")));
    }
    let _task = open(&mut on.state, host("host"));
    on
}

/// [`sheet`] once `host` is connected and has answered.
fn listing() -> OnHost {
    let mut on = sheet();
    on.connect();
    on.settle();
    on
}

fn send(on: &mut OnHost, message: OpenMessage) -> usize {
    app_update(&mut on.state, Message::Open(message)).units()
}

fn enter(on: &mut OnHost, folder: &str) {
    send(on, OpenMessage::Enter(at_host("host", folder)));
    on.settle();
}

/// Types `text` into the field and lets the typing rest.
fn type_in(on: &mut OnHost, text: &str) {
    send(on, OpenMessage::Input(text.into()));
    let generation = on.state.open.as_ref().unwrap().generation;
    send(on, OpenMessage::Rested(generation));
}

fn typed(on: &OnHost) -> &str {
    &on.state.open.as_ref().unwrap().typed
}

fn shows(on: &OnHost, text: &str) -> bool {
    let mut ui = simulator(app_view(&on.state));
    ui.find(text.to_owned()).is_ok()
}

fn has(on: &OnHost, id: &str) -> bool {
    let mut ui = simulator(app_view(&on.state));
    ui.find(Id::from(id.to_owned())).is_ok()
}

/// What a click on the widget `id` sends.
fn click(on: &OnHost, id: &str) -> Vec<Message> {
    let mut ui = simulator(app_view(&on.state));
    ui.click(Id::from(id.to_owned())).unwrap();
    ui.into_messages().collect()
}

/// How many times the folders of a folder were asked for.
fn asked(on: &OnHost) -> usize {
    let queries = on.files.queries().into_iter();
    queries
        .filter(|query| matches!(query, FilesQuery::Folders(_)))
        .count()
}

#[test]
fn a_host_that_is_not_connected_is_connected_first() {
    let mut on = sheet();
    assert!(on.links.link(&host("host")).is_some());
    assert!(shows(&on, "Open a folder on host"));
    assert!(shows(&on, "connecting to host…"));
    assert_eq!(asked(&on), 0);
    assert!(click(&on, "open-folder-open").is_empty());
    send(&mut on, OpenMessage::Open);
    assert!(on.state.open.is_some(), "Enter opens nothing yet");

    on.connect();
    assert!(shows(&on, "reading the folder…"));
    on.settle();

    assert_eq!(typed(&on), "~/");
    for folder in ["..", "music", "work"] {
        assert!(shows(&on, folder), "{folder}");
    }
}

#[test]
fn a_connected_host_lists_its_folders_at_once() {
    let mut on = listing();
    send(&mut on, OpenMessage::Close);

    let _task = open(&mut on.state, host("host"));
    on.settle();

    assert!(shows(&on, "work"));
}

#[test]
fn a_host_without_a_home_starts_at_the_root() {
    let mut on = on_host();
    on.files.add_folder(at_host("host", "/srv"));
    let _task = open(&mut on.state, host("host"));

    on.connect_with_home(None);
    on.settle();

    assert_eq!(typed(&on), "/");
    assert!(shows(&on, "srv"));
    assert!(!has(&on, "open-folder-up"));
}

#[test]
fn a_lost_host_shows_in_the_sheet() {
    let mut on = listing();

    on.lose("host does not answer");

    assert!(shows(&on, "host does not answer"));
    assert!(!shows(&on, "work"));
    let connect = click(&on, crate::away::CONNECT);
    let [connect] = connect.as_slice() else {
        panic!("not one message: {connect:?}");
    };

    // Its folders are read anew once it is back.
    let _task = app_update(&mut on.state, connect.clone());
    assert!(shows(&on, "connecting to host…"));
    on.connect();
    assert!(!shows(&on, "work"));
    on.settle();
    assert!(shows(&on, "work"));
}

#[test]
fn a_host_that_is_removed_meanwhile_is_not_offered_to_be_connected() {
    let mut on = listing();
    let links = on.links.clone();
    on.state.app.set_hosts(Box::new(links), Vec::new());

    let expected = "host is not set up on this computer; add it in the settings";
    assert!(shows(&on, expected));
    assert!(!has(&on, crate::away::CONNECT));
}

#[test]
fn a_click_goes_into_a_folder_and_dot_dot_leaves_it() {
    let mut on = listing();
    let work = at_host("host", "/home/host/work");
    assert_eq!(
        click(&on, "open-folder-1"),
        [Message::Open(OpenMessage::Enter(work))]
    );

    enter(&mut on, "/home/host/work");

    assert_eq!(typed(&on), "~/work/");
    for shown in ["Api", "notes", "shop", "git"] {
        assert!(shows(&on, shown), "{shown}");
    }
    let home = at_host("host", "/home/host");
    assert_eq!(
        click(&on, "open-folder-up"),
        [Message::Open(OpenMessage::Enter(home))]
    );
    enter(&mut on, "/home/host");
    assert_eq!(typed(&on), "~/");
    assert!(shows(&on, "music"));

    enter(&mut on, "/home");
    assert_eq!(typed(&on), "/home/");
    enter(&mut on, "/");
    assert_eq!(typed(&on), "/");
    assert!(shows(&on, "home"));
}

#[test]
fn typing_lists_the_folder_after_the_last_slash_and_narrows_by_the_rest() {
    let mut on = listing();
    let before = asked(&on);

    assert_eq!(send(&mut on, OpenMessage::Input("~/WO".into())), 0);
    assert!(shows(&on, "work"));
    assert!(!shows(&on, "music"));
    assert!(shows(&on, ".."));
    send(&mut on, OpenMessage::Input("~/x".into()));
    assert!(shows(&on, "no folder has that in its name"));
    assert_eq!(asked(&on), before, "the same folder is not read again");

    // Another folder is asked for once the typing has rested, for the last of what was typed.
    assert_eq!(send(&mut on, OpenMessage::Input("~/music/".into())), 1);
    let early = on.state.open.as_ref().unwrap().generation;
    assert!(shows(&on, "reading the folder…"));
    send(&mut on, OpenMessage::Input("~/work/sh".into()));
    send(&mut on, OpenMessage::Rested(early));
    assert_eq!(asked(&on), before);
    send(&mut on, OpenMessage::Rested(early + 1));
    assert_eq!(asked(&on), before + 1);
    on.settle();
    assert!(shows(&on, "shop"));
    assert!(!shows(&on, "notes"));
    assert_eq!(ASK_AFTER, Duration::from_millis(150));
}

#[test]
fn a_late_listing_is_ignored() {
    let mut on = listing();
    send(
        &mut on,
        OpenMessage::Enter(at_host("host", "/home/host/work")),
    );
    let late = on.files.answer();
    send(
        &mut on,
        OpenMessage::Enter(at_host("host", "/home/host/music")),
    );

    on.hear_files(late);

    assert!(shows(&on, "reading the folder…"));
    assert!(!shows(&on, "shop"));
    on.settle();
    assert!(shows(&on, "there are no folders in it"));
}

#[test]
fn a_folder_that_is_not_there_says_so_in_the_list() {
    let mut on = listing();

    type_in(&mut on, "/gone/");
    on.settle();

    assert!(shows(&on, "/gone is not a directory on host"));
    type_in(&mut on, "gone");
    assert!(shows(&on, "a folder starts with / or ~/"));
}

#[test]
fn a_listing_that_is_cut_says_so() {
    let mut on = on_host();
    for number in 0..=partitur_core::FOLDERS_LIMIT {
        on.files
            .add_folder(at_host("host", format!("/home/host/{number:04}")));
    }
    let _task = open(&mut on.state, host("host"));
    on.connect();
    on.settle();

    type_in(&mut on, "~/0007");

    assert!(shows(&on, "0007"));
    assert!(shows(
        &on,
        "there are more than these 1000; type the path of any other"
    ));
}

#[test]
fn a_name_with_a_line_break_is_one_row() {
    let mut on = on_host();
    on.files.add_folder(at_host("host", "/home/host/a\nb"));
    on.files.add_folder(at_host("host", "/home/host/c"));
    let _task = open(&mut on.state, host("host"));
    on.connect();
    on.settle();

    let mut ui = simulator(app_view(&on.state));
    assert!(ui.find("a b").is_ok());
    let mut height = |id: &'static str| ui.find(Id::new(id)).unwrap().bounds().height;
    let (odd, plain) = (height("open-folder-0"), height("open-folder-1"));
    assert!((odd - plain).abs() < f32::EPSILON);
    drop(ui);

    // It is still the folder of that name.
    enter(&mut on, "/home/host/a\nb");
    assert!(shows(&on, "there are no folders in it"));
}

#[test]
fn open_opens_the_typed_folder() {
    let mut on = listing();
    type_in(&mut on, "~/work/shop");
    let mut ui = simulator(app_view(&on.state));
    ui.click(Id::new(FIELD)).unwrap();
    let _ = ui.tap_key(Named::Enter);
    let submit = [Message::Open(OpenMessage::Submit)];
    assert_eq!(ui.into_messages().collect::<Vec<_>>(), submit);
    let open = [Message::Open(OpenMessage::Open)];
    assert_eq!(click(&on, "open-folder-open"), open);

    on.settle();
    send(&mut on, OpenMessage::Submit);

    assert!(on.state.open.is_none());
    on.settle();
    let tree = on.state.app.tree();
    assert_eq!(tree.projects[0].name, "shop");
    assert_eq!(
        tree.projects[0].root,
        at_host("host", "/home/host/work/shop")
    );
}

#[test]
fn enter_goes_into_the_only_folder_that_matches() {
    let mut on = listing();
    type_in(&mut on, "~/wo");

    send(&mut on, OpenMessage::Submit);
    on.settle();

    assert_eq!(typed(&on), "~/work/");
    assert!(shows(&on, "shop"));

    // Two folders match, or none: the field is taken as it is.
    for text in ["~/work/o", "~/work/x"] {
        let mut on = listing();
        type_in(&mut on, text);
        on.settle();
        send(&mut on, OpenMessage::Submit);
        assert!(on.state.open.is_none(), "{text}");
    }
    // Nothing is typed after the last slash, so the folder itself is meant.
    let mut on = listing();
    on.files
        .add_folder(at_host("host", "/home/host/music/live"));
    type_in(&mut on, "~/music/");
    on.settle();
    assert!(shows(&on, "live"));
    send(&mut on, OpenMessage::Submit);
    assert!(on.state.open.is_none());
}

#[test]
fn what_is_no_path_is_not_opened() {
    let mut on = listing();
    type_in(&mut on, "work");

    send(&mut on, OpenMessage::Open);

    let sheet = on.state.open.as_ref().unwrap();
    assert_eq!(sheet.error.as_deref(), Some("a folder starts with / or ~/"));
    send(&mut on, OpenMessage::Input("~/work".into()));
    assert_eq!(on.state.open.as_ref().unwrap().error, None);
}

#[test]
fn a_folder_that_is_gone_shows_the_error_with_the_host() {
    let mut on = listing();
    type_in(&mut on, "/gone");

    send(&mut on, OpenMessage::Open);
    on.settle();

    let told = on.state.error.as_deref();
    assert_eq!(told, Some("/gone is not a directory on host"));
}

#[test]
fn escape_closes() {
    let mut on = listing();
    let cancel = click(&on, "open-folder-cancel");
    assert_eq!(cancel, [Message::Open(OpenMessage::Close)]);
    assert!(!on.state.app.hosts().is_empty());

    let _task = app_update(&mut on.state, Message::Key(BareKey::N));
    assert!(on.state.open.is_some(), "the tree below takes no keys");
    // The focused field takes Escape first, which closes the sheet all the same.
    let _task = app_update(&mut on.state, Message::FieldEscape);

    assert!(on.state.open.is_none());
    send(&mut on, OpenMessage::Open);
    assert!(on.state.app.tree().opening.is_empty());
}
