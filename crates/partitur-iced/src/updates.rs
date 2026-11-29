//! The window's side of the check for a newer release, and the toolbar's pill that shows it.
//!
//! What the update checker reports is applied to the core, which decides whether the release
//! counts as newer. A failed check is only logged: it never shows in the error bar, since a
//! missing network is nothing the user can act on. The pill names the release in the
//! toolbar, and its label opens the release's page through the configured link opener
//! without dismissing it; its cross dismisses that version for good. A click on the desktop
//! notification does the same as the label and also raises the window.

use iced::widget::{Id, button, container, opaque, row, text};
use iced::window;
use iced::{Alignment, Element, Task};
use partitur_core::UpdatesEvent;

use crate::app::{Message, State};
use crate::icon::{Icon, icon};
use crate::{badge, link, style, theme};

/// Applies a [`Message::Updates`], [`Message::OpenUpdate`] or [`Message::DismissUpdate`]; any
/// other message does nothing here.
pub(crate) fn update(state: &mut State, message: Message) -> Task<Message> {
    match message {
        Message::Updates(event) => {
            if let UpdatesEvent::Failed(error) = &event {
                tracing::warn!(%error, "the update check failed");
            }
            state.app.apply_updates_event(event);
            Task::none()
        }
        Message::OpenUpdate => open(state),
        Message::DismissUpdate => {
            state.app.dismiss_update();
            Task::none()
        }
        _ => Task::none(),
    }
}

/// Opens the page of the release the pill names, if there still is one. The pill stays.
pub(crate) fn open(state: &State) -> Task<Message> {
    state
        .app
        .update_link()
        .map_or_else(Task::none, |(opener, url)| {
            link::open(opener, url, state.process_env.clone())
        })
}

/// What a click on the update's desktop notification does: opens the release page and raises
/// the window.
pub(crate) fn clicked(state: &State) -> Task<Message> {
    Task::batch([open(state), window::latest().and_then(window::gain_focus)])
}

/// The pill that announces a newer release as `label`: the label, which opens the release's
/// page, and a cross that dismisses it.
pub(crate) fn pill<'a>(label: String) -> Element<'a, Message> {
    let open = button(
        text(label)
            .size(theme::SMALL)
            .wrapping(iced::widget::text::Wrapping::None),
    )
    .padding([2, 6])
    .style(style::link_button)
    .on_press(Message::OpenUpdate);
    let dismiss = button(icon(Icon::Close, |tokens| tokens.muted))
        .padding([2, 4])
        .style(style::link_button)
        .on_press(Message::DismissUpdate);
    container(
        row![
            opaque(container(open).id(Id::new("update-open"))),
            opaque(container(dismiss).id(Id::new("update-dismiss"))),
        ]
        .align_y(Alignment::Center),
    )
    .style(badge::surface)
    .clip(true)
    .into()
}
