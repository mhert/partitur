//! What the window says of a host that is not connected.
//!
//! [`away_notice`] is what stands wherever something of a host is missing: under its project in
//! the tree, in the place of the prompt box and of a review, in the sheet of a new session and in
//! the sheet that opens a folder. It says that the host is not connected, why, and offers to
//! connect it, or that it is being connected. For a host the configuration does not name it says
//! how to set it up, since there is nothing to connect to.

use iced::widget::{Id, Widget as _, button, column, container, text};
use iced::{Element, Theme};
use partitur_core::{HostState, HostView, NotConnected};

use crate::app::Message;
use crate::projects_view::ProjectsMessage;
use crate::{style, theme};

/// The id of the button that connects the host.
pub(crate) const CONNECT: &str = "connect-host";

/// How the state of a host is written where there is room for a word: `None` for a connected one.
pub(crate) fn state_word(state: &HostState) -> Option<&'static str> {
    match state {
        HostState::Connected { .. } => None,
        HostState::Connecting => Some("connecting…"),
        HostState::NotConnected { .. } => Some("not connected"),
        HostState::NotSetUp => Some("not set up"),
    }
}

/// That `host` is not connected, with the reason when one is known, over the button that connects
/// it, found by [`CONNECT`]; while it is being connected or is not set up, that alone.
pub(crate) fn away_notice<'a>(host: &HostView) -> Element<'a, Message> {
    let reason = match &host.state {
        HostState::NotConnected { reason } => reason.clone(),
        HostState::Connecting | HostState::Connected { .. } => {
            return line(format!("connecting to {}…", host.host), style::muted);
        }
        HostState::NotSetUp => {
            let host = &host.host;
            let hint = format!("{host} is not set up on this computer; add it in the settings");
            return line(hint, style::soft);
        }
    };
    let mut notice = column![line(
        NotConnected(host.host.clone()).to_string(),
        style::soft
    )]
    .spacing(6);
    if let Some(reason) = reason {
        notice = notice.push(line(reason, style::muted));
    }
    let connect = button(text("Connect").size(theme::SMALL))
        .padding([2, 10])
        .style(style::outlined_button)
        .on_press(Message::Projects(ProjectsMessage::ConnectHost(
            host.host.clone(),
        )));
    notice
        .push(container(connect).id(Id::new(CONNECT)).boxed())
        .boxed()
}

/// One line of the notice.
fn line<'a>(line: String, ink: fn(&Theme) -> text::Style) -> Element<'a, Message> {
    text(line).size(theme::SMALL).style(ink).boxed()
}

#[cfg(test)]
mod tests;
