//! The prompt box's keys. Enter sends (and does nothing while a turn runs, keeping the
//! text), Shift+Enter breaks the line, the tab shortcuts switch tabs instead of typing their
//! digit, and Ctrl+K opens the jump panel instead of typing its letter. The platform's word
//! modifier (Ctrl, ⌥ on macOS) with Backspace or Delete deletes the word before or after the
//! cursor, or only the selection when there is one. Escape is left to the window, where it
//! stops the running turn, and the box keeps the focus. Alt+↑ and Alt+↓ open the session
//! above or below, as they do outside the box. In an empty box, or one that holds a recalled
//! prompt unchanged, ↑ and ↓ recall the prompts sent before (see `recall`). Everything else
//! edits as usual.
//!
//! [`PromptKeys`] is what the binding needs to know about the box beyond the key itself; it
//! is taken from the box's content where the box is drawn.

use iced::keyboard::{self, key};
use iced::widget::text_editor::{self, Binding, Motion};

use crate::app::{self, Message, Neighbour};
use crate::jump::JumpMessage;

use partitur_core::SessionId;

use super::SessionMessage;
use super::recall::{Recall, RecallStep};

/// What the prompt box's keys depend on besides the key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PromptKeys {
    /// A turn of the shown session runs, so Enter sends nothing.
    pub(super) running: bool,
    /// Text is selected in the box.
    pub(super) selection: bool,
    /// The arrows recall earlier prompts instead of moving the cursor.
    pub(super) recall: bool,
}

impl PromptKeys {
    /// The keys' state of the box holding `content`, with the arrows recalling prompts when
    /// `recall` holds (see [`recall_ready`]).
    pub(super) fn of(content: &text_editor::Content, running: bool, recall: bool) -> Self {
        Self {
            running,
            selection: content.selection().is_some(),
            recall,
        }
    }
}

/// Whether the arrows recall prompts in the box holding `content` of `session`: it is empty,
/// or it holds the prompt `recall` filled in for that session, unchanged.
pub(super) fn recall_ready(
    content: &text_editor::Content,
    recall: Option<&Recall>,
    session: &SessionId,
) -> bool {
    let text = content.text();
    let text = text.trim_end_matches('\n');
    text.is_empty()
        || recall.is_some_and(|recall| &recall.session == session && recall.filled == text)
}

