#![allow(clippy::unwrap_used, clippy::panic)]

use std::cell::Cell;

use super::*;
use crate::app::test_support::stored_session;
use crate::ids::ProjectId;
use crate::project::Project;
use crate::session::Fold;

/// A session of a project at `/work/shop`, the instructions sent to its agent when `injected`.
fn session(injected: bool) -> Session {
    let project = Project {
        id: ProjectId::new(),
        root: "/work/shop".into(),
        name: "shop".into(),
        repositories: Vec::new(),
        instruction_files: Vec::new(),
        closed: false,
        fold: Fold::Open,
    };
    let mut session = stored_session(&project, "shop", 1);
    session.instructions_injected = injected;
    session
}

#[test]
fn the_instructions_are_due_until_they_were_sent() {
    assert!(needs_instructions(&session(false)));
    assert!(!needs_instructions(&session(true)));
}

#[test]
fn a_loading_transcript_holds_the_prompts_back_without_asking_for_the_context() {
    let asked = Cell::new(false);

    assert!(held_back(true, || {
        asked.set(true);
        false
    }));
    assert!(!asked.get());
}

#[test]
fn a_context_awaited_holds_the_prompts_back() {
    assert!(held_back(false, || true));
}

#[test]
fn nothing_holds_the_prompts_back_once_loaded_and_not_awaiting_the_context() {
    assert!(!held_back(false, || false));
}

#[test]
fn a_prompt_to_an_attached_agent_with_nothing_held_back_goes_out() {
    assert_eq!(prompt_start(true, || false, || false), PromptStart::Send);
}

#[test]
fn a_prompt_to_an_agent_not_attached_is_queued_and_opens_the_backend_session_unasked() {
    let asked = Cell::new(false);

    let start = prompt_start(
        false,
        || {
            asked.set(true);
            false
        },
        || {
            asked.set(true);
            false
        },
    );

    assert_eq!(start, PromptStart::Queue { open: true });
    assert!(!asked.get());
}

#[test]
fn a_prompt_to_an_attached_agent_whose_transcript_loads_is_queued_without_opening() {
    assert_eq!(
        prompt_start(true, || true, || false),
        PromptStart::Queue { open: false }
    );
}

#[test]
fn a_prompt_to_an_attached_agent_awaiting_the_context_is_queued_without_opening() {
    assert_eq!(
        prompt_start(true, || false, || true),
        PromptStart::Queue { open: false }
    );
}
