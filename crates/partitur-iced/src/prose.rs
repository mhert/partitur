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
use std::sync::Arc;

use iced::advanced::text::{Highlighter, highlighter};
use iced::font;
use iced::widget::Widget as _;
use iced::widget::{
    Column, button, checkbox, container, hover, markdown, rule, scrollable, table, text,
};
use iced::{Border, Code, Color, Element, Length, Padding, Pixels, Theme};

use crate::app::Message;
use crate::theme::Tokens;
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
    ink: Ink,
    copied: Option<&'c str>,
    links: PhantomData<Links>,
}

impl<Links> Prose<'_, Links> {
    /// The viewer in the colours of `ink`, with nothing copied.
    pub(crate) fn new(ink: Ink) -> Self {
        Self::copying(ink, None)
    }
}

impl<'c, Links> Prose<'c, Links> {
    /// The viewer in the colours of `ink`, with `copied` as what was copied last.
    pub(crate) fn copying(ink: Ink, copied: Option<&'c str>) -> Self {
        Self {
            ink,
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
        .boxed()
}

impl<'a, 'c: 'a, Links: LinkTarget> markdown::Viewer<'a, Message> for Prose<'c, Links> {
    fn theme(&self) -> &Theme {
        theme::themed(self.ink.0)
    }

    fn highlighter(&self) -> &dyn Highlighter<Code, Theme> {
        &code_style
    }

    fn on_link_click(uri: markdown::Uri) -> Message {
        Links::message(uri)
    }

    fn paragraph(
        &self,
        settings: markdown::Settings,
        text: &markdown::Text,
    ) -> impl iced::widget::Widget<Message> + 'a {
        selectable::rich(self.ink.spans(text, settings))
            .size(settings.text_size)
            .line_height(LINE)
            .on_link_click(Self::on_link_click)
    }

    fn heading(
        &self,
        settings: markdown::Settings,
        level: &'a markdown::HeadingLevel,
        text: &'a markdown::Text,
    ) -> impl iced::widget::Widget<Message> + 'a {
        let size = match level {
            markdown::HeadingLevel::H1 => settings.h1_size,
            markdown::HeadingLevel::H2 => settings.h2_size,
            markdown::HeadingLevel::H3 => settings.h3_size,
            markdown::HeadingLevel::H4 => settings.h4_size,
            markdown::HeadingLevel::H5 => settings.h5_size,
            markdown::HeadingLevel::H6 => settings.h6_size,
        };
        selectable::rich(self.ink.spans(text, settings))
            .size(size)
            .on_link_click(Self::on_link_click)
    }

    fn code_block(
        &self,
        settings: markdown::Settings,
        _language: Option<&'a str>,
        code: &'a str,
        lines: &'a [markdown::Text],
    ) -> impl iced::widget::Widget<Message> + 'a {
        let lines = lines.iter().map(|line| {
            selectable::rich(self.ink.spans(line, settings))
                .font(settings.code_block_font)
                .size(settings.code_block_size)
                .on_link_click(Self::on_link_click)
                .boxed()
        });
        let size = settings.code_block_size.0;
        let bar = size / 2.0;
        // Like iced, long lines scroll sideways instead of wrapping.
        let lines = scrollable(container(Column::with_children(lines)).padding(size))
            .smooth_scroll(false)
            .direction(scrollable::Direction::Horizontal(
                scrollable::Scrollbar::default()
                    .width(bar)
                    .scroller_width(bar),
            ));
        let block = container(lines)
            .width(Length::Fill)
            .padding(size / 4.0)
            .class(<Theme as markdown::Catalog>::code_block());
        let code = copied_code(code);
        match Links::copy() {
            Some(copy) => hover(
                block,
                container(copy_button(code, copy, self.copied == Some(code)))
                    .padding(size / 2.0)
                    .align_right(Length::Fill),
            )
            .boxed(),
            None => block.boxed(),
        }
    }
}

/// How code of the kind `code` is drawn in Markdown under `theme`: in its colour from
/// [`theme::syntax`], a comment in italics.
fn code_style(code: Code, theme: &Theme) -> highlighter::Style {
    Ink(theme::tokens(theme)).code_style(code)
}

/// The colours Markdown is drawn in, those of a token set: links in the colour of tools,
/// inline code on a soft chip in the text colour, code in the colours of [`theme::syntax`].
///
/// iced takes these colours from a theme's Markdown catalog, whose colours for iced's own
/// themes are not the design's. So the spans of a text are made with this catalog instead;
/// every other style it hands on to the iced theme of the same tokens.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Ink(pub(crate) &'static Tokens);

