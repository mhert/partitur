#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use partitur_core::testing::{at_host, host};
use partitur_core::{
    Folder, HostId, PartiturTool, ProposalId, ProposedChild, RepositoryId, ReviewContent, Scope,
    TranscriptRecord,
};

use super::*;
use crate::app::{BareKey, State, Tab, update, view};
use crate::confirm_sheet::ConfirmMessage;
use crate::new_session_sheet::NewSessionMessage;
use crate::session_view::SessionMessage;
use crate::test_support::{
    HEAD, OnHost, START, composer_of, deliver_tool, end_turn, feed, on_host, session_on_host,
    settle_ports, simulator,
};

const NOT_SET_UP: &str = "host is not set up on this computer; add it in the settings";
const REASON: &str = "host does not answer at host.test:7411";

fn shows(state: &State, text: &str) -> bool {
    simulator(view(state)).find(text.to_owned()).is_ok()
}

fn has(state: &State, id: &str) -> bool {
    simulator(view(state)).find(Id::from(id.to_owned())).is_ok()
}

/// What a click on the text `label` sends, but for what the transcript tells of every press.
fn click(state: &State, label: &str) -> Vec<Message> {
    let mut ui = simulator(view(state));
    ui.click(label.to_owned()).unwrap();
    ui.into_messages()
        .filter(|message| !matches!(message, Message::Session(SessionMessage::Selecting(_))))
        .collect()
}

fn send(state: &mut State, message: impl Into<Message>) {
    let _task = update(state, message.into());
}

/// That the window says that `host` is not connected, why, and offers to connect it.
fn assert_says_so(state: &State) {
    assert!(shows(state, "host is not connected"));
    assert!(shows(state, REASON));
    assert_eq!(click(state, "Connect"), [connect()]);
}

fn connect() -> Message {
    Message::Projects(ProjectsMessage::ConnectHost(the_host()))
}

fn the_host() -> HostId {
    host("host")
}

fn reconnect(on: &mut OnHost) {
    send(&mut on.state, connect());
    on.connect();
    let _task = settle_ports(&mut on.state, &on.git, &on.files);
}

#[test]
fn the_composer_gives_way_to_the_reason_and_connect() {
    let (mut on, _) = session_on_host(Folder::MainCheckout);
    send(
        &mut on.state,
        Message::Session(SessionMessage::Prompt(text_editor_paste("half a thought"))),
    );
    assert!(shows(&on.state, "Send"));
    assert!(!shows(&on.state, "Connect"));

    on.lose(REASON);

    assert_says_so(&on.state);
    for gone in ["Send", "Resume", "Backend:"] {
        assert!(!shows(&on.state, gone), "{gone}");
    }
    assert!(shows(&on.state, "Done."));

    send(&mut on.state, connect());
    assert!(shows(&on.state, "connecting to host…"));
    assert!(!shows(&on.state, "Connect"));
    assert!(!shows(&on.state, "Send"));

    on.connect();
    assert!(shows(&on.state, "Send"));
    assert!(!shows(&on.state, "host is not connected"));
    assert_eq!(
        composer_of(&on.state).prompt.text().trim(),
        "half a thought"
    );
}

fn text_editor_paste(text: &str) -> iced::widget::text_editor::Action {
    let text = std::sync::Arc::new(text.to_owned());
    iced::widget::text_editor::Action::Edit(iced::widget::text_editor::Edit::Paste(text))
}

#[test]
fn a_session_of_an_absent_host_is_searched_renamed_and_archived() {
    let (mut on, session) = session_on_host(Folder::MainCheckout);
    on.lose(REASON);

    on.state
        .app
        .rename_session(session.clone(), "Login")
        .unwrap();
    on.state.app.archive(session.clone()).unwrap();

    let project = &on.state.app.tree().projects[0];
    assert!(project.sessions.is_empty());
    assert_eq!(project.archived[0].id, session);
    assert_eq!(project.archived[0].title, "Login");
}

