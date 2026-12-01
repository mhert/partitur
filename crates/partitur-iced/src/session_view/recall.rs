//! The recall of earlier prompts. In an empty prompt box ↑ fills in the last prompt the user
//! sent in the shown session, each further ↑ the one before it, stopping at the oldest; ↓
//! comes forward again, and past the newest leaves the box empty. Only a prompt's text comes
//! back, never its attachments. The prompts are read from the session's transcript, the
//! user's messages with text, so nothing is stored for the recall but how far back it stands
//! and what it filled in; editing that text ends the recall.

use partitur_core::{Entry, SessionId};

/// Which way ↑ or ↓ steps through the sent prompts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecallStep {
    /// ↑: the prompt sent before the one shown.
    Older,
    /// ↓: the prompt sent after the one shown.
    Newer,
}

/// A prompt recalled into the box.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Recall {
    /// The session whose prompt it is.
    pub(crate) session: SessionId,
    /// How far back it lies: 1 is the last prompt sent.
    pub(crate) depth: usize,
    /// The text filled into the box, which tells whether the user changed it since.
    pub(crate) filled: String,
}

/// The texts of the prompts the user sent, as `entries` hold them, the newest first; a
/// message without text (only attachments) is left out.
pub(crate) fn sent_prompts(entries: &[Entry]) -> Vec<&str> {
    entries
        .iter()
        .rev()
        .filter_map(|entry| match entry {
            Entry::User { text, .. } if !text.trim().is_empty() => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// The recall after `step` from `recall` among the `prompts` of `session`, newest first:
/// `None` for an empty box. A recall of another session counts as none.
pub(crate) fn step(
    recall: Option<&Recall>,
    session: &SessionId,
    prompts: &[&str],
    step: RecallStep,
) -> Option<Recall> {
    let depth = recall
        .filter(|recall| &recall.session == session)
        .map_or(0, |recall| recall.depth);
    let depth = match step {
        RecallStep::Older => depth.saturating_add(1).min(prompts.len()),
        RecallStep::Newer => depth.saturating_sub(1),
    };
    let filled = prompts.get(depth.checked_sub(1)?)?;
    Some(Recall {
        session: session.clone(),
        depth,
        filled: (*filled).to_owned(),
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

    use partitur_core::{Entry, SessionId};

    use super::{Recall, RecallStep, sent_prompts, step};

    fn user(text: &str) -> Entry {
        Entry::User {
            text: text.into(),
            attachments: Vec::new(),
        }
    }

    #[test]
    fn sent_prompts_are_the_users_texts_newest_first() {
        let entries = [
            user("one"),
            Entry::Agent("x".into()),
            user(""),
            user("  \n"),
            user("two"),
        ];
        assert_eq!(sent_prompts(&entries), ["two", "one"]);
    }

    #[test]
    fn up_goes_back_and_stops_at_the_oldest() {
        let s = SessionId::new();
        let prompts = ["two", "one"];
        let r1 = step(None, &s, &prompts, RecallStep::Older).unwrap();
        assert_eq!((r1.depth, r1.filled.as_str()), (1, "two"));
        let r2 = step(Some(&r1), &s, &prompts, RecallStep::Older).unwrap();
        assert_eq!((r2.depth, r2.filled.as_str()), (2, "one"));
        let r3 = step(Some(&r2), &s, &prompts, RecallStep::Older).unwrap();
        assert_eq!((r3.depth, r3.filled.as_str()), (2, "one"));
    }

    #[test]
    fn down_comes_forward_and_ends_at_an_empty_box() {
        let s = SessionId::new();
        let prompts = ["two", "one"];
        let deep = Recall {
            session: s.clone(),
            depth: 2,
            filled: "one".into(),
        };
        let r1 = step(Some(&deep), &s, &prompts, RecallStep::Newer).unwrap();
        assert_eq!((r1.depth, r1.filled.as_str()), (1, "two"));
        assert_eq!(step(Some(&r1), &s, &prompts, RecallStep::Newer), None);
        assert_eq!(step(None, &s, &prompts, RecallStep::Newer), None);
    }

    #[test]
    fn a_recall_of_another_session_starts_over() {
        let (s, other) = (SessionId::new(), SessionId::new());
        let prompts = ["two", "one"];
        let elsewhere = Recall {
            session: other,
            depth: 2,
            filled: "old".into(),
        };
        let r = step(Some(&elsewhere), &s, &prompts, RecallStep::Older).unwrap();
        assert_eq!((r.session, r.depth, r.filled.as_str()), (s, 1, "two"));
    }

    #[test]
    fn nothing_is_recalled_without_a_sent_prompt() {
        let s = SessionId::new();
        assert_eq!(step(None, &s, &[], RecallStep::Older), None);
    }
}
