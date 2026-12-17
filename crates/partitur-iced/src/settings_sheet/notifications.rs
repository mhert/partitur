//! The Notifications section of the settings dialog: which events raise a desktop notice.
//!
//! A grid with one row per kind of event and two columns, *Sessions* for the events of a
//! session and *Children* for the same events of a child of an orchestrator; a proposal has
//! no child cell. Every box is checked while the file has no `notify`. A click toggles the
//! event and writes the list at once; the boxes are disabled while the core does not let
//! `notify` be edited.

use iced::widget::Widget as _;
use std::rc::Rc;

use iced::widget::{Id, Space, checkbox, column, container, row, text};
use iced::{Alignment, Element, Length};
use partitur_core::{EditTarget, NotifyEvent, SettingsDialog};

use super::SettingsMessage;
use crate::app::Message;
use crate::branch_controls::{CHECKBOX_SIZE, CHECKBOX_SPACING};
use crate::{style, theme};

/// The width of the label column.
const LABEL_WIDTH: f32 = 170.0;

/// The width of a checkbox column.
const COLUMN_WIDTH: f32 = 90.0;

/// The rows of the grid: the label, the event of a session and the event of a child, if the
/// row has one.
const ROWS: [(&str, NotifyEvent, Option<NotifyEvent>); 8] = [
    (
        "Permission request",
        NotifyEvent::Permission,
        Some(NotifyEvent::ChildPermission),
    ),
    (
        "Question",
        NotifyEvent::Question,
        Some(NotifyEvent::ChildQuestion),
    ),
    (
        "Workflow gate",
        NotifyEvent::Gate,
        Some(NotifyEvent::ChildGate),
    ),
    ("Proposal", NotifyEvent::Proposal, None),
    (
        "Turn started",
        NotifyEvent::Running,
        Some(NotifyEvent::ChildRunning),
    ),
    ("Idle", NotifyEvent::Idle, Some(NotifyEvent::ChildIdle)),
    (
        "Failed",
        NotifyEvent::Failed,
        Some(NotifyEvent::ChildFailed),
    ),
    (
        "Interrupted",
        NotifyEvent::Interrupted,
        Some(NotifyEvent::ChildInterrupted),
    ),
];

/// The id of the checkbox of `event`.
pub(super) fn box_id(event: NotifyEvent) -> Id {
    Id::from(format!("notify-{}", event.name()))
}

/// The section: a help line and the grid.
pub(super) fn view(dialog: &SettingsDialog) -> Element<'_, Message> {
    let editable = dialog.editable(EditTarget::Setting("notify"));
    column![
        text("Notify me when")
            .size(theme::SMALL)
            .font(theme::UI_SEMIBOLD),
        text("Unchecked events raise no desktop notice; with every box unchecked there are none.")
            .size(theme::SMALL)
            .style(style::muted)
            .width(Length::Fill),
        grid(
            &dialog.notified(),
            editable.then_some(|event| Message::Settings(SettingsMessage::Notify(event))),
        ),
    ]
    .spacing(8)
    .boxed()
}

/// The grid of the events, with the boxes of `events` checked; a click on a box sends
/// `on_toggle` with its event, and every box is disabled without it.
pub(super) fn grid<'a>(
    events: &[NotifyEvent],
    on_toggle: Option<impl Fn(NotifyEvent) -> Message + 'a>,
) -> Element<'a, Message> {
    // Every box sends through the one closure.
    let on_toggle = on_toggle.map(Rc::new);
    let cell = |event: NotifyEvent| -> Element<'a, Message> {
        let toggle = checkbox(events.contains(&event))
            .on_toggle_maybe(on_toggle.clone().map(|on_toggle| move |_| on_toggle(event)))
            .size(CHECKBOX_SIZE)
            .spacing(CHECKBOX_SPACING);
        // The id sits on the box alone, so a click on it lands on the box.
        container(container(toggle).id(box_id(event)))
            .width(COLUMN_WIDTH)
            .boxed()
    };
    let head = |label: &'static str| {
        text(label)
            .size(theme::SMALL)
            .style(style::muted)
            .width(COLUMN_WIDTH)
    };
    let mut grid = column![row![
        Space::new().width(LABEL_WIDTH),
        head("Sessions"),
        head("Children")
    ]]
    .spacing(6);
    for (label, session, child) in ROWS {
        grid = grid.push(
            row![
                text(label).size(theme::SMALL).width(LABEL_WIDTH),
                cell(session),
                child.map_or_else(|| Space::new().width(COLUMN_WIDTH).boxed(), cell),
            ]
            .align_y(Alignment::Center)
            .boxed(),
        );
    }
    grid.boxed()
}

#[cfg(test)]
pub(super) mod tests {
    #![allow(clippy::unwrap_used)]

    use crate::test_support::simulator;
    use partitur_core::ConfigEdit;

    use super::*;
    use crate::app::view as app_view;
    use crate::settings_sheet::tests::{Opened, opened_with, valid};
    use crate::settings_sheet::{Page, Section};

    /// A dialog on the Notifications section, over a file that applies and sets `notify`.
    fn on_notifications(notify: Option<Vec<String>>) -> Opened {
        let mut snapshot = valid(1);
        snapshot.values.notify = notify;
        let mut open = opened_with(Ok(snapshot));
        open.send(SettingsMessage::Page(Page::App(Section::Notifications)));
        open
    }

