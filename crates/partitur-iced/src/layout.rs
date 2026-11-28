//! The layout every tab body shares (one centered frame of one width), the bar that reports errors under the toolbar, and the
//! banner that marks an archived session on the Session, Spec and Env tabs.

use iced::widget::{button, container, row, space, text};
use iced::{Alignment, Element, Length, Padding, Theme};
use partitur_core::{Archived, SessionId, day_month};

use crate::app::Message;
use crate::projects_view::ProjectsMessage;
use crate::{style, theme};

/// The widest the frame grows, in logical pixels: the one column every tab keeps its content
/// in, so its edges stay where they are when the tab changes.
pub(crate) const FRAME_WIDTH: f32 = 1040.0;

/// The space between the window's edge and the frame, left and right, while the window is
/// too narrow to centre the frame.
pub(crate) const MARGIN_X: f32 = 40.0;

/// The widest a paragraph of prose grows inside the frame, in logical pixels, so its lines
/// stay readable; whatever has a box of its own fills the frame.
pub(crate) const PROSE_WIDTH: f32 = 720.0;

/// Places `content` in the frame every tab uses: at most [`FRAME_WIDTH`] wide, centered
/// horizontally, with [`MARGIN_X`] left and right of it and `padding` above and below.
pub(crate) fn framed<'a>(
    content: impl Into<Element<'a, Message>>,
    padding: Padding,
) -> container::Container<'a, Message> {
    container(
        container(content)
            .width(Length::Fill)
            .max_width(FRAME_WIDTH),
    )
    .center_x(Length::Fill)
    .padding(padding.left(MARGIN_X).right(MARGIN_X))
}

/// Places `content` in the frame, filling the height below the toolbar.
pub fn centered(content: Element<'_, Message>) -> Element<'_, Message> {
    framed(content, Padding::ZERO).height(Length::Fill).into()
}

/// A tab body that only says `message`, for a tab with nothing to show.
pub fn empty<'a>(message: impl text::IntoFragment<'a>) -> Element<'a, Message> {
    centered(text(message).into())
}

/// A tab body that only says `message`, as [`empty`] does, in the theme's error colour: for a
/// tab whose content failed to arrive.
pub fn empty_failed<'a>(message: impl text::IntoFragment<'a>) -> Element<'a, Message> {
    centered(
        text(message)
            .style(style::ink(|tokens| tokens.failed.fg))
            .into(),
    )
}

/// The bar under the toolbar that shows `error` with a button that dismisses it.
pub fn error_bar(error: &str) -> Element<'_, Message> {
    let dismiss = button(text("dismiss").size(theme::SMALL))
        .style(style::danger_button)
        .on_press(Message::DismissError);
    container(
        row![text(error).width(Length::Fill), dismiss]
            .spacing(12)
            .align_y(Alignment::Center),
    )
    .padding([4, 24])
    .width(Length::Fill)
    .style(|theme: &Theme| {
        let tint = theme::tokens(theme).failed;
        container::Style {
            background: Some(tint.bg.into()),
            text_color: Some(tint.fg),
            ..container::Style::default()
        }
    })
    .into()
}

/// The banner across the window under the breadcrumb of the archived `session`: when it was
/// archived on the left, the `Restore` button (found by `banner-restore`) on the right.
pub fn archived_banner<'a>(session: &SessionId, archived: Archived) -> Element<'a, Message> {
    let restore = button(text("Restore").size(theme::SMALL))
        .padding([2, 10])
        .style(style::outlined_button)
        .on_press(Message::Projects(ProjectsMessage::Restore(session.clone())));
    container(
        row![
            text(format!("Archived {}", day_month(archived.at))).size(theme::SMALL),
            space::horizontal(),
            container(restore).id("banner-restore"),
        ]
        .align_y(Alignment::Center),
    )
    .padding([6, 24])
    .width(Length::Fill)
    .style(|theme: &Theme| {
        let tokens = theme::tokens(theme);
        container::Style {
            background: Some(tokens.archive.into()),
            text_color: Some(tokens.text),
            ..container::Style::default()
        }
    })
    .into()
}
