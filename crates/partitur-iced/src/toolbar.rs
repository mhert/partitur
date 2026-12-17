//! The toolbar, which is the window's title bar: the button that opens the settings and the
//! wordmark on the left, on the right the
//! button that opens the search panel, with the keys that do the same, and the tabs centered
//! between the two.
//!
//! While a newer release is known, its pill (see [`crate::updates`]) shows right of the tabs,
//! at the right end of the room between them and the search button. The tabs sit between two
//! slots of equal width, so they stay exactly where they are with and without the pill. The
//! pill lives only in its slot: it reads `<version> is available` where the slot has room for
//! that, shows the version alone in a narrower one, and is cut at the slot's edges where even
//! that does not fit. The search button and the window's buttons keep their place.
//!
//! Partitur draws the window's frame itself: the window's minimize, maximize and close
//! buttons follow the search button in the right corner, and dragging the bar anywhere outside
//! its buttons moves the window, a double click maximizes or restores it and a right click
//! opens the system's window menu. The move starts with the mouse's first move after the
//! press, so the presses of a double click never start one. On macOS the bar keeps room at its
//! left for the traffic lights and the window has no buttons of its own.

use iced::widget::Widget as _;
use iced::widget::svg;
use iced::widget::{Id, Space, button, column, container, mouse_area, opaque, row, text};
use iced::{Alignment, Color, Element, Length, Padding, Theme};

use crate::app::{Message, Tab};
use crate::chrome::{Chrome, WindowAction};
use crate::icon::{self, Icon};
use crate::jump::JumpMessage;
use crate::settings_sheet::SettingsMessage;
use crate::{badge, style, theme, updates};

/// The toolbar's height in logical pixels.
const HEIGHT: f32 = 44.0;

/// The width of the wordmark's slot, not counting the room kept free left of it, and without
/// the window's buttons also the width of the search button's slot.
const SIDE: f32 = 180.0;

/// The width of one of the window's buttons.
const CONTROL: f32 = 40.0;

/// The space between the bar's edges and its content, except at the right when the window's
/// buttons sit in its corner.
const GUTTER: f32 = 16.0;

/// The side of the button that opens the settings.
const GEAR: f32 = 28.0;

/// The thickness of the line under the active tab.
const UNDERLINE: f32 = 2.0;

/// The close button's surface while hovered or pressed, one saturated red in both themes
/// that keeps its white icon readable on light and dark alike.
const CLOSE_HOVER: Color = Color::from_rgb8(0xc4, 0x2b, 0x1c);

/// The application's name as the toolbar shows it.
const WORDMARK: &str = "Partitur";

/// The tabs in the order the toolbar shows them, which is the order `Tab` cycles through.
pub(crate) const TABS: [Tab; 5] = [
    Tab::Projects,
    Tab::Session,
    Tab::Spec,
    Tab::Env,
    Tab::Review,
];

