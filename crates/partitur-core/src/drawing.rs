//! A drawing an agent shows the user: one SVG document or one HTML page, handed over by the
//! `show_svg` and `show_html` tools. The markup travels as shared text, so the transcript, the
//! viewer and the page engine hold one copy. A drawing is at most [`MAX_DRAWING_BYTES`] bytes
//! and not blank. A transcript's tool call carries its drawing when it is a call of one of the
//! two tools with readable, non-blank input ([`Drawing::from_call`]). The texts the tools answer
//! with are defined here, so the tool server, the core and the viewer say the same, and so is
//! the content security policy a page is shown under ([`PAGE_POLICY`]).
//!
//! An agent also shows picture files, with `show_image`. Such a file is a [`KeptImage`]: where
//! it was, and the copy of it in the session's attachment folder that is shown. [`ToShow`] is
//! either of the two, as the viewer is handed it, and a [`ShownMark`] names one, so a session can
//! keep which of them the user has not seen without keeping the thing itself.

use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::orchestrator::TOOL_SERVER;

/// The most markup, in bytes, one drawing may hold: 2 MB.
pub const MAX_DRAWING_BYTES: usize = 2 * 1024 * 1024;

/// The answer to a call whose drawing the user now sees.
pub const SHOWN: &str = "shown to the user";

/// The answer to a call from a session the user is not looking at: the drawing stays in the
/// session's transcript.
pub const KEPT: &str = "kept in the session; the user sees it when they open the session";

/// The error answer to a call whose markup is blank.
pub const EMPTY: &str = "the drawing is empty";

/// The error answer to a call whose markup is over [`MAX_DRAWING_BYTES`].
pub const TOO_LARGE: &str = "the drawing is larger than 2 MB";

/// The `Content-Security-Policy` an agent's HTML page is shown under: inline scripts and
/// styles, `data:` pictures, fonts and media, and nothing from the network. It is a widget's
/// default policy with `data:` fonts added, so that a page that must work again when reopened
/// later can carry its own fonts.
pub const PAGE_POLICY: &str = "default-src 'none'; script-src 'self' 'unsafe-inline'; \
    style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self' data:; \
    media-src 'self' data:; connect-src 'none';";

/// What kind of document a [`Drawing`] holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DrawingKind {
    /// One complete SVG document.
    Svg,
    /// One complete, self-contained HTML document.
    Html,
}

impl DrawingKind {
    /// The name of the tool that shows a drawing of this kind.
    #[must_use]
    pub fn tool(self) -> &'static str {
        match self {
            Self::Svg => "show_svg",
            Self::Html => "show_html",
        }
    }

    /// The name of the tool's argument that holds the markup.
    #[must_use]
    pub fn argument(self) -> &'static str {
        match self {
            Self::Svg => "svg",
            Self::Html => "html",
        }
    }
}

/// A document an agent asks to show the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Drawing {
    /// Whether the markup is SVG or HTML.
    pub kind: DrawingKind,
    /// The document as the agent wrote it.
    pub markup: Arc<str>,
}

/// A picture file an agent showed, of which the session keeps a copy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptImage {
    /// The file the agent showed, as an absolute path. It may have changed or be gone since.
    pub path: PathBuf,
    /// The file name of its copy in the session's attachment folder.
    pub copy: PathBuf,
}

/// Something an agent showed, ready for the viewer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToShow {
    /// An SVG document or an HTML page.
    Drawing(Drawing),
    /// The picture file at this path, the copy the session keeps.
    Image(PathBuf),
}

/// Names a [`ToShow`]: equal for the same document or the same kept copy, so what the transcript
/// holds can be told to be what a tool call showed. A document is named by its kind and a
/// fingerprint of its markup, a picture by the file name of its copy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShownMark(String);

impl ToShow {
    /// The mark that names this, the same in every run and version of Partitur.
    #[must_use]
    pub fn mark(&self) -> ShownMark {
        ShownMark(match self {
            Self::Drawing(drawing) => format!(
                "{}:{:016x}",
                drawing.kind.argument(),
                fingerprint(&drawing.markup)
            ),
            Self::Image(copy) => format!(
                "image:{}",
                copy.file_name().unwrap_or_default().to_string_lossy()
            ),
        })
    }
}