#[test]
fn nothing_is_approved_while_the_host_is_away() {
    let (mut on, session) = session_on_host(Folder::MainCheckout);
    let proposed = TranscriptRecord::ChildrenProposed {
        id: ProposalId::new(),
        children: vec![ProposedChild {
            suggested: partitur_core::Suggested::default(),
            repository: RepositoryId::try_from("api").unwrap(),
            prompt: "Add the page".into(),
            title: "Web page".into(),
            title_source: partitur_core::TitleSource::Given,
            base: None,
        }],
    };
    feed(&mut on.state, &session, proposed);
    let _task = settle_ports(&mut on.state, &on.git, &on.files);
    assert_eq!(click(&on.state, "Approve").len(), 1);
    assert_eq!(click(&on.state, "Reject").len(), 1);

    on.lose(REASON);

    assert_eq!(click(&on.state, "Approve"), []);
    assert_eq!(click(&on.state, "Reject"), []);
    let calls = on.backend.calls();
    send(&mut on.state, Message::Key(BareKey::Enter));
    assert_eq!(on.state.error, None);
    assert_eq!(on.backend.calls(), calls);
}

#[test]
fn a_question_is_not_answered_while_the_host_is_away() {
    let (mut on, session) = session_on_host(Folder::MainCheckout);
    let question = partitur_core::Question {
        text: "Which one?".into(),
        options: ["The first", "The other"]
            .map(|label| partitur_core::QuestionOption {
                label: label.into(),
                description: None,
            })
            .to_vec(),
    };
    on.state.app.submit_prompt("Ask me").unwrap();
    let ask = PartiturTool::AskUser(question);
    deliver_tool(&mut on.state, session.clone(), ask);
    end_turn(&mut on.state, &session);
    assert_eq!(click(&on.state, "The first").len(), 1);

    on.lose(REASON);

    assert_eq!(click(&on.state, "The first"), []);
    send(&mut on.state, Message::Key(BareKey::Digit(1)));
    assert_eq!(on.state.error, None);
    assert!(on.state.app.current_question().is_some());
}

#[test]
fn a_new_session_on_an_absent_host_says_why() {
    let (mut on, session) = session_on_host(Folder::MainCheckout);
    let project = on.state.app.tree().projects[0].id.clone();
    on.lose(REASON);
    send(&mut on.state, Message::SelectTab(Tab::Projects));
    let ask = Message::Projects(ProjectsMessage::NewSession(project, Scope::Project));

    send(&mut on.state, ask.clone());

    assert_eq!(on.state.error, None);
    assert!(shows(&on.state, "New session in partitur"));
    assert_says_so(&on.state);
    assert_eq!(click(&on.state, "Create session"), []);
    send(&mut on.state, Message::Key(BareKey::Enter));
    send(&mut on.state, Message::Key(BareKey::ArrowDown));
    assert!(shows(&on.state, "Create session"));
    assert_eq!(on.state.app.draft(), None);

    // It is the sheet of the session once the host is there.
    reconnect(&mut on);
    assert!(on.state.app.draft().is_some());
    assert!(!shows(&on.state, "Connect"));
    assert_eq!(click(&on.state, "Create session").len(), 1);
    send(
        &mut on.state,
        Message::NewSession(NewSessionMessage::Cancel),
    );
    assert!(!shows(&on.state, "Create session"));

    // Escape closes it while it waits too, and it stays closed.
    on.lose(REASON);
    send(&mut on.state, ask);
    send(&mut on.state, Message::Key(BareKey::Escape));
    assert!(!shows(&on.state, "Create session"));
    reconnect(&mut on);
    assert_eq!(on.state.app.draft(), None);
    assert_eq!(on.state.app.current_session(), Some(session));
}

/// [`session_on_host`] with a review that waits for the user, not loaded yet.
fn reviewed() -> OnHost {
    let (mut on, session) = session_on_host(Folder::MainCheckout);
    let api = at_host("host", "/home/host/partitur/api");
    on.git.set_head(&api, HEAD);
    let summary = "Fixed the login.".into();
    deliver_tool(
        &mut on.state,
        session,
        PartiturTool::RequestReview { summary },
    );
    let _task = settle_ports(&mut on.state, &on.git, &on.files);
    on.git.set_log(&api, START, HEAD, Vec::new());
    let diff = partitur_core::Diff { files: Vec::new() };
    on.git.set_diff(&api, Some(START), HEAD, diff);
    on
}

fn loaded(on: &OnHost) -> bool {
    let model = on.state.app.review_view().unwrap();
    matches!(model.content, ReviewContent::Loaded { .. })
}

#[test]
fn a_review_that_cannot_be_read_says_that_the_host_is_away() {
    let mut on = reviewed();
    on.lose(REASON);
    let asked = on.git.calls().len();

    send(&mut on.state, Message::SelectTab(Tab::Review));

    assert_says_so(&on.state);
    assert!(!shows(&on.state, "loading…"));
    assert_eq!(on.state.error, None);
    assert_eq!(on.git.calls().len(), asked);

    reconnect(&mut on);
    assert!(loaded(&on));
    assert!(!shows(&on.state, "Connect"));
}

