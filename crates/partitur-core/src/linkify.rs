//! Turning bare URLs and existing paths in an agent's Markdown answer into links.
//!
//! [`linkify`] is a text pass run before the Markdown parser. It walks the answer line by
//! line, keeps fenced and indented code blocks and link reference definitions as they are,
//! and within a prose line leaves existing links, images, `<…>` autolinks and HTML tags
//! alone. What remains is split into code spans and whitespace-separated words: a bare
//! `http://` or `https://` URL becomes an autolink, and a path that exists becomes a link
//! whose label is the original text, so a code span keeps its code look.

use std::path::Path;

use crate::link_target::{LinkTarget, classify};
use crate::machine_path::MachinePath;

/// The characters stripped from the front of a word before it is read as a URL or path.
const LEADING_PUNCTUATION: [char; 4] = ['(', '[', '"', '\''];

/// The emphasis markers stripped from the end of a word, and from its front when its end
/// had one, so `**src/a.rs**` is read as `src/a.rs` but `__init__.py` stays as it is.
const EMPHASIS: [char; 3] = ['*', '_', '~'];

/// The characters stripped from the end of a word; a `)` is stripped too while it has no
/// matching `(` in the word.
const TRAILING_PUNCTUATION: [char; 11] = ['.', ',', ';', ':', '!', '?', '"', '\'', '*', '_', '~'];

/// `text` with its bare URLs and existing paths turned into Markdown links.
///
/// A bare `http://` or `https://` URL becomes `<url>`, without surrounding emphasis
/// markers, trailing sentence punctuation or an unmatched `)`. A path, either a word in prose that contains `/` or `\` or ends in a
/// file extension, or a code span that holds nothing but one path, becomes
/// `[label](<target>)`: the label is the text as written (a code span keeps its backticks)
/// and the target the path as written, `:line` included. Only targets that [`classify`]
/// reads as files are considered, with `home` replacing a leading `~`.
///
/// `exists` is asked about the path without its line, `~` expanded and a relative path left
/// relative; only `Some(true)` makes a link, so a path that does not exist or is not known
/// yet stays text. Code blocks, link reference definitions, existing links and images, `<…>`
/// autolinks and HTML tags are never touched.
///
/// While `complete` is false, the result stops before a word, code span or unclosed backtick
/// run that reaches the very end of `text`, since more of it may still come: what is
/// returned for a growing text only ever grows, so a streaming answer's Markdown can be fed
/// the difference instead of being parsed afresh when a link completes.
#[must_use]
pub fn linkify(
    text: &str,
    complete: bool,
    home: Option<&MachinePath>,
    exists: &mut dyn FnMut(&Path) -> Option<bool>,
) -> String {
    let mut linker = Linker {
        end: text.len(),
        complete,
        home,
        exists,
        out: String::with_capacity(text.len()),
    };
    let mut blocks = Blocks::new();
    let mut offset = 0;
    for raw in text.split_inclusive('\n') {
        let line = raw.strip_suffix('\n').unwrap_or(raw);
        let line = line.strip_suffix('\r').unwrap_or(line);
        if blocks.is_prose(line) {
            linker.line(line, offset);
            linker
                .out
                .push_str(raw.get(line.len()..).unwrap_or_default());
        } else {
            linker.out.push_str(raw);
        }
        offset += raw.len();
    }
    linker.out
}

/// The block structure seen so far, enough to tell code blocks from prose.
struct Blocks {
    /// The fenced code block the scan is inside.
    fence: Option<Fence>,
    /// Whether the previous line was blank, the end of a code block or the start of the
    /// text, after which an indented line starts an indented code block.
    code_may_start: bool,
    /// Whether the nearest earlier non-blank line indented by less than four columns is a
    /// list item, so an indented line continues the item instead of being code.
    in_list: bool,
}

/// An open fenced code block.
struct Fence {
    /// The fence character, `` ` `` or `~`.
    mark: char,
    /// How many fence characters opened it; a closing fence has at least as many.
    len: usize,
    /// The columns the opening fence was indented by, within its blockquote and counting
    /// the list marker it followed.
    indent: usize,
    /// How many blockquote markers the opening fence was inside; a line with fewer ends
    /// the blockquote and the fence with it.
    quotes: usize,
}

impl Blocks {
    /// The state at the start of a text.
    fn new() -> Self {
        Self {
            fence: None,
            code_may_start: true,
            in_list: false,
        }
    }

