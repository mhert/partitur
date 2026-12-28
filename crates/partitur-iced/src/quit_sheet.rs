//! The question before Partitur quits while agents work on a host.
//!
//! The end of the program ends the connection to every host, and with it the agents there. So
//! closing the window asks first while a session on a connected host is in a turn or works in the
//! background, whether the toolbar's button closes it or the system does. The sheet lies over
//! everything, also over another sheet, and says for each host how many sessions quitting would
//! stop, as of now.
//!
//! `Quit` and Enter end the program. `Cancel`, Escape and a click beside the sheet close the sheet
//! and change nothing. While it is open no other key reaches the window, and a text field gives up
//! the focus when it opens, so Enter is not taken there. Closing the window again changes nothing
//! either, unless nothing on a host runs any more.
//!
//! Without such a session closing the window ends the program at once, as it always does with no
//! host in the configuration.

use iced::widget::Widget as _;
use iced::widget::{Column, button, column, container, operation, row, text};
use iced::{Alignment, Element, Padding, Task};
use partitur_core::HostId;

use crate::app::{BareKey, Message, State};
use crate::confirm_sheet::{box_line_height, meaning_box};
use crate::sheet::{self, GAP, PADDING, TITLE_SIZE, WIDTH, sheet_style};
use crate::{badge, style, theme};

/// The id of the button that ends the program.
const QUIT: &str = "quit-confirm";

/// The id of the button that closes the sheet.
const CANCEL: &str = "quit-cancel";

/// An answer to the sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuitMessage {
    /// The user quits.
    Quit,
    /// The user goes on.
    Cancel,
}

/// What closing the window does: the program ends, or the sheet opens while a session on a host
/// runs.
pub(crate) fn close(state: &mut State) -> Task<Message> {
    if state.app.running_on_hosts().is_empty() {
        return iced::exit();
    }
    if state.quitting {
        return Task::none();
    }
    state.quitting = true;
    // Focusing what takes no focus takes it from the field that has it.
    operation::focus(QUIT)
}

/// Applies the user's answer `message`.
pub(crate) fn update(state: &mut State, message: QuitMessage) -> Task<Message> {
    state.quitting = false;
    match message {
        QuitMessage::Quit => iced::exit(),
        QuitMessage::Cancel => Task::none(),
    }
}

/// What the bare `key` does while the sheet is open: Enter quits, Escape closes the sheet, and
/// every other key does nothing.
pub(crate) fn press(state: &mut State, key: BareKey) -> Task<Message> {
    match key {
        BareKey::Enter => update(state, QuitMessage::Quit),
        BareKey::Escape => update(state, QuitMessage::Cancel),
        _ => Task::none(),
    }
}

/// `page` with the sheet over it, which tells that `running` sessions, by host, would be stopped.
pub(crate) fn view<'a>(
    page: Element<'a, Message>,
    running: &[(HostId, usize)],
) -> Element<'a, Message> {
    let line = |words: String| {
        text(words)
            .size(theme::SMALL)
            .line_height(box_line_height())
            .style(style::muted)
            .boxed()
    };
    let lines: Vec<Element<'a, Message>> = if running.is_empty() {
        vec![line("No session on a host is running any more.".to_owned())]
    } else {
        running
            .iter()
            .map(|(host, count)| line(still_running(host, *count)))
            .collect()
    };
    let content = column![
        text("Quit Partitur?")
            .size(TITLE_SIZE)
            .font(theme::UI_SEMIBOLD),
        meaning_box(Column::from_vec(lines).spacing(4).boxed()),
        actions(),
    ]
    .spacing(GAP);
    let card = container(content)
        .width(WIDTH)
        .padding(PADDING)
        .style(sheet_style)
        .boxed();
    let cancel = Message::Quit(QuitMessage::Cancel);
    sheet::modal(page, card, Alignment::Center, Padding::ZERO, cancel)
}

/// What quitting does to the `count` sessions that run on `host`.
fn still_running(host: &HostId, count: usize) -> String {
    if count == 1 {
        format!("1 session on {host} is still running. Quitting ends its agent.")
    } else {
        format!("{count} sessions on {host} are still running. Quitting ends their agents.")
    }
}

