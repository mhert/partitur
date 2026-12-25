#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use crate::testing::at;
use std::collections::HashMap;

use super::*;
use crate::app::test_support::{project_dir, stored_session};
use crate::testing::discovered;

fn draft(text: &str) -> PromptDraft {
    PromptDraft {
        text: text.into(),
        attachments: Vec::new(),
    }
}

/// Two sessions of one project, in that order.
fn two_sessions() -> Vec<Session> {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    vec![
        stored_session(&project, "first", 1),
        stored_session(&project, "second", 2),
    ]
}

/// The `Save` effect of `session` holding `draft`.
fn save_of(session: &Session, draft: PromptDraft) -> DraftEffect {
    DraftEffect::Save {
        project: session.project.clone(),
        session: session.id.clone(),
        draft,
    }
}

#[test]
fn an_empty_draft_removes_the_entry_and_is_still_saved() {
    let sessions = two_sessions();
    let id = sessions[0].id.clone();
    let mut drafts = PromptDrafts::new(HashMap::new());
    drafts.set(&id, draft("hi"));
    assert_eq!(
        drafts.save(&sessions),
        vec![save_of(&sessions[0], draft("hi"))]
    );

    drafts.set(&id, PromptDraft::default());

    assert_eq!(drafts.get(&id), None);
    assert_eq!(
        drafts.save(&sessions),
        vec![save_of(&sessions[0], PromptDraft::default())]
    );
}

#[test]
fn save_follows_the_order_of_the_sessions() {
    let sessions = two_sessions();
    let mut drafts = PromptDrafts::new(HashMap::new());
    drafts.set(&sessions[1].id, draft("b"));
    drafts.set(&sessions[0].id, draft("a"));

    assert_eq!(
        drafts.save(&sessions),
        vec![
            save_of(&sessions[0], draft("a")),
            save_of(&sessions[1], draft("b")),
        ]
    );
}

#[test]
fn nothing_is_unsaved_after_a_save() {
    let sessions = two_sessions();
    let mut drafts = PromptDrafts::new(HashMap::new());
    drafts.set(&sessions[0].id, draft("a"));
    assert_eq!(drafts.save(&sessions).len(), 1);

    assert!(drafts.save(&sessions).is_empty());
    assert_eq!(drafts.get(&sessions[0].id), Some(&draft("a")));
}

#[test]
fn a_forgotten_session_is_not_saved() {
    let sessions = two_sessions();
    let id = sessions[0].id.clone();
    let mut drafts = PromptDrafts::new(HashMap::from([(id.clone(), draft("loaded"))]));
    drafts.set(&id, draft("a"));
    assert!(drafts.holds(&id));

    drafts.forget(&id);

    assert!(!drafts.holds(&id));
    assert_eq!(drafts.get(&id), None);
    assert!(drafts.save(&sessions).is_empty());
}

#[test]
fn a_session_that_is_gone_is_not_saved_and_not_kept_unsaved() {
    let sessions = two_sessions();
    let gone = sessions[0].id.clone();
    let mut drafts = PromptDrafts::new(HashMap::new());
    drafts.set(&gone, draft("a"));

    assert!(drafts.save(&sessions[1..]).is_empty());
    assert!(drafts.save(&sessions).is_empty());
}

#[test]
fn a_loaded_draft_is_held_and_not_unsaved() {
    let sessions = two_sessions();
    let id = sessions[0].id.clone();
    let drafts = PromptDrafts::new(HashMap::from([(id.clone(), draft("x"))]));

    assert_eq!(drafts.get(&id), Some(&draft("x")));
    assert!(drafts.holds(&id));
    assert!(!drafts.holds(&sessions[1].id));
}

#[test]
fn new_keeps_no_empty_draft() {
    let sessions = two_sessions();
    let saved = HashMap::from([
        (sessions[0].id.clone(), PromptDraft::default()),
        (sessions[1].id.clone(), draft("kept")),
    ]);

    let drafts = PromptDrafts::new(saved);

    assert_eq!(drafts.get(&sessions[0].id), None);
    assert!(!drafts.holds(&sessions[0].id));
    assert_eq!(drafts.get(&sessions[1].id), Some(&draft("kept")));
}