    /// Whether `line` is prose to link, updating the state with it.
    ///
    /// Fence lines and lines inside a fence, indented code lines and link reference
    /// definitions are not prose. A line indented by four columns or more is code only
    /// after a blank line or other code, and not within a list item. Blockquote markers
    /// are looked past, and a fence may follow a list marker on the line that opens it.
    fn is_prose(&mut self, line: &str) -> bool {
        let limit = self.fence.as_ref().map_or(usize::MAX, |fence| fence.quotes);
        let (quotes, inner) = strip_quotes(line, limit);
        let indent = indent_width(inner);
        let body = inner.trim_start();
        if let Some(fence) = &self.fence {
            if quotes == fence.quotes {
                if indent < fence.indent + 4 && fence.closes(body) {
                    self.fence = None;
                    self.code_may_start = true;
                }
                return false;
            }
            self.fence = None;
            self.code_may_start = true;
        }
        if body.is_empty() {
            self.code_may_start = true;
            return true;
        }
        if indent >= 4 && self.code_may_start && !self.in_list {
            return false;
        }
        self.code_may_start = false;
        if indent < 4 {
            self.in_list = is_list_item(body);
        }
        let (fence_body, fence_indent) = list_content(body).map_or((body, indent), |rest| {
            (rest, indent + body.len() - rest.len())
        });
        if let Some(fence) = Fence::open(fence_body, fence_indent, quotes) {
            self.fence = Some(fence);
            return false;
        }
        !is_definition(body)
    }
}

impl Fence {
    /// The fence `body` opens: three or more backticks or tildes, where a backtick fence's
    /// info string holds no backtick.
    fn open(body: &str, indent: usize, quotes: usize) -> Option<Self> {
        let mark = body.chars().next().filter(|c| matches!(c, '`' | '~'))?;
        let rest = body.trim_start_matches(mark);
        let len = body.len() - rest.len();
        (len >= 3 && !(mark == '`' && rest.contains('`'))).then_some(Self {
            mark,
            len,
            indent,
            quotes,
        })
    }

    /// Whether `body` closes this fence: as many fence characters or more, then only
    /// whitespace.
    fn closes(&self, body: &str) -> bool {
        let rest = body.trim_start_matches(self.mark);
        body.len() - rest.len() >= self.len && rest.trim().is_empty()
    }
}

/// How many blockquote markers `line` starts with, up to `limit`, and the rest of it.
fn strip_quotes(line: &str, limit: usize) -> (usize, &str) {
    let mut quotes = 0;
    let mut rest = line;
    // Each marker takes a byte at least, so the line bounds how many it can hold.
    for _ in 0..limit.min(line.len()) {
        let Some(inner) = strip_quote(rest) else {
            break;
        };
        quotes += 1;
        rest = inner;
    }
    (quotes, rest)
}

/// `line` after the blockquote marker it starts with: up to three spaces, `>` and one
/// optional space.
fn strip_quote(line: &str) -> Option<&str> {
    let body = line.trim_start_matches(' ');
    if line.len() - body.len() > 3 {
        return None;
    }
    let rest = body.strip_prefix('>')?;
    Some(rest.strip_prefix(' ').unwrap_or(rest))
}

/// What follows the list marker `body` starts with and the whitespace after it, when
/// `body` starts a list item.
fn list_content(body: &str) -> Option<&str> {
    if !is_list_item(body) {
        return None;
    }
    let marker = body
        .trim_start_matches(|c: char| c.is_ascii_digit())
        .get(1..)?;
    Some(marker.trim_start_matches([' ', '\t']))
}

/// The columns of whitespace `line` starts with, a tab reaching the next multiple of four.
fn indent_width(line: &str) -> usize {
    let mut width = 0;
    for c in line.chars() {
        match c {
            ' ' => width += 1,
            '\t' => width += 4 - width % 4,
            _ => break,
        }
    }
    width
}

/// Whether `body` starts a list item: `-`, `*` or `+`, or one to nine digits and `.` or `)`,
/// followed by whitespace or nothing.
fn is_list_item(body: &str) -> bool {
    let rest = if let Some(rest) = body.strip_prefix(['-', '*', '+']) {
        rest
    } else {
        let after_digits = body.trim_start_matches(|c: char| c.is_ascii_digit());
        let digits = body.len() - after_digits.len();
        match after_digits.strip_prefix(['.', ')']) {
            Some(rest) if (1..=9).contains(&digits) => rest,
            _ => return false,
        }
    };
    rest.is_empty() || rest.starts_with([' ', '\t'])
}