#[test]
fn a_review_that_failed_with_the_connection_is_read_again() {
    let mut on = reviewed();
    send(&mut on.state, Message::SelectTab(Tab::Review));
    on.git.fail_next(
        partitur_core::testing::GitOp::Log,
        at_host("host", "/home/host/partitur/api"),
    );
    let _task = settle_ports(&mut on.state, &on.git, &on.files);
    assert!(!loaded(&on));
    on.lose(REASON);
    assert_says_so(&on.state);

    reconnect(&mut on);

    assert!(loaded(&on));
}

#[test]
fn a_diff_that_was_read_stays_while_the_host_is_away() {
    let mut on = reviewed();
    send(&mut on.state, Message::SelectTab(Tab::Review));
    let _task = settle_ports(&mut on.state, &on.git, &on.files);
    assert!(loaded(&on));

    on.lose(REASON);

    assert!(loaded(&on));
    assert!(!shows(&on.state, "Connect"));
    assert_eq!(click(&on.state, "Request changes"), []);
    assert_eq!(click(&on.state, "Approve"), []);
}

#[test]
fn a_session_of_an_absent_host_is_deleted_without_its_worktree() {
    let (mut on, session) = session_on_host(Folder::Worktree);
    on.lose(REASON);
    let delete = Message::Projects(ProjectsMessage::Delete(session.clone()));
    let calls = (on.git.calls(), on.backend.calls());

    send(&mut on.state, delete);

    assert!(shows(&on.state, "host is not connected"));
    assert!(!has(&on.state, "delete-worktree-0"));
    let check = ConfirmMessage::RemoveWorktree(0, true);
    send(&mut on.state, Message::Confirm(check));
    assert!(!on.state.confirm.as_ref().unwrap().cleanup[0].remove_worktree);

    send(&mut on.state, Message::Confirm(ConfirmMessage::Confirm));

    assert_eq!(on.state.error, None);
    assert_eq!(on.state.confirm, None);
    assert!(on.state.app.tree().projects[0].sessions.is_empty());
    assert_eq!((on.git.calls(), on.backend.calls()), calls);
}

#[test]
fn the_delete_sheet_offers_the_worktree_once_the_host_is_back() {
    let (mut on, session) = session_on_host(Folder::Worktree);
    on.lose(REASON);
    send(
        &mut on.state,
        Message::Projects(ProjectsMessage::Delete(session)),
    );

    reconnect(&mut on);

    assert!(has(&on.state, "delete-worktree-0"));
    let check = ConfirmMessage::RemoveWorktree(0, true);
    send(&mut on.state, Message::Confirm(check));
    assert!(on.state.confirm.as_ref().unwrap().cleanup[0].remove_worktree);

    // Lost again: what was checked is not removed.
    on.lose(REASON);
    assert!(!has(&on.state, "delete-worktree-0"));
    let git = on.git.calls();
    send(&mut on.state, Message::Confirm(ConfirmMessage::Confirm));
    assert_eq!(on.git.calls(), git);
    assert_eq!(on.state.confirm, None);
}

/// Connecting could do nothing: the window does not know where the host is.
#[test]
fn a_host_the_configuration_does_not_name_offers_no_connect() {
    let (mut on, _) = session_on_host(Folder::MainCheckout);
    let links = on.links.clone();
    on.state.app.set_hosts(Box::new(links), Vec::new());

    for tab in [Tab::Session, Tab::Projects] {
        on.state.tab = tab;
        if tab == Tab::Projects {
            for sent in click(&on.state, "· not set up") {
                send(&mut on.state, sent);
            }
        }
        assert!(shows(&on.state, NOT_SET_UP), "{tab:?}");
        assert!(!has(&on.state, CONNECT), "{tab:?}");
    }
}

#[test]
fn a_host_that_is_known_of_no_reason_is_only_not_connected() {
    let mut on = on_host();
    let state = HostState::NotConnected { reason: None };
    let notice = away_notice(&HostView {
        host: the_host(),
        state,
    });
    assert!(simulator(notice).find("host is not connected").is_ok());

    send(&mut on.state, connect());
    on.connect();
    assert_eq!(state_word(&on.state.app.hosts()[0].state), None);
}
