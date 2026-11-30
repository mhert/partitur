//! The colours of a diff's code, by language. [`highlight`] reads every line of a diff with
//! iced's syntax highlighter and returns, per line, which stretches of its code are drawn in
//! which colour. It takes noticeable time on a large diff, so the Review tab calls it on a
//! thread of its own, never in the update loop.
//!
//! The language follows the file's extension, or its name when it has none. A file of a type
//! the highlighter does not know gets no colours, and neither does a folded or a binary file.
//!
//! A diff holds regions of a file, not the file. Each hunk is therefore read from a fresh
//! start, and twice: the old side is its context and removed lines, the new side its context
//! and added lines. A removed line takes the old side's colours, every other line the new
//! side's. A hunk that starts inside a block comment or a string over several lines is
//! coloured wrongly until that ends.
//!
//! The colours are those of a built-in theme of the highlighter, `InspiredGitHub` in the light
//! theme and `Base16Eighties` in the dark one. A colour that is too faint on one of the
//! surfaces a diff line can have, as the themes' comment greys are, is moved towards the
//! plain text colour until it is readable ([`theme::code_color`]).

use std::ops::Range;
use std::path::Path;

use iced::Color;
use iced::highlighter::{Settings, Stream, Theme};
use iced::theme::Mode;
use partitur_core::{Diff, DiffLine, FileDiff, Hunk, LineKind};

use crate::theme::{self, Tokens};

/// The coloured stretches of one line: byte ranges into its code as [`code`] gives it, in
/// ascending order and apart from each other, each with its colour. What no range covers is
/// drawn in the plain text colour.
pub(crate) type Spans = Vec<(Range<usize>, Color)>;

/// The colours of a diff: the [`Spans`] of every line, by file, hunk and line.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Highlights(Vec<Vec<Vec<Spans>>>);

impl Highlights {
    /// The coloured stretches of line `line` of hunk `hunk` of file `file`; none for a line
    /// that has no colours or is not in the diff.
    pub(crate) fn line(&self, file: usize, hunk: usize, line: usize) -> &[(Range<usize>, Color)] {
        self.0
            .get(file)
            .and_then(|hunks| hunks.get(hunk))
            .and_then(|lines| lines.get(line))
            .map_or(&[], Vec::as_slice)
    }

    /// Takes over the colours of every file `other` has some for, and keeps its own for the
    /// rest: how the answers for single files of one diff add up.
    pub(crate) fn merge(&mut self, other: &Self) {
        if self.0.len() < other.0.len() {
            self.0.resize_with(other.0.len(), Vec::new);
        }
        for (own, new) in self.0.iter_mut().zip(&other.0) {
            if !new.is_empty() {
                own.clone_from(new);
            }
        }
    }
}

/// The code of `line` as the diff shows it: its text with each tab as four spaces.
pub(crate) fn code(line: &DiffLine) -> String {
    line.text.replace('\t', "    ")
}

/// The colours of `diff` in the dark theme when `dark`, else in the light one. A file that
/// `skipped` marks, as one that is folded, gets none.
pub(crate) fn highlight(diff: &Diff, skipped: &[bool], dark: bool) -> Highlights {
    let (mode, theme) = if dark {
        (Mode::Dark, Theme::Base16Eighties)
    } else {
        (Mode::Light, Theme::InspiredGitHub)
    };
    let tokens = theme::tokens_for(mode);
    let files = diff.files.iter().enumerate().map(|(index, file)| {
        let skipped = skipped.get(index).copied().unwrap_or(false);
        if skipped || file.binary {
            return Vec::new();
        }
        let settings = Settings {
            theme,
            token: token(file),
        };
        file.hunks
            .iter()
            .map(|hunk| hunk_spans(hunk, &settings, tokens))
            .collect()
    });
    Highlights(files.collect())
}