/// Whether `body` is a link reference definition, `[label]: …`.
fn is_definition(body: &str) -> bool {
    body.strip_prefix('[')
        .and_then(|rest| rest.split_once(']'))
        .is_some_and(|(label, rest)| !label.is_empty() && rest.starts_with(':'))
}

/// The output being written and what deciding on a link needs.
struct Linker<'a> {
    /// The length of the whole text, where an unfinished candidate ends.
    end: usize,
    /// Whether the text is the whole answer.
    complete: bool,
    /// The folder a leading `~` stands for.
    home: Option<&'a MachinePath>,
    /// Whether a path exists, when that is known.
    exists: &'a mut dyn FnMut(&Path) -> Option<bool>,
    /// The linked text so far.
    out: String,
}

impl Linker<'_> {
    /// Writes the prose `line`, which starts at byte `offset` of the text, with its links.
    ///
    /// Each step moves on by one byte at least, so the scan always ends: a step of nothing
    /// would read the same character forever, and a byte inside a character ends the line.
    fn line(&mut self, line: &str, offset: usize) {
        let mut tail = line;
        while let Some(c) = tail.chars().next() {
            let start = offset + line.len() - tail.len();
            let step = match c {
                '`' => self.code_span(tail, start),
                '[' => self.copy_bracket(tail),
                '<' => self.copy(tail.get(..angle_len(tail)).unwrap_or_default()),
                c if c.is_whitespace() => self.copy(tail.get(..c.len_utf8()).unwrap_or_default()),
                _ => self.word(tail, start),
            };
            tail = tail.get(step.max(1)..).unwrap_or_default();
        }
    }

    /// Appends `text` as it is and returns its length.
    fn copy(&mut self, text: &str) -> usize {
        self.out.push_str(text);
        text.len()
    }

    /// Copies the link or bracketed text `tail` starts with: the brackets with a following
    /// `(…)` or `[…]`, or only the `[` when it is never closed. An image's `!` was already
    /// copied as a word of its own.
    fn copy_bracket(&mut self, tail: &str) -> usize {
        let len = closing(tail, '[', ']').map_or(1, |label| {
            let after = tail.get(label..).unwrap_or_default();
            let target = closing(after, '(', ')')
                .or_else(|| closing(after, '[', ']'))
                .unwrap_or(0);
            label + target
        });
        self.copy(tail.get(..len).unwrap_or_default())
    }

    /// Writes the code span `tail`, the rest of a line, starts with, which starts at byte
    /// `start` of the text, as a link when it holds one existing path; a backtick run that
    /// is never closed is copied. A span, or an unclosed run, that may still grow is held
    /// back with the rest of the line.
    fn code_span(&mut self, tail: &str, start: usize) -> usize {
        let run = tail.len() - tail.trim_start_matches('`').len();
        let Some((content, len)) = span_content(tail, run) else {
            if self.unfinished(start + tail.len()) {
                return tail.len();
            }
            return self.copy(tail.get(..run).unwrap_or_default());
        };
        let span = tail.get(..len).unwrap_or_default();
        if self.unfinished(start + len) {
            return len;
        }
        self.write_path(content.trim(), span);
        len
    }

    /// Writes the word `tail` starts with, which starts at byte `start` of the text, as an
    /// autolink when it is a URL and as a link when it is an existing path, its surrounding
    /// punctuation kept outside. A word that may still grow is held back.
    fn word(&mut self, tail: &str, start: usize) -> usize {
        let word = tail.get(..word_len(tail)).unwrap_or_default();
        if self.unfinished(start + word.len()) {
            return word.len();
        }
        let (opening_punctuation, candidate, closing_punctuation) = trim_word(word);
        self.out.push_str(opening_punctuation);
        if is_url(candidate) {
            self.out.push('<');
            self.out.push_str(candidate);
            self.out.push('>');
        } else if candidate.contains(']') {
            self.out.push_str(candidate);
        } else {
            self.write_path(candidate, candidate);
        }
        self.out.push_str(closing_punctuation);
        word.len()
    }

    /// Whether a candidate ending at byte `end` of the text may still grow.
    fn unfinished(&self, end: usize) -> bool {
        !self.complete && end == self.end
    }

    /// Writes `label` as a link to `candidate` when that is an existing path, and as it is
    /// otherwise. A `!` right before the link that is not escaped yet is escaped so the link
    /// does not become an image, and a backslash ending the label is escaped so it does not
    /// escape the closing `]`.
    fn write_path(&mut self, candidate: &str, label: &str) {
        match self.path_target(candidate) {
            Some(target) => {
                if let Some(before) = self.out.strip_suffix('!')
                    && trailing_backslashes(before).is_multiple_of(2)
                {
                    self.out.pop();
                    self.out.push_str("\\!");
                }
                self.out.push('[');
                self.out.push_str(label);
                if !trailing_backslashes(label).is_multiple_of(2) {
                    self.out.push('\\');
                }
                self.out.push_str("](<");
                self.out.push_str(&target);
                self.out.push_str(">)");
            }
            None => self.out.push_str(label),
        }
    }

    /// The link destination for `candidate`, with its backslashes escaped, when it looks
    /// like a path, reads as a file and exists. Slashes and dots alone (`/`, `../`) name no
    /// path worth a link.
    fn path_target(&mut self, candidate: &str) -> Option<String> {
        if candidate.contains("://")
            || candidate.contains(['<', '>'])
            || !candidate.chars().any(char::is_alphanumeric)
        {
            return None;
        }
        let LinkTarget::File(target) = classify(candidate, self.home) else {
            return None;
        };
        let looks_like_path =
            candidate.contains(['/', '\\']) || has_extension(&target.path.to_string_lossy());
        if !looks_like_path || (self.exists)(&target.path) != Some(true) {
            return None;
        }
        Some(candidate.replace('\\', "\\\\"))
    }
}