/// The binding of one key `press` in the prompt box.
///
/// Enter stays with the box even while it does nothing: a key the box lets through goes
/// to the window, where Enter approves a proposed split.
pub(super) fn binding(press: text_editor::KeyPress, keys: &PromptKeys) -> Option<Binding<Message>> {
    if !matches!(press.status, text_editor::Status::Focused { .. }) {
        return None;
    }
    if let Some(tab) = app::tab_shortcut(&press.key, press.physical_key, press.modifiers) {
        return Some(Binding::Custom(Message::SelectTab(tab)));
    }
    if app::jump_shortcut(&press.key, press.physical_key, press.modifiers) {
        return Some(Binding::Custom(Message::Jump(JumpMessage::Open)));
    }
    let shift = press.modifiers.shift();
    let jump = press.modifiers.jump();
    let alt_only = press.modifiers == keyboard::Modifiers::ALT;
    match press.key.as_ref() {
        // Alt and an arrow step to another session, as they do outside the box.
        keyboard::Key::Named(key::Named::ArrowUp) if alt_only => Some(Binding::Custom(
            Message::NeighbourSession(Neighbour::Previous),
        )),
        keyboard::Key::Named(key::Named::ArrowDown) if alt_only => {
            Some(Binding::Custom(Message::NeighbourSession(Neighbour::Next)))
        }
        // In an empty or recalled box the bare arrows step through the sent prompts.
        keyboard::Key::Named(key::Named::ArrowUp) if keys.recall && press.modifiers.is_empty() => {
            Some(Binding::Custom(Message::Session(SessionMessage::Recall(
                RecallStep::Older,
            ))))
        }
        keyboard::Key::Named(key::Named::ArrowDown)
            if keys.recall && press.modifiers.is_empty() =>
        {
            Some(Binding::Custom(Message::Session(SessionMessage::Recall(
                RecallStep::Newer,
            ))))
        }
        keyboard::Key::Named(key::Named::Enter) if !shift => Some(if keys.running {
            Binding::Sequence(Vec::new())
        } else {
            Binding::Custom(Message::Session(SessionMessage::Submit))
        }),
        // Escape stops the running turn, which the window decides; the box lets it through
        // and keeps the focus instead of giving it up.
        keyboard::Key::Named(key::Named::Escape) if press.modifiers.is_empty() => None,
        keyboard::Key::Named(key::Named::Backspace) if jump => Some(if keys.selection {
            Binding::Backspace
        } else {
            Binding::Sequence(vec![Binding::Select(Motion::WordLeft), Binding::Backspace])
        }),
        keyboard::Key::Named(key::Named::Delete) if jump => Some(if keys.selection {
            Binding::Delete
        } else {
            Binding::Sequence(vec![Binding::Select(Motion::WordRight), Binding::Delete])
        }),
        _ => match Binding::from_key_press(press) {
            // Shift keeps the text box's own paste: plain text, even when the clipboard
            // also holds an image, as office programs offer for copied text.
            Some(Binding::Paste) if shift => Some(Binding::Paste),
            Some(Binding::Paste) => Some(Binding::Custom(Message::Session(SessionMessage::Paste))),
            other => other,
        },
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

    use iced::keyboard::{Key, Modifiers, key};
    use iced::widget::text_editor::{self, Binding, Motion};

    use super::{PromptKeys, binding};
    use partitur_core::SessionId;

    use super::{Recall, RecallStep, SessionMessage, recall_ready};
    use crate::app::{Message, Neighbour};

    fn key_press(key: Key, modifiers: Modifiers) -> text_editor::KeyPress {
        text_editor::KeyPress {
            modified_key: key.clone(),
            key,
            physical_key: key::Physical::Unidentified(key::NativeCode::Unidentified),
            modifiers,
            text: None,
            status: text_editor::Status::Focused { is_hovered: false },
        }
    }

    /// The platform's modifier for moving and deleting by words.
    fn jump() -> Modifiers {
        if cfg!(target_os = "macos") {
            Modifiers::ALT
        } else {
            Modifiers::CTRL
        }
    }

    const IDLE: PromptKeys = PromptKeys {
        running: false,
        selection: false,
        recall: false,
    };

    #[test]
    fn jump_backspace_deletes_the_word_before_the_cursor() {
        assert_eq!(
            binding(key_press(Key::Named(key::Named::Backspace), jump()), &IDLE),
            Some(Binding::Sequence(vec![
                Binding::Select(Motion::WordLeft),
                Binding::Backspace
            ]))
        );
    }

    #[test]
    fn jump_delete_deletes_the_word_after_the_cursor() {
        assert_eq!(
            binding(key_press(Key::Named(key::Named::Delete), jump()), &IDLE),
            Some(Binding::Sequence(vec![
                Binding::Select(Motion::WordRight),
                Binding::Delete
            ]))
        );
    }

    #[test]
    fn jump_backspace_with_a_selection_deletes_only_the_selection() {
        let keys = PromptKeys {
            selection: true,
            ..IDLE
        };
        assert_eq!(
            binding(key_press(Key::Named(key::Named::Backspace), jump()), &keys),
            Some(Binding::Backspace)
        );
        assert_eq!(
            binding(key_press(Key::Named(key::Named::Delete), jump()), &keys),
            Some(Binding::Delete)
        );
    }

    #[test]
    fn escape_leaves_the_prompt_to_the_window_without_unfocusing() {
        for running in [true, false] {
            let keys = PromptKeys { running, ..IDLE };
            assert_eq!(
                binding(
                    key_press(Key::Named(key::Named::Escape), Modifiers::empty()),
                    &keys
                ),
                None
            );
        }
    }

    #[test]
    fn alt_and_the_arrows_in_the_prompt_step_to_the_neighbouring_session() {
        assert_eq!(
            binding(
                key_press(Key::Named(key::Named::ArrowUp), Modifiers::ALT),
                &IDLE
            ),
            Some(Binding::Custom(Message::NeighbourSession(
                Neighbour::Previous
            )))
        );
        assert_eq!(
            binding(
                key_press(Key::Named(key::Named::ArrowDown), Modifiers::ALT),
                &IDLE
            ),
            Some(Binding::Custom(Message::NeighbourSession(Neighbour::Next)))
        );
        assert_eq!(
            binding(
                key_press(Key::Named(key::Named::ArrowDown), Modifiers::empty()),
                &IDLE
            ),
            Some(Binding::Move(Motion::Down))
        );
    }

    #[test]
    fn up_in_an_empty_or_recalled_prompt_recalls() {
        let keys = PromptKeys {
            recall: true,
            ..IDLE
        };
        let bare = |named| key_press(Key::Named(named), Modifiers::empty());
        assert_eq!(
            binding(bare(key::Named::ArrowUp), &keys),
            Some(Binding::Custom(Message::Session(SessionMessage::Recall(
                RecallStep::Older
            ))))
        );
        assert_eq!(
            binding(bare(key::Named::ArrowDown), &keys),
            Some(Binding::Custom(Message::Session(SessionMessage::Recall(
                RecallStep::Newer
            ))))
        );
        // Shift and an arrow still select.
        assert_eq!(
            binding(
                key_press(Key::Named(key::Named::ArrowUp), Modifiers::SHIFT),
                &keys
            ),
            Some(Binding::Select(Motion::Up))
        );
    }

    #[test]
    fn up_in_a_typed_prompt_moves_the_cursor() {
        let bare = |named| key_press(Key::Named(named), Modifiers::empty());
        assert_eq!(
            binding(bare(key::Named::ArrowUp), &IDLE),
            Some(Binding::Move(Motion::Up))
        );
        assert_eq!(
            binding(bare(key::Named::ArrowDown), &IDLE),
            Some(Binding::Move(Motion::Down))
        );
    }

    #[test]
    fn the_box_is_ready_to_recall_when_empty_or_showing_the_recalled_prompt() {
        let session = SessionId::new();
        let recall = Recall {
            session: session.clone(),
            depth: 1,
            filled: "two".into(),
        };
        let ready = |text: &str, recall: Option<&Recall>| {
            let content = text_editor::Content::with_text(text);
            recall_ready(&content, recall, &session)
        };
        assert!(ready("", None));
        assert!(ready("two", Some(&recall)));
        assert!(!ready("two!", Some(&recall)));
        assert!(!ready("draft", None));
        let elsewhere = Recall {
            session: SessionId::new(),
            ..recall.clone()
        };
        assert!(!ready("two", Some(&elsewhere)));
    }

    #[test]
    fn a_plain_backspace_still_deletes_one_character() {
        assert_eq!(
            binding(
                key_press(Key::Named(key::Named::Backspace), Modifiers::empty()),
                &IDLE
            ),
            Some(Binding::Backspace)
        );
    }
}