impl Ink {
    /// The colours of `tokens`, which is the light or the dark token set.
    pub(crate) fn of(tokens: &Tokens) -> Self {
        Self(if *tokens == theme::LIGHT {
            &theme::LIGHT
        } else {
            &theme::DARK
        })
    }

    /// The spans of `text` under `settings`, in these colours. iced keeps them with the text
    /// until the settings or the token set change.
    pub(crate) fn spans(
        self,
        text: &markdown::Text,
        settings: markdown::Settings,
    ) -> Arc<[text::Span<'static, markdown::Uri>]> {
        text.spans(settings, &self, &Self::code_style_of)
    }

    /// The iced theme of the same tokens, which draws everything but the spans.
    fn theme(self) -> &'static Theme {
        theme::themed(self.0)
    }

    /// How code of the kind `code` is drawn: in its colour, a comment in italics.
    fn code_style(self, code: Code) -> highlighter::Style {
        highlighter::Style {
            color: theme::syntax(code, self.0),
            style: (code == Code::Comment).then_some(font::Style::Italic),
        }
    }

    /// [`Ink::code_style`] in the shape of a highlighter.
    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "iced's highlighter is a function of the theme by reference"
    )]
    fn code_style_of(code: Code, ink: &Self) -> highlighter::Style {
        ink.code_style(code)
    }
}

impl markdown::Catalog for Ink {
    fn id(&self) -> &str {
        if *self.0 == theme::LIGHT {
            "partitur-light"
        } else {
            "partitur-dark"
        }
    }

    fn link_color(&self) -> Color {
        self.0.tools_mcp
    }

    fn code(&self) -> markdown::InlineCode {
        markdown::InlineCode {
            padding: Padding::from([0, 5]),
            highlight: markdown::Highlight {
                background: self.0.border_soft.into(),
                border: Border::default().rounded(3),
            },
            color: self.0.text,
        }
    }

    fn code_block<'a>() -> container::StyleFn<'a, Self> {
        Box::new(|ink: &Self| {
            <Theme as container::Catalog>::style(
                ink.theme(),
                &<Theme as markdown::Catalog>::code_block(),
            )
        })
    }

    fn quote<'a>() -> container::StyleFn<'a, Self> {
        Box::new(|ink: &Self| {
            <Theme as container::Catalog>::style(
                ink.theme(),
                &<Theme as markdown::Catalog>::quote(),
            )
        })
    }

    fn highlighter(&self) -> &dyn Highlighter<Code, Self> {
        &Self::code_style_of
    }
}

impl container::Catalog for Ink {
    type Class<'a> = container::StyleFn<'a, Self>;

    fn default<'a>() -> Self::Class<'a> {
        Box::new(|ink: &Self| ink.theme().style(&<Theme as container::Catalog>::default()))
    }

    fn style(&self, class: &Self::Class<'_>) -> container::Style {
        class(self)
    }
}

impl scrollable::Catalog for Ink {
    type Class<'a> = ();

    fn default<'a>() -> Self::Class<'a> {}

    fn style(&self, (): &Self::Class<'_>, status: scrollable::Status) -> scrollable::Style {
        scrollable::Catalog::style(
            self.theme(),
            &<Theme as scrollable::Catalog>::default(),
            status,
        )
    }
}

impl text::Catalog for Ink {
    type Class<'a> = ();

    fn default<'a>() -> Self::Class<'a> {}

    fn style(&self, (): &Self::Class<'_>) -> text::Style {
        text::Catalog::style(self.theme(), &<Theme as text::Catalog>::default())
    }

    fn selection(&self) -> Color {
        text::Catalog::selection(self.theme())
    }
}

impl rule::Catalog for Ink {
    type Class<'a> = ();

    fn default<'a>() -> Self::Class<'a> {}

    fn style(&self, (): &Self::Class<'_>) -> rule::Style {
        rule::Catalog::style(self.theme(), &<Theme as rule::Catalog>::default())
    }
}

impl checkbox::Catalog for Ink {
    type Class<'a> = ();

    fn default<'a>() -> Self::Class<'a> {}

    fn style(&self, (): &Self::Class<'_>, status: checkbox::Status) -> checkbox::Style {
        checkbox::Catalog::style(
            self.theme(),
            &<Theme as checkbox::Catalog>::default(),
            status,
        )
    }

    fn selection(&self) -> Color {
        checkbox::Catalog::selection(self.theme())
    }
}

impl table::Catalog for Ink {
    type Class<'a> = ();

    fn default<'a>() -> Self::Class<'a> {}

    fn style(&self, (): &Self::Class<'_>) -> table::Style {
        table::Catalog::style(self.theme(), &<Theme as table::Catalog>::default())
    }
}