/// How many backslashes `text` ends with.
fn trailing_backslashes(text: &str) -> usize {
    text.chars().rev().take_while(|&c| c == '\\').count()
}

/// The length of the `<…>` autolink or HTML tag `tail` starts with, or 1 to copy only the
/// `<` when it starts neither.
fn angle_len(tail: &str) -> usize {
    let opens_tag = tail
        .chars()
        .nth(1)
        .is_some_and(|c| c.is_ascii_alphabetic() || matches!(c, '/' | '!' | '?'));
    if opens_tag {
        tail.find('>').map_or(1, |end| end + 1)
    } else {
        1
    }
}

/// The length of the `open … close` group `text` starts with, through its matching `close`,
/// with nesting and backslash escapes honoured.
fn closing(text: &str, open: char, close: char) -> Option<usize> {
    if !text.starts_with(open) {
        return None;
    }
    let mut depth = 0usize;
    let mut escaped = false;
    for (i, c) in text.char_indices() {
        if escaped {
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == open {
            depth += 1;
        } else if c == close {
            depth -= 1;
            if depth == 0 {
                return Some(i + c.len_utf8());
            }
        }
    }
    None
}

/// The content of the code span `tail` starts with, opened by `run` backticks, and the
/// span's whole length, when a run of exactly as many backticks closes it.
///
/// The search goes from one backtick run to the text after it, so it always moves on.
fn span_content(tail: &str, run: usize) -> Option<(&str, usize)> {
    let after = tail.get(run..)?;
    let mut rest = after;
    while let Some(found) = rest.find('`') {
        let backticks = rest.get(found..)?;
        let beyond = backticks.trim_start_matches('`');
        if backticks.len() - beyond.len() == run {
            let content = after.get(..after.len() - backticks.len())?;
            return Some((content, tail.len() - beyond.len()));
        }
        rest = beyond;
    }
    None
}

/// The length of the word `tail` starts with: up to whitespace, a backtick, `[` or `<`,
/// a backslash taking the punctuation after it along. A URL's `[` (`?q[]=1`) does not end
/// it.
fn word_len(tail: &str) -> usize {
    let start =
        tail.trim_start_matches(|c| LEADING_PUNCTUATION.contains(&c) || EMPHASIS.contains(&c));
    let url = start.starts_with("https://") || start.starts_with("http://");
    let mut chars = tail.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if c.is_whitespace() || matches!(c, '`' | '<') || (c == '[' && !url) {
            return i;
        }
        if c == '\\' {
            chars.next_if(|(_, next)| next.is_ascii_punctuation());
        }
    }
    tail.len()
}

/// `word` split into its leading punctuation, the candidate, and its trailing punctuation.
///
/// Emphasis markers count as leading punctuation only when the trailing punctuation holds
/// one too, so a path that starts with `_` keeps it.
fn trim_word(word: &str) -> (&str, &str, &str) {
    let split = trim_word_with(word, |c| {
        LEADING_PUNCTUATION.contains(&c) || EMPHASIS.contains(&c)
    });
    if split.2.contains(EMPHASIS) {
        split
    } else {
        trim_word_with(word, |c| LEADING_PUNCTUATION.contains(&c))
    }
}

