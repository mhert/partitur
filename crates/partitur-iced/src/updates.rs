//! The window's side of the check for a newer release, and the toolbar's pill that shows it.
//!
//! What the update checker reports is applied to the core, which decides whether the release
//! counts as newer. A failed check is only logged: it never shows in the error bar, since a
//! missing network is nothing the user can act on. The pill names the release in the
//! toolbar, and its label opens the release's page through the configured link opener
//! without dismissing it, and whose tooltip reads `Partitur {version} is available` in either
//! form of the label; its cross dismisses that version for good. A click on the desktop
//! notification does the same as the label and also raises the window. The pill reads
//! `{version} is available` where its slot in the toolbar has room for that, and shows the
//! version alone in a narrow window, so the cross that dismisses it never goes first; where
//! even that does not fit it is cut at the slot.

use iced::widget::Widget as _;
use iced::widget::{Id, button, container, opaque, responsive, row, text, tooltip};
use iced::window;
use iced::{Alignment, Element, Length, Padding, Task};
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
#[expect(clippy::disallowed_methods, reason = "opens a web link")]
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

/// The room the slot leaves the pill's right edge, so it does not touch the search button.
const SLOT_GAP: f32 = 8.0;

/// An estimate of the width of one letter of the pill's label at `theme::SMALL`, rounded up so
/// the estimate errs on the side of the compact form.
const LETTER: f32 = 6.0;

/// An estimate of the width of everything in the slot but the label: the label button's
/// padding, the cross with its padding, the gap and a margin.
const FIXED: f32 = 12.0 + 20.0 + SLOT_GAP + 8.0;

/// What the pill says for `version` where there is room for it.
fn full_label(version: &str) -> String {
    format!("{version} is available")
}

/// What the pill's tooltip says of `version`, so the compact label's bare number is explained.
fn tip(version: &str) -> String {
    format!("Partitur {version} is available")
}

/// Whether a slot `width` wide has room for the full label of `version`, by an estimate that
/// switches to the compact form a little early, so the full form is never cut.
fn fits_in_full(version: &str, width: f32) -> bool {
    #[expect(
        clippy::cast_precision_loss,
        reason = "a label is a few dozen letters, far inside what an f32 counts exactly"
    )]
    let letters = full_label(version).chars().count() as f32;
    letters * LETTER + FIXED <= width
}

/// The toolbar's slot for the pill that announces the release `version`, filling the room it
/// is given: the pill sits at its right end and is cut at the slot's edges. Where the slot has
/// room for `{version} is available` that is the label, else the version alone; the cross that
/// dismisses it is always there.
pub(crate) fn pill_slot<'a>(version: String) -> Element<'a, Message> {
    responsive(move |size| {
        let label = if fits_in_full(&version, size.width) {
            full_label(&version)
        } else {
            version.clone()
        };
        container(pill(label, &version))
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(Padding::ZERO.right(SLOT_GAP))
            .align_x(Alignment::End)
            .align_y(Alignment::Center)
            .clip(true)
            .boxed()
    })
    .width(Length::FillPortion(1))
    .height(Length::Fill)
    .boxed()
}

/// The pill that announces the release `version` as `label`: the label, which opens the
/// release's page and has the tooltip [`tip`], and a cross that dismisses it.
fn pill<'a>(label: String, version: &str) -> Element<'a, Message> {
    let open = button(
        text(label)
            .size(theme::SMALL)
            .wrapping(iced::widget::text::Wrapping::None),
    )
    .padding([2, 6])
    .style(style::link_button)
    .on_press(Message::OpenUpdate);
    let open = tooltip(
        open,
        container(text(tip(version)).size(theme::SMALL))
            .padding([4, 8])
            .style(style::card),
    )
    .position(tooltip::Position::Bottom);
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
    .boxed()
}

#[cfg(test)]
mod tests {
    use super::tip;

    #[test]
    fn the_tooltip_names_the_release() {
        assert_eq!(tip("0.7.0"), "Partitur 0.7.0 is available");
    }
}