/// What names the language of `file` to the highlighter: its extension, or its name when it
/// has none.
fn token(file: &FileDiff) -> String {
    let path = Path::new(&file.path);
    path.extension()
        .or_else(|| path.file_name())
        .map(|token| token.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The spans of every line of `hunk`, read from a fresh start on its old and its new side.
fn hunk_spans(hunk: &Hunk, settings: &Settings, tokens: &Tokens) -> Vec<Spans> {
    let mut old = Stream::new(settings);
    let mut new = Stream::new(settings);
    hunk.lines
        .iter()
        .map(|line| {
            let code = code(line);
            match line.kind {
                LineKind::Removed => read(&mut old, &code, tokens),
                LineKind::Added => read(&mut new, &code, tokens),
                LineKind::Context => {
                    // The old side reads the line too, to stay in step with the file.
                    let _old = read(&mut old, &code, tokens);
                    read(&mut new, &code, tokens)
                }
            }
        })
        .collect()
}

/// Reads `code` as the next line of `stream` and returns its spans: those the theme gives a
/// colour, made readable under `tokens`, neighbours of one colour as one.
fn read(stream: &mut Stream, code: &str, tokens: &Tokens) -> Spans {
    let mut spans: Spans = Vec::new();
    for (range, highlight) in stream.highlight_line(code) {
        let range = range.start..range.end.min(code.len());
        let Some(color) = highlight.color() else {
            continue;
        };
        let color = theme::code_color(color, tokens);
        if range.is_empty()
            || !code.is_char_boundary(range.start)
            || !code.is_char_boundary(range.end)
        {
            continue;
        }
        match spans.last_mut() {
            Some((last, drawn)) if last.end == range.start && *drawn == color => {
                last.end = range.end;
            }
            Some((last, _)) if last.end > range.start => {}
            _ => spans.push((range, color)),
        }
    }
    stream.commit();
    spans
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use partitur_core::FileStatus;

    use super::*;

    fn line(kind: LineKind, text: &str) -> DiffLine {
        DiffLine {
            kind,
            old: None,
            new: None,
            text: text.to_owned(),
        }
    }

    fn added(text: &str) -> DiffLine {
        line(LineKind::Added, text)
    }

    /// A diff of one file at `path` with one hunk of `lines`.
    fn diff(path: &str, lines: Vec<DiffLine>) -> Diff {
        Diff {
            files: vec![FileDiff {
                path: path.to_owned(),
                old_path: None,
                status: FileStatus::Modified,
                binary: false,
                hunks: vec![Hunk {
                    header: "@@ -1,2 +1,2 @@".to_owned(),
                    lines,
                }],
                added: 0,
                removed: 0,
            }],
        }
    }

    /// The spans of every line of the one hunk of `diff`, in the dark theme.
    fn spans(diff: &Diff) -> Vec<Spans> {
        let highlights = highlight(diff, &[false], true);
        (0..diff.files[0].hunks[0].lines.len())
            .map(|index| highlights.line(0, 0, index).to_vec())
            .collect()
    }

    #[test]
    fn rust_code_gets_several_colours() {
        let diff = diff("a.rs", vec![added("let name = \"partitur\"; // greet")]);
        for dark in [true, false] {
            let highlights = highlight(&diff, &[false], dark);
            let mut colours: Vec<Color> = Vec::new();
            for (_, colour) in highlights.line(0, 0, 0) {
                if !colours.contains(colour) {
                    colours.push(*colour);
                }
            }
            assert!(colours.len() >= 2, "dark {dark}: {colours:?}");
        }
    }

    #[test]
    fn an_unknown_file_type_stays_plain() {
        for path in ["data.zzunknown", "Makefile.zz"] {
            let diff = diff(path, vec![added("let name = \"partitur\"; // greet")]);
            assert_eq!(spans(&diff), [vec![]], "{path}");
        }
    }

    #[test]
    fn a_file_without_extension_is_found_by_its_name() {
        let diff = diff("Makefile", vec![added("all: build")]);
        for (range, _) in &spans(&diff)[0] {
            assert!(range.end <= "all: build".len());
        }
    }

    #[test]
    fn each_side_keeps_its_own_state() {
        let both = diff(
            "a.rs",
            vec![
                line(LineKind::Removed, "/* old"),
                added("let x = 1;"),
                line(LineKind::Context, "let y = 2;"),
            ],
        );
        let alone = diff("a.rs", vec![added("let x = 1;")]);
        let (both, alone) = (spans(&both), spans(&alone));
        assert!(!alone[0].is_empty());
        assert_eq!(both[1], alone[0]);
        // The removed line itself is a comment on the old side.
        assert!(!both[0].is_empty());
    }

    #[test]
    fn a_context_line_follows_the_new_side() {
        let text = "still comment */ let z = 3;";
        let mixed = diff(
            "a.rs",
            vec![added("/* open"), line(LineKind::Context, text)],
        );
        let new = diff("a.rs", vec![added("/* open"), added(text)]);
        let fresh = diff("a.rs", vec![added(text)]);
        assert_eq!(spans(&mixed)[1], spans(&new)[1]);
        assert_ne!(spans(&mixed)[1], spans(&fresh)[0]);
    }

    #[test]
    fn a_folded_file_gets_no_spans() {
        let diff = diff("a.rs", vec![added("let x = 1;")]);
        let highlights = highlight(&diff, &[true], true);
        assert!(highlights.line(0, 0, 0).is_empty());
    }

    #[test]
    fn a_binary_file_and_an_empty_diff_give_nothing() {
        let mut binary = diff("a.rs", vec![added("let x = 1;")]);
        binary.files[0].binary = true;
        assert!(highlight(&binary, &[false], true).line(0, 0, 0).is_empty());
        let empty = Diff { files: Vec::new() };
        assert!(highlight(&empty, &[], false).line(0, 0, 0).is_empty());
    }

    #[test]
    fn a_missing_fold_flag_reads_as_unfolded() {
        let diff = diff("a.rs", vec![added("let x = 1;")]);
        assert!(!highlight(&diff, &[], true).line(0, 0, 0).is_empty());
    }

    #[test]
    fn merging_adds_the_files_of_another_answer() {
        let mut both = diff("a.rs", vec![added("let x = 1;")]);
        both.files.push(both.files[0].clone());
        let mut known = highlight(&both, &[false, true], true);
        let other = highlight(&both, &[true, false], true);
        known.merge(&other);
        assert_eq!(known, highlight(&both, &[false, false], true));

        let mut empty = Highlights::default();
        empty.merge(&other);
        assert!(empty.line(0, 0, 0).is_empty());
        assert!(!empty.line(1, 0, 0).is_empty());
    }

    #[test]
    fn spans_fit_the_shown_text() {
        let line = added("\tlet s = \"äöü €\"; // ß");
        let shown = code(&line);
        assert!(shown.starts_with("    let"));
        let diff = diff("a.rs", vec![line]);
        let spans = spans(&diff);
        assert!(!spans[0].is_empty());
        let mut last = 0;
        for (range, _) in &spans[0] {
            assert!(range.start >= last && range.start < range.end);
            assert!(range.end <= shown.len());
            assert!(shown.is_char_boundary(range.start) && shown.is_char_boundary(range.end));
            last = range.end;
        }
    }

    #[test]
    fn neighbours_of_one_colour_are_one_span() {
        let diff = diff("a.rs", vec![added("// one two three")]);
        assert_eq!(spans(&diff)[0].len(), 1);
    }
}