/// The 64-bit FNV-1a hash of `text`. It is written out here because it is stored, and the
/// standard library's hashes may change from one release to the next.
fn fingerprint(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

impl Drawing {
    /// The drawing a tool call carries: `title` must name the `show_svg` or `show_html` tool of
    /// Partitur's server, and `raw_input` must be a JSON object whose markup argument is a
    /// non-blank string. Anything else is no drawing.
    #[must_use]
    pub fn from_call(title: &str, raw_input: Option<&str>) -> Option<Self> {
        let kind = [DrawingKind::Svg, DrawingKind::Html]
            .into_iter()
            .find(|kind| title == format!("mcp__{TOOL_SERVER}__{}", kind.tool()))?;
        let input: serde_json::Value = serde_json::from_str(raw_input?).ok()?;
        let markup = input.get(kind.argument())?.as_str()?;
        (!markup.trim().is_empty()).then(|| Self {
            kind,
            markup: markup.into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_show_svg_call_carries_its_drawing() {
        assert_eq!(
            Drawing::from_call("mcp__partitur__show_svg", Some(r#"{"svg":"<svg/>"}"#)),
            Some(Drawing {
                kind: DrawingKind::Svg,
                markup: "<svg/>".into()
            })
        );
        assert_eq!(
            Drawing::from_call("mcp__partitur__show_html", Some(r#"{"html":"<p>hi</p>"}"#)),
            Some(Drawing {
                kind: DrawingKind::Html,
                markup: "<p>hi</p>".into()
            })
        );
    }

    #[test]
    fn a_drawing_call_without_readable_input_has_no_drawing() {
        for input in [
            None,
            Some("not json"),
            Some(r#"{"html":"<p/>"}"#),
            Some(r#"{"svg":""}"#),
            Some(r#"{"svg":"  \n"}"#),
            Some(r#"{"svg":3}"#),
        ] {
            assert_eq!(Drawing::from_call("mcp__partitur__show_svg", input), None);
        }
        assert_eq!(
            Drawing::from_call("mcp__other__show_svg", Some(r#"{"svg":"<svg/>"}"#)),
            None
        );
        assert_eq!(
            Drawing::from_call("show_svg", Some(r#"{"svg":"<svg/>"}"#)),
            None
        );
    }

    #[test]
    fn a_mark_names_a_document_by_kind_and_content_and_a_picture_by_its_copy() {
        let named = |mark: &str| ShownMark(mark.to_owned());
        let drawing = |kind, markup: &str| {
            ToShow::Drawing(Drawing {
                kind,
                markup: markup.into(),
            })
        };

        // The published FNV-1a values of "a" and "foobar".
        assert_eq!(
            drawing(DrawingKind::Svg, "a").mark(),
            named("svg:af63dc4c8601ec8c")
        );
        assert_eq!(
            drawing(DrawingKind::Html, "foobar").mark(),
            named("html:85944171f73967e8")
        );
        assert_eq!(
            ToShow::Image("/data/attachments/1-shot.png".into()).mark(),
            named("image:1-shot.png")
        );
    }

    #[test]
    fn each_kind_names_its_tool_and_argument() {
        assert_eq!(DrawingKind::Svg.tool(), "show_svg");
        assert_eq!(DrawingKind::Svg.argument(), "svg");
        assert_eq!(DrawingKind::Html.tool(), "show_html");
        assert_eq!(DrawingKind::Html.argument(), "html");
    }

    #[test]
    fn a_page_takes_data_fonts_and_nothing_from_the_network() {
        assert_eq!(
            PAGE_POLICY,
            "default-src 'none'; script-src 'self' 'unsafe-inline'; \
             style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self' data:; \
             media-src 'self' data:; connect-src 'none';"
        );
    }

    #[test]
    fn the_limit_is_two_megabytes() {
        assert_eq!(MAX_DRAWING_BYTES, 2_097_152);
    }
}