/// The two buttons, each with its key.
fn actions<'a>() -> Element<'a, Message> {
    let label = |words, key| row![words, key].spacing(8).align_y(Alignment::Center);
    let quit = button(label(
        text("Quit").font(theme::UI_SEMIBOLD).boxed(),
        badge::key_cap_on_primary("Enter"),
    ))
    .padding([6, 14])
    .style(style::danger_primary_button)
    .on_press(Message::Quit(QuitMessage::Quit));
    let cancel = button(label(text("Cancel").boxed(), badge::key_cap("Esc")))
        .padding([6, 14])
        .style(style::outlined_button)
        .on_press(Message::Quit(QuitMessage::Cancel));
    row![container(quit).id(QUIT), container(cancel).id(CANCEL)]
        .spacing(10)
        .align_y(Alignment::Center)
        .boxed()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use futures::StreamExt as _;
    use iced::widget::Id;
    use iced_test::runtime;
    use partitur_core::Folder;
    use partitur_core::testing::host;

    use super::*;
    use crate::app::{Tab, update, view};
    use crate::chrome::{Platform, WindowAction, chrome};
    use crate::test_support::{OnHost, end_turn, plain, session_on_host, simulator};

    const ONE: &str = "1 session on host is still running. Quitting ends its agent.";

    /// Whether `task` ends the program.
    fn ends(task: Task<Message>) -> bool {
        let Some(mut actions) = runtime::task::into_stream(task) else {
            return false;
        };
        std::iter::from_fn(|| futures::executor::block_on(actions.next()))
            .any(|action| matches!(action, runtime::Action::Exit))
    }

    fn close() -> Message {
        Message::Window(WindowAction::Close)
    }

    fn shows(state: &State, text: &str) -> bool {
        simulator(view(state)).find(text.to_owned()).is_ok()
    }

    /// What a click on the element `id` sends.
    fn click(state: &State, id: &str) -> Vec<Message> {
        let mut ui = simulator(view(state));
        ui.click(Id::from(id.to_owned())).unwrap();
        ui.into_messages().collect()
    }

    /// A window whose session on `host` is in a turn.
    fn running() -> OnHost {
        let (mut on, _) = session_on_host(Folder::MainCheckout);
        on.state.app.submit_prompt("Go on").unwrap();
        on.settle();
        on
    }

    #[test]
    fn closing_asks_while_a_remote_session_runs() {
        let mut on = running();
        // On macOS the system draws the window's buttons.
        on.state.chrome = chrome(Platform::Other);
        assert_eq!(click(&on.state, "window-close"), [close()]);
        assert!(!shows(&on.state, "Quit Partitur?"));

        let task = update(&mut on.state, close());

        assert_eq!(task.units(), 1, "the prompt box loses the focus");
        assert!(shows(&on.state, "Quit Partitur?"));
        assert!(shows(&on.state, ONE));

        // Asking again changes nothing.
        assert_eq!(update(&mut on.state, close()).units(), 0);
        assert!(shows(&on.state, ONE));
    }

    #[test]
    fn each_host_has_a_line_of_its_own() {
        let page = || iced::widget::space().boxed();
        let mut ui = simulator(super::view(page(), &[(host("nas"), 1), (host("host"), 3)]));

        ui.find("1 session on nas is still running. Quitting ends its agent.")
            .unwrap();
        ui.find("3 sessions on host are still running. Quitting ends their agents.")
            .unwrap();
    }

    #[test]
    fn quit_ends_the_program() {
        let mut on = running();
        let _task = update(&mut on.state, close());

        let quit = Message::Quit(QuitMessage::Quit);
        assert_eq!(click(&on.state, QUIT), std::slice::from_ref(&quit));
        assert!(ends(update(&mut on.state, quit)));

        let _task = update(&mut on.state, close());
        assert!(ends(update(&mut on.state, Message::Key(BareKey::Enter))));
    }

    #[test]
    fn cancel_and_escape_do_not() {
        let mut on = running();
        let cancel = Message::Quit(QuitMessage::Cancel);
        let calls = on.backend.calls();
        for answer in [
            cancel.clone(),
            Message::Key(BareKey::Escape),
            Message::FieldEscape,
        ] {
            let _task = update(&mut on.state, close());
            assert_eq!(click(&on.state, CANCEL), std::slice::from_ref(&cancel));
            assert!(!ends(update(&mut on.state, answer)));
            assert!(!shows(&on.state, "Quit Partitur?"));
        }
        // Escape stopped no turn.
        assert_eq!(on.backend.calls(), calls);
    }

    #[test]
    fn no_other_key_and_no_shortcut_reaches_the_window_meanwhile() {
        let mut on = running();
        let _task = update(&mut on.state, close());

        for message in [
            Message::Key(BareKey::Tab),
            Message::SelectTab(Tab::Projects),
            Message::Jump(crate::jump::JumpMessage::Open),
        ] {
            let _task = update(&mut on.state, message);
            assert_eq!(on.state.tab, Tab::Session);
            assert!(on.state.jump.is_none());
            assert!(shows(&on.state, ONE));
        }
    }

    #[test]
    fn closing_without_remote_sessions_ends_at_once() {
        // A session of this computer in a turn is not asked about.
        assert!(ends(update(&mut plain().state, close())));

        let (mut on, session) = session_on_host(Folder::MainCheckout);
        assert!(ends(update(&mut on.state, close())));

        // Nor is one whose turn ended while the sheet was open.
        on.state.app.submit_prompt("Go on").unwrap();
        on.settle();
        assert!(!ends(update(&mut on.state, close())));
        end_turn(&mut on.state, &session);
        assert!(shows(
            &on.state,
            "No session on a host is running any more."
        ));
        assert!(ends(update(&mut on.state, close())));
    }
}
