//! The text of a session's search file, which the session search reads instead of the
//! history.
//!
//! The file starts with a header line, [`SEARCH_FORMAT`] followed by the byte length of the
//! history the file covers as [`LENGTH_DIGITS`] decimal digits padded with zeros, so that the
//! length can be written over in place. Then it holds one line per message: its kind (`U` for the user's prompt, `A` for the agent's reply, `C`
//! for a child's result), a space and the message's text in lower case, with every backslash
//! written as `\\` and every newline as `\n`, so that one message lies on one line. Carriage
//! returns are dropped. The chunks of one streamed reply join on one `A` line; any other
//! record, searched or not, ends the line. Every other record adds nothing to the file.
//!
//! [`scan`] reads a history line by line from a line boundary and builds what its lines add,
//! without holding the whole history: only a line whose record is searched is parsed, which it
//! tells by how the line starts, since every other record only ends the open line.

use std::io::{self, BufRead};

use partitur_core::TranscriptRecord;

/// The start of the header line of a search file in the format this module writes, which the
/// covered length follows. A file whose first line is not such a header is rebuilt from its
/// session's history.
pub(crate) const SEARCH_FORMAT: &str = "partitur-search 2 ";

/// How many decimal digits the covered length in the header has.
pub(crate) const LENGTH_DIGITS: usize = 20;

/// How the history line of each searched record starts: its record's tag, as `serde_json`
/// writes the enum.
const SEARCHED_TAGS: [&[u8]; 3] = [b"{\"UserText\":", b"{\"AgentText\":", b"{\"ChildResult\":"];

/// The header line of a search file that covers the first `covered` bytes of its history.
pub(crate) fn header(covered: u64) -> String {
    format!("{SEARCH_FORMAT}{}", digits(covered))
}

/// `covered` as the header writes it: [`LENGTH_DIGITS`] digits padded with zeros.
pub(crate) fn digits(covered: u64) -> String {
    format!("{covered:0LENGTH_DIGITS$}")
}

/// The history length the header line `line` records, or `None` when it is not a header in
/// this format.
pub(crate) fn covered(line: &[u8]) -> Option<u64> {
    let digits = line.strip_prefix(SEARCH_FORMAT.as_bytes())?;
    if digits.len() != LENGTH_DIGITS || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(digits).ok()?.parse().ok()
}

/// What a record puts into the search file.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Searched<'a> {
    /// A message of the kind named by the letter, with its text as the record holds it.
    Line(char, &'a str),
    /// Nothing; the line open before ends.
    Other,
}

/// What `record` puts into the search file: the user's prompt, the agent's reply and a
/// child's result are searched, nothing else.
pub(crate) fn searched(record: &TranscriptRecord) -> Searched<'_> {
    match record {
        TranscriptRecord::UserText(text) => Searched::Line('U', text),
        TranscriptRecord::AgentText(text) => Searched::Line('A', text),
        TranscriptRecord::ChildResult { text, .. } => Searched::Line('C', text),
        _ => Searched::Other,
    }
}

/// `text` as a search line holds it: in lower case, with `\` written as `\\`, a newline as
/// `\n` and every carriage return dropped.
pub(crate) fn encode(text: &str) -> String {
    let mut line = String::with_capacity(text.len());
    for letter in text.to_lowercase().chars() {
        match letter {
            '\\' => line.push_str("\\\\"),
            '\n' => line.push_str("\\n"),
            '\r' => {}
            other => line.push(other),
        }
    }
    line
}

/// The text a search line holds, with its escapes undone. A backslash before any other
/// letter stands for that letter, and a lone backslash at the end stays.
pub(crate) fn decode(line: &str) -> String {
    let mut text = String::with_capacity(line.len());
    let mut letters = line.chars();
    while let Some(letter) = letters.next() {
        if letter == '\\' {
            match letters.next() {
                Some('n') => text.push('\n'),
                Some(escaped) => text.push(escaped),
                None => text.push('\\'),
            }
        } else {
            text.push(letter);
        }
    }
    text
}

/// What `record` adds to a search file whose last line is still open with the kind `open`
/// (`None` when it is closed): the text to append, if any, and the kind of the line open
/// after it.
pub(crate) fn addition(
    open: Option<char>,
    record: &TranscriptRecord,
) -> (Option<String>, Option<char>) {
    match searched(record) {
        Searched::Line('A', text) if open == Some('A') => (Some(encode(text)), open),
        Searched::Line(kind, text) => (Some(format!("\n{kind} {}", encode(text))), Some(kind)),
        Searched::Other => (None, None),
    }
}

