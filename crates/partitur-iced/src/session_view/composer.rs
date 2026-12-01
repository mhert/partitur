//! A session's composer: the prompt being written in it, the files attached to it and the
//! pastes and the send still under way. The Session tab keeps one per session, so switching
//! sessions shows each session's own draft with its cursor where it was left, and a paste or
//! a file dialog that finishes after a switch lands in the session it was started in.

use std::path::PathBuf;

use iced::widget::text_editor;
use partitur_core::PromptDraft;

/// What one session's composer holds.
#[derive(Debug)]
pub(crate) struct Composer {
    /// The prompt being written, with its cursor and selection.
    pub(crate) prompt: text_editor::Content,
    /// The files that go with the next prompt.
    pub(crate) attachments: Vec<PathBuf>,
    /// How many pastes still wait for the clipboard to be read.
    pub(crate) reading: usize,
    /// How many pasted images are still being saved.
    pub(crate) pasting: usize,
    /// Whether the files of a sent prompt are being prepared; the composer reads `sending…`
    /// and takes no new input until the outcome arrives.
    pub(crate) sending: bool,
}

impl Default for Composer {
    fn default() -> Self {
        Self {
            prompt: text_editor::Content::new(),
            attachments: Vec::new(),
            reading: 0,
            pasting: 0,
            sending: false,
        }
    }
}

impl Composer {
    /// A composer holding `draft`, its cursor at the end of the text.
    pub(crate) fn from_draft(draft: &PromptDraft) -> Self {
        let mut prompt = text_editor::Content::with_text(&draft.text);
        prompt.perform(text_editor::Action::Move(text_editor::Motion::DocumentEnd));
        Self {
            prompt,
            attachments: draft.attachments.clone(),
            ..Self::default()
        }
    }

    /// The draft the composer holds: the prompt's text and the attachments.
    pub(crate) fn draft(&self) -> PromptDraft {
        PromptDraft {
            text: self.prompt.text(),
            attachments: self.attachments.clone(),
        }
    }

    /// Whether a paste has not landed yet: its clipboard read or its image save still runs,
    /// so a prompt sent now would go without it.
    pub(crate) fn pasting(&self) -> bool {
        self.reading > 0 || self.pasting > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_draft_is_the_text_and_the_attachments() {
        let composer = Composer {
            prompt: text_editor::Content::with_text("hi"),
            attachments: vec![PathBuf::from("/tmp/a.png")],
            ..Composer::default()
        };
        assert_eq!(
            composer.draft(),
            PromptDraft {
                text: "hi".into(),
                attachments: vec![PathBuf::from("/tmp/a.png")],
            }
        );
    }

    #[test]
    fn a_paste_is_under_way_while_it_is_read_or_saved() {
        let mut composer = Composer::default();
        assert!(!composer.pasting());
        composer.reading = 1;
        assert!(composer.pasting());
        composer.reading = 0;
        composer.pasting = 1;
        assert!(composer.pasting());
    }
}
