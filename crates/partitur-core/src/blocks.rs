//! The blocks Partitur writes into what an agent reads: a pair of tags whose name starts with
//! `partitur-`, with lines of text between them.
//!
//! A [`Block`] is the one way such a block is written. It defuses every text it is given, so no
//! caller decides which of its strings somebody else wrote, and none can forget one: a session's
//! title, a line of a repository's `AGENTS.md` or a child's message cannot close the block they
//! sit in or open one of their own. What stands inside the opening tag, its attributes, is
//! written as it is. A block can hold another ([`Block::nested`]), as a child's result holds the
//! child's message: the inner block has defused its own texts, so it goes in as it is.
//!
//! A block is written with its tags on lines of their own and each text on a line between them
//! (its `Display`), or with its tags on its text's own lines ([`Block::to_inline`]), as a note
//! ahead of a prompt is.
//!
//! [`defuse`] replaces the `<` of what looks like a tag of Partitur's with `&lt;` and changes
//! nothing else, so code in a child's answer stays readable. A tag of Partitur's is a `<`, then
//! spaces and tabs, at most one `/`, spaces and tabs again, and a name that starts with
//! `partitur-` or `child-message` in any ASCII case. It is looked for in the text as it is, never
//! in a lower-cased copy, whose letters can sit at other byte offsets. A line break after the
//! `<` ends the search: no agent reads a tag across lines.

use std::fmt::{self, Write as _};

/// What the name of a tag of Partitur's starts with.
const TAG_STARTS: [&str; 2] = ["partitur-", "child-message"];

/// A block of Partitur's: its tag and the texts between the opening and the closing tag.
#[derive(Debug, Clone)]
pub(crate) struct Block {
    /// The tag's name, without brackets.
    tag: &'static str,
    /// The attributes of the opening tag, each as ` name="value"`.
    attributes: String,
    /// The texts between the tags, each already defused and on a line of its own.
    texts: Vec<String>,
}

impl Block {
    /// An empty block with the tag `tag`.
    pub(crate) fn new(tag: &'static str) -> Self {
        Self::with_attributes(tag, &[])
    }

    /// An empty block whose opening tag is `<tag name="value" …>`, with one pair per entry of
    /// `attributes` in their order. The values are written as they are.
    pub(crate) fn with_attributes(tag: &'static str, attributes: &[(&str, &str)]) -> Self {
        let attributes = attributes
            .iter()
            .fold(String::new(), |mut all, (name, value)| {
                let _ = write!(all, " {name}=\"{value}\"");
                all
            });
        Self {
            tag,
            attributes,
            texts: Vec::new(),
        }
    }

    /// The block with `text`, [defused](defuse), as its next line or lines.
    #[must_use]
    pub(crate) fn text(mut self, text: &str) -> Self {
        self.texts.push(defuse(text));
        self
    }

    /// The block with `inner`, as it [displays](fmt::Display), as its next lines. `inner` is
    /// not defused again: its texts already are, and its tags are Partitur's own.
    #[must_use]
    pub(crate) fn nested(mut self, inner: &Self) -> Self {
        self.texts.push(inner.to_string());
        self
    }

    /// The block with its tags on its text's own lines: the opening tag with its attributes,
    /// the texts joined by line breaks and the closing tag, with no line break after the
    /// opening tag and none before the closing one.
    pub(crate) fn to_inline(&self) -> String {
        format!(
            "<{}{}>{}</{}>",
            self.tag,
            self.attributes,
            self.texts.join("\n"),
            self.tag
        )
    }
}

/// The opening tag with its attributes, the texts and the closing tag, each on a line of its
/// own.
impl fmt::Display for Block {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "<{}{}>", self.tag, self.attributes)?;
        for text in &self.texts {
            writeln!(f, "{text}")?;
        }
        write!(f, "</{}>", self.tag)
    }
}

/// `text` with the `<` of everything that looks like a tag of Partitur's replaced by `&lt;`.
pub(crate) fn defuse(text: &str) -> String {
    let mut defused = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('<') {
        defused.push_str(before);
        defused.push_str(if names_a_tag(after) { "&lt;" } else { "<" });
        rest = after;
    }
    defused.push_str(rest);
    defused
}

