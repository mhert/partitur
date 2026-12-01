//! Markdown as the tabs draw prose: like iced draws it, except that its text is selectable
//! and a paragraph's lines are as high as those of all other prose. Where a click on a link
//! goes is up to the place that shows the Markdown: an agent's answer on the Session tab or
//! a document on the Spec tab names its own [`LinkTarget`].
//!
//! The target also says whether a code block can be copied. Where it can, as in an agent's
//! answer, a `Copy` button shows at the block's top right while the pointer is over the block,
//! and copies its code without the fences and without the line break that ends it; it reads
//! `Copied` while that code is what was copied last. The Spec tab's documents offer no copy.

use std::marker::PhantomData;

use iced::widget::{Column, button, container, hover, markdown, scrollable, text};
use iced::{Element, Length, Padding, Pixels, Theme};

use crate::app::Message;
use crate::{selectable, style, theme};

/// What a copy button reads.
pub(crate) const COPY: &str = "Copy";

/// What a copy button reads while what it copies is what was copied last.
pub(crate) const COPIED: &str = "Copied";

/// The height of a line of prose, in logical pixels.
const LINE: Pixels = Pixels(theme::LINE_HEIGHT);

/// Where a click on a link in Markdown drawn by [`Prose`] goes.
pub(crate) trait LinkTarget: 'static {
    /// The message a click on the link to `uri` sends.
    fn message(uri: markdown::Uri) -> Message;

    /// What makes the message that copies a text, `None` where nothing can be copied. A
    /// button builds the message only when it is clicked, so drawing copies no text.
    fn copy() -> Option<fn(String) -> Message> {
        None
    }
}

/// Draws Markdown the way iced does, except that its text is selectable and a paragraph's
/// lines are as high as those of all other prose. A click on a link sends the message of
/// `Links`, and a code block has a copy button where `Links` copies; the button of the code
/// that is `copied` reads [`COPIED`].
pub(crate) struct Prose<'c, Links> {
    copied: Option<&'c str>,
    links: PhantomData<Links>,
}

impl<Links> Prose<'_, Links> {
    /// The viewer, with nothing copied.
    pub(crate) fn new() -> Self {
        Self::copying(None)
    }
}

impl<'c, Links> Prose<'c, Links> {
    /// The viewer, with `copied` as what was copied last.
    pub(crate) fn copying(copied: Option<&'c str>) -> Self {
        Self {
            copied,
            links: PhantomData,
        }
    }
}

/// `code` as a code block's copy button copies it: without the one line break that ends a
/// fenced block.
pub(crate) fn copied_code(code: &str) -> &str {
    code.strip_suffix('\n').unwrap_or(code)
}

/// A small copy button that sends what `copy` makes of `source` when it is clicked, reading
/// [`COPIED`] when `copied` and [`COPY`] otherwise. The text is copied into the message only
/// on the click, not each time the button is drawn.
pub(crate) fn copy_button(
    source: &str,
    copy: fn(String) -> Message,
    copied: bool,
) -> Element<'_, Message> {
    button(text(if copied { COPIED } else { COPY }).size(theme::SMALL))
        .padding([2, 8])
        .style(style::floating_button)
        .on_press_with(move || copy(source.to_owned()))
        .into()
}

impl<'a, 'c: 'a, Links: LinkTarget> markdown::Viewer<'a, Message> for Prose<'c, Links> {
    fn on_link_click(uri: markdown::Uri) -> Message {
        Links::message(uri)
    }

    fn paragraph(
        &self,
        settings: markdown::Settings,
        text: &markdown::Text,
    ) -> Element<'a, Message> {
        selectable::rich(text.spans(settings.style))
            .size(settings.text_size)
            .line_height(LINE)
            .on_link_click(Self::on_link_click)
            .into()
    }

    fn heading(
        &self,
        settings: markdown::Settings,
        level: &'a markdown::HeadingLevel,
        text: &'a markdown::Text,
        index: usize,
    ) -> Element<'a, Message> {
        let size = match level {
            markdown::HeadingLevel::H1 => settings.h1_size,
            markdown::HeadingLevel::H2 => settings.h2_size,
            markdown::HeadingLevel::H3 => settings.h3_size,
            markdown::HeadingLevel::H4 => settings.h4_size,
            markdown::HeadingLevel::H5 => settings.h5_size,
            markdown::HeadingLevel::H6 => settings.h6_size,
        };
        // Like iced, a heading after other blocks keeps half a line's distance to them.
        let top = if index > 0 {
            settings.text_size.0 / 2.0
        } else {
            0.0
        };
        container(
            selectable::rich(text.spans(settings.style))
                .size(size)
                .on_link_click(Self::on_link_click),
        )
        .padding(Padding::ZERO.top(top))
        .into()
    }

    fn code_block(
        &self,
        settings: markdown::Settings,
        _language: Option<&'a str>,
        code: &'a str,
        lines: &'a [markdown::Text],
    ) -> Element<'a, Message> {
        let lines = lines.iter().map(|line| {
            selectable::rich(line.spans(settings.style))
                .font(settings.style.code_block_font)
                .size(settings.code_size)
                .on_link_click(Self::on_link_click)
                .into()
        });
        let bar = settings.code_size.0 / 2.0;
        // Like iced, long lines scroll sideways instead of wrapping.
        let lines =
            scrollable(container(Column::with_children(lines)).padding(settings.code_size.0))
                .direction(scrollable::Direction::Horizontal(
                    scrollable::Scrollbar::default()
                        .width(bar)
                        .scroller_width(bar),
                ));
        let block = container(lines)
            .width(Length::Fill)
            .padding(settings.code_size.0 / 4.0)
            .class(<Theme as markdown::Catalog>::code_block());
        let code = copied_code(code);
        match Links::copy() {
            Some(copy) => hover(
                block,
                container(copy_button(code, copy, self.copied == Some(code)))
                    .padding(settings.code_size.0 / 2.0)
                    .align_right(Length::Fill),
            ),
            None => block.into(),
        }
    }
}