    /// Whether the view draws the box of `event` checked.
    fn drawn_checked(open: &Opened, event: NotifyEvent) -> bool {
        drawn_checked_in(simulator(app_view(&open.plain.state)), event)
    }

    /// Whether `ui` draws the box of `event` checked: its centre carries the check mark,
    /// unlike the plain fill near its corner, which an unchecked box lacks.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub(in crate::settings_sheet) fn drawn_checked_in(
        mut ui: iced_test::Simulator<'_, Message>,
        event: NotifyEvent,
    ) -> bool {
        let bounds = ui.find(box_id(event)).unwrap().bounds();
        let snapshot = ui.snapshot(&iced::Theme::Dark).unwrap();
        let directory = tempfile::tempdir().unwrap();
        assert!(
            snapshot
                .matches_image(directory.path().join("view"))
                .unwrap()
        );
        let file = std::fs::read_dir(directory.path())
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let image = image::open(file).unwrap().to_rgba8();
        // The snapshot is taken at twice the logical size.
        let pixel = |x: f32, y: f32| *image.get_pixel((x * 2.0) as u32, (y * 2.0) as u32);
        let middle = bounds.center();
        pixel(middle.x, middle.y) != pixel(bounds.x + 3.0, bounds.y + 3.0)
    }

    fn click(open: &Opened, event: NotifyEvent) -> Vec<Message> {
        let mut ui = simulator(app_view(&open.plain.state));
        ui.click(box_id(event)).unwrap();
        ui.into_messages().collect()
    }

    #[test]
    fn every_box_is_checked_without_notify() {
        let mut open = on_notifications(None);
        assert_eq!(open.dialog().notified(), NotifyEvent::ALL);
        let mut ui = simulator(app_view(&open.plain.state));
        for label in ["Permission request", "Workflow gate", "Turn started"] {
            assert!(ui.find(label).is_ok(), "{label}");
        }
        assert!(ui.find("Sessions").is_ok() && ui.find("Children").is_ok());
        drop(ui);
        for event in NotifyEvent::ALL {
            assert!(drawn_checked(&open, event), "{event:?}");
        }
        // A click unchecks one box and writes every other event.
        open.send(SettingsMessage::Notify(NotifyEvent::Idle));
        let writes = open.writes();
        let [ConfigEdit::Notify(Some(names))] = writes.as_slice() else {
            unreachable!("a list was written: {writes:?}");
        };
        assert_eq!(names.len(), NotifyEvent::ALL.len() - 1);
        assert!(!names.contains(&"idle".to_owned()));
    }

    #[test]
    fn proposal_has_no_child_box() {
        let open = on_notifications(None);
        let mut ui = simulator(app_view(&open.plain.state));
        assert!(ui.find(box_id(NotifyEvent::Proposal)).is_ok());
        for event in NotifyEvent::ALL {
            let present = ui.find(box_id(event)).is_ok();
            assert_eq!(present, event.name() != "child_proposal", "{event:?}");
        }
        assert_eq!(
            ROWS.iter().filter(|(_, _, child)| child.is_none()).count(),
            1
        );
    }

    #[test]
    fn a_click_toggles_the_event() {
        let open = on_notifications(Some(vec!["idle".into()]));
        for (event, checked) in [
            (NotifyEvent::Idle, true),
            (NotifyEvent::Running, false),
            (NotifyEvent::ChildIdle, false),
        ] {
            assert_eq!(drawn_checked(&open, event), checked, "{event:?}");
        }
        assert_eq!(
            click(&open, NotifyEvent::Idle),
            [Message::Settings(SettingsMessage::Notify(
                NotifyEvent::Idle
            ))]
        );
        assert_eq!(
            click(&open, NotifyEvent::ChildIdle),
            [Message::Settings(SettingsMessage::Notify(
                NotifyEvent::ChildIdle
            ))]
        );

        let mut open = open;
        open.send(SettingsMessage::Notify(NotifyEvent::Running));
        assert_eq!(
            open.writes(),
            [ConfigEdit::Notify(Some(vec![
                "running".into(),
                "idle".into()
            ]))]
        );
    }

    #[test]
    fn the_boxes_are_disabled_while_the_file_cannot_be_used() {
        let mut open = opened_with(Err(partitur_core::ConfigFileError::Io("denied".into())));
        open.send(SettingsMessage::Page(Page::App(Section::Notifications)));
        assert_eq!(click(&open, NotifyEvent::Idle), []);
    }

    #[test]
    fn toggling_a_box_settles_a_pending_text_edit() {
        let mut open = on_notifications(None);
        open.send(SettingsMessage::Edit(
            partitur_core::SettingField::WorktreePath,
            "../t/{branch}".into(),
        ));
        open.send(SettingsMessage::Notify(NotifyEvent::Idle));
        assert_eq!(
            open.writes().first(),
            Some(&ConfigEdit::WorktreePath(Some("../t/{branch}".into())))
        );
        // The toggle waits behind the text write, which the file has not answered yet.
        assert_eq!(open.writes().len(), 1);
    }
}