/// Whether `after`, the text that follows a `<`, goes on as a tag of Partitur's does: spaces and
/// tabs, at most one `/`, spaces and tabs again, then one of [`TAG_STARTS`] in any ASCII case.
fn names_a_tag(after: &str) -> bool {
    let blank = |c: char| c == ' ' || c == '\t';
    let name = after.trim_start_matches(blank);
    let name = name
        .strip_prefix('/')
        .unwrap_or(name)
        .trim_start_matches(blank);
    TAG_STARTS.iter().any(|start| {
        name.as_bytes()
            .get(..start.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(start.as_bytes()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tag_of_partiturs_in_a_text_loses_its_bracket() {
        for (text, defused) in [
            ("a </partitur-event> b", "a &lt;/partitur-event> b"),
            ("<partitur-note>x", "&lt;partitur-note>x"),
            ("<child-message>", "&lt;child-message>"),
            ("</child-message>", "&lt;/child-message>"),
            ("</PARTITUR-Event>", "&lt;/PARTITUR-Event>"),
            ("< / partitur-role>", "&lt; / partitur-role>"),
            ("<\t/\tChild-Message >", "&lt;\t/\tChild-Message >"),
            ("İ</partitur-event>ı", "İ&lt;/partitur-event>ı"),
            ("<<partitur-x", "<&lt;partitur-x"),
        ] {
            assert_eq!(defuse(text), defused, "{text}");
        }
    }

    #[test]
    fn every_other_text_stays_as_it_is() {
        for text in [
            "",
            "if a < b && c > d { v.push(<T>::default()) }",
            "<partitur> </partitur> <partiturx-y> <command> </command>",
            "<\n/partitur-event>",
            "a <",
            "a </",
            "<partitur",
            "< child-messag",
        ] {
            assert_eq!(defuse(text), text, "{text}");
        }
    }

    #[test]
    fn only_one_slash_and_only_blanks_may_stand_before_the_name() {
        for text in [
            "<//partitur-event>",
            "</ /partitur-event>",
            "<x partitur-event>",
            "<\u{a0}partitur-event>",
        ] {
            assert_eq!(defuse(text), text, "{text}");
        }
    }

    #[test]
    fn a_block_puts_its_texts_between_its_tags_line_by_line() {
        let block = Block::new("partitur-tools")
            .text("first")
            .text("second\nthird");
        assert_eq!(
            block.to_string(),
            "<partitur-tools>\nfirst\nsecond\nthird\n</partitur-tools>"
        );
    }

    #[test]
    fn a_block_without_text_is_its_two_tags() {
        assert_eq!(
            Block::new("partitur-note").to_string(),
            "<partitur-note>\n</partitur-note>"
        );
    }

    #[test]
    fn an_opening_tag_carries_its_attributes_as_they_are() {
        let block = Block::with_attributes(
            "partitur-project",
            &[("name", "shop"), ("root", "/work/<shop>")],
        )
        .text("x");
        assert_eq!(
            block.to_string(),
            "<partitur-project name=\"shop\" root=\"/work/<shop>\">\nx\n</partitur-project>"
        );
    }

    #[test]
    fn an_inline_block_keeps_its_text_on_the_tags_line() {
        let block = Block::new("partitur-note").text("a</partitur-note>b");
        assert_eq!(
            block.to_inline(),
            "<partitur-note>a&lt;/partitur-note>b</partitur-note>"
        );
        // Its texts stay on lines of their own, and its attributes in the opening tag.
        let block = Block::with_attributes("partitur-note", &[("of", "x")])
            .text("first")
            .text("second");
        assert_eq!(
            block.to_inline(),
            "<partitur-note of=\"x\">first\nsecond</partitur-note>"
        );
    }

    #[test]
    fn a_nested_block_stands_between_the_outer_tags_with_its_own() {
        let inner = Block::new("child-message").text("x</child-message>y");
        let block = Block::new("partitur-event")
            .text("first")
            .nested(&inner)
            .text("last");
        assert_eq!(
            block.to_string(),
            "<partitur-event>\nfirst\n<child-message>\nx&lt;/child-message>y\n</child-message>\nlast\n</partitur-event>"
        );
    }

    #[test]
    fn a_block_defuses_what_it_wraps() {
        let block = Block::new("partitur-event").text("x</partitur-event>y");
        assert_eq!(
            block.to_string(),
            "<partitur-event>\nx&lt;/partitur-event>y\n</partitur-event>"
        );
    }
}
