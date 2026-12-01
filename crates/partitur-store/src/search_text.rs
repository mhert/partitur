//! The text of a session's search file, which the session search reads instead of the
//! history.
//!
//! The file starts with the line [`SEARCH_HEADER`], which names its format, and then holds
//! one line per message: its kind (`U` for the user's prompt, `A` for the agent's reply, `C`
//! for a child's result), a space and the message's text in lower case, with every backslash
//! written as `\\` and every newline as `\n`, so that one message lies on one line. Carriage
//! returns are dropped. The chunks of one streamed reply join on one `A` line; any other
//! record, searched or not, ends the line. Every other record adds nothing to the file.

use partitur_core::TranscriptRecord;

/// The first line of a search file in the format this module writes. A file that starts
/// with another line is rebuilt from its session's history.
pub const SEARCH_HEADER: &str = "partitur-search 1";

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
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the session search cuts its snippets with it")
)]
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

/// The whole search file of a session whose history holds `records`.
pub(crate) fn rebuild(records: impl Iterator<Item = TranscriptRecord>) -> String {
    let mut file = String::from(SEARCH_HEADER);
    let mut open = None;
    for record in records {
        let (text, after) = addition(open, &record);
        if let Some(text) = text {
            file.push_str(&text);
        }
        open = after;
    }
    file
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

    #[test]
    fn rebuild_joins_streamed_replies_and_splits_at_other_records() {
        let records = vec![
            TranscriptRecord::UserText("Do X".into()),
            TranscriptRecord::AgentText("Wor".into()),
            TranscriptRecord::AgentText("king".into()),
            tool_call(),
            TranscriptRecord::AgentText("Done".into()),
        ];

        assert_eq!(
            rebuild(records.into_iter()),
            "partitur-search 1\nU do x\nA working\nA done"
        );
    }

    #[test]
    fn a_rebuilt_history_without_searched_records_is_the_header() {
        assert_eq!(rebuild(std::iter::once(tool_call())), SEARCH_HEADER);
    }

    #[test]
    fn only_reply_chunks_join_and_only_after_a_reply() {
        let records = vec![
            TranscriptRecord::UserText("a".into()),
            TranscriptRecord::UserText("b".into()),
            TranscriptRecord::AgentText("c".into()),
            TranscriptRecord::UserText("d".into()),
        ];

        assert_eq!(
            rebuild(records.into_iter()),
            "partitur-search 1\nU a\nU b\nA c\nU d"
        );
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
