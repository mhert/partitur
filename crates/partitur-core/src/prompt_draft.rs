//! A session's unsent prompt: the text typed into its prompt box and the files attached to
//! it. Each session keeps one, so switching sessions keeps what was typed in each, and the
//! store saves it, so a restart keeps it too.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// The prompt a session's user is writing and has not sent yet.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptDraft {
    /// The text as typed.
    pub text: String,
    /// The files attached to it, in the order they were attached.
    pub attachments: Vec<PathBuf>,
}

impl PromptDraft {
    /// Whether there is nothing to keep: no text at all and no attachment. Text of blanks is
    /// something.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.text.is_empty() && self.attachments.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_draft_is_empty_only_without_text_and_attachments() {
        assert!(PromptDraft::default().is_empty());
        assert!(
            !PromptDraft {
                text: " ".into(),
                attachments: vec![]
            }
            .is_empty()
        );
        assert!(
            !PromptDraft {
                text: String::new(),
                attachments: vec!["/a".into()]
            }
            .is_empty()
        );
    }
}