/// What the lines of a history add to its search file, as [`scan`] reads them.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Scanned {
    /// The text to append, every message on a line of its own that starts with a newline.
    pub(crate) text: String,
    /// The kind of the line still open at the end of `text`, `None` when it is closed.
    pub(crate) open: Option<char>,
    /// How many bytes of the history the scan covers: every line that ends in a newline. A
    /// last line without one is a line a crash cut short and is left out.
    pub(crate) length: u64,
    /// Whether a searched record's line did not parse. Its line and every line after it add
    /// nothing then, as a replay of the history stops there too, but they are covered.
    pub(crate) broken: bool,
}

/// Reads `history` from a line boundary to its end, line by line, and builds what its lines
/// add to a search file whose last line is closed.
///
/// # Errors
///
/// Returns the [`io::Error`] of a read that failed.
pub(crate) fn scan(history: &mut impl BufRead) -> io::Result<Scanned> {
    let mut scanned = Scanned::default();
    let mut line = Vec::new();
    loop {
        line.clear();
        history.read_until(b'\n', &mut line)?;
        if line.last() != Some(&b'\n') {
            return Ok(scanned);
        }
        scanned.length += line.len() as u64;
        if scanned.broken {
            continue;
        }
        if !SEARCHED_TAGS.iter().any(|tag| line.starts_with(tag)) {
            scanned.open = None;
            continue;
        }
        let Ok(record) = serde_json::from_slice::<TranscriptRecord>(&line) else {
            scanned.broken = true;
            continue;
        };
        let (text, after) = addition(scanned.open, &record);
        scanned.text.push_str(text.as_deref().unwrap_or_default());
        scanned.open = after;
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use partitur_core::{
        ChildOutcome, ChildState, RepositoryId, SessionId, StopReason, ToolCallId, ToolKind,
        ToolStatus, TranscriptRecord, TurnOrigin,
    };

    use super::*;

    fn tool_call() -> TranscriptRecord {
        TranscriptRecord::ToolCall {
            id: ToolCallId::new("call-1"),
            title: "Read".into(),
            kind: ToolKind::Read,
            status: ToolStatus::Completed,
            content: Vec::new(),
            locations: Vec::new(),
            raw_input: None,
            call_result: None,
            widget: None,
        }
    }

    #[test]
    fn searched_records_are_prompts_replies_and_child_results() {
        let child = TranscriptRecord::ChildResult {
            child: SessionId::new(),
            repository: RepositoryId::try_from("api").unwrap(),
            title: "API".into(),
            origin: TurnOrigin::User,
            outcome: ChildOutcome::Ended(StopReason::EndTurn),
            text: "done".into(),
            state: ChildState::default(),
        };

        assert_eq!(
            searched(&TranscriptRecord::UserText("Hi".into())),
            Searched::Line('U', "Hi")
        );
        assert_eq!(
            searched(&TranscriptRecord::AgentText("Yes".into())),
            Searched::Line('A', "Yes")
        );
        assert_eq!(searched(&child), Searched::Line('C', "done"));
        assert_eq!(
            searched(&TranscriptRecord::AgentThought("hm".into())),
            Searched::Other
        );
        assert_eq!(searched(&tool_call()), Searched::Other);
    }

    #[test]
    fn encode_lowercases_and_escapes() {
        assert_eq!(encode("Fix\nthe \\Path ÄÖ"), "fix\\nthe \\\\path äö");
        assert_eq!(encode("a\r\nb"), "a\\nb");
        for text in ["Fix\nthe \\Path ÄÖ", "a\r\nB\\n", "\\\\\n\n", "plain"] {
            assert_eq!(decode(&encode(text)), text.to_lowercase().replace('\r', ""));
        }
    }

    #[test]
    fn decode_keeps_a_lone_backslash_at_the_end() {
        assert_eq!(decode("tail\\"), "tail\\");
        assert_eq!(decode("a\\qb"), "aqb");
    }

    /// A history holding `records`, as the store writes it.
    fn history(records: &[TranscriptRecord]) -> Vec<u8> {
        records
            .iter()
            .flat_map(|record| {
                let mut line = serde_json::to_vec(record).unwrap();
                line.push(b'\n');
                line
            })
            .collect()
    }

    fn scanned(history: &[u8]) -> Scanned {
        scan(&mut &history[..]).unwrap()
    }

    #[test]
    fn scan_joins_streamed_replies_and_splits_at_other_records() {
        let bytes = history(&[
            TranscriptRecord::UserText("Do X".into()),
            TranscriptRecord::AgentText("Wor".into()),
            TranscriptRecord::AgentText("king".into()),
            tool_call(),
            TranscriptRecord::AgentText("Done".into()),
        ]);

        assert_eq!(
            scanned(&bytes),
            Scanned {
                text: "\nU do x\nA working\nA done".into(),
                open: Some('A'),
                length: bytes.len() as u64,
                broken: false,
            }
        );
    }

    #[test]
    fn scan_reads_child_results_and_unit_records_close_the_line() {
        let child = TranscriptRecord::ChildResult {
            child: SessionId::new(),
            repository: RepositoryId::try_from("api").unwrap(),
            title: "API".into(),
            origin: TurnOrigin::User,
            outcome: ChildOutcome::Ended(StopReason::EndTurn),
            text: "Done".into(),
            state: ChildState::default(),
        };
        let mut bytes = history(&[TranscriptRecord::AgentText("a".into())]);
        // A record written as a bare string, which no searched record is.
        bytes.extend_from_slice(b"\"TurnStarted\"\n");
        bytes.extend(history(&[TranscriptRecord::AgentText("b".into()), child]));

        assert_eq!(scanned(&bytes).text, "\nA a\nA b\nC done");
        assert_eq!(scanned(&bytes).open, Some('C'));
    }

    #[test]
    fn a_scan_without_searched_records_adds_nothing_but_covers_them() {
        let bytes = history(&[tool_call()]);

        assert_eq!(
            scanned(&bytes),
            Scanned {
                length: bytes.len() as u64,
                ..Scanned::default()
            }
        );
    }

    #[test]
    fn only_reply_chunks_join_and_only_after_a_reply() {
        let bytes = history(&[
            TranscriptRecord::UserText("a".into()),
            TranscriptRecord::UserText("b".into()),
            TranscriptRecord::AgentText("c".into()),
            TranscriptRecord::UserText("d".into()),
        ]);

        assert_eq!(scanned(&bytes).text, "\nU a\nU b\nA c\nU d");
        assert_eq!(scanned(&bytes).open, Some('U'));
    }

    #[test]
    fn a_line_a_crash_cut_short_is_not_covered() {
        let mut bytes = history(&[TranscriptRecord::UserText("a".into())]);
        let whole = bytes.len() as u64;
        bytes.extend_from_slice(b"{\"UserText\":\"cu");

        assert_eq!(
            scanned(&bytes),
            Scanned {
                text: "\nU a".into(),
                open: Some('U'),
                length: whole,
                broken: false,
            }
        );
    }

    #[test]
    fn a_searched_line_that_does_not_parse_ends_what_is_added() {
        let mut bytes = history(&[TranscriptRecord::UserText("a".into())]);
        bytes.extend_from_slice(b"{\"UserText\":7}\n");
        bytes.extend(history(&[
            TranscriptRecord::UserText("b".into()),
            tool_call(),
        ]));

        assert_eq!(
            scanned(&bytes),
            Scanned {
                text: "\nU a".into(),
                open: Some('U'),
                length: bytes.len() as u64,
                broken: true,
            }
        );
    }

    #[test]
    fn a_scan_that_cannot_read_fails() {
        struct Failing;
        impl io::Read for Failing {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::other("gone"))
            }
        }

        assert!(scan(&mut io::BufReader::new(Failing)).is_err());
    }

    #[test]
    fn the_header_records_the_covered_length_in_twenty_digits() {
        assert_eq!(header(1234), "partitur-search 2 00000000000000001234");
        assert_eq!(digits(7).len(), LENGTH_DIGITS);
        assert_eq!(covered(header(1234).as_bytes()), Some(1234));
        assert_eq!(covered(header(u64::MAX).as_bytes()), Some(u64::MAX));
        for line in [
            "partitur-search 1",
            "partitur-search 2 ",
            "partitur-search 2 0000000000000000123",
            "partitur-search 2 000000000000000001234",
            "partitur-search 2 0000000000000000123x",
            "partitur-search 2 -0000000000000000123",
            "partitur-search 2 99999999999999999999",
            "partitur-search 3 00000000000000001234",
        ] {
            assert_eq!(covered(line.as_bytes()), None, "{line:?}");
        }
    }

    #[test]
    fn an_addition_names_the_line_left_open() {
        let reply = TranscriptRecord::AgentText("More".into());

        assert_eq!(
            addition(Some('A'), &reply),
            (Some("more".to_owned()), Some('A'))
        );
        assert_eq!(
            addition(Some('U'), &reply),
            (Some("\nA more".to_owned()), Some('A'))
        );
        assert_eq!(addition(Some('A'), &tool_call()), (None, None));
    }
}
