//! The row of something the agent showed the user: a drawing, a page or a picture.
//!
//! An event row labelled `shown` that names what was shown, `Drawing` (an SVG), `Page` (an HTML
//! page) or `Image`, a picture with the path of its file, relative to the session's folder when
//! it lies in it. The whole row is one button that shows it in the viewer again, which `Open` at
//! its right end says. A picture whose session has no attachment folder has no copy to show, so
//! its row says nothing of opening and does nothing. A call that failed to show its drawing has
//! no such row; it stays among the tool calls.

use std::path::Path;

use iced::widget::Widget as _;
use iced::widget::{button, row, space, text};
use iced::{Alignment, Element, Length};
use partitur_core::{DrawingKind, Entry, ToShow};

use super::entries::{LINE, PART_GAP, label, relative};
use crate::app::Message;
use crate::ellipsis::keep_end;
use crate::{style, theme, viewer};

/// The most characters of a picture's path its row shows; a longer one loses its beginning.
const FILE_BUDGET: usize = 60;

/// The row of `entry` in the transcript of a session that works in `cwd` and keeps its
/// pictures in the folder `attachments`; `None` for an entry that showed the user nothing.
pub(super) fn shown_row<'a>(
    entry: &Entry,
    attachments: Option<&Path>,
    cwd: &Path,
) -> Option<Element<'a, Message>> {
    let (what, file, shown) = if let Entry::ShownImage(picture) = entry {
        let file = keep_end(&relative(&picture.path, cwd), FILE_BUDGET);
        let shown = attachments.and_then(|folder| entry.to_show(folder));
        ("Image", Some(file), shown)
    } else {
        let drawing = entry.shown_drawing()?;
        let what = match drawing.kind {
            DrawingKind::Svg => "Drawing",
            DrawingKind::Html => "Page",
        };
        (what, None, Some(ToShow::Drawing(drawing.clone())))
    };
    let file = file.map(|file| {
        text(file)
            .font(theme::MONO)
            .size(theme::SMALL)
            .line_height(LINE)
            .style(style::muted)
    });
    let open = shown
        .is_some()
        .then(|| text("Open").line_height(LINE).style(style::muted));
    let line = row![label("shown"), text(what).line_height(LINE)]
        .push(file.boxed())
        .push(space::horizontal().boxed())
        .push(open.boxed())
        .spacing(PART_GAP)
        .align_y(Alignment::Center);
    let row = button(line.boxed())
        .padding([8, 12])
        .width(Length::Fill)
        .style(style::event_row_button)
        .on_press_maybe(shown.map(|shown| Message::Show(viewer::shown_for(&shown))));
    Some(row.boxed())
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use partitur_core::{Drawing, KeptImage, ToolCallId, ToolKind, ToolStatus};

    use super::*;
    use crate::test_support::simulator;
    use crate::viewer::Shown;

    /// A completed call that shows a drawing of `kind`.
    fn call(kind: DrawingKind, markup: &str) -> Entry {
        Entry::ToolCall {
            id: ToolCallId::new("t-1"),
            title: format!("mcp__partitur__{}", kind.tool()),
            kind: ToolKind::Other,
            status: ToolStatus::Completed,
            content: Vec::new(),
            locations: Vec::new(),
            raw_input: None,
            call_result: None,
            widget: None,
            drawing: Some(Drawing {
                kind,
                markup: markup.into(),
            }),
        }
    }

    /// The picture at `path`, kept as `1-shot.png`.
    fn picture(path: &str) -> Entry {
        Entry::ShownImage(KeptImage {
            path: path.into(),
            copy: "1-shot.png".into(),
        })
    }

    fn row_of(entry: &Entry, attachments: Option<&str>) -> Element<'static, Message> {
        shown_row(entry, attachments.map(Path::new), Path::new("/work")).unwrap()
    }

    /// Checks that a click on `label` of the row of `entry` opens `shown`, and nothing else.
    fn opens(entry: &Entry, label: &str, shown: Shown) {
        let mut ui = simulator(row_of(entry, Some("/a")));
        ui.click(label).unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();
        assert_eq!(messages, [Message::Show(shown)], "{label}");
    }

    #[test]
    fn a_drawing_row_opens_the_drawing() {
        let entry = call(DrawingKind::Svg, "<svg/>");

        for label in ["shown", "Drawing", "Open"] {
            opens(&entry, label, Shown::Svg("<svg/>".into()));
        }
    }

    #[test]
    fn a_page_row_opens_the_page() {
        let entry = call(DrawingKind::Html, "<p>hi</p>");

        opens(&entry, "Page", Shown::Html("<p>hi</p>".into()));
    }

    #[test]
    fn a_drawing_needs_no_attachment_folder() {
        let entry = call(DrawingKind::Svg, "<svg/>");

        simulator(row_of(&entry, None)).find("Open").unwrap();
    }

    #[test]
    fn an_image_row_names_its_file() {
        opens(
            &picture("/work/out/shot.png"),
            "out/shot.png",
            Shown::Image("/a/1-shot.png".into()),
        );
        opens(
            &picture("/tmp/shot.png"),
            "/tmp/shot.png",
            Shown::Image("/a/1-shot.png".into()),
        );
        simulator(row_of(&picture("/tmp/shot.png"), Some("/a")))
            .find("Image")
            .unwrap();
    }

    #[test]
    fn a_long_path_keeps_its_end() {
        let path = format!("/work/{}/shot.png", "d".repeat(FILE_BUDGET));
        let kept = keep_end(
            &format!("{}/shot.png", "d".repeat(FILE_BUDGET)),
            FILE_BUDGET,
        );

        assert!(kept.ends_with("/shot.png"));
        simulator(row_of(&picture(&path), None))
            .find(kept.as_str())
            .unwrap();
    }

    #[test]
    fn an_image_without_a_folder_cannot_be_opened() {
        let entry = picture("/work/shot.png");

        let mut ui = simulator(row_of(&entry, None));
        assert!(ui.find("Open").is_err());
        ui.click("Image").unwrap();
        assert_eq!(ui.into_messages().count(), 0);
    }

    #[test]
    fn an_entry_that_showed_nothing_has_no_row() {
        let row = shown_row(
            &Entry::Agent("hi".into()),
            Some(Path::new("/a")),
            Path::new("/"),
        );

        assert!(row.is_none());
    }
}