/// `word` split into the leading characters `leading` accepts, the candidate, and its
/// trailing punctuation.
fn trim_word_with(word: &str, leading: impl Fn(char) -> bool) -> (&str, &str, &str) {
    let rest = word.trim_start_matches(leading);
    let lead = word.get(..word.len() - rest.len()).unwrap_or_default();
    let mut core = rest;
    loop {
        if let Some(shorter) = core.strip_suffix(TRAILING_PUNCTUATION) {
            core = shorter;
        } else if let Some(shorter) = core.strip_suffix(')')
            && core.matches('(').count() < core.matches(')').count()
        {
            core = shorter;
        } else {
            break;
        }
    }
    let trail = rest.get(core.len()..).unwrap_or_default();
    (lead, core, trail)
}

/// Whether `word` is a bare `http://` or `https://` URL with something after the scheme.
fn is_url(word: &str) -> bool {
    word.strip_prefix("https://")
        .or_else(|| word.strip_prefix("http://"))
        .is_some_and(|rest| !rest.is_empty() && !rest.contains('>'))
}

/// Whether `path` ends in a file extension: a dot and one to five letters or digits, at
/// least one a letter.
fn has_extension(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, ext)| {
        (1..=5).contains(&ext.len())
            && ext.bytes().all(|b| b.is_ascii_alphanumeric())
            && ext.bytes().any(|b| b.is_ascii_alphabetic())
    })
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use super::*;
    use std::path::PathBuf;

    fn all(text: &str) -> String {
        linkify(text, true, None, &mut |_| Some(true))
    }

    fn none(text: &str) -> String {
        linkify(text, true, None, &mut |_| Some(false))
    }

    fn asked(text: &str) -> Vec<PathBuf> {
        let mut seen = Vec::new();
        let _ = linkify(text, true, None, &mut |p| {
            seen.push(p.to_path_buf());
            Some(true)
        });
        seen
    }

    #[test]
    fn bare_urls_become_autolinks() {
        assert_eq!(all("see https://x.com/a."), "see <https://x.com/a>.");
        assert_eq!(all("(see https://x.com/a)"), "(see <https://x.com/a>)");
        assert_eq!(
            all("https://en.wikipedia.org/wiki/Rust_(language)"),
            "<https://en.wikipedia.org/wiki/Rust_(language)>"
        );
        assert_eq!(all("at http://x.com, then"), "at <http://x.com>, then");
        assert_eq!(all("\"https://x.com\""), "\"<https://x.com>\"");
    }

    #[test]
    fn a_url_keeps_its_brackets_and_leaves_emphasis_outside() {
        assert_eq!(
            all("see https://x.com/?q[]=1 now"),
            "see <https://x.com/?q[]=1> now"
        );
        assert_eq!(
            all("**Repo: https://x.com/y**"),
            "**Repo: <https://x.com/y>**"
        );
        assert_eq!(all("_https://x.com/y_."), "_<https://x.com/y>_.");
        assert_eq!(all("~~https://x.com~~"), "~~<https://x.com>~~");
        assert_eq!(all("x[https://x.com"), "x[<https://x.com>");
        assert_eq!(all("(https://x.com/?q[]=1)"), "(<https://x.com/?q[]=1>)");
        assert_eq!(
            all("**https://x.com/?q[]=1**"),
            "**<https://x.com/?q[]=1>**"
        );
    }

    #[test]
    fn emphasis_around_a_path_stays_outside_the_link() {
        assert_eq!(all("**src/a.rs**"), "**[src/a.rs](<src/a.rs>)**");
        assert_eq!(all("(*src/a.rs*)."), "(*[src/a.rs](<src/a.rs>)*).");
        assert_eq!(asked("__init__.py"), [PathBuf::from("__init__.py")]);
        assert_eq!(asked("_private/a.rs"), [PathBuf::from("_private/a.rs")]);
    }

    #[test]
    fn a_scheme_alone_or_an_odd_url_stays_text() {
        assert_eq!(all("https:// x"), "https:// x");
        assert_eq!(all("https://x.com/a>b"), "https://x.com/a>b");
        assert_eq!(all("`https://x.com`"), "`https://x.com`");
    }

    #[test]
    fn existing_paths_become_links_and_code_keeps_its_look() {
        assert_eq!(
            all("in `src/a.rs:4` here"),
            "in [`src/a.rs:4`](<src/a.rs:4>) here"
        );
        assert_eq!(
            all("edit src/a.rs, then"),
            "edit [src/a.rs](<src/a.rs>), then"
        );
        assert_eq!(
            all("`docs/My Notes (old).md`"),
            "[`docs/My Notes (old).md`](<docs/My Notes (old).md>)"
        );
        assert_eq!(all("(src/a.rs)"), "([src/a.rs](<src/a.rs>))");
        assert_eq!(all("see a.rs:12."), "see [a.rs:12](<a.rs:12>).");
        assert_eq!(all("``src/a.rs``"), "[``src/a.rs``](<src/a.rs>)");
        assert_eq!(all("` src/a.rs `"), "[` src/a.rs `](<src/a.rs>)");
    }

    #[test]
    fn a_backslash_in_a_target_is_escaped() {
        assert_eq!(
            all(r"open C:\work\a.rs now"),
            r"open [C:\work\a.rs](<C:\\work\\a.rs>) now"
        );
    }

    #[test]
    fn missing_or_unknown_paths_stay_text() {
        assert_eq!(none("edit src/a.rs"), "edit src/a.rs");
        assert_eq!(
            linkify("edit src/a.rs", true, None, &mut |_| None),
            "edit src/a.rs"
        );
    }

    #[test]
    fn the_existence_check_gets_the_path_without_its_line() {
        assert_eq!(asked("`src/a.rs:4`"), [PathBuf::from("src/a.rs")]);
    }

    #[test]
    fn the_existence_check_gets_the_home_folder_expanded() {
        let mut seen = Vec::new();
        let out = linkify(
            "see ~/x/a.rs",
            true,
            Some(&crate::testing::at("/home/u")),
            &mut |p| {
                seen.push(p.to_path_buf());
                Some(true)
            },
        );
        assert_eq!(seen, [PathBuf::from("/home/u/x/a.rs")]);
        assert_eq!(out, "see [~/x/a.rs](<~/x/a.rs>)");
    }

    #[test]
    fn ordinary_words_are_not_candidates() {
        let mut asked = false;
        let _ = linkify("hello world and `cargo test`", true, None, &mut |_| {
            asked = true;
            Some(true)
        });
        assert!(!asked);
    }

    #[test]
    fn what_counts_as_a_path_in_prose() {
        assert_eq!(asked("a.rs"), [PathBuf::from("a.rs")]);
        assert_eq!(asked("Makefile.am5"), [PathBuf::from("Makefile.am5")]);
        assert_eq!(asked("dir/"), [PathBuf::from("dir/")]);
        assert_eq!(asked(r"a\b"), [PathBuf::from(r"a\b")]);
        for text in [
            "v1.2.3",
            "a.toolong",
            "a.",
            "plain",
            "x.c-d",
            "ftp://x/a",
            "foo:bar/x",
            "www.x.com/a",
            "#a/b",
            "a/b]",
            "`a/b>c`",
        ] {
            assert_eq!(asked(text), Vec::<PathBuf>::new(), "{text}");
        }
    }

    #[test]
    fn links_code_blocks_and_html_are_left_alone() {
        for text in [
            "[src/a.rs](src/a.rs)",
            "[`src/a.rs`](src/a.rs)",
            "![x](src/a.png)",
            "[src/a.rs][ref]",
            "[src/a.rs]",
            "[a [b] src/a.rs](x)",
            r"[a \] src/a.rs](x)",
            "<https://x.com>",
            "```\nsrc/a.rs https://x.com\n```",
            "~~~~\nsrc/a.rs\n~~~\nsrc/a.rs\n~~~~",
            "    src/a.rs",
            "\tsrc/a.rs",
            "a\n\n    src/a.rs\n\n    src/b.rs",
            "[a]: https://x.com",
            "   [a]: src/a.rs",
            "<a href=\"https://x.com\">x</a>",
        ] {
            assert_eq!(all(text), text);
        }
    }

    #[test]
    fn half_made_markup_is_copied_and_the_rest_linked() {
        assert_eq!(all("[x src/a.rs"), "[x [src/a.rs](<src/a.rs>)");
        assert_eq!(all("[x](y src/a.rs"), "[x](y [src/a.rs](<src/a.rs>)");
        assert_eq!(all("[x][y src/a.rs"), "[x][y [src/a.rs](<src/a.rs>)");
        assert_eq!(all("`x src/a.rs"), "`x [src/a.rs](<src/a.rs>)");
        assert_eq!(all("a < b src/a.rs"), "a < b [src/a.rs](<src/a.rs>)");
        assert_eq!(all("<b src/a.rs"), "<b [src/a.rs](<src/a.rs>)");
        assert_eq!(all("wow! src/a.rs"), "wow! [src/a.rs](<src/a.rs>)");
        assert_eq!(
            all("x [`a`](y) src/a.rs"),
            "x [`a`](y) [src/a.rs](<src/a.rs>)"
        );
    }

    #[test]
    fn html_tags_are_skipped_but_text_between_them_is_linked() {
        for text in ["<img src=src/a.png alt=x>", "</a b=/a>"] {
            assert_eq!(all(text), text);
        }
        assert_eq!(all("<b>src/a.rs</b>"), "<b>[src/a.rs](<src/a.rs>)</b>");
        assert_eq!(all("[x](y)src/a.rs"), "[x](y)[src/a.rs](<src/a.rs>)");
    }

    #[test]
    fn a_link_after_an_exclamation_mark_does_not_become_an_image() {
        assert_eq!(all("wow!`a.rs`"), r"wow\![`a.rs`](<a.rs>)");
        assert_eq!(all(r"\!`Cargo.toml`"), r"\![`Cargo.toml`](<Cargo.toml>)");
        assert_eq!(all(r"\\!`a.rs`"), r"\\\![`a.rs`](<a.rs>)");
    }

    #[test]
    fn slashes_and_dots_alone_are_not_paths() {
        for text in [
            "and / or",
            "km // h",
            "see ../ and ./",
            r"a \ b",
            "`..`",
            "`/`",
        ] {
            assert_eq!(all(text), text);
        }
    }

    #[test]
    fn a_trailing_backslash_in_a_label_is_escaped() {
        assert_eq!(
            all(r"folder C:\work\ here"),
            r"folder [C:\work\\](<C:\\work\\>) here"
        );
        assert_eq!(all(r"see a\\ x"), r"see [a\\](<a\\\\>) x");
    }

    #[test]
    fn an_escaped_backtick_does_not_open_a_code_span() {
        assert_eq!(asked(r"\`src/a.rs\`"), [PathBuf::from(r"\`src/a.rs\`")]);
    }

    #[test]
    fn a_fence_ends_only_with_its_own_kind_and_length() {
        assert_eq!(
            all("```rust\nsrc/a.rs\n``\n~~~\nsrc/a.rs\n```\nsrc/a.rs"),
            "```rust\nsrc/a.rs\n``\n~~~\nsrc/a.rs\n```\n[src/a.rs](<src/a.rs>)"
        );
        assert_eq!(
            all("```\nsrc/a.rs\n``` x\nsrc/a.rs\n```"),
            "```\nsrc/a.rs\n``` x\nsrc/a.rs\n```"
        );
        assert_eq!(all("```a`b\nsrc/a.rs"), "```a`b\n[src/a.rs](<src/a.rs>)");
        for text in [
            "```\nsrc/a.rs\n    ```\nsrc/a.rs\n```",
            "```\n``  \nsrc/a.rs\n```",
        ] {
            assert_eq!(all(text), text);
        }
    }

    #[test]
    fn an_indented_fence_in_a_list_is_still_a_fence() {
        assert_eq!(
            all("1. edit\n\n    ```\n    src/a.rs\n        ```\n    ```\nsrc/a.rs"),
            "1. edit\n\n    ```\n    src/a.rs\n        ```\n    ```\n[src/a.rs](<src/a.rs>)"
        );
        assert_eq!(
            all("- a\n\n    ```\n   \t```\nsrc/a.rs"),
            "- a\n\n    ```\n   \t```\n[src/a.rs](<src/a.rs>)"
        );
        let text = "- a\n\n    ```\n    \t```\nsrc/a.rs";
        assert_eq!(all(text), text);
    }

    #[test]
    fn a_fence_in_a_blockquote_or_on_a_list_marker_line_is_a_fence() {
        for text in [
            "> ```\n> src/a.rs https://x.com\n> ```",
            "> > ~~~\n> > src/a.rs\n> > ~~~",
            ">```\n>src/a.rs\n>```",
            "- ```bash\n  src/a.rs https://x.com\n  ```",
            "1. ```\n   src/a.rs\n   ```",
            "> - ```\n>   src/a.rs\n>   ```",
            "   > ```\n   > src/a.rs\n   > ```",
            "- ```\n          ```\n  src/a.rs\n  ```",
        ] {
            assert_eq!(all(text), text, "{text}");
        }
        assert_eq!(
            all("> ```\n> src/a.rs\n> ```\n> see src/a.rs"),
            "> ```\n> src/a.rs\n> ```\n> see [src/a.rs](<src/a.rs>)"
        );
        assert_eq!(
            all("    > ```\n> src/a.rs"),
            "    > ```\n> [src/a.rs](<src/a.rs>)"
        );
        assert_eq!(
            all("- ```\n     ```\nsrc/a.rs"),
            "- ```\n     ```\n[src/a.rs](<src/a.rs>)"
        );
        assert_eq!(
            all("- ```\n  src/a.rs\n  ```\n- src/a.rs"),
            "- ```\n  src/a.rs\n  ```\n- [src/a.rs](<src/a.rs>)"
        );
    }

    #[test]
    fn a_fence_in_a_blockquote_ends_with_the_blockquote() {
        assert_eq!(
            all("> ```\n> src/a.rs\nsee src/a.rs"),
            "> ```\n> src/a.rs\nsee [src/a.rs](<src/a.rs>)"
        );
        let text = "> ```\n> > src/a.rs\n> > ```\n> src/a.rs\n> ```";
        assert_eq!(all(text), text);
    }

    #[test]
    fn indented_lines_after_prose_or_in_lists_are_linked() {
        assert_eq!(
            all("1. edit\n\n    `src/a.rs`"),
            "1. edit\n\n    [`src/a.rs`](<src/a.rs>)"
        );
        assert_eq!(
            all("- edit\n\n    src/a.rs"),
            "- edit\n\n    [src/a.rs](<src/a.rs>)"
        );
        assert_eq!(
            all("2) edit\n\n    src/a.rs"),
            "2) edit\n\n    [src/a.rs](<src/a.rs>)"
        );
        assert_eq!(
            all("text\n    src/a.rs"),
            "text\n    [src/a.rs](<src/a.rs>)"
        );
        assert_eq!(all("- a\nb\n\n    src/a.rs"), "- a\nb\n\n    src/a.rs");
        assert_eq!(all("1.5\n\n    src/a.rs"), "1.5\n\n    src/a.rs");
        assert_eq!(all("-x\n\n    src/a.rs"), "-x\n\n    src/a.rs");
        assert_eq!(
            all("- a\n\n    more\n\n    src/a.rs"),
            "- a\n\n    more\n\n    [src/a.rs](<src/a.rs>)"
        );
        assert_eq!(
            all("1234567890. x\n\n    src/a.rs"),
            "1234567890. x\n\n    src/a.rs"
        );
    }

    #[test]
    fn line_endings_are_kept() {
        assert_eq!(
            all("src/a.rs\r\nsrc/b.rs\n"),
            "[src/a.rs](<src/a.rs>)\r\n[src/b.rs](<src/b.rs>)\n"
        );
    }

    #[test]
    fn an_unfinished_tail_is_held_back_until_complete() {
        assert_eq!(
            linkify("see https://x.co", false, None, &mut |_| Some(true)),
            "see "
        );
        assert_eq!(
            linkify("see https://x.co", true, None, &mut |_| Some(true)),
            "see <https://x.co>"
        );
        assert_eq!(
            linkify("see https://x.com ", false, None, &mut |_| Some(true)),
            "see <https://x.com> "
        );
        assert_eq!(
            linkify("see https://x.co.", false, None, &mut |_| Some(true)),
            "see "
        );
        assert_eq!(linkify("`src/a.rs`", false, None, &mut |_| Some(true)), "");
        assert_eq!(
            linkify("a `src/a src/b.rs", false, None, &mut |_| Some(true)),
            "a "
        );
        assert_eq!(
            linkify("a `x\nsrc/b.rs ", false, None, &mut |_| Some(true)),
            "a `x\n[src/b.rs](<src/b.rs>) "
        );
        assert_eq!(
            linkify("`src/a.rs` ", false, None, &mut |_| Some(true)),
            "[`src/a.rs`](<src/a.rs>) "
        );
        assert_eq!(
            linkify("a\nsee src/a.rs", false, None, &mut |_| Some(true)),
            "a\nsee "
        );
        assert_eq!(
            linkify("a\n`src/a.rs`", false, None, &mut |_| Some(true)),
            "a\n"
        );
    }
}