/// The toolbar with `active` marked as the selected tab, over the line that parts it from
/// the tab's content. A tab can be picked only when `enabled` lets it through; otherwise it
/// is drawn dim and does nothing. While a `modal` sheet or panel is open no tab can be
/// picked and the search button does nothing, but the window's buttons and the bar still work.
/// `chrome` decides whether the bar draws the window's buttons, whether pressing it moves the
/// window and how much room it keeps free at its left; `maximized` turns the maximize button
/// into the one that restores the window. While the bar is `pressed` it reports the mouse's
/// moves over it, the first of which starts moving the window, and the button's release.
/// With the `update` version the bar also shows the pill that announces that release.
pub(crate) fn toolbar<'a>(
    active: Tab,
    enabled: impl Fn(Tab) -> bool,
    modal: bool,
    chrome: Chrome,
    maximized: bool,
    pressed: bool,
    update: Option<String>,
) -> Element<'a, Message> {
    let wordmark = text(WORDMARK)
        .size(theme::HEADING)
        .font(theme::UI_SEMIBOLD)
        .style(style::ink(|tokens| tokens.muted_strong));
    let tabs = row(TABS
        .into_iter()
        .map(|tab| tab_button(tab, tab == active, !modal && enabled(tab))))
    .spacing(4)
    .height(Length::Fill);
    // The tabs sit between two slots of equal width, so they stay where they are whether or not
    // the pill shows; the pill lives in the right slot only, right-aligned, and is cut at that
    // slot's edges where it is too wide.
    let pill_slot: Element<'a, Message> = match update {
        Some(version) => updates::pill_slot(version),
        None => Space::new().width(Length::FillPortion(1)).boxed(),
    };
    let middle = row![Space::new().width(Length::FillPortion(1)), tabs, pill_slot]
        .height(Length::Fill)
        .align_y(Alignment::Center);
    // Without the window's buttons the search button's slot is as wide as the wordmark's,
    // which keeps the tabs centered in the window.
    let right: Element<'a, Message> = if chrome.controls {
        row![jump_button(!modal), Space::new().width(8)]
            .extend(controls(maximized))
            .align_y(Alignment::Center)
            .boxed()
    } else {
        container(jump_button(!modal)).align_right(SIDE).boxed()
    };
    let bar = container(
        row![
            container(
                row![gear_button(!modal), wordmark]
                    .spacing(4)
                    .align_y(Alignment::Center)
            )
            .width(SIDE + chrome.leading_inset)
            .padding(Padding::ZERO.left(chrome.leading_inset)),
            container(middle).width(Length::Fill),
            right,
        ]
        .height(Length::Fill)
        .align_y(Alignment::Center),
    )
    .height(HEIGHT)
    .padding(Padding {
        left: GUTTER,
        right: if chrome.controls { 0.0 } else { GUTTER },
        ..Padding::ZERO
    })
    .style(style::fill(|tokens| tokens.panel));
    let bar: Element<'a, Message> = if chrome.drags {
        let area = mouse_area(bar)
            .on_press(Message::BarPressed)
            .on_double_click(Message::Window(WindowAction::ToggleMaximize))
            .on_right_press(Message::Window(WindowAction::Menu));
        // Only a pressed bar reports moves and the release: every message rebuilds the
        // window's view.
        if pressed {
            area.on_move(|_| Message::BarMoved)
                .on_exit(Message::BarMoved)
                .on_release(Message::BarReleased)
                .boxed()
        } else {
            area.boxed()
        }
    } else {
        bar.boxed()
    };

    column![bar, style::hairline(|tokens| tokens.border)].boxed()
}

/// The window's minimize, maximize and close buttons, the maximize button showing the icon
/// that restores the window while it is `maximized`.
fn controls<'a>(maximized: bool) -> [Element<'a, Message>; 3] {
    [
        control(
            "window-minimize",
            Icon::Minimize,
            WindowAction::Minimize,
            false,
        ),
        control(
            "window-maximize",
            maximize_icon(maximized),
            WindowAction::ToggleMaximize,
            false,
        ),
        control("window-close", Icon::Close, WindowAction::Close, true),
    ]
}

/// The maximize button's icon: the one that restores the window while it is `maximized`,
/// else the one that maximizes it.
fn maximize_icon(maximized: bool) -> Icon {
    if maximized {
        Icon::Restore
    } else {
        Icon::Maximize
    }
}

/// One window button named `id`, showing `icon` and asking `action` when pressed. While
/// hovered or pressed it takes the selection's surface, or [`CLOSE_HOVER`] with a white icon
/// when it is the `close` button.
///
/// The icon fills the whole button, so the mouse is over the icon exactly when it is over the
/// button, and the icon's own hover status picks its colour in step with the button's.
fn control<'a>(
    id: &'static str,
    icon: Icon,
    action: WindowAction,
    close: bool,
) -> Element<'a, Message> {
    let icon = icon::centered(icon, move |theme, status| {
        let tokens = theme::tokens(theme);
        match (status, close) {
            (svg::Status::Hovered, true) => Color::WHITE,
            (svg::Status::Hovered, false) => tokens.text,
            (svg::Status::Idle, _) => tokens.muted,
        }
    });
    let control = button(icon)
        .width(CONTROL)
        .height(HEIGHT)
        .padding(0)
        .style(move |theme, status| control_style(theme, status, close))
        .on_press(Message::Window(action));
    container(control).id(Id::new(id)).boxed()
}

/// A window button: no surface while idle, the selection's surface while hovered or pressed,
/// or [`CLOSE_HOVER`] for the `close` button.
fn control_style(theme: &Theme, status: button::Status, close: bool) -> button::Style {
    let tokens = theme::tokens(theme);
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    let surface = if close { CLOSE_HOVER } else { tokens.selection };
    button::Style {
        background: hovered.then(|| surface.into()),
        ..button::Style::default()
    }
}

