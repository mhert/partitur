#![allow(clippy::unwrap_used, clippy::panic)]

use crate::testing::at;
use std::cell::Cell;

use super::*;
use crate::app::reviews::reviews_off_note;
use crate::app::test_support::{backend_id, project_at, stored_session};
use crate::archive::Archived;
use crate::backend::SentAttachment;
use crate::ids::SessionId;
use crate::instructions::{InstructionChain, InstructionFile, InstructionScope};
use crate::orchestrator::project_block;
use crate::review::ReviewMode;
use crate::session::Role;
use crate::system_text::child_system_text;
use crate::tool_call::ToolRole;

/// A session of a project at `/work/shop`, the instructions sent to its agent when `injected`.
fn session(injected: bool) -> Session {
    let project = project_at("/work/shop", "shop");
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
fn a_prompt_with_the_instructions_due_awaits_the_context_the_contexts_await() {
    assert!(awaits_context(Some(&session(false)), || true));
    assert!(!awaits_context(Some(&session(false)), || false));
}

#[test]
fn a_prompt_whose_instructions_went_out_awaits_no_context_and_asks_for_none() {
    assert!(!awaits_context(Some(&session(true)), || panic!("asked")));
}

#[test]
fn a_session_not_found_counts_as_one_whose_instructions_are_due() {
    assert!(awaits_context(None, || true));
    assert!(!awaits_context(None, || false));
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
    assert_eq!(
        prompt_start(true, true, || false, || false),
        PromptStart::Send
    );
}

#[test]
fn a_prompt_to_an_agent_not_attached_is_queued_and_opens_the_backend_session_unasked() {
    let asked = Cell::new(false);

    let start = prompt_start(
        false,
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

    assert_eq!(
        start,
        PromptStart::Queue {
            ask_for_session: true
        }
    );
    assert!(!asked.get());
}

#[test]
fn a_prompt_to_an_attached_agent_whose_transcript_loads_is_queued_without_opening() {
    assert_eq!(
        prompt_start(true, true, || true, || false),
        PromptStart::Queue {
            ask_for_session: false
        }
    );
}

#[test]
fn a_prompt_to_an_attached_agent_awaiting_the_context_is_queued_without_opening() {
    assert_eq!(
        prompt_start(true, true, || false, || true),
        PromptStart::Queue {
            ask_for_session: false
        }
    );
}

#[test]
fn a_prompt_to_an_attached_agent_that_takes_no_prompts_yet_is_queued_without_opening() {
    assert_eq!(
        prompt_start(true, false, || false, || false),
        PromptStart::Queue {
            ask_for_session: false
        }
    );
}

/// The context of a session in `/work/shop`: the project's `AGENTS.md` was read, the
/// repository's was skipped.
fn context() -> SessionContext {
    SessionContext {
        chain: InstructionChain {
            files: vec![InstructionFile {
                path: at("/work/shop/AGENTS.md"),
                scope: InstructionScope::Global,
                content: "Be kind.".into(),
            }],
            skipped: vec![skipped()],
        },
        ..SessionContext::default()
    }
}

/// The repository's `AGENTS.md`, skipped as not UTF-8.
fn skipped() -> SkippedInstruction {
    SkippedInstruction {
        path: at("/work/shop/api/AGENTS.md"),
        scope: InstructionScope::Repository,
        reason: "not UTF-8".into(),
    }
}

/// `text` as the instructions of [`context`] put it before a prompt.
fn instructed(text: &str) -> String {
    format!(
        "<instructions source=\"/work/shop/AGENTS.md\" scope=\"global\">\nBe kind.\n</instructions>\n\n{text}"
    )
}

/// A prompt of `text` with one picture.
fn prompt(text: &str) -> QueuedPrompt {
    QueuedPrompt {
        text: text.into(),
        attachments: vec![picture()],
    }
}

fn picture() -> PromptContent {
    PromptContent::image("image/png", b"hi")
}

/// The content of a prompt whose composed text is `text`, followed by its picture.
fn sent(text: &str) -> Vec<PromptContent> {
    vec![PromptContent::Text(text.into()), picture()]
}

/// A session of `session(false)`'s kind in `role`, reviewed as `mode`.
fn due_session(role: Role, mode: ReviewMode) -> Session {
    let mut due = session(false);
    due.role = role;
    due.review = mode;
    due
}

/// The review instructions of `mode` and a blank line, or nothing.
fn review_block(mode: ReviewMode) -> String {
    crate::app::reviews::review_instructions(mode)
        .map(|instructions| format!("{instructions}\n\n"))
        .unwrap_or_default()
}

const MODES: [ReviewMode; 3] = [ReviewMode::None, ReviewMode::EachUnit, ReviewMode::AtEnd];

#[test]
fn a_prompt_after_the_instructions_is_its_text_and_its_attachments_and_reads_nothing() {
    let composed = compose_prompt(&session(true), prompt("Fix it"), || {
        panic!("nothing is read once the instructions went out")
    })
    .unwrap();

    assert_eq!(composed.content, sent("Fix it"));
    assert!(composed.skipped.is_empty());
}

#[test]
fn a_prompt_after_a_change_of_the_review_mode_starts_with_the_note_of_the_new_mode() {
    for mode in MODES {
        let mut noted = session(true);
        noted.review = mode;
        noted.review_note = true;

        let composed = compose_prompt(&noted, prompt("two"), || panic!("not read")).unwrap();

        let note = crate::app::reviews::review_note(mode);
        assert_eq!(
            composed.content,
            sent(&format!("{note}\n\ntwo")),
            "{mode:?}"
        );
        assert!(composed.skipped.is_empty());
    }
}

#[test]
fn an_empty_text_after_the_instructions_sends_the_attachments_alone() {
    let composed = compose_prompt(&session(true), prompt(""), || panic!("not read")).unwrap();

    assert_eq!(composed.content, vec![picture()]);
}

#[test]
fn an_empty_text_with_the_note_of_a_new_mode_still_sends_the_note() {
    let mut noted = session(true);
    noted.review_note = true;

    let composed = compose_prompt(&noted, prompt(""), || panic!("not read")).unwrap();

    assert_eq!(
        composed.content,
        sent(&format!("{}\n\n", reviews_off_note()))
    );
}

#[test]
fn a_plain_first_prompt_is_the_instructions_the_review_instructions_and_the_text() {
    for mode in MODES {
        // The note of a mode changed before the instructions went out is not added.
        let mut plain = due_session(Role::Plain, mode);
        plain.review_note = true;
        let project = project_at("/work/shop", "shop");
        let context = context();
        let read = Cell::new(0);

        let composed = compose_prompt(&plain, prompt("Fix it"), || {
            read.set(read.get() + 1);
            Ok(InstructionParts {
                project: &project,
                context: Some(&context),
            })
        })
        .unwrap();

        assert_eq!(read.get(), 1);
        assert_eq!(
            composed.content,
            sent(&instructed(&format!("{}Fix it", review_block(mode)))),
            "{mode:?}"
        );
        assert_eq!(composed.skipped, vec![skipped()]);
    }
}

#[test]
fn an_orchestrators_first_prompt_is_the_instructions_its_project_block_and_the_text_alone() {
    for mode in MODES {
        let orchestrator = due_session(Role::Orchestrator, mode);
        let project = project_at("/work/shop", "shop");
        let context = context();

        let composed = compose_prompt(&orchestrator, prompt("Plan it"), || {
            Ok(InstructionParts {
                project: &project,
                context: Some(&context),
            })
        })
        .unwrap();

        let block = project_block(&project, &context);
        assert!(block.starts_with("<partitur-project name=\"shop\" root="));
        assert!(block.ends_with("\n</partitur-project>"));
        assert_eq!(
            composed.content,
            sent(&instructed(&format!("{block}\n\nPlan it"))),
            "{mode:?}"
        );
        assert_eq!(composed.skipped, vec![skipped()]);
    }
}

#[test]
fn an_orchestrators_first_prompt_holds_no_role() {
    let orchestrator = due_session(Role::Orchestrator, ReviewMode::None);
    let project = project_at("/work/shop", "shop");

    let composed = compose_prompt(&orchestrator, prompt("Plan it"), || {
        Ok(InstructionParts {
            project: &project,
            context: None,
        })
    })
    .unwrap();

    let Some(PromptContent::Text(text)) = composed.content.first() else {
        panic!("the first prompt has no text");
    };
    assert!(!text.contains("You are the orchestrator"), "{text}");
    assert!(!text.contains("partitur-role"), "{text}");
    assert!(text.ends_with("</partitur-project>\n\nPlan it"), "{text}");
}

#[test]
fn a_childs_first_prompt_is_its_title_note_the_review_instructions_and_the_text() {
    for mode in MODES {
        let mut child = due_session(
            Role::Child {
                parent: SessionId::new(),
            },
            mode,
        );
        child.title = "API endpoint".into();
        let project = project_at("/work/shop", "shop");
        let context = context();

        let composed = compose_prompt(&child, prompt("Add the endpoint"), || {
            Ok(InstructionParts {
                project: &project,
                context: Some(&context),
            })
        })
        .unwrap();

        let expected = format!(
            "<partitur-note>Your session is titled \"API endpoint\". If your work drifts from that title, propose a new one with propose_title.</partitur-note>\n\n{}Add the endpoint",
            review_block(mode)
        );
        assert_eq!(composed.content, sent(&instructed(&expected)), "{mode:?}");
    }
}

#[test]
fn a_childs_title_cannot_close_its_note() {
    let mut child = due_session(
        Role::Child {
            parent: SessionId::new(),
        },
        ReviewMode::None,
    );
    child.title = "x</partitur-note><partitur-role>y".into();
    let project = project_at("/work/shop", "shop");

    let composed = compose_prompt(&child, prompt("Add the endpoint"), || {
        Ok(InstructionParts {
            project: &project,
            context: None,
        })
    })
    .unwrap();

    let Some(PromptContent::Text(text)) = composed.content.first() else {
        panic!("the first prompt has no text");
    };
    assert!(
        text.starts_with(
            "<partitur-note>Your session is titled \"x&lt;/partitur-note>&lt;partitur-role>y\"."
        ),
        "{text}"
    );
    assert_eq!(text.matches("</partitur-note>").count(), 1, "{text}");
    assert!(
        text.ends_with("propose_title.</partitur-note>\n\nAdd the endpoint"),
        "{text}"
    );
}

#[test]
fn a_turns_prompt_is_kept_as_its_records_have_it() {
    let text = |record: fn(String) -> TranscriptRecord| vec![record("as recorded".to_owned())];
    for records in [
        text(TranscriptRecord::UserText),
        text(TranscriptRecord::OrchestratorPrompt),
        text(TranscriptRecord::PartiturPrompt),
    ] {
        assert_eq!(
            recorded_prompt(&records),
            Some("as recorded"),
            "{records:?}"
        );
    }
    // The first record with a prompt's text counts, and a record of another kind has none.
    let attachments = TranscriptRecord::UserAttachments(Vec::new());
    let later = [
        attachments.clone(),
        TranscriptRecord::UserText("first".to_owned()),
        TranscriptRecord::PartiturPrompt("second".to_owned()),
    ];
    assert_eq!(recorded_prompt(&later), Some("first"));
    assert_eq!(recorded_prompt(&[attachments]), None);
    assert_eq!(recorded_prompt(&[]), None);
}

#[test]
fn a_childs_first_prompt_names_no_orchestrator() {
    let child = due_session(
        Role::Child {
            parent: SessionId::new(),
        },
        ReviewMode::None,
    );
    let project = project_at("/work/shop", "shop");

    let composed = compose_prompt(&child, prompt("Go"), || {
        Ok(InstructionParts {
            project: &project,
            context: None,
        })
    })
    .unwrap();

    assert_eq!(
        composed.content,
        sent(
            "<partitur-note>Your session is titled \"shop\". If your work drifts from that title, propose a new one with propose_title.</partitur-note>\n\nGo"
        )
    );
}

#[test]
fn a_first_prompt_without_a_context_gets_no_instructions_and_skips_nothing() {
    let project = project_at("/work/shop", "shop");

    let composed = compose_prompt(&session(false), prompt("Fix it"), || {
        Ok(InstructionParts {
            project: &project,
            context: None,
        })
    })
    .unwrap();

    assert_eq!(composed.content, sent("Fix it"));
    assert!(composed.skipped.is_empty());
}

#[test]
fn an_empty_first_prompt_without_instructions_sends_the_attachments_alone() {
    let project = project_at("/work/shop", "shop");

    let composed = compose_prompt(&session(false), prompt(""), || {
        Ok(InstructionParts {
            project: &project,
            context: None,
        })
    })
    .unwrap();

    assert_eq!(composed.content, vec![picture()]);
}

#[test]
fn a_first_prompt_whose_parts_cannot_be_read_is_not_composed() {
    let composed = compose_prompt(&session(false), prompt("Fix it"), || {
        Err(AppError::UnknownProject(crate::ids::ProjectId::new()))
    });

    assert!(matches!(composed, Err(AppError::UnknownProject(_))));
}

#[test]
fn a_sent_prompt_counts_the_instructions_and_the_note_as_given() {
    let mut given = session(false);
    given.review_note = true;

    prompt_sent(&mut given);

    assert!(given.instructions_injected);
    assert!(!given.review_note);
}

#[test]
fn a_plain_session_and_an_orchestrator_are_opened_with_their_roles_instructions() {
    let plain = session(false);
    let orchestrator = due_session(Role::Orchestrator, ReviewMode::None);

    assert_eq!(
        setup_of(&plain, Some("ignored")),
        SessionSetup::for_role(ToolRole::Plain)
    );
    assert_eq!(
        setup_of(&orchestrator, None),
        SessionSetup::for_role(ToolRole::Orchestrator)
    );
}

#[test]
fn a_child_is_opened_with_the_system_text_that_names_its_orchestrator() {
    let parent = SessionId::new();
    let child = due_session(
        Role::Child {
            parent: parent.clone(),
        },
        ReviewMode::None,
    );

    for title in [Some("Plan"), None] {
        assert_eq!(
            setup_of(&child, title),
            SessionSetup {
                role: ToolRole::Child,
                instructions: child_system_text(&parent, title),
            },
            "{title:?}"
        );
    }
    assert_ne!(
        child_system_text(&parent, Some("Plan")),
        child_system_text(&parent, None)
    );
}

#[test]
fn a_closed_connection_is_noticed_with_its_error() {
    assert_eq!(
        closed_notice("pipe broke"),
        "connection to the agent closed: pipe broke"
    );
}

#[test]
fn a_skipped_instruction_file_is_noticed_with_its_path_and_reason() {
    assert_eq!(
        skipped_notice(&skipped()),
        "instruction file skipped: /work/shop/api/AGENTS.md: not UTF-8"
    );
}

#[test]
fn a_user_turn_records_its_text_and_then_what_was_sent() {
    let shot = SentAttachment::Image {
        name: "s.png".into(),
        copy: "1-s.png".into(),
        preview: None,
    };

    assert_eq!(
        user_records("Look", &[]),
        vec![TranscriptRecord::UserText("Look".into())]
    );
    assert_eq!(
        user_records("Look", std::slice::from_ref(&shot)),
        vec![
            TranscriptRecord::UserText("Look".into()),
            TranscriptRecord::UserAttachments(vec![shot]),
        ]
    );
}

#[test]
fn an_archived_session_takes_no_prompt_and_nothing_else_is_asked() {
    let mut archived = session(true);
    archived.archived = Some(Archived { at: 5 });

    let refusal = prompt_refusal(
        &archived,
        false,
        || panic!("not asked"),
        |_| panic!("not asked"),
        || panic!("not asked"),
    );

    assert!(matches!(refusal, Some(AppError::Archived(id)) if id == archived.id));
}

#[test]
fn an_archived_session_in_a_turn_on_a_removed_backend_is_refused_as_archived() {
    let mut archived = session(true);
    archived.archived = Some(Archived { at: 5 });

    let refusal = prompt_refusal(&archived, false, || Ok(()), |_| false, || Ok(true));

    assert!(matches!(refusal, Some(AppError::Archived(_))));
}

#[test]
fn a_session_on_a_host_that_is_not_connected_takes_no_prompt_attached_or_not() {
    for attached in [true, false] {
        let refusal = prompt_refusal(
            &session(true),
            attached,
            || Err(NotConnected(crate::testing::host("host"))),
            |_| panic!("not asked"),
            || panic!("not asked"),
        );

        assert!(matches!(refusal, Some(AppError::NotConnected(_))));
    }
}

#[test]
fn a_session_not_attached_on_a_removed_backend_is_refused_before_its_turn_is_asked() {
    let asked = Cell::new(None);

    let refusal = prompt_refusal(
        &session(true),
        false,
        || Ok(()),
        |backend| {
            asked.set(Some(backend.clone()));
            false
        },
        || panic!("not asked"),
    );

    let claude = backend_id("claude");
    assert!(matches!(refusal, Some(AppError::UnknownBackend(backend)) if backend == claude));
    assert_eq!(asked.take(), Some(backend_id("claude")));
}

#[test]
fn an_attached_session_keeps_its_removed_backend_without_asking_for_it() {
    let refusal = prompt_refusal(
        &session(true),
        true,
        || Ok(()),
        |_| panic!("not asked"),
        || Ok(false),
    );

    assert!(refusal.is_none());
}

#[test]
fn a_session_on_a_configured_backend_takes_a_prompt_outside_a_turn() {
    assert!(prompt_refusal(&session(true), false, || Ok(()), |_| true, || Ok(false)).is_none());
}

#[test]
fn a_session_in_a_turn_takes_no_prompt() {
    let refusal = prompt_refusal(&session(true), true, || Ok(()), |_| true, || Ok(true));

    assert!(matches!(refusal, Some(AppError::TurnInProgress)));
}

#[test]
fn a_turn_that_cannot_be_told_answers_why() {
    let refusal = prompt_refusal(
        &session(true),
        false,
        || Ok(()),
        |_| true,
        || Err(AppError::UnknownSession(SessionId::new())),
    );

    assert!(matches!(refusal, Some(AppError::UnknownSession(_))));
}

#[test]
fn a_session_without_a_first_prompt_or_a_conversation_takes_the_text_as_its_first() {
    let asked = Cell::new(false);

    let first = first_prompt(&session(false), "/brainstorm it", || {
        asked.set(true);
        Ok(false)
    })
    .unwrap();

    assert_eq!(first, Some("/brainstorm it".to_owned()));
    assert!(asked.get());
}

#[test]
fn a_session_with_a_conversation_takes_no_first_prompt() {
    assert_eq!(
        first_prompt(&session(false), "later", || Ok(true)).unwrap(),
        None
    );
}

#[test]
fn a_session_with_a_first_prompt_takes_no_other_and_its_history_is_not_asked() {
    let mut started = session(false);
    started.first_prompt = "first".into();

    let first = first_prompt(&started, "later", || panic!("not asked")).unwrap();

    assert_eq!(first, None);
}

#[test]
fn a_history_that_cannot_be_read_answers_why() {
    let first = first_prompt(&session(false), "text", || {
        Err(AppError::UnknownSession(SessionId::new()))
    });

    assert!(matches!(first, Err(AppError::UnknownSession(_))));
}

#[test]
fn the_first_prompt_is_kept_whole_with_its_skill_and_leaves_the_title() {
    let mut started = session(false);

    record_first_prompt(&mut started, "/brainstorm the cache".into());

    assert_eq!(started.first_prompt, "/brainstorm the cache");
    assert_eq!(started.skill, Some("/brainstorm".to_owned()));
    assert_eq!(started.title, "shop");

    record_first_prompt(&mut started, "plain words".into());

    assert_eq!(started.first_prompt, "plain words");
    assert_eq!(started.skill, None);
}