/// The button that opens the search panel: what it does in words, then the keys that do the
/// same. Unless it is `enabled` it does nothing, and pressing it does not move the window
/// either.
fn jump_button<'a>(enabled: bool) -> Element<'a, Message> {
    opaque(
        button(
            row![
                text("Search sessions").size(theme::SMALL),
                badge::key_cap(badge::command_shortcut("F"))
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .padding([4, 8])
        .style(style::link_button)
        .on_press_maybe(enabled.then_some(Message::Jump(JumpMessage::Open))),
    )
    .boxed()
}

/// The button that opens the settings dialog, a gear left of the wordmark. Unless it is
/// `enabled` it does nothing, and pressing it does not move the window either.
fn gear_button<'a>(enabled: bool) -> Element<'a, Message> {
    let gear = icon::centered(Icon::Gear, |theme, status| {
        let tokens = theme::tokens(theme);
        match status {
            svg::Status::Hovered => tokens.text,
            svg::Status::Idle => tokens.muted,
        }
    });
    let button = button(gear)
        .width(GEAR)
        .height(GEAR)
        .padding(0)
        .style(|theme, status| control_style(theme, status, false))
        .on_press_maybe(enabled.then_some(Message::Settings(SettingsMessage::Open)));
    opaque(container(button).id(Id::new("settings-gear"))).boxed()
}

/// The label a tab's button shows.
fn label(tab: Tab) -> &'static str {
    match tab {
        Tab::Projects => "Projects",
        Tab::Session => "Session",
        Tab::Spec => "Spec",
        Tab::Env => "Env",
        Tab::Review => "Review",
    }
}

/// One tab's button: its label over an underline that only the active tab colors. A tab
/// that is not `enabled` cannot be pressed, and pressing it does not move the window either.
fn tab_button<'a>(tab: Tab, active: bool, enabled: bool) -> Element<'a, Message> {
    let font = if active {
        theme::UI_SEMIBOLD
    } else {
        theme::UI
    };
    let underline = container(Space::new())
        .width(Length::Fill)
        .height(UNDERLINE)
        .style(move |theme: &Theme| container::Style {
            background: active.then(|| theme::tokens(theme).text.into()),
            ..container::Style::default()
        });
    // An explicit `Shrink` keeps the label's width: the underline only fills what the
    // button takes instead of stretching the button across the bar.
    let content = column![
        container(text(label(tab)).font(font))
            .padding([0, 14])
            .center_y(Length::Fill),
        underline
    ]
    .width(Length::Shrink)
    .height(Length::Fill);

    // A disabled button lets a press through to the bar under it; `opaque` keeps it.
    opaque(
        button(content)
            .padding(0)
            .height(Length::Fill)
            .style(move |theme, status| tab_style(theme, status, active))
            .on_press_maybe(enabled.then_some(Message::SelectTab(tab))),
    )
    .boxed()
}

/// A tab button: plain text, in the text colour when active or hovered, dim while disabled
/// and muted otherwise.
fn tab_style(theme: &Theme, status: button::Status, active: bool) -> button::Style {
    let tokens = theme::tokens(theme);
    button::Style {
        text_color: if status == button::Status::Disabled {
            tokens.dim
        } else if active || status == button::Status::Hovered {
            tokens.text
        } else {
            tokens.muted
        },
        ..button::Style::default()
    }
}

#[cfg(test)]
mod tests {
    use iced::theme::Mode;
    use iced::widget::button;

    use super::{CLOSE_HOVER, control_style, maximize_icon};
    use crate::icon::Icon;
    use crate::theme;

    #[test]
    fn the_maximize_button_restores_a_maximized_window() {
        assert_eq!(maximize_icon(false), Icon::Maximize);
        assert_eq!(maximize_icon(true), Icon::Restore);
    }

    #[test]
    fn the_close_button_turns_the_same_red_in_both_themes() {
        for mode in [Mode::Light, Mode::Dark] {
            let theme = theme::theme(mode);
            for status in [button::Status::Hovered, button::Status::Pressed] {
                assert_eq!(
                    control_style(&theme, status, true).background,
                    Some(CLOSE_HOVER.into()),
                    "{mode:?} {status:?}"
                );
            }
            assert_eq!(
                control_style(&theme, button::Status::Active, true).background,
                None
            );
        }
    }
}
