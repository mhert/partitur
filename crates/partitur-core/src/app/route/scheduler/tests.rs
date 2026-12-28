#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use crate::Role;
use crate::app::generated::{Generated, final_message};
use crate::app::{App, AppError};
use crate::backend::{AgentUpdate, ChildState, ChildWait, SessionFailure};
use crate::rejection::Rejection;
use crate::testing::at;
use crate::transcript::Transcript;

use crate::backend::{
    BackendEvent, ChildOutcome, OrchestratorTool, PermissionKind, PermissionOption, PromptContent,
    StopReason, TitleProposal, ToolKind, ToolStatus, TurnOrigin,
};
use crate::ids::{PermissionId, PermissionOptionId, SessionId, ToolCallId};
use crate::orchestrator::{child_result_prompt, title_proposal_prompt};
use crate::record::TranscriptRecord;
use crate::session::{Scope, Status};
use crate::store::Store as _;
use crate::testing::{Call, MemoryStore, apply_store};
use crate::tool_call::ToolRole;
use crate::transcript::Entry;
use crate::workflow::bmad_v6_12;

use crate::app::test_support::{
    CHECKPOINT, Family, Fixture, GATE_FOOTER, api_proposal, ask_merge_or_pr, at_task_four,
    attached_child, attached_session, build_plan_gate, call_decide, call_propose_title,
    call_send_to_child, call_tool, checkpoint_wait, child_event, closed, deferred, end_with,
    ended_at_checkpoint, ended_with_question, family, finish, fixture_with, last_prompt,
    merge_or_pr, orchestrate, prompts, proposal_id, proposal_text, propose_now, queued_waits,
    reach_checkpoint, read_request, repository, result_text, send, status, tree_node,
    turn_at_build_plan, two_children, unattached_child,
};
use crate::app::test_support::{select, settle_store};
use crate::app::tests::load_request;

#[test]
fn a_wake_is_sent_as_an_event_and_an_orchestrators_prompt_as_written() {
    let wake = Generated::Wake("children started".into());
    let prompt = Generated::FromOrchestrator("Add the endpoint".into());

    assert_eq!(
        wake.record(),
        TranscriptRecord::PartiturPrompt("children started".into())
    );
    assert_eq!(
        wake.text(),
        "<partitur-event>\nchildren started\n</partitur-event>"
    );
    assert_eq!(
        prompt.record(),
        TranscriptRecord::OrchestratorPrompt("Add the endpoint".into())
    );
    assert_eq!(prompt.text(), "Add the endpoint");
}

#[test]
fn the_final_message_is_the_last_answer_of_the_latest_turn() {
    let answered = Transcript::from_updates(&[
        TranscriptRecord::UserText("go".into()),
        TranscriptRecord::AgentText("first".into()),
        TranscriptRecord::Notice("note".into()),
        TranscriptRecord::AgentText("last".into()),
        TranscriptRecord::TurnEnded(StopReason::EndTurn),
    ]);
    let silent = Transcript::from_updates(&[
        TranscriptRecord::UserText("go".into()),
        TranscriptRecord::AgentText("earlier turn".into()),
        TranscriptRecord::TurnEnded(StopReason::EndTurn),
        TranscriptRecord::OrchestratorPrompt("again".into()),
        TranscriptRecord::TurnEnded(StopReason::EndTurn),
    ]);

    let resumed = Transcript::from_updates(&[
        TranscriptRecord::UserText("go".into()),
        TranscriptRecord::AgentText("earlier turn".into()),
        TranscriptRecord::TurnEnded(StopReason::EndTurn),
        TranscriptRecord::TurnStarted,
        TranscriptRecord::TurnEnded(StopReason::EndTurn),
    ]);

    assert_eq!(final_message(&answered), "last");
    assert_eq!(final_message(&silent), "(no final message)");
    assert_eq!(final_message(&resumed), "(no final message)");
}

#[test]
fn a_child_result_waits_behind_a_user_prompt_with_an_attachment() {
    let Family {
        dir,
        mut fixture,
        parent,
        child,
        ..
    } = family();
    let notes = dir.path().join("notes.txt");
    select(&mut fixture.app, &fixture.store, parent.clone());
    fixture
        .app
        .submit_prepared(
            &parent,
            "Plan it",
            vec![crate::app::Prepared {
                content: PromptContent::FileLink {
                    path: notes.clone(),
                },
                sent: crate::backend::SentAttachment::File {
                    name: "notes.txt".into(),
                    path: notes.clone(),
                },
            }],
        )
        .unwrap();
    assert_eq!(
        fixture.backend.calls().last(),
        Some(&Call::Prompt {
            session: parent.clone(),
            content: vec![
                PromptContent::Text("Plan it".into()),
                PromptContent::FileLink { path: notes },
            ],
        })
    );

    finish(&mut fixture, &child, "done");
    assert_eq!(prompts(&fixture.backend, &parent), ["Plan it"]);
    send(
        &mut fixture,
        &parent,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );

    let outcome = ChildOutcome::Ended(StopReason::EndTurn);
    assert_eq!(
        prompts(&fixture.backend, &parent),
        [
            "Plan it".to_owned(),
            result_text(&child, TurnOrigin::Orchestrator, &outcome, "done"),
        ]
    );
}

#[test]
fn a_child_turn_end_prompts_its_idle_parent_with_the_result() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);

    send(&mut fixture, &child, AgentUpdate::AgentText("half".into()));
    send(&mut fixture, &child, AgentUpdate::AgentText(" done".into()));
    send(
        &mut fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );

    let outcome = ChildOutcome::Ended(StopReason::EndTurn);
    assert_eq!(
        fixture.backend.calls().last(),
        Some(&Call::Prompt {
            session: parent.clone(),
            content: vec![PromptContent::Text(result_text(
                &child,
                TurnOrigin::Orchestrator,
                &outcome,
                "half done"
            ))],
        })
    );
    assert_eq!(
        fixture.app.loaded(&parent).entries().last(),
        Some(&Entry::ChildResult {
            child: child.clone(),
            repository: repository("api"),
            title: "API endpoint".into(),
            origin: TurnOrigin::Orchestrator,
            outcome,
            text: "half done".into(),
            state: ChildState::default(),
        })
    );
    assert_eq!(status(&fixture.app, &parent), Status::Running);
    assert_eq!(status(&fixture.app, &child), Status::Idle);
}

#[test]
fn a_user_started_child_turn_is_marked_as_such() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, child.clone());
    fixture.app.submit_prompt("Also add a test").unwrap();

    send(&mut fixture, &child, AgentUpdate::AgentText("added".into()));
    send(
        &mut fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );

    let text = last_prompt(&fixture.backend, &parent);
    assert!(text.contains("(turn started by the user)"), "{text}");
    assert_eq!(
        text,
        result_text(
            &child,
            TurnOrigin::User,
            &ChildOutcome::Ended(StopReason::EndTurn),
            "added"
        )
    );
}

#[test]
fn a_failed_child_turn_is_marked_failed_with_the_error() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);

    send(&mut fixture, &child, AgentUpdate::Failed("boom".into()));

    let text = last_prompt(&fixture.backend, &parent);
    assert!(text.contains("(failed: boom)"), "{text}");
    assert_eq!(status(&fixture.app, &child), Status::Failed);
}

#[test]
fn a_cancelled_child_turn_is_marked_with_its_stop_reason() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);

    send(
        &mut fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::Cancelled),
    );

    let text = last_prompt(&fixture.backend, &parent);
    assert!(text.contains("(turn ended: cancelled)"), "{text}");
}

#[test]
fn a_child_blocked_on_a_permission_produces_no_result() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);

    send(
        &mut fixture,
        &child,
        AgentUpdate::PermissionRequested {
            id: PermissionId(1),
            tool_call_id: ToolCallId::new("t-1"),
            title: "Run cargo test".into(),
            kind: ToolKind::Execute,
            options: vec![PermissionOption {
                id: PermissionOptionId::new("allow"),
                name: "Allow".into(),
                kind: PermissionKind::AllowOnce,
            }],
            name: None,
            locations: Vec::new(),
            partitur_tool: false,
            command: None,
        },
    );

    assert!(prompts(&fixture.backend, &parent).is_empty());
    assert_eq!(status(&fixture.app, &child), Status::WaitingForYou);
    assert_eq!(status(&fixture.app, &parent), Status::Idle);
}

#[test]
fn results_queue_while_the_parent_is_mid_turn_and_go_out_one_per_turn() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();
    let web = attached_child(&mut fixture, &project, &parent, "web", "Web page");
    select(&mut fixture.app, &fixture.store, parent.clone());
    fixture.app.submit_prompt("Plan it").unwrap();
    for (session, answer) in [(&child, "api done"), (&web, "web done")] {
        orchestrate(&mut fixture, session);
        send(&mut fixture, session, AgentUpdate::AgentText(answer.into()));
        send(
            &mut fixture,
            session,
            AgentUpdate::TurnEnded(StopReason::EndTurn),
        );
    }

    assert_eq!(prompts(&fixture.backend, &parent), ["Plan it"]);

    let ended = ChildOutcome::Ended(StopReason::EndTurn);
    let web_result = child_result_prompt(
        &web,
        &repository("web"),
        "Web page",
        TurnOrigin::Orchestrator,
        &ended,
        &ChildState::default(),
        None,
        "web done",
    );
    send(
        &mut fixture,
        &parent,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    assert_eq!(
        last_prompt(&fixture.backend, &parent),
        result_text(&child, TurnOrigin::Orchestrator, &ended, "api done")
    );
    assert_eq!(status(&fixture.app, &parent), Status::Running);

    send(
        &mut fixture,
        &parent,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    assert_eq!(last_prompt(&fixture.backend, &parent), web_result);
    assert_eq!(status(&fixture.app, &parent), Status::Running);

    send(
        &mut fixture,
        &parent,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    assert_eq!(prompts(&fixture.backend, &parent).len(), 3);
    assert_eq!(status(&fixture.app, &parent), Status::Idle);
}

#[test]
fn a_child_result_for_a_detached_parent_waits_for_the_reattach() {
    let Family {
        dir: _dir,
        fixture,
        parent,
        child,
        ..
    } = family();
    let mut restarted = fixture_with(fixture.store.clone());
    drop(fixture);
    select(&mut restarted.app, &restarted.store, child.clone());
    restarted.app.submit_prompt("Add the endpoint").unwrap();
    let request = load_request(&restarted.backend);
    restarted
        .app
        .apply_event(BackendEvent::SessionLoaded {
            request,
            session: child.clone(),
            config: Vec::new(),
        })
        .unwrap();
    send(
        &mut restarted,
        &child,
        AgentUpdate::AgentText("done".into()),
    );

    send(
        &mut restarted,
        &child,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    settle_store(&mut restarted);

    assert!(matches!(
        restarted.backend.calls().last(),
        Some(Call::LoadSession {
            session,
            role: ToolRole::Orchestrator,
            ..
        }) if session == &parent
    ));
    let request = load_request(&restarted.backend);
    assert!(prompts(&restarted.backend, &parent).is_empty());

    restarted
        .app
        .apply_event(BackendEvent::SessionLoaded {
            request,
            session: parent.clone(),
            config: Vec::new(),
        })
        .unwrap();

    assert_eq!(
        prompts(&restarted.backend, &parent),
        [result_text(
            &child,
            TurnOrigin::User,
            &ChildOutcome::Ended(StopReason::EndTurn),
            "done"
        )]
    );
    assert_eq!(status(&restarted.app, &parent), Status::Running);
}

#[test]
fn a_child_without_a_final_message_reports_so() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    send(
        &mut fixture,
        &child,
        AgentUpdate::ToolCall {
            id: ToolCallId::new("t-1"),
            title: "Read main.rs".into(),
            kind: ToolKind::Read,
            status: ToolStatus::Completed,
            content: Vec::new(),
            locations: Vec::new(),
            raw_input: None,
            call_result: None,
            widget: None,
        },
    );

    send(
        &mut fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );

    assert_eq!(
        last_prompt(&fixture.backend, &parent),
        result_text(
            &child,
            TurnOrigin::Orchestrator,
            &ChildOutcome::Ended(StopReason::EndTurn),
            "(no final message)"
        )
    );
}

#[test]
fn a_session_without_a_parent_reports_to_nobody() {
    let Family {
        mut fixture,
        project,
        ..
    } = family();
    let lone = attached_session(&mut fixture, &project, Scope::Repository(repository("web")));
    fixture.app.submit_prompt("Fix the build").unwrap();
    send(&mut fixture, &lone, AgentUpdate::AgentText("fixed".into()));
    let calls = fixture.backend.calls();

    send(
        &mut fixture,
        &lone,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );

    assert_eq!(fixture.backend.calls(), calls);
    assert_eq!(status(&fixture.app, &lone), Status::Idle);
}

#[test]
fn a_child_whose_transcript_is_not_loaded_is_read_from_the_store() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    send(
        &mut fixture,
        &child,
        AgentUpdate::AgentText("from the store".into()),
    );
    fixture.app.unload(&child);
    assert!(
        !fixture
            .store
            .load_records(fixture.store.project_of(&child).unwrap(), child.clone())
            .unwrap()
            .is_empty()
    );

    send(
        &mut fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    settle_store(&mut fixture);

    assert_eq!(
        last_prompt(&fixture.backend, &parent),
        result_text(
            &child,
            TurnOrigin::Orchestrator,
            &ChildOutcome::Ended(StopReason::EndTurn),
            "from the store"
        )
    );
}

#[test]
fn a_first_turn_read_from_the_store_records_its_prompt() {
    let Family {
        mut fixture, child, ..
    } = family();
    send(&mut fixture, &child, AgentUpdate::Notice("heads up".into()));
    fixture.app.unload(&child);

    orchestrate(&mut fixture, &child);

    let session = fixture.app.session(&child).unwrap();
    assert_eq!(session.first_prompt, "Add the endpoint");
}

#[test]
fn a_conversation_read_from_the_store_keeps_its_first_prompt_empty() {
    let Family {
        mut fixture, child, ..
    } = family();
    send(
        &mut fixture,
        &child,
        AgentUpdate::AgentText("earlier".into()),
    );
    fixture.app.unload(&child);

    orchestrate(&mut fixture, &child);

    let session = fixture.app.session(&child).unwrap();
    assert_eq!(session.first_prompt, "");
}

#[test]
fn a_closed_project_keeps_results_without_starting_turns() {
    let Family {
        dir,
        mut fixture,
        project,
        parent,
        child,
    } = family();
    orchestrate(&mut fixture, &child);
    send(&mut fixture, &child, AgentUpdate::AgentText("half".into()));
    fixture.app.close_project(project).unwrap();

    send(
        &mut fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::Cancelled),
    );

    assert!(prompts(&fixture.backend, &parent).is_empty());
    assert_eq!(deferred(&fixture.app, &parent), 1);
    assert_eq!(status(&fixture.app, &parent), Status::Idle);

    fixture.open(&at(dir.path()));
    select(&mut fixture.app, &fixture.store, parent.clone());
    fixture.app.submit_prompt("Status?").unwrap();
    send(
        &mut fixture,
        &parent,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );

    assert_eq!(
        prompts(&fixture.backend, &parent),
        [
            "Status?".to_owned(),
            result_text(
                &child,
                TurnOrigin::Orchestrator,
                &ChildOutcome::Ended(StopReason::Cancelled),
                "half"
            )
        ]
    );
}

#[test]
fn a_turn_that_ends_in_a_closed_project_sends_nothing_deferred() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, parent.clone());
    fixture.app.submit_prompt("Plan it").unwrap();
    finish(&mut fixture, &child, "api done");
    fixture.app.close_project(project).unwrap();

    send(
        &mut fixture,
        &parent,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );

    assert_eq!(prompts(&fixture.backend, &parent), ["Plan it"]);
    assert_eq!(deferred(&fixture.app, &parent), 1);
    assert_eq!(status(&fixture.app, &parent), Status::Idle);
}

#[test]
fn closing_a_project_with_a_waiting_child_prompt_starts_no_turn() {
    let Family {
        mut fixture,
        project,
        parent,
        ..
    } = family();
    let (child, _) = unattached_child(&mut fixture, &project, &parent);
    orchestrate(&mut fixture, &child);

    fixture.app.close_project(project).unwrap();

    assert!(prompts(&fixture.backend, &parent).is_empty());
    assert_eq!(deferred(&fixture.app, &parent), 1);
    assert_eq!(status(&fixture.app, &child), Status::Idle);
}

#[test]
fn a_cancelled_turn_reports_but_does_not_drain() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();
    let web = attached_child(&mut fixture, &project, &parent, "web", "Web page");
    select(&mut fixture.app, &fixture.store, parent.clone());
    fixture.app.submit_prompt("Plan it").unwrap();
    finish(&mut fixture, &child, "api done");
    finish(&mut fixture, &web, "web done");

    send(
        &mut fixture,
        &parent,
        AgentUpdate::TurnEnded(StopReason::Cancelled),
    );

    assert_eq!(prompts(&fixture.backend, &parent), ["Plan it"]);
    assert_eq!(deferred(&fixture.app, &parent), 2);

    fixture.app.submit_prompt("Go on").unwrap();
    send(
        &mut fixture,
        &parent,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );

    assert_eq!(
        last_prompt(&fixture.backend, &parent),
        result_text(
            &child,
            TurnOrigin::Orchestrator,
            &ChildOutcome::Ended(StopReason::EndTurn),
            "api done"
        )
    );
    assert_eq!(deferred(&fixture.app, &parent), 1);
}

#[test]
fn a_failed_turn_drains_the_deferred_prompts() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();
    let web = attached_child(&mut fixture, &project, &parent, "web", "Web page");
    select(&mut fixture.app, &fixture.store, parent.clone());
    fixture.app.submit_prompt("Plan it").unwrap();
    finish(&mut fixture, &child, "api done");
    finish(&mut fixture, &web, "web done");
    assert_eq!(deferred(&fixture.app, &parent), 2);

    send(&mut fixture, &parent, AgentUpdate::Failed("boom".into()));

    assert_eq!(
        last_prompt(&fixture.backend, &parent),
        result_text(
            &child,
            TurnOrigin::Orchestrator,
            &ChildOutcome::Ended(StopReason::EndTurn),
            "api done"
        )
    );
    assert_eq!(deferred(&fixture.app, &parent), 1);
}

#[test]
fn a_child_whose_connection_closes_mid_turn_reports_the_failure() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    send(&mut fixture, &child, AgentUpdate::AgentText("half".into()));

    fixture
        .app
        .apply_event(BackendEvent::SessionClosed {
            session: child.clone(),
            error: SessionFailure::RequestFailed("agent crashed".into()),
        })
        .unwrap();

    assert_eq!(
        last_prompt(&fixture.backend, &parent),
        result_text(
            &child,
            TurnOrigin::Orchestrator,
            &ChildOutcome::Failed("connection to the agent closed: agent crashed".into()),
            "half"
        )
    );
    assert_eq!(status(&fixture.app, &child), Status::Failed);
}

#[test]
fn a_child_whose_create_fails_reports_the_failure() {
    let Family {
        mut fixture,
        project,
        parent,
        ..
    } = family();
    let (child, request) = unattached_child(&mut fixture, &project, &parent);
    orchestrate(&mut fixture, &child);

    fixture
        .app
        .apply_event(BackendEvent::RequestFailed {
            request,
            session: child.clone(),
            error: SessionFailure::RequestFailed("agent not found".into()),
        })
        .unwrap();

    assert_eq!(
        last_prompt(&fixture.backend, &parent),
        result_text(
            &child,
            TurnOrigin::Orchestrator,
            &ChildOutcome::Failed("agent not found".into()),
            "(no final message)"
        )
    );
    assert_eq!(status(&fixture.app, &child), Status::Failed);
}

#[test]
fn a_failed_create_outside_a_turn_reports_nothing() {
    let Family {
        mut fixture,
        project,
        parent,
        ..
    } = family();
    let (child, request) = unattached_child(&mut fixture, &project, &parent);

    fixture
        .app
        .apply_event(BackendEvent::RequestFailed {
            request,
            session: child.clone(),
            error: SessionFailure::RequestFailed("agent not found".into()),
        })
        .unwrap();

    assert!(prompts(&fixture.backend, &parent).is_empty());
    assert_eq!(status(&fixture.app, &child), Status::Failed);
}

#[test]
fn a_stopped_queued_child_prompt_reports_a_cancellation() {
    let Family {
        mut fixture,
        project,
        parent,
        ..
    } = family();
    let (child, _) = unattached_child(&mut fixture, &project, &parent);
    orchestrate(&mut fixture, &child);
    select(&mut fixture.app, &fixture.store, child.clone());

    fixture.app.cancel().unwrap();

    assert_eq!(
        last_prompt(&fixture.backend, &parent),
        result_text(
            &child,
            TurnOrigin::Orchestrator,
            &ChildOutcome::Ended(StopReason::Cancelled),
            "(no final message)"
        )
    );
    assert_eq!(status(&fixture.app, &child), Status::Idle);
}

#[test]
fn a_parent_whose_connection_closed_drains_through_a_reattach() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, parent.clone());
    fixture.app.submit_prompt("Plan it").unwrap();
    finish(&mut fixture, &child, "api done");
    assert_eq!(deferred(&fixture.app, &parent), 1);

    fixture
        .app
        .apply_event(BackendEvent::SessionClosed {
            session: parent.clone(),
            error: SessionFailure::RequestFailed("agent crashed".into()),
        })
        .unwrap();

    assert!(matches!(
        fixture.backend.calls().last(),
        Some(Call::LoadSession {
            session,
            role: ToolRole::Orchestrator,
            ..
        }) if session == &parent
    ));
    let request = load_request(&fixture.backend);
    assert_eq!(prompts(&fixture.backend, &parent), ["Plan it"]);

    fixture
        .app
        .apply_event(BackendEvent::SessionLoaded {
            request,
            session: parent.clone(),
            config: Vec::new(),
        })
        .unwrap();

    assert_eq!(
        last_prompt(&fixture.backend, &parent),
        result_text(
            &child,
            TurnOrigin::Orchestrator,
            &ChildOutcome::Ended(StopReason::EndTurn),
            "api done"
        )
    );
    assert_eq!(deferred(&fixture.app, &parent), 0);
    assert_eq!(status(&fixture.app, &parent), Status::Running);
}

#[test]
fn a_parent_whose_new_backend_session_fails_in_a_turn_keeps_its_deferred_prompts() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();
    let web = attached_child(&mut fixture, &project, &parent, "web", "Web page");
    select(&mut fixture.app, &fixture.store, parent.clone());
    fixture.app.submit_prompt("Plan it").unwrap();
    finish(&mut fixture, &child, "api done");
    finish(&mut fixture, &web, "web done");
    assert_eq!(deferred(&fixture.app, &parent), 2);
    fixture
        .app
        .apply_event(BackendEvent::SessionClosed {
            session: parent.clone(),
            error: SessionFailure::RequestFailed("agent crashed".into()),
        })
        .unwrap();
    let request = load_request(&fixture.backend);
    fixture
        .app
        .apply_event(BackendEvent::RequestFailed {
            request,
            session: parent.clone(),
            error: SessionFailure::RequestFailed("gone".into()),
        })
        .unwrap();
    let (request, session, _) = crate::app::test_support::new_session_request(&fixture.backend);
    assert_eq!(session, parent);
    assert_eq!(deferred(&fixture.app, &parent), 1);
    let calls = fixture.backend.calls().len();

    fixture
        .app
        .apply_event(BackendEvent::RequestFailed {
            request,
            session: parent.clone(),
            error: SessionFailure::RequestFailed("no agent".into()),
        })
        .unwrap();

    assert_eq!(status(&fixture.app, &parent), Status::Failed);
    assert_eq!(deferred(&fixture.app, &parent), 1);
    assert_eq!(fixture.backend.calls().len(), calls);
}

#[test]
fn a_generated_prompt_never_jumps_deferred_ones() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();
    let web = attached_child(&mut fixture, &project, &parent, "web", "Web page");
    select(&mut fixture.app, &fixture.store, parent.clone());
    fixture.app.submit_prompt("Plan it").unwrap();
    finish(&mut fixture, &child, "api done");
    finish(&mut fixture, &web, "web done");
    send(
        &mut fixture,
        &parent,
        AgentUpdate::TurnEnded(StopReason::Cancelled),
    );
    assert_eq!(status(&fixture.app, &parent), Status::Idle);

    finish(&mut fixture, &child, "api done again");

    assert_eq!(prompts(&fixture.backend, &parent), ["Plan it"]);
    assert_eq!(deferred(&fixture.app, &parent), 3);

    fixture.app.submit_prompt("Go on").unwrap();
    send(
        &mut fixture,
        &parent,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );

    assert_eq!(
        last_prompt(&fixture.backend, &parent),
        result_text(
            &child,
            TurnOrigin::Orchestrator,
            &ChildOutcome::Ended(StopReason::EndTurn),
            "api done"
        )
    );
    assert_eq!(deferred(&fixture.app, &parent), 2);
}

#[test]
fn a_bmad_child_at_its_plan_gate_reports_that_it_waits() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();

    turn_at_build_plan(&mut fixture, &child, "The plan is written");

    let reported = prompts(&fixture.backend, &parent);
    assert_eq!(reported.len(), 1);
    assert!(
        reported[0].starts_with(&format!(
            "<partitur-event>\nchild waits · api · API endpoint\nsession {child}\n"
        )),
        "{}",
        reported[0]
    );
    assert!(reported[0].contains(" · waits at its build plan\n"));
    assert!(reported[0].contains("The plan is written"));
    assert_eq!(status(&fixture.app, &child), Status::WaitingForYou);
    send(
        &mut fixture,
        &parent,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );

    fixture.app.approve_gate(child.clone()).unwrap();
    assert!(last_prompt(&fixture.backend, &child).ends_with("Plan approved. Build it."));
    send(&mut fixture, &child, AgentUpdate::AgentText("Built".into()));
    send(
        &mut fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );

    let reported = prompts(&fixture.backend, &parent);
    assert_eq!(reported.len(), 2);
    assert!(
        reported[1].starts_with("<partitur-event>\nchild result · "),
        "{}",
        reported[1]
    );
    assert!(reported[1].contains("Built"));
    assert!(!reported[1].contains("The plan is written"));
}

#[test]
fn next_gate_finds_the_oldest_bmad_gate_across_sessions() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();
    let other = attached_child(&mut fixture, &project, &parent, "web", "Web page");
    let gate_at = |fixture: &mut Fixture, session: &SessionId, event, since| {
        fixture
            .app
            .change_session(session.clone(), |gated| {
                gated.workflow = crate::workflow::apply(None, &event, since);
            })
            .unwrap();
    };
    assert_eq!(fixture.app.next_gate(), None);

    gate_at(&mut fixture, &child, build_plan_gate().into(), 30);
    assert_eq!(fixture.app.next_gate(), Some(child.clone()));
    let review = bmad_v6_12::Event::RequestReviewVerdict {
        story: "1.2".into(),
        verdict: bmad_v6_12::ReviewVerdict::Approved,
        path: "reviews/1.2.md".into(),
    };
    gate_at(&mut fixture, &other, review.into(), 10);
    let design = crate::SuperpowersV7Event::RequestDesignApproval {
        path: "design.md".into(),
    };
    gate_at(&mut fixture, &parent, design.into(), 20);

    assert_eq!(fixture.app.next_gate(), Some(other));
}

#[test]
fn child_reports_agent_turn_to_parent() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    finish(&mut fixture, &child, "started");
    send(
        &mut fixture,
        &parent,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );

    send(&mut fixture, &child, AgentUpdate::TurnStarted);
    send(
        &mut fixture,
        &child,
        AgentUpdate::AgentText("all green".into()),
    );
    send(
        &mut fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );

    assert_eq!(
        last_prompt(&fixture.backend, &parent),
        result_text(
            &child,
            TurnOrigin::Agent,
            &ChildOutcome::Ended(StopReason::EndTurn),
            "all green"
        )
    );
    assert_eq!(status(&fixture.app, &child), Status::Idle);
}

#[test]
fn generated_prompt_waits_for_agent_turn() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    finish(&mut fixture, &child, "started");
    send(&mut fixture, &child, AgentUpdate::TurnStarted);

    let answer = call_send_to_child(&mut fixture, &parent, &child, "Also add tests");

    assert_eq!(
        answer,
        Ok(format!(
            "prompt queued for child {child}; it goes out when the child is free"
        ))
    );
    assert_eq!(prompts(&fixture.backend, &child), ["Add the endpoint"]);

    send(
        &mut fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );

    assert_eq!(
        prompts(&fixture.backend, &child),
        ["Add the endpoint", "Also add tests"]
    );
}

// Archiving an orchestrator with its children.

#[test]
fn archiving_an_orchestrator_archives_and_stops_its_children() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();
    let grandchild = attached_child(&mut fixture, &project, &child, "web", "Web page");
    orchestrate(&mut fixture, &child);

    fixture.app.archive(parent.clone()).unwrap();

    let mark = fixture.app.session(&parent).unwrap().archived;
    assert!(mark.is_some());
    assert_eq!(fixture.app.session(&child).unwrap().archived, mark);
    assert_eq!(fixture.app.session(&grandchild).unwrap().archived, mark);
    assert_eq!(
        fixture.backend.calls().last(),
        Some(&Call::Cancel {
            session: child.clone()
        })
    );
    let stored = fixture.store.load_sessions(project).unwrap();
    assert!(stored.iter().all(|session| session.archived == mark));

    fixture.app.restore(parent.clone()).unwrap();

    assert_eq!(fixture.app.session(&parent).unwrap().archived, None);
    assert_eq!(fixture.app.session(&child).unwrap().archived, None);
    assert_eq!(fixture.app.session(&grandchild).unwrap().archived, None);
}

#[test]
fn a_child_cannot_be_archived_or_restored_alone() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();

    assert!(matches!(
        fixture.app.archive(child.clone()),
        Err(AppError::ArchiveChild(id)) if id == child
    ));
    assert_eq!(fixture.app.session(&child).unwrap().archived, None);

    fixture.app.archive(parent).unwrap();

    assert!(matches!(
        fixture.app.restore(child.clone()),
        Err(AppError::ArchiveChild(id)) if id == child
    ));
    assert!(fixture.app.session(&child).unwrap().archived.is_some());
}

#[test]
fn a_child_is_refused_as_a_child_before_its_archive_mark_is_looked_at() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();

    assert!(matches!(
        fixture.app.restore(child.clone()),
        Err(AppError::ArchiveChild(id)) if id == child
    ));
    assert!(matches!(
        fixture.app.archive_summary(&child),
        Err(AppError::ArchiveChild(id)) if id == child
    ));

    fixture.app.archive(parent).unwrap();

    assert!(matches!(
        fixture.app.archive(child.clone()),
        Err(AppError::ArchiveChild(id)) if id == child
    ));
    assert!(matches!(
        fixture.app.archive_summary(&child),
        Err(AppError::ArchiveChild(id)) if id == child
    ));
}

#[test]
fn an_archived_child_cannot_be_deleted_alone() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();

    fixture.app.archive(parent).unwrap();

    assert!(matches!(
        fixture.app.delete(child.clone(), &[]),
        Err(AppError::DeleteChild(id)) if id == child
    ));
    assert!(matches!(
        fixture.app.delete_summary(&child),
        Err(AppError::DeleteChild(id)) if id == child
    ));
}

#[test]
fn refusing_the_summary_of_a_child_reads_nothing_from_git() {
    let Family {
        mut fixture, child, ..
    } = family();
    let worktree = at("/wt/api-endpoint");
    fixture
        .app
        .change_session(child.clone(), |made| {
            made.workspace = crate::session::Workspace::Worktree {
                branch: "feat/x".into(),
                base: "main".into(),
                fetched: false,
                path: worktree.clone(),
            };
        })
        .unwrap();

    let refused = fixture.app.delete_summary(&child);

    assert!(matches!(refused, Err(AppError::DeleteChild(id)) if id == child));
    assert!(fixture.git.calls().is_empty());
    assert_eq!(fixture.git.waiting(), 0);
}

#[test]
fn a_child_result_waits_while_its_orchestrator_is_archived() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    send(&mut fixture, &child, AgentUpdate::AgentText("half".into()));
    fixture.app.archive(parent.clone()).unwrap();

    send(
        &mut fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::Cancelled),
    );

    assert!(prompts(&fixture.backend, &parent).is_empty());
    assert_eq!(deferred(&fixture.app, &parent), 1);
    assert_eq!(status(&fixture.app, &parent), Status::Idle);
}

#[test]
fn restoring_the_shown_session_checks_the_env_card_before_the_results_that_waited_go_out() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    fixture
        .app
        .change_session(parent.clone(), |shown| {
            shown.scope = Scope::Repository(repository("api"));
        })
        .unwrap();
    orchestrate(&mut fixture, &child);
    send(&mut fixture, &child, AgentUpdate::AgentText("half".into()));
    fixture.app.archive(parent.clone()).unwrap();
    send(
        &mut fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::Cancelled),
    );
    assert_eq!(deferred(&fixture.app, &parent), 1);
    select(&mut fixture.app, &fixture.store, parent.clone());
    fixture.app.set_env_open(true);
    assert_eq!(fixture.git.waiting(), 0);
    fixture.backend.fail_next_call();

    let refused = fixture.app.restore(parent);

    assert!(matches!(refused, Err(AppError::Backend(_))));
    assert_eq!(fixture.git.waiting(), 1);
}

#[test]
fn restoring_sends_the_result_that_waited() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    send(&mut fixture, &child, AgentUpdate::AgentText("half".into()));
    fixture.app.archive(parent.clone()).unwrap();
    send(
        &mut fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::Cancelled),
    );

    fixture.app.restore(parent.clone()).unwrap();

    assert_eq!(
        prompts(&fixture.backend, &parent),
        [result_text(
            &child,
            TurnOrigin::Orchestrator,
            &ChildOutcome::Ended(StopReason::Cancelled),
            "half"
        )]
    );
    assert_eq!(deferred(&fixture.app, &parent), 0);
    assert_eq!(status(&fixture.app, &parent), Status::Running);
}

#[test]
fn restoring_in_a_closed_project_sends_nothing_deferred() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    fixture.app.archive(parent.clone()).unwrap();
    send(
        &mut fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::Cancelled),
    );
    fixture.app.close_project(project).unwrap();

    fixture.app.restore(parent.clone()).unwrap();

    assert!(prompts(&fixture.backend, &parent).is_empty());
    assert_eq!(deferred(&fixture.app, &parent), 1);
}

#[test]
fn the_archive_summary_counts_children_and_shows_them_running() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();
    attached_child(&mut fixture, &project, &child, "web", "Web page");
    fixture
        .app
        .change_session(parent.clone(), |done| done.status = Status::Idle)
        .unwrap();
    orchestrate(&mut fixture, &child);

    let summary = fixture.app.archive_summary(&parent).unwrap();

    assert!(summary.orchestrator);
    assert_eq!(summary.children, 2);
    assert!(summary.stops);
    assert_eq!(summary.status, Status::Running);
    assert!(matches!(
        fixture.app.archive_summary(&child),
        Err(AppError::ArchiveChild(id)) if id == child
    ));
}

#[test]
fn the_archive_summary_of_an_idle_orchestrator_with_idle_children() {
    let Family {
        mut fixture,
        parent,
        ..
    } = family();
    fixture
        .app
        .change_session(parent.clone(), |done| done.status = Status::Idle)
        .unwrap();

    let summary = fixture.app.archive_summary(&parent).unwrap();

    assert_eq!(summary.children, 1);
    assert!(!summary.stops);
    assert_eq!(summary.status, Status::Idle);
}

#[test]
fn restoring_before_the_stopped_turn_ends_sends_nothing_into_it() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, parent.clone());
    fixture.app.submit_prompt("Plan it").unwrap();
    finish(&mut fixture, &child, "api done");
    assert_eq!(deferred(&fixture.app, &parent), 1);
    fixture.app.archive(parent.clone()).unwrap();

    fixture.app.restore(parent.clone()).unwrap();

    assert_eq!(prompts(&fixture.backend, &parent), ["Plan it"]);
    assert_eq!(deferred(&fixture.app, &parent), 1);
    assert_eq!(status(&fixture.app, &parent), Status::Running);
}

#[test]
fn a_failed_stop_saves_the_family_live_and_sends_what_it_held() {
    let Family {
        mut fixture,
        project,
        parent,
        ..
    } = family();
    let (waiting, _) = unattached_child(&mut fixture, &project, &parent);
    orchestrate(&mut fixture, &waiting);
    let running = attached_child(&mut fixture, &project, &parent, "web", "Web page");
    orchestrate(&mut fixture, &running);

    fixture.backend.fail_next_call();
    let refused = fixture.app.archive(parent.clone());

    assert!(matches!(
        refused,
        Err(AppError::Backend(
            crate::backend::BackendError::Unavailable(_)
        ))
    ));
    let stored = fixture.store.load_sessions(project).unwrap();
    assert!(stored.iter().all(|session| session.archived.is_none()));
    assert_eq!(deferred(&fixture.app, &parent), 0);
    assert_eq!(prompts(&fixture.backend, &parent).len(), 1);
    assert_eq!(status(&fixture.app, &parent), Status::Running);
}

// Deleting an orchestrator with its children.

#[test]
fn deleting_an_orchestrator_deletes_and_closes_its_children() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();
    let grandchild = attached_child(&mut fixture, &project, &child, "web", "Web page");
    orchestrate(&mut fixture, &child);
    send(&mut fixture, &child, AgentUpdate::AgentText("half".into()));
    for member in [&parent, &child, &grandchild] {
        fixture
            .app
            .record(
                member,
                &TranscriptRecord::Notice("kept until deleted".into()),
            )
            .unwrap();
        assert!(fixture.store.has_records(member));
    }

    fixture.app.delete(parent.clone(), &[]).unwrap();

    assert_eq!(
        closed(&fixture.backend),
        [parent.clone(), child.clone(), grandchild.clone()]
    );
    assert!(fixture.store.load_sessions(project).unwrap().is_empty());
    for member in [&parent, &child, &grandchild] {
        assert!(fixture.app.session(member).is_err());
        assert!(!fixture.store.has_records(member));
    }
    let calls = fixture.backend.calls().len();
    send(
        &mut fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::Cancelled),
    );
    assert_eq!(fixture.backend.calls().len(), calls);
    assert!(fixture.app.nothing_deferred());
}

#[test]
fn a_child_cannot_be_deleted_alone() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();

    let refused = fixture.app.delete(child.clone(), &[]);

    assert!(matches!(&refused, Err(AppError::DeleteChild(id)) if *id == child));
    assert_eq!(
        refused.unwrap_err().to_string(),
        "delete the orchestrator: a child session is deleted with it"
    );
    assert!(fixture.app.session(&child).is_ok());
    assert_eq!(fixture.store.load_sessions(project).unwrap().len(), 2);
    assert!(closed(&fixture.backend).is_empty());
    assert!(matches!(
        fixture.app.delete_summary(&child),
        Err(AppError::DeleteChild(id)) if id == child
    ));
    assert!(fixture.app.session(&parent).is_ok());
}

#[test]
fn held_results_and_proposals_go_with_the_orchestrator_and_spare_others() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();
    let other = attached_session(&mut fixture, &project, Scope::Project);
    let other_child = attached_child(&mut fixture, &project, &other, "web", "Web page");
    fixture.app.select_session(other.clone()).unwrap();
    fixture.app.submit_prompt("Again").unwrap();
    let other_proposal = propose_now(&mut fixture, &other, two_children());
    finish(&mut fixture, &other_child, "web done");
    fixture.app.select_session(parent.clone()).unwrap();
    fixture.app.submit_prompt("Plan more").unwrap();
    propose_now(&mut fixture, &parent, two_children());
    finish(&mut fixture, &child, "api done");
    assert_eq!(deferred(&fixture.app, &parent), 1);
    assert_eq!(deferred(&fixture.app, &other), 1);

    fixture.app.delete(parent.clone(), &[]).unwrap();

    assert_eq!(deferred(&fixture.app, &parent), 0);
    assert!(!fixture.app.awaits_decision(&parent));
    assert_eq!(deferred(&fixture.app, &other), 1);
    assert_eq!(proposal_id(&fixture.app, &other), other_proposal);
    assert_eq!(fixture.app.current_session(), None);
    send(
        &mut fixture,
        &other,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    assert!(last_prompt(&fixture.backend, &other).contains("web done"));
}

#[test]
fn the_delete_summary_counts_the_children_of_an_archived_orchestrator() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();
    attached_child(&mut fixture, &project, &child, "web", "Web page");
    fixture.app.archive(parent.clone()).unwrap();

    let summary = fixture.app.delete_summary(&parent).unwrap();

    assert!(summary.orchestrator);
    assert_eq!(summary.children, 2);
    assert!(!summary.stops);
}

#[test]
fn a_title_proposal_waits_behind_a_child_result() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, parent.clone());
    fixture.app.submit_prompt("Plan it").unwrap();
    orchestrate(&mut fixture, &child);
    send(
        &mut fixture,
        &child,
        AgentUpdate::AgentText("api done".into()),
    );
    send(
        &mut fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );

    let answer = call_propose_title(&mut fixture, &child, "Auth endpoint");

    assert_eq!(answer, Ok("sent to the orchestrator".to_owned()));
    assert_eq!(prompts(&fixture.backend, &parent), ["Plan it"]);
    let ended = ChildOutcome::Ended(StopReason::EndTurn);
    send(
        &mut fixture,
        &parent,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    assert_eq!(
        last_prompt(&fixture.backend, &parent),
        result_text(&child, TurnOrigin::Orchestrator, &ended, "api done")
    );
    send(
        &mut fixture,
        &parent,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    assert_eq!(
        last_prompt(&fixture.backend, &parent),
        proposal_text(&child, "Auth endpoint", false)
    );
}

/// Starts a turn of the family's orchestrator, so what reaches it waits.
fn busy(fixture: &mut Fixture, parent: &SessionId) {
    select(&mut fixture.app, &fixture.store, parent.clone());
    fixture.app.submit_prompt("Plan it").unwrap();
}

#[test]
fn a_newer_proposal_replaces_one_that_waits() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    busy(&mut fixture, &parent);

    call_propose_title(&mut fixture, &child, "First").unwrap();
    call_propose_title(&mut fixture, &child, "Second").unwrap();
    send(
        &mut fixture,
        &parent,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );

    assert_eq!(
        last_prompt(&fixture.backend, &parent),
        proposal_text(&child, "Second", false)
    );
    send(
        &mut fixture,
        &parent,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    assert_eq!(prompts(&fixture.backend, &parent).len(), 2);
}

#[test]
fn proposals_of_two_children_both_wait() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();
    let web = attached_child(&mut fixture, &project, &parent, "web", "Web page");
    busy(&mut fixture, &parent);

    call_propose_title(&mut fixture, &child, "Auth endpoint").unwrap();
    call_propose_title(&mut fixture, &web, "Login page").unwrap();
    send(
        &mut fixture,
        &parent,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    send(
        &mut fixture,
        &parent,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );

    let sent = prompts(&fixture.backend, &parent);
    assert_eq!(sent.len(), 3);
    assert_eq!(sent[1], proposal_text(&child, "Auth endpoint", false));
    assert!(
        sent[2].starts_with("<partitur-event>\ntitle proposal · web · Web page"),
        "{}",
        sent[2]
    );
}

#[test]
fn a_waiting_proposal_reads_the_title_when_it_goes_out() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    busy(&mut fixture, &parent);
    call_propose_title(&mut fixture, &child, "Auth endpoint").unwrap();

    fixture.app.rename_session(child.clone(), "Mine").unwrap();
    send(
        &mut fixture,
        &parent,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );

    let expected = TitleProposal {
        title: "Mine".into(),
        ..api_proposal(&child, "Auth endpoint", true)
    };
    assert_eq!(
        last_prompt(&fixture.backend, &parent),
        title_proposal_prompt(&expected)
    );
    assert_eq!(
        fixture.app.loaded(&parent).entries().last(),
        Some(&Entry::TitleProposal(expected))
    );
}

#[test]
fn a_waiting_proposal_whose_child_is_gone_goes_out_as_made() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    busy(&mut fixture, &parent);
    call_propose_title(&mut fixture, &child, "Auth endpoint").unwrap();

    let kept = fixture
        .app
        .sessions
        .all()
        .iter()
        .filter(|session| session.id != child)
        .cloned()
        .collect();
    fixture.app.sessions.replace(kept);
    send(
        &mut fixture,
        &parent,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );

    assert_eq!(
        last_prompt(&fixture.backend, &parent),
        proposal_text(&child, "Auth endpoint", false)
    );
}

/// The step the tree shows for a superpowers child that works on task 4 inline.
const TASK_FOUR: &str = "execute · task 4";

const QUESTION_FOOTER: &str = "Answer with send_to_child(session_id, prompt); the prompt is the child's answer. Ask the user with ask_user first when the user should answer.";

#[test]
fn checkpoint_in_a_child_reports_child_waits() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    at_task_four(&mut fixture, &child);
    reach_checkpoint(&mut fixture, &child);

    end_with(&mut fixture, &child, "Task 4 is done.");

    assert_eq!(
        last_prompt(&fixture.backend, &parent),
        child_event(
            &format!(
                "child waits · api · API endpoint\nsession {child}\n{CHECKPOINT} · waits at its checkpoint"
            ),
            "Task 4 is done.",
            Some(GATE_FOOTER)
        )
    );
    assert_eq!(
        fixture.app.loaded(&parent).entries().last(),
        Some(&Entry::ChildResult {
            child: child.clone(),
            repository: repository("api"),
            title: "API endpoint".into(),
            origin: TurnOrigin::Orchestrator,
            outcome: ChildOutcome::Ended(StopReason::EndTurn),
            text: "Task 4 is done.".into(),
            state: ChildState {
                step: Some(CHECKPOINT.into()),
                waits: Some(ChildWait::Gate {
                    word: "checkpoint".into(),
                }),
            },
        })
    );
    assert_eq!(status(&fixture.app, &child), Status::WaitingForYou);
    assert_eq!(status(&fixture.app, &parent), Status::Running);
}

#[test]
fn question_in_a_child_reports_child_waits() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    ask_merge_or_pr(&mut fixture, &child);

    end_with(&mut fixture, &child, "Which one?");

    assert_eq!(
        last_prompt(&fixture.backend, &parent),
        child_event(
            &format!(
                "child waits · api · API endpoint\nsession {child}\nasks: Merge or PR?\noptions: Merge · PR"
            ),
            "Which one?",
            Some(QUESTION_FOOTER)
        )
    );
    assert_eq!(
        call_tool(
            &mut fixture,
            &parent,
            OrchestratorTool::GetChildResult {
                child: child.clone()
            }
        ),
        Ok(format!(
            "child {child} · waiting for you\nasks: Merge or PR?\noptions: Merge · PR\n\nWhich one?"
        ))
    );
}

#[test]
fn a_question_of_a_child_in_a_workflow_names_its_step() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    at_task_four(&mut fixture, &child);
    ask_merge_or_pr(&mut fixture, &child);

    end_with(&mut fixture, &child, "Which one?");

    assert_eq!(
        last_prompt(&fixture.backend, &parent),
        child_event(
            &format!(
                "child waits · api · API endpoint\nsession {child}\n{TASK_FOUR} · asks: Merge or PR?\noptions: Merge · PR"
            ),
            "Which one?",
            Some(QUESTION_FOOTER)
        )
    );
}

#[test]
fn gate_and_question_report_as_question() {
    let Family {
        mut fixture, child, ..
    } = family();
    orchestrate(&mut fixture, &child);
    at_task_four(&mut fixture, &child);
    reach_checkpoint(&mut fixture, &child);
    ask_merge_or_pr(&mut fixture, &child);
    // The question is read from the child's transcript, which its callers load.
    fixture.app.unload(&child);
    fixture.app.start_load(&child).unwrap();
    settle_store(&mut fixture);

    assert_eq!(
        fixture.app.child_state(&child).unwrap(),
        ChildState {
            step: Some(CHECKPOINT.into()),
            waits: Some(ChildWait::Question(merge_or_pr())),
        }
    );
}

#[test]
fn a_child_without_workflow_or_wait_has_an_empty_state() {
    let Family { fixture, child, .. } = family();

    assert_eq!(
        fixture.app.child_state(&child).unwrap(),
        ChildState::default()
    );
    assert!(matches!(
        fixture.app.child_state(&SessionId::new()),
        Err(AppError::UnknownSession(_))
    ));
}

#[test]
fn child_without_live_orchestrator_still_withholds() {
    let parents: [fn(&mut crate::Session); 2] = [
        |parent| parent.archived = Some(crate::Archived { at: 1 }),
        |parent| parent.role = Role::Plain,
    ];
    for change in parents {
        let Family {
            mut fixture,
            parent,
            child,
            ..
        } = family();
        assert!(fixture.app.standing().delegates(&child));
        fixture.app.change_session(parent.clone(), change).unwrap();
        assert!(!fixture.app.standing().delegates(&child));
        orchestrate(&mut fixture, &child);
        reach_checkpoint(&mut fixture, &child);

        end_with(&mut fixture, &child, "Task 4 is done.");

        assert!(prompts(&fixture.backend, &parent).is_empty());
        assert_eq!(deferred(&fixture.app, &parent), 0);
        assert_eq!(status(&fixture.app, &child), Status::WaitingForYou);
    }
}

#[test]
fn only_a_child_of_an_existing_orchestrator_delegates() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();

    assert!(!fixture.app.standing().delegates(&parent));
    assert!(!fixture.app.standing().delegates(&SessionId::new()));
    fixture
        .app
        .change_session(child.clone(), |orphan| {
            orphan.role = Role::Child {
                parent: SessionId::new(),
            };
        })
        .unwrap();
    assert!(!fixture.app.standing().delegates(&child));
}

#[test]
fn a_failed_turn_at_a_gate_reports_a_child_result_with_its_step() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    at_task_four(&mut fixture, &child);
    reach_checkpoint(&mut fixture, &child);
    send(&mut fixture, &child, AgentUpdate::AgentText("Half".into()));

    send(&mut fixture, &child, AgentUpdate::Failed("boom".into()));

    assert_eq!(
        last_prompt(&fixture.backend, &parent),
        child_event(
            &format!(
                "child result · api · API endpoint\nsession {child}\n{CHECKPOINT}\n(failed: boom)"
            ),
            "Half",
            None
        )
    );
}

#[test]
fn child_result_carries_the_step_line() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    at_task_four(&mut fixture, &child);

    end_with(&mut fixture, &child, "Working on it.");

    assert_eq!(
        last_prompt(&fixture.backend, &parent),
        child_event(
            &format!("child result · api · API endpoint\nsession {child}\n{TASK_FOUR}"),
            "Working on it.",
            None
        )
    );
}

/// How many `child waits` prompts started a turn of `parent`, as its stored history holds.
fn waits_recorded(store: &MemoryStore, parent: &SessionId) -> usize {
    store
        .load_records(store.project_of(parent).unwrap(), parent.clone())
        .unwrap()
        .iter()
        .filter(
            |update| matches!(update, TranscriptRecord::ChildResult { state, .. } if state.waits.is_some()),
        )
        .count()
}

/// Lets the orchestrator `parent` run a turn that asks the user "Merge or PR?" and ends.
fn orchestrator_asks(fixture: &mut Fixture, parent: &SessionId) {
    busy(fixture, parent);
    ask_merge_or_pr(fixture, parent);
    end_with(fixture, parent, "Which one?");
    assert_eq!(status(&fixture.app, parent), Status::WaitingForYou);
}

#[test]
fn orchestrator_question_parks_generated_prompts() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrator_asks(&mut fixture, &parent);

    ended_at_checkpoint(&mut fixture, &child);

    assert_eq!(queued_waits(&fixture.app, &parent), [&child]);
    assert_eq!(prompts(&fixture.backend, &parent).len(), 1);
    assert!(fixture.app.question_open(&parent));

    fixture.app.answer_question(parent.clone(), "PR").unwrap();

    assert_eq!(last_prompt(&fixture.backend, &parent), "PR");
    assert_eq!(queued_waits(&fixture.app, &parent), [&child]);

    end_with(&mut fixture, &parent, "Noted.");

    assert_eq!(
        last_prompt(&fixture.backend, &parent),
        checkpoint_wait(&child)
    );
    assert!(queued_waits(&fixture.app, &parent).is_empty());
}

#[test]
fn cancelling_the_orchestrators_question_delivers_the_queue() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrator_asks(&mut fixture, &parent);
    ended_at_checkpoint(&mut fixture, &child);
    assert_eq!(queued_waits(&fixture.app, &parent), [&child]);

    fixture.app.cancel_question(parent.clone()).unwrap();

    assert_eq!(
        last_prompt(&fixture.backend, &parent),
        checkpoint_wait(&child)
    );
    assert!(queued_waits(&fixture.app, &parent).is_empty());
    assert_eq!(status(&fixture.app, &parent), Status::Running);
}

#[test]
fn cancelling_a_question_mid_turn_delivers_nothing_before_the_turn_ends() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    busy(&mut fixture, &parent);
    ask_merge_or_pr(&mut fixture, &parent);
    ended_at_checkpoint(&mut fixture, &child);

    fixture.app.cancel_question(parent.clone()).unwrap();

    assert_eq!(prompts(&fixture.backend, &parent).len(), 1);
    assert_eq!(queued_waits(&fixture.app, &parent), [&child]);

    end_with(&mut fixture, &parent, "Planned.");

    assert_eq!(
        last_prompt(&fixture.backend, &parent),
        checkpoint_wait(&child)
    );
}

#[test]
fn user_deciding_in_the_child_drops_its_queued_wait() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();
    let web = attached_child(&mut fixture, &project, &parent, "web", "Web page");
    busy(&mut fixture, &parent);
    finish(&mut fixture, &child, "Started.");
    at_task_four(&mut fixture, &child);
    reach_checkpoint(&mut fixture, &child);
    end_with(&mut fixture, &child, "Task 4 is done.");
    ended_at_checkpoint(&mut fixture, &web);
    assert_eq!(deferred(&fixture.app, &parent), 3);

    // A wait already queued is not queued again.
    fixture.app.report_waiting_children(&parent).unwrap();
    assert_eq!(queued_waits(&fixture.app, &parent), [&child, &web]);

    fixture.app.approve_gate(child.clone()).unwrap();

    assert_eq!(queued_waits(&fixture.app, &parent), [&web]);
    assert_eq!(deferred(&fixture.app, &parent), 2);
}

#[test]
fn user_answering_in_the_child_drops_its_queued_wait() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    busy(&mut fixture, &parent);
    ended_with_question(&mut fixture, &child);
    assert_eq!(queued_waits(&fixture.app, &parent), [&child]);

    fixture.app.answer_question(child.clone(), "PR").unwrap();

    assert_eq!(deferred(&fixture.app, &parent), 0);
}

#[test]
fn archived_orchestrator_hands_waits_back_to_the_user() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    at_task_four(&mut fixture, &child);
    reach_checkpoint(&mut fixture, &child);
    fixture.app.archive(parent.clone()).unwrap();

    end_with(&mut fixture, &child, "Task 4 is done.");

    assert!(prompts(&fixture.backend, &parent).is_empty());
    assert_eq!(deferred(&fixture.app, &parent), 0);
    assert_eq!(status(&fixture.app, &child), Status::WaitingForYou);

    fixture.app.restore(parent.clone()).unwrap();

    assert_eq!(
        prompts(&fixture.backend, &parent),
        [checkpoint_wait(&child)]
    );
    let since = fixture
        .app
        .session(&child)
        .unwrap()
        .workflow
        .as_ref()
        .unwrap();
    let since = since.gate.as_ref().unwrap().since;
    assert_eq!(
        fixture.app.session(&child).unwrap().wait_reported,
        Some(crate::WaitMark::Gate { since })
    );

    // The wait that went out is not reported again.
    fixture.app.report_waiting_children(&parent).unwrap();

    assert_eq!(prompts(&fixture.backend, &parent).len(), 1);
    assert_eq!(deferred(&fixture.app, &parent), 0);
}

#[test]
fn a_reported_question_is_marked_before_the_gate_and_a_result_marks_nothing() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    finish(&mut fixture, &child, "Started.");
    assert_eq!(fixture.app.session(&child).unwrap().wait_reported, None);
    send(
        &mut fixture,
        &parent,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );

    orchestrate(&mut fixture, &child);
    reach_checkpoint(&mut fixture, &child);
    ask_merge_or_pr(&mut fixture, &child);
    end_with(&mut fixture, &child, "Which one?");

    let asked = fixture
        .app
        .session(&child)
        .unwrap()
        .question
        .clone()
        .unwrap();
    assert_eq!(
        fixture.app.session(&child).unwrap().wait_reported,
        Some(crate::WaitMark::Question(asked))
    );
}

#[test]
fn a_child_in_its_turn_is_not_reported() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    reach_checkpoint(&mut fixture, &child);
    fixture
        .app
        .change_session(parent.clone(), |archived| {
            archived.archived = Some(crate::Archived { at: 1 });
        })
        .unwrap();
    fixture
        .app
        .change_session(parent.clone(), |restored| restored.archived = None)
        .unwrap();

    // Running at its gate.
    fixture.app.report_waiting_children(&parent).unwrap();
    assert!(prompts(&fixture.backend, &parent).is_empty());

    // Waiting for a permission answer in its turn.
    send(&mut fixture, &child, read_request());
    assert_eq!(status(&fixture.app, &child), Status::WaitingForYou);
    fixture.app.report_waiting_children(&parent).unwrap();

    assert!(prompts(&fixture.backend, &parent).is_empty());
    assert_eq!(deferred(&fixture.app, &parent), 0);
}

/// The app loaded again from `store`, after it reported the waiting children as the UI does
/// at start.
fn started(store: &MemoryStore) -> Fixture {
    let mut restarted = fixture_with(store.clone());
    restarted.app.report_waiting_at_start().unwrap();
    settle_store(&mut restarted);
    restarted
}

#[test]
fn wait_survives_restart_once() {
    // Queued while the orchestrator was busy: delivered on load, once.
    let Family {
        dir: _queued_dir,
        mut fixture,
        parent,
        child,
        ..
    } = family();
    busy(&mut fixture, &parent);
    ended_at_checkpoint(&mut fixture, &child);
    assert_eq!(queued_waits(&fixture.app, &parent), [&child]);
    assert_eq!(waits_recorded(&fixture.store, &parent), 0);

    let restarted = started(&fixture.store);
    drop(fixture);

    assert_eq!(waits_recorded(&restarted.store, &parent), 1);
    assert_eq!(status(&restarted.app, &parent), Status::Running);
    let again = started(&restarted.store);
    drop(restarted);
    assert_eq!(waits_recorded(&again.store, &parent), 1);
    assert!(queued_waits(&again.app, &parent).is_empty());

    // Delivered at once: not delivered again on load.
    let Family {
        dir: _delivered_dir,
        mut fixture,
        parent,
        child,
        ..
    } = family();
    ended_at_checkpoint(&mut fixture, &child);
    assert_eq!(waits_recorded(&fixture.store, &parent), 1);

    let restarted = started(&fixture.store);

    assert_eq!(waits_recorded(&restarted.store, &parent), 1);
    assert!(queued_waits(&restarted.app, &parent).is_empty());
    assert_eq!(status(&restarted.app, &parent), Status::Interrupted);

    // Waiting from an older version, which held the wait for the user: delivered on load.
    let Family {
        dir: _older_dir,
        mut fixture,
        parent,
        child,
        ..
    } = family();
    fixture
        .app
        .change_session(parent.clone(), |older| older.role = Role::Plain)
        .unwrap();
    ended_at_checkpoint(&mut fixture, &child);
    fixture
        .app
        .change_session(parent.clone(), |older| older.role = Role::Orchestrator)
        .unwrap();
    assert_eq!(waits_recorded(&fixture.store, &parent), 0);

    let restarted = started(&fixture.store);

    assert_eq!(waits_recorded(&restarted.store, &parent), 1);
    assert_eq!(status(&restarted.app, &parent), Status::Running);
}

#[test]
fn a_child_interrupted_at_its_gate_is_not_reported_on_load() {
    let Family {
        dir: _dir,
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    reach_checkpoint(&mut fixture, &child);

    let restarted = started(&fixture.store);

    assert_eq!(status(&restarted.app, &child), Status::Interrupted);
    assert_eq!(waits_recorded(&restarted.store, &parent), 0);
    assert!(queued_waits(&restarted.app, &parent).is_empty());
}

#[test]
fn dismissing_a_stopped_childs_question_sends_what_it_holds() {
    let Family {
        mut fixture, child, ..
    } = family();
    orchestrate(&mut fixture, &child);
    ask_merge_or_pr(&mut fixture, &child);
    fixture
        .app
        .deliver(&child, Generated::FromOrchestrator("Also add tests".into()))
        .unwrap();
    select(&mut fixture.app, &fixture.store, child.clone());
    fixture.app.cancel().unwrap();
    send(
        &mut fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::Cancelled),
    );
    assert_eq!(deferred(&fixture.app, &child), 1);

    fixture.app.cancel_question(child.clone()).unwrap();

    assert_eq!(
        prompts(&fixture.backend, &child),
        ["Add the endpoint", "Also add tests"]
    );
    assert_eq!(deferred(&fixture.app, &child), 0);
}

#[test]
fn a_child_whose_report_fails_at_start_keeps_waiting_and_the_others_go_on() {
    let Family {
        dir: _dir,
        mut fixture,
        project,
        parent,
        child,
    } = family();
    let web = attached_child(&mut fixture, &project, &parent, "web", "Web page");
    busy(&mut fixture, &parent);
    ended_at_checkpoint(&mut fixture, &child);
    ended_at_checkpoint(&mut fixture, &web);
    let mut restarted = fixture_with(fixture.store.clone());
    drop(fixture);
    assert_eq!(waits_recorded(&restarted.store, &parent), 0);
    restarted.store.set_corrupt_updates_of(child.clone());

    restarted.app.report_waiting_at_start().unwrap();
    let reported = apply_store(&mut restarted.app, &restarted.store);

    assert!(
        matches!(
            reported.as_slice(),
            [AppError::Store(crate::store::StoreError::Corrupt { .. })]
        ),
        "{reported:?}"
    );
    assert_eq!(waits_recorded(&restarted.store, &parent), 1);
    let sent = restarted
        .store
        .load_records(restarted.store.project_of(&parent).unwrap(), parent.clone())
        .unwrap();
    assert!(sent.iter().any(
        |update| matches!(update, TranscriptRecord::ChildResult { child: waiting, .. } if waiting == &web)
    ));
    assert_eq!(status(&restarted.app, &child), Status::WaitingForYou);
    assert_eq!(restarted.app.session(&child).unwrap().wait_reported, None);
    assert!(queued_waits(&restarted.app, &parent).is_empty());
}

#[test]
fn delegated_only_with_live_orchestrator() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    assert!(!fixture.app.waits_for_orchestrator(&SessionId::new()));
    orchestrate(&mut fixture, &child);
    at_task_four(&mut fixture, &child);
    reach_checkpoint(&mut fixture, &child);
    // At its gate in its turn, the child does not wait yet.
    assert!(!fixture.app.waits_for_orchestrator(&child));

    end_with(&mut fixture, &child, "Task 4 is done.");
    assert!(fixture.app.waits_for_orchestrator(&child));
    assert!(!fixture.app.waits_for_orchestrator(&parent));

    fixture.app.archive(parent.clone()).unwrap();
    assert!(!fixture.app.waits_for_orchestrator(&child));
}

#[test]
fn a_child_asking_a_permission_at_its_gate_waits_for_the_user() {
    let Family {
        mut fixture, child, ..
    } = family();
    orchestrate(&mut fixture, &child);
    at_task_four(&mut fixture, &child);
    reach_checkpoint(&mut fixture, &child);

    send(&mut fixture, &child, read_request());

    assert_eq!(status(&fixture.app, &child), Status::WaitingForYou);
    assert!(fixture.app.gate_open(&child).is_some());
    assert!(!fixture.app.waits_for_orchestrator(&child));
    let node = tree_node(&fixture.app, &child);
    assert!(!node.delegated);
    assert!(node.attention);
}

#[test]
fn a_child_with_a_question_waits_for_its_orchestrator_and_one_without_a_wait_does_not() {
    let Family {
        mut fixture, child, ..
    } = family();
    orchestrate(&mut fixture, &child);
    ask_merge_or_pr(&mut fixture, &child);
    end_with(&mut fixture, &child, "Merge or PR?");
    assert!(fixture.app.gate_open(&child).is_none());
    assert!(fixture.app.waits_for_orchestrator(&child));

    let Family {
        mut fixture, child, ..
    } = family();
    fixture
        .app
        .change_session(child.clone(), |waiting| {
            waiting.status = Status::WaitingForYou;
        })
        .unwrap();
    assert!(!fixture.app.waits_for_orchestrator(&child));
}

#[test]
fn delegated_child_shows_in_the_tree_and_its_view() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    at_task_four(&mut fixture, &child);
    reach_checkpoint(&mut fixture, &child);
    end_with(&mut fixture, &child, "Task 4 is done.");

    let node = tree_node(&fixture.app, &child);
    assert!(node.delegated);
    assert!(!node.attention);
    assert!(!node.step.as_ref().unwrap().gate_waiting);
    assert!(!tree_node(&fixture.app, &parent).attention);
    select(&mut fixture.app, &fixture.store, parent.clone());
    let view = fixture.app.session_view().unwrap();
    assert!(!view.delegated);
    assert!(!view.attention);
    assert!(view.children[0].delegated);
    select(&mut fixture.app, &fixture.store, child.clone());
    assert!(fixture.app.session_view().unwrap().delegated);

    // A parent that is no longer an orchestrator hands the gate back to the user.
    fixture
        .app
        .change_session(parent.clone(), |plain| plain.role = Role::Plain)
        .unwrap();
    let node = tree_node(&fixture.app, &child);
    assert!(!node.delegated);
    assert!(node.attention);
    assert!(node.step.as_ref().unwrap().gate_waiting);
    assert!(tree_node(&fixture.app, &parent).attention);
    assert!(!fixture.app.session_view().unwrap().delegated);
}

#[test]
fn next_gate_skips_delegated_children() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    at_task_four(&mut fixture, &child);
    reach_checkpoint(&mut fixture, &child);
    end_with(&mut fixture, &child, "Task 4 is done.");

    assert_eq!(fixture.app.next_gate(), None);

    fixture
        .app
        .change_session(parent, |plain| plain.role = Role::Plain)
        .unwrap();
    assert_eq!(fixture.app.next_gate(), Some(child));
}

/// A request `id` titled `title` to read a file, offering `Allow` and `Reject`.
fn asking(id: u64, title: &str) -> AgentUpdate {
    AgentUpdate::PermissionRequested {
        id: PermissionId(id),
        tool_call_id: ToolCallId::new(format!("t-{id}")),
        title: title.into(),
        kind: ToolKind::Read,
        options: asked_options(),
        name: None,
        locations: Vec::new(),
        partitur_tool: false,
        command: None,
    }
}

/// The options [`asking`] offers.
fn asked_options() -> Vec<PermissionOption> {
    vec![
        PermissionOption {
            id: PermissionOptionId::new("allow"),
            name: "Allow".into(),
            kind: PermissionKind::AllowOnce,
        },
        PermissionOption {
            id: PermissionOptionId::new("reject"),
            name: "Reject".into(),
            kind: PermissionKind::RejectOnce,
        },
    ]
}

/// The waiting requests of `parent`'s children as `(child, permission, title)`.
fn child_asks(app: &App, parent: &SessionId) -> Vec<(SessionId, u64, String)> {
    app.child_permissions(parent)
        .into_iter()
        .map(|asked| (asked.child, asked.permission.0, asked.title))
        .collect()
}

/// The first title asked of the user for each session of `app` and each of `forgotten`, which
/// `app` no longer knows, as `(session, title)`, for the sessions with one; read from the
/// asked requests as they are kept, whether or not they still wait.
fn asked_titles(app: &App, forgotten: &[&SessionId]) -> Vec<(SessionId, String)> {
    app.sessions
        .all()
        .iter()
        .map(|session| &session.id)
        .chain(forgotten.iter().copied())
        .filter_map(|session| {
            let title = app.permissions.asked_title(session)?;
            Some((session.clone(), title.to_owned()))
        })
        .collect()
}

#[test]
fn child_permissions_lists_waiting_requests_of_children() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    assert!(fixture.app.child_permissions(&parent).is_empty());

    send(&mut fixture, &child, asking(1, "Read src/x.rs"));

    assert_eq!(
        fixture.app.child_permissions(&parent),
        vec![crate::ChildPermission {
            child: child.clone(),
            repository: "api".into(),
            permission: PermissionId(1),
            title: "Read src/x.rs".into(),
            options: asked_options(),
        }]
    );
    // Only the requests of its own children.
    assert!(fixture.app.child_permissions(&child).is_empty());
    assert!(fixture.app.child_permissions(&SessionId::new()).is_empty());
    // A child asking still marks its orchestrator.
    assert!(!tree_node(&fixture.app, &child).delegated);
    assert!(tree_node(&fixture.app, &parent).attention);
    // The orchestrator's view carries them.
    select(&mut fixture.app, &fixture.store, parent.clone());
    assert_eq!(
        fixture.app.session_view().unwrap().child_permissions,
        fixture.app.child_permissions(&parent)
    );

    fixture
        .app
        .answer_permission(
            child.clone(),
            PermissionId(1),
            Some(PermissionOptionId::new("allow")),
        )
        .unwrap();
    assert!(fixture.app.child_permissions(&parent).is_empty());
    assert_eq!(fixture.app.permissions.asked_of_all().count(), 0);
    assert!(asked_titles(&fixture.app, &[]).is_empty());
}

#[test]
fn child_permissions_come_oldest_first_and_leave_once_settled() {
    let Family {
        mut fixture,
        project,
        parent,
        child: api,
        ..
    } = family();
    let web = attached_child(&mut fixture, &project, &parent, "web", "Web page");
    orchestrate(&mut fixture, &api);
    orchestrate(&mut fixture, &web);
    send(&mut fixture, &web, asking(1, "Read web.rs"));
    send(&mut fixture, &api, asking(1, "Read api.rs"));
    send(&mut fixture, &api, asking(2, "Read lib.rs"));
    let ask = |session: &SessionId, id: u64, title: &str| (session.clone(), id, title.to_owned());
    assert_eq!(
        child_asks(&fixture.app, &parent),
        [
            ask(&web, 1, "Read web.rs"),
            ask(&api, 1, "Read api.rs"),
            ask(&api, 2, "Read lib.rs"),
        ]
    );
    assert_eq!(fixture.app.child_permissions(&parent)[0].repository, "web");

    // Answering one leaves the others, and the same request asked again comes last.
    fixture
        .app
        .answer_permission(api.clone(), PermissionId(1), None)
        .unwrap();
    send(&mut fixture, &api, asking(1, "Write api.rs"));
    assert_eq!(
        child_asks(&fixture.app, &parent),
        [
            ask(&web, 1, "Read web.rs"),
            ask(&api, 2, "Read lib.rs"),
            ask(&api, 1, "Write api.rs"),
        ]
    );

    // A request outlasts a turn that ended normally, and leaves with one cancelled.
    send(
        &mut fixture,
        &web,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    assert_eq!(
        child_asks(&fixture.app, &parent)[0],
        ask(&web, 1, "Read web.rs")
    );
    send(
        &mut fixture,
        &web,
        AgentUpdate::TurnEnded(StopReason::Cancelled),
    );
    orchestrate(&mut fixture, &web);
    send(&mut fixture, &web, asking(1, "Edit web.rs"));
    assert_eq!(
        child_asks(&fixture.app, &parent),
        [
            ask(&api, 2, "Read lib.rs"),
            ask(&api, 1, "Write api.rs"),
            ask(&web, 1, "Edit web.rs"),
        ]
    );

    // A forgotten child takes its requests along.
    fixture.app.forget(std::slice::from_ref(&api));
    assert_eq!(
        child_asks(&fixture.app, &parent),
        [ask(&web, 1, "Edit web.rs")]
    );
    assert_eq!(fixture.app.permissions.asked_of_all().count(), 1);
    assert_eq!(
        asked_titles(&fixture.app, &[&api]),
        [(web.clone(), "Edit web.rs".to_owned())]
    );
}

/// A child of the family whose turn, started by its orchestrator, ended normally while its
/// request `Read api.rs` still waits; its result has reached the orchestrator.
fn ended_with_a_request_open() -> Family {
    let family = family();
    let (mut fixture, child) = (family.fixture, family.child);
    orchestrate(&mut fixture, &child);
    send(&mut fixture, &child, asking(1, "Read api.rs"));
    send(
        &mut fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    assert_eq!(status(&fixture.app, &child), Status::WaitingForYou);
    Family {
        fixture,
        child,
        ..family
    }
}

#[test]
fn a_deferred_prompt_waits_for_a_request_kept_open_after_the_turn() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    orchestrate(&mut fixture, &child);
    assert_eq!(deferred(&fixture.app, &child), 1);
    send(&mut fixture, &child, asking(1, "Read api.rs"));

    send(
        &mut fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    assert_eq!(deferred(&fixture.app, &child), 1);
    assert_eq!(prompts(&fixture.backend, &child).len(), 1);
    assert_eq!(
        child_asks(&fixture.app, &parent),
        [(child.clone(), 1, "Read api.rs".to_owned())]
    );

    fixture
        .app
        .answer_permission(child.clone(), PermissionId(1), None)
        .unwrap();

    assert_eq!(deferred(&fixture.app, &child), 0);
    assert_eq!(prompts(&fixture.backend, &child).len(), 2);
    assert_eq!(status(&fixture.app, &child), Status::Running);
}

#[test]
fn a_prompt_generated_while_a_late_request_waits_goes_out_after_the_answer() {
    let Family {
        mut fixture, child, ..
    } = family();
    finish(&mut fixture, &child, "done");
    send(&mut fixture, &child, asking(1, "Read api.rs"));

    orchestrate(&mut fixture, &child);
    assert_eq!(deferred(&fixture.app, &child), 1);
    fixture
        .app
        .answer_permission(child.clone(), PermissionId(1), None)
        .unwrap();

    assert_eq!(deferred(&fixture.app, &child), 0);
    assert_eq!(prompts(&fixture.backend, &child).len(), 2);
    assert_eq!(status(&fixture.app, &child), Status::Running);
}

#[test]
fn a_close_after_the_turn_ended_with_a_request_open_reports_nothing_more() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = ended_with_a_request_open();
    let reported = prompts(&fixture.backend, &parent).len();

    close(&mut fixture, &child);

    assert_eq!(prompts(&fixture.backend, &parent).len(), reported);
    assert_eq!(status(&fixture.app, &child), Status::Idle);
    assert!(child_asks(&fixture.app, &parent).is_empty());
    assert!(!fixture.app.standing().waits(&child).permission);
}

#[test]
fn a_failed_create_after_the_turn_ended_with_a_request_open_reports_nothing_more() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = ended_with_a_request_open();
    let reported = prompts(&fixture.backend, &parent).len();

    fixture.app.fail_session(&child, "no agent".into()).unwrap();

    assert_eq!(prompts(&fixture.backend, &parent).len(), reported);
    assert_eq!(status(&fixture.app, &child), Status::Failed);
    assert!(child_asks(&fixture.app, &parent).is_empty());
    assert!(!fixture.app.standing().waits(&child).permission);
}

/// Closes the connection of `session` as an agent crash would.
fn close(fixture: &mut Fixture, session: &SessionId) {
    fixture
        .app
        .apply_event(BackendEvent::SessionClosed {
            session: session.clone(),
            error: SessionFailure::RequestFailed("agent crashed".into()),
        })
        .unwrap();
}

#[test]
fn a_close_while_a_late_request_waits_sends_the_prompt_deferred_meanwhile() {
    let Family {
        mut fixture, child, ..
    } = ended_with_a_request_open();
    orchestrate(&mut fixture, &child);
    assert_eq!(deferred(&fixture.app, &child), 1);

    close(&mut fixture, &child);

    assert_eq!(deferred(&fixture.app, &child), 0);
    assert_eq!(status(&fixture.app, &child), Status::Running);
}

#[test]
fn a_close_after_a_stopped_turn_keeps_its_deferred_prompt() {
    let Family {
        mut fixture, child, ..
    } = family();
    orchestrate(&mut fixture, &child);
    orchestrate(&mut fixture, &child);
    send(
        &mut fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::Cancelled),
    );
    send(&mut fixture, &child, asking(1, "Read api.rs"));

    close(&mut fixture, &child);

    assert_eq!(deferred(&fixture.app, &child), 1);
    assert_eq!(status(&fixture.app, &child), Status::Idle);
}

#[test]
fn an_automatic_answer_after_a_stopped_turn_sends_no_deferred_prompt() {
    let Family {
        mut fixture, child, ..
    } = family();
    orchestrate(&mut fixture, &child);
    orchestrate(&mut fixture, &child);
    send(
        &mut fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::Cancelled),
    );
    fixture.app.set_auto_allow(child.clone(), true).unwrap();

    send(&mut fixture, &child, asking(1, "Read api.rs"));

    assert_eq!(responses_to(&fixture, &child), 1);
    assert_eq!(deferred(&fixture.app, &child), 1);
    assert_eq!(prompts(&fixture.backend, &child).len(), 1);
    assert_eq!(status(&fixture.app, &child), Status::Idle);
}

#[test]
fn a_turn_the_agent_starts_while_a_late_request_waits_takes_the_request() {
    let Family {
        mut fixture, child, ..
    } = family();
    finish(&mut fixture, &child, "done");
    send(&mut fixture, &child, asking(1, "Read api.rs"));
    orchestrate(&mut fixture, &child);

    send(&mut fixture, &child, AgentUpdate::TurnStarted);
    assert_eq!(status(&fixture.app, &child), Status::WaitingForYou);
    fixture
        .app
        .answer_permission(child.clone(), PermissionId(1), None)
        .unwrap();

    assert_eq!(status(&fixture.app, &child), Status::Running);
    assert_eq!(deferred(&fixture.app, &child), 1);
    assert_eq!(prompts(&fixture.backend, &child).len(), 1);

    send(
        &mut fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    assert_eq!(deferred(&fixture.app, &child), 0);
    assert_eq!(prompts(&fixture.backend, &child).len(), 2);
}

#[test]
fn a_late_request_partitur_rejects_settles_as_one_the_user_answers() {
    let Family {
        mut fixture, child, ..
    } = family();
    finish(&mut fixture, &child, "done");
    send(&mut fixture, &child, asking(1, "Edit api.rs"));
    orchestrate(&mut fixture, &child);
    assert_eq!(deferred(&fixture.app, &child), 1);

    fixture
        .app
        .reject_permission(child.clone(), PermissionId(1), None, Rejection::by_rule())
        .unwrap();

    assert_eq!(responses_to(&fixture, &child), 1);
    assert!(!fixture.app.standing().waits(&child).permission);
    assert_eq!(deferred(&fixture.app, &child), 0);
    assert_eq!(prompts(&fixture.backend, &child).len(), 2);
    assert_eq!(status(&fixture.app, &child), Status::Running);
}

/// Opens a review of `session` over its commits, as its agent does while it is in a turn.
fn open_review(family: &mut Family, session: &SessionId) {
    crate::app::test_support::git_knows(family, session, "h1", "base", "base");
    crate::app::test_support::request(&mut family.fixture, session, "Adds the endpoint");
    assert!(crate::testing::settle(&mut family.fixture.app, &family.fixture.git).is_empty());
}

/// Answers the request `permission` of `session` with its allowing option.
fn allow(fixture: &mut Fixture, session: &SessionId, permission: u64) {
    fixture
        .app
        .answer_permission(
            session.clone(),
            PermissionId(permission),
            Some(PermissionOptionId::new("allow")),
        )
        .unwrap();
}

#[test]
fn a_request_that_outlasts_a_turn_leaving_a_proposal_open_keeps_the_session_waiting() {
    let Family {
        mut fixture,
        parent,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, parent.clone());
    fixture.app.submit_prompt("Plan it").unwrap();
    send(&mut fixture, &parent, read_request());
    propose_now(&mut fixture, &parent, two_children());
    send(
        &mut fixture,
        &parent,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    assert_eq!(status(&fixture.app, &parent), Status::WaitingForYou);

    allow(&mut fixture, &parent, 1);

    assert_eq!(status(&fixture.app, &parent), Status::WaitingForYou);
}

#[test]
fn a_proposal_made_while_a_late_request_waits_keeps_the_session_waiting_after_the_answer() {
    let Family {
        mut fixture,
        parent,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, parent.clone());
    fixture.app.submit_prompt("Plan it").unwrap();
    send(
        &mut fixture,
        &parent,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    assert_eq!(status(&fixture.app, &parent), Status::Idle);
    send(&mut fixture, &parent, read_request());
    propose_now(&mut fixture, &parent, two_children());

    allow(&mut fixture, &parent, 1);

    assert_eq!(status(&fixture.app, &parent), Status::WaitingForYou);
}

#[test]
fn a_request_that_outlasts_a_turn_leaving_a_gate_open_keeps_the_session_waiting() {
    let Family {
        mut fixture, child, ..
    } = family();
    orchestrate(&mut fixture, &child);
    at_task_four(&mut fixture, &child);
    reach_checkpoint(&mut fixture, &child);
    send(&mut fixture, &child, asking(1, "Read api.rs"));
    end_with(&mut fixture, &child, "Task 4 is done.");
    assert_eq!(status(&fixture.app, &child), Status::WaitingForYou);

    allow(&mut fixture, &child, 1);

    assert_eq!(status(&fixture.app, &child), Status::WaitingForYou);
}

#[test]
fn a_gate_opened_while_a_late_request_waits_keeps_the_session_waiting_after_the_answer() {
    let Family {
        mut fixture, child, ..
    } = family();
    finish(&mut fixture, &child, "done");
    assert_eq!(status(&fixture.app, &child), Status::Idle);
    send(&mut fixture, &child, asking(1, "Read api.rs"));
    at_task_four(&mut fixture, &child);
    reach_checkpoint(&mut fixture, &child);

    allow(&mut fixture, &child, 1);

    assert_eq!(status(&fixture.app, &child), Status::WaitingForYou);
}

#[test]
fn a_request_that_outlasts_a_turn_leaving_a_review_open_keeps_the_session_waiting() {
    let mut family = family();
    let session = crate::app::test_support::reviewed(
        &mut family,
        crate::review::ReviewMode::EachUnit,
        Some("base"),
    );
    select(
        &mut family.fixture.app,
        &family.fixture.store,
        session.clone(),
    );
    family.fixture.app.submit_prompt("Go").unwrap();
    open_review(&mut family, &session);
    send(&mut family.fixture, &session, read_request());
    end_with(&mut family.fixture, &session, "Committed.");
    assert_eq!(status(&family.fixture.app, &session), Status::WaitingForYou);

    allow(&mut family.fixture, &session, 1);

    assert_eq!(status(&family.fixture.app, &session), Status::WaitingForYou);
}

#[test]
fn a_review_opened_while_a_late_request_waits_keeps_the_session_waiting_after_the_answer() {
    let mut family = family();
    let session = crate::app::test_support::reviewed(
        &mut family,
        crate::review::ReviewMode::EachUnit,
        Some("base"),
    );
    select(
        &mut family.fixture.app,
        &family.fixture.store,
        session.clone(),
    );
    family.fixture.app.submit_prompt("Go").unwrap();
    end_with(&mut family.fixture, &session, "Nothing yet.");
    assert_eq!(status(&family.fixture.app, &session), Status::Idle);
    send(&mut family.fixture, &session, read_request());
    open_review(&mut family, &session);

    allow(&mut family.fixture, &session, 1);

    assert_eq!(status(&family.fixture.app, &session), Status::WaitingForYou);
}

#[test]
fn a_request_lapsed_with_a_failed_turn_leaves_the_list_and_asked_again_is_listed_once() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    send(&mut fixture, &child, asking(1, "Read api.rs"));
    send(&mut fixture, &child, AgentUpdate::Failed("crashed".into()));
    assert!(child_asks(&fixture.app, &parent).is_empty());
    orchestrate(&mut fixture, &child);

    send(&mut fixture, &child, asking(1, "Read lib.rs"));

    assert_eq!(
        child_asks(&fixture.app, &parent),
        [(child.clone(), 1, "Read lib.rs".to_owned())]
    );
}

#[test]
fn an_automatic_answer_after_a_stop_outside_a_turn_sends_no_deferred_prompt() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    finish(&mut fixture, &child, "done");
    send(&mut fixture, &child, asking(1, "Read api.rs"));
    orchestrate(&mut fixture, &child);
    fixture.app.stop_children(&parent).unwrap();
    assert_eq!(status(&fixture.app, &child), Status::Idle);
    fixture.app.set_auto_allow(child.clone(), true).unwrap();

    send(&mut fixture, &child, asking(2, "Read lib.rs"));

    assert_eq!(responses_to(&fixture, &child), 2);
    assert_eq!(deferred(&fixture.app, &child), 1);
    assert_eq!(prompts(&fixture.backend, &child).len(), 1);
    assert_eq!(status(&fixture.app, &child), Status::Idle);
}

/// How many permission answers went to `session`'s agent.
fn responses_to(fixture: &Fixture, session: &SessionId) -> usize {
    fixture
        .backend
        .calls()
        .iter()
        .filter(|call| matches!(call, Call::RespondPermission { session: answered, .. } if answered == session))
        .count()
}

#[test]
fn a_request_answered_at_once_is_never_listed() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    fixture.app.set_auto_allow(child.clone(), true).unwrap();
    orchestrate(&mut fixture, &child);

    send(&mut fixture, &child, asking(1, "Read src/x.rs"));

    assert!(fixture.app.child_permissions(&parent).is_empty());
    assert_eq!(fixture.app.permissions.asked_of_all().count(), 0);
    assert!(asked_titles(&fixture.app, &[]).is_empty());
}

#[test]
fn a_child_whose_wait_never_reached_its_orchestrator_asks_the_user() {
    let Family {
        dir: _dir,
        mut fixture,
        project,
        parent,
        child,
    } = family();
    let web = attached_child(&mut fixture, &project, &parent, "web", "Web page");
    busy(&mut fixture, &parent);
    ended_at_checkpoint(&mut fixture, &child);
    ended_at_checkpoint(&mut fixture, &web);
    // Queued for the busy orchestrator, both wait for it.
    assert!(fixture.app.waits_for_orchestrator(&child));
    assert!(fixture.app.waits_for_orchestrator(&web));
    let mut restarted = fixture_with(fixture.store.clone());
    drop(fixture);
    restarted.store.set_corrupt_updates_of(child.clone());

    restarted.app.report_waiting_at_start().unwrap();
    let _failed = apply_store(&mut restarted.app, &restarted.store);

    assert!(!restarted.app.waits_for_orchestrator(&child));
    assert!(restarted.app.waits_for_orchestrator(&web));
    let node = tree_node(&restarted.app, &child);
    assert!(!node.delegated);
    assert!(node.attention);
    assert_eq!(restarted.app.next_gate(), Some(child));
}

#[test]
fn a_follow_up_waits_while_the_childs_question_is_open() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    assert_eq!(
        call_decide(&mut fixture, &parent, &child, "Also add tests", None),
        Ok(format!(
            "prompt queued for child {child}; it goes out when the child is free"
        ))
    );
    ask_merge_or_pr(&mut fixture, &child);

    end_with(&mut fixture, &child, "Which one?");

    assert_eq!(prompts(&fixture.backend, &child), ["Add the endpoint"]);
    assert_eq!(deferred(&fixture.app, &child), 1);

    // The orchestrator's answer goes out first, the follow-up once that turn ended.
    call_decide(&mut fixture, &parent, &child, "PR", None).unwrap();
    assert_eq!(last_prompt(&fixture.backend, &child), "PR");
    assert_eq!(deferred(&fixture.app, &child), 1);
    end_with(&mut fixture, &child, "Opened the PR.");
    assert_eq!(last_prompt(&fixture.backend, &child), "Also add tests");
    assert_eq!(deferred(&fixture.app, &child), 0);
}

#[test]
fn dismissing_the_question_a_child_waited_with_sends_its_follow_up() {
    let Family {
        mut fixture, child, ..
    } = family();
    orchestrate(&mut fixture, &child);
    fixture
        .app
        .deliver(&child, Generated::FromOrchestrator("Also add tests".into()))
        .unwrap();
    ask_merge_or_pr(&mut fixture, &child);
    end_with(&mut fixture, &child, "Which one?");
    assert_eq!(deferred(&fixture.app, &child), 1);

    fixture.app.cancel_question(child.clone()).unwrap();

    assert_eq!(last_prompt(&fixture.backend, &child), "Also add tests");
    assert_eq!(deferred(&fixture.app, &child), 0);
    assert_eq!(status(&fixture.app, &child), Status::Running);
}

#[test]
fn dismissing_a_question_while_a_permission_waits_sends_nothing() {
    let Family {
        mut fixture, child, ..
    } = family();
    orchestrate(&mut fixture, &child);
    fixture
        .app
        .deliver(&child, Generated::FromOrchestrator("Also add tests".into()))
        .unwrap();
    ask_merge_or_pr(&mut fixture, &child);
    send(&mut fixture, &child, read_request());
    assert_eq!(status(&fixture.app, &child), Status::WaitingForYou);

    fixture.app.cancel_question(child.clone()).unwrap();

    assert_eq!(prompts(&fixture.backend, &child), ["Add the endpoint"]);
    assert_eq!(deferred(&fixture.app, &child), 1);
}

#[test]
fn a_turn_end_without_a_started_turn_reports_the_user_after_the_origin_went_out() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    finish(&mut fixture, &child, "started");
    assert_eq!(
        last_prompt(&fixture.backend, &parent),
        result_text(
            &child,
            TurnOrigin::Orchestrator,
            &ChildOutcome::Ended(StopReason::EndTurn),
            "started"
        )
    );
    send(
        &mut fixture,
        &parent,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );

    // The origin went to the first report; no turn was started since.
    send(
        &mut fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );

    assert_eq!(
        last_prompt(&fixture.backend, &parent),
        result_text(
            &child,
            TurnOrigin::User,
            &ChildOutcome::Ended(StopReason::EndTurn),
            "started"
        )
    );
}

#[test]
fn a_newer_proposal_takes_the_place_of_the_one_it_replaces() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();
    let web = attached_child(&mut fixture, &project, &parent, "web", "Web page");
    busy(&mut fixture, &parent);

    call_propose_title(&mut fixture, &child, "First").unwrap();
    call_propose_title(&mut fixture, &web, "Login page").unwrap();
    call_propose_title(&mut fixture, &child, "Second").unwrap();
    for _ in 0..2 {
        send(
            &mut fixture,
            &parent,
            AgentUpdate::TurnEnded(StopReason::EndTurn),
        );
    }

    let sent = prompts(&fixture.backend, &parent);
    assert_eq!(sent.len(), 3, "{sent:?}");
    assert_eq!(sent[1], proposal_text(&child, "Second", false));
    assert!(sent[2].contains("Login page"), "{}", sent[2]);
}

#[test]
fn a_stopped_turn_holds_back_the_deferred_prompts_only_until_a_turn_ends_otherwise() {
    let Family {
        mut fixture, child, ..
    } = family();
    orchestrate(&mut fixture, &child);
    orchestrate(&mut fixture, &child);
    send(
        &mut fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::Cancelled),
    );
    assert_eq!(prompts(&fixture.backend, &child).len(), 1);

    // The agent starts a turn of its own; a request of it outlasts its end.
    send(&mut fixture, &child, AgentUpdate::TurnStarted);
    send(&mut fixture, &child, asking(1, "Read api.rs"));
    send(
        &mut fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    assert_eq!(prompts(&fixture.backend, &child).len(), 1);
    fixture
        .app
        .answer_permission(child.clone(), PermissionId(1), None)
        .unwrap();

    assert_eq!(prompts(&fixture.backend, &child).len(), 2);
}

#[test]
fn deleting_a_family_forgets_the_turn_of_its_child_and_the_prompts_deferred_for_it() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    orchestrate(&mut fixture, &child);
    assert!(fixture.app.holds_anything_for(&child));

    fixture.app.delete(parent.clone(), &[]).unwrap();

    assert!(!fixture.app.holds_anything_for(&child));
    assert!(!fixture.app.holds_anything_for(&parent));
    assert!(fixture.app.nothing_deferred());
}

#[test]
fn deleting_a_family_after_a_stopped_turn_forgets_what_waited_behind_it() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    orchestrate(&mut fixture, &child);
    send(
        &mut fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::Cancelled),
    );
    assert!(fixture.app.holds_anything_for(&child));

    fixture.app.delete(parent.clone(), &[]).unwrap();

    assert!(!fixture.app.holds_anything_for(&child));
    assert!(!fixture.app.holds_anything_for(&parent));
    assert!(fixture.app.nothing_deferred());
}

/// A child at its checkpoint whose wait its orchestrator heard, and that waits for it.
fn heard_at_its_checkpoint() -> Family {
    let mut family = family();
    let child = family.child.clone();
    ended_at_checkpoint(&mut family.fixture, &child);
    assert_eq!(status(&family.fixture.app, &child), Status::WaitingForYou);
    assert!(family.fixture.app.waits_for_orchestrator(&child));
    family
}

#[test]
fn a_child_in_a_turn_the_agent_started_at_a_gate_its_orchestrator_heard_of_does_not_wait_for_it() {
    let mut family = heard_at_its_checkpoint();
    let child = family.child.clone();

    send(&mut family.fixture, &child, AgentUpdate::TurnStarted);

    assert_eq!(status(&family.fixture.app, &child), Status::Running);
    assert!(
        family
            .fixture
            .app
            .session(&child)
            .unwrap()
            .workflow
            .as_ref()
            .unwrap()
            .gate
            .is_some()
    );
    assert!(!family.fixture.app.waits_for_orchestrator(&child));
}

#[test]
fn a_child_with_a_review_open_at_a_gate_its_orchestrator_heard_of_waits_for_the_user() {
    let mut family = heard_at_its_checkpoint();
    let child = family.child.clone();
    family
        .fixture
        .app
        .change_session(child.clone(), |reviewed| {
            reviewed.review = crate::review::ReviewMode::EachUnit;
            reviewed.review_state = Some(crate::review::ReviewState::started("base".to_owned()));
        })
        .unwrap();
    send(&mut family.fixture, &child, AgentUpdate::TurnStarted);
    open_review(&mut family, &child);
    end_with(&mut family.fixture, &child, "Committed.");

    assert_eq!(status(&family.fixture.app, &child), Status::WaitingForYou);
    let session = family.fixture.app.session(&child).unwrap();
    assert!(session.review_state.as_ref().unwrap().open.is_some());
    assert!(session.workflow.as_ref().unwrap().gate.is_some());
    assert_eq!(
        session.wait_reported,
        Some(crate::WaitMark::Gate {
            since: session
                .workflow
                .as_ref()
                .unwrap()
                .gate
                .as_ref()
                .unwrap()
                .since
        })
    );
    assert!(!family.fixture.app.waits_for_orchestrator(&child));
}

#[test]
fn a_permission_request_waiting_takes_a_heard_wait_back_to_the_user_until_it_is_answered() {
    let mut family = heard_at_its_checkpoint();
    let child = family.child.clone();

    send(&mut family.fixture, &child, read_request());

    assert_eq!(status(&family.fixture.app, &child), Status::WaitingForYou);
    assert!(!family.fixture.app.waits_for_orchestrator(&child));

    allow(&mut family.fixture, &child, 1);

    assert_eq!(status(&family.fixture.app, &child), Status::WaitingForYou);
    assert!(family.fixture.app.waits_for_orchestrator(&child));
}

#[test]
fn a_failed_turn_at_a_gate_marks_no_wait_as_reported() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    at_task_four(&mut fixture, &child);
    reach_checkpoint(&mut fixture, &child);

    send(&mut fixture, &child, AgentUpdate::Failed("boom".into()));

    assert_eq!(prompts(&fixture.backend, &parent).len(), 1);
    assert!(prompts(&fixture.backend, &parent)[0].starts_with("<partitur-event>\nchild result"));
    assert_eq!(fixture.app.session(&child).unwrap().wait_reported, None);
}

#[test]
fn a_failed_turn_at_a_gate_reports_although_no_orchestrator_decides_for_the_child() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    at_task_four(&mut fixture, &child);
    reach_checkpoint(&mut fixture, &child);
    send(&mut fixture, &child, AgentUpdate::AgentText("Half".into()));
    fixture.app.archive(parent.clone()).unwrap();

    send(&mut fixture, &child, AgentUpdate::Failed("boom".into()));

    assert!(prompts(&fixture.backend, &parent).is_empty());
    assert_eq!(deferred(&fixture.app, &parent), 1);
    fixture.app.restore(parent.clone()).unwrap();
    assert_eq!(
        prompts(&fixture.backend, &parent),
        [child_event(
            &format!(
                "child result · api · API endpoint\nsession {child}\n{CHECKPOINT}\n(failed: boom)"
            ),
            "Half",
            None
        )]
    );
    assert_eq!(fixture.app.session(&child).unwrap().wait_reported, None);
}

#[test]
fn a_turn_ended_with_a_question_open_reports_nothing_while_no_orchestrator_decides_for_the_child() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    ask_merge_or_pr(&mut fixture, &child);
    fixture.app.archive(parent.clone()).unwrap();

    end_with(&mut fixture, &child, "Tests pass.");

    assert!(prompts(&fixture.backend, &parent).is_empty());
    assert_eq!(deferred(&fixture.app, &parent), 0);
    assert_eq!(status(&fixture.app, &child), Status::WaitingForYou);
    assert_eq!(fixture.app.session(&child).unwrap().wait_reported, None);

    fixture.app.restore(parent.clone()).unwrap();

    let sent = prompts(&fixture.backend, &parent);
    assert_eq!(sent.len(), 1);
    assert!(
        sent[0].starts_with("<partitur-event>\nchild waits"),
        "{}",
        sent[0]
    );
}

/// What the orchestrator reads of an idle child whose stored history holds an answer of an
/// earlier turn, then `starting` as the prompt of the latest turn, which ended without an
/// answer.
fn result_after(starting: TranscriptRecord) -> String {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    let project = fixture.store.project_of(&child).unwrap();
    for record in [
        TranscriptRecord::AgentText("earlier".into()),
        TranscriptRecord::TurnEnded(StopReason::EndTurn),
        starting,
        TranscriptRecord::TurnEnded(StopReason::EndTurn),
    ] {
        fixture
            .store
            .append_record(project.clone(), child.clone(), &record)
            .unwrap();
    }
    fixture.app.unload(&child);

    call_tool(
        &mut fixture,
        &parent,
        OrchestratorTool::GetChildResult {
            child: child.clone(),
        },
    )
    .unwrap()
}

#[test]
fn an_earlier_answer_is_read_when_the_latest_turn_has_no_start_that_ends_the_search() {
    let answer = result_after(TranscriptRecord::Notice("heads up".into()));

    assert!(answer.ends_with("\n\nearlier"), "{answer}");
}

#[test]
fn the_search_for_the_final_message_ends_at_the_prompt_of_the_user() {
    let answer = result_after(TranscriptRecord::UserText("again".into()));

    assert!(answer.contains("has no result yet"), "{answer}");
}

#[test]
fn the_search_for_the_final_message_ends_at_the_prompt_of_the_orchestrator() {
    let answer = result_after(TranscriptRecord::OrchestratorPrompt("again".into()));

    assert!(answer.contains("has no result yet"), "{answer}");
}

#[test]
fn the_search_for_the_final_message_ends_at_a_prompt_of_partitur() {
    let answer = result_after(TranscriptRecord::PartiturPrompt("again".into()));

    assert!(answer.contains("has no result yet"), "{answer}");
}

#[test]
fn the_search_for_the_final_message_ends_at_a_child_result() {
    let answer = result_after(TranscriptRecord::ChildResult {
        child: SessionId::new(),
        repository: repository("api"),
        title: "API endpoint".into(),
        origin: TurnOrigin::Orchestrator,
        outcome: ChildOutcome::Ended(StopReason::EndTurn),
        text: "x".into(),
        state: ChildState::default(),
    });

    assert!(answer.contains("has no result yet"), "{answer}");
}

#[test]
fn the_search_for_the_final_message_ends_at_a_title_proposal() {
    let answer = result_after(TranscriptRecord::TitleProposed(TitleProposal {
        child: SessionId::new(),
        repository: repository("api"),
        title: "API endpoint".into(),
        proposed: "Endpoint".into(),
        by_user: false,
    }));

    assert!(answer.contains("has no result yet"), "{answer}");
}

#[test]
fn the_search_for_the_final_message_ends_at_a_turn_the_agent_started() {
    let answer = result_after(TranscriptRecord::TurnStarted);

    assert!(answer.contains("has no result yet"), "{answer}");
}

#[test]
fn each_orchestrator_hears_at_start_only_of_its_own_waiting_children() {
    let Family {
        dir: _dir,
        mut fixture,
        project,
        parent,
        child,
    } = family();
    let other = attached_session(&mut fixture, &project, Scope::Project);
    let web = attached_child(&mut fixture, &project, &other, "web", "Web page");
    busy(&mut fixture, &parent);
    busy(&mut fixture, &other);
    ended_at_checkpoint(&mut fixture, &child);
    ended_at_checkpoint(&mut fixture, &web);
    assert_eq!(waits_recorded(&fixture.store, &parent), 0);
    assert_eq!(waits_recorded(&fixture.store, &other), 0);

    let restarted = started(&fixture.store);
    drop(fixture);

    assert_eq!(waits_recorded(&restarted.store, &parent), 1);
    assert_eq!(waits_recorded(&restarted.store, &other), 1);
    assert!(queued_waits(&restarted.app, &parent).is_empty());
    assert!(queued_waits(&restarted.app, &other).is_empty());
}

#[test]
fn a_wait_that_failed_to_reach_a_busy_orchestrator_is_not_heard_because_other_waits_are_queued() {
    let Family {
        dir: _dir,
        mut fixture,
        project,
        parent,
        child,
    } = family();
    let web = attached_child(&mut fixture, &project, &parent, "web", "Web page");
    let docs = attached_child(&mut fixture, &project, &parent, "web", "Docs page");
    busy(&mut fixture, &parent);
    ended_at_checkpoint(&mut fixture, &child);
    ended_at_checkpoint(&mut fixture, &web);
    ended_at_checkpoint(&mut fixture, &docs);
    let mut restarted = fixture_with(fixture.store.clone());
    drop(fixture);
    restarted.store.set_corrupt_updates_of(child.clone());

    restarted.app.report_waiting_at_start().unwrap();
    let _failed = apply_store(&mut restarted.app, &restarted.store);

    // The orchestrator runs on the first wait that went out, the second one waits behind it.
    assert_eq!(status(&restarted.app, &parent), Status::Running);
    assert_eq!(queued_waits(&restarted.app, &parent), [&docs]);
    assert!(restarted.app.waits_for_orchestrator(&web));
    assert!(restarted.app.waits_for_orchestrator(&docs));
    assert!(!restarted.app.waits_for_orchestrator(&child));
}

#[test]
fn a_restored_orchestrator_stops_at_the_first_wait_it_cannot_report() {
    let Family {
        dir: _dir,
        mut fixture,
        project,
        parent,
        child,
    } = family();
    let web = attached_child(&mut fixture, &project, &parent, "web", "Web page");
    orchestrate(&mut fixture, &child);
    at_task_four(&mut fixture, &child);
    reach_checkpoint(&mut fixture, &child);
    orchestrate(&mut fixture, &web);
    at_task_four(&mut fixture, &web);
    reach_checkpoint(&mut fixture, &web);
    fixture.app.archive(parent.clone()).unwrap();
    end_with(&mut fixture, &child, "Task 4 is done.");
    end_with(&mut fixture, &web, "Task 4 is done.");
    assert!(prompts(&fixture.backend, &parent).is_empty());
    fixture.backend.fail_next_call();

    let restored = fixture.app.restore(parent.clone());

    assert!(
        matches!(restored, Err(AppError::Backend(_))),
        "{restored:?}"
    );
    // The child that failed was tried, the one after it was not.
    let marked = |session: &SessionId| {
        fixture
            .app
            .session(session)
            .unwrap()
            .wait_reported
            .is_some()
    };
    assert_eq!([marked(&child), marked(&web)], [false, false]);
    let attempted = prompts(&fixture.backend, &parent);
    assert_eq!(attempted.len(), 1, "{attempted:?}");
    assert!(
        attempted[0].starts_with("<partitur-event>\nchild waits · api"),
        "{}",
        attempted[0]
    );
    assert!(queued_waits(&fixture.app, &parent).is_empty());
}

#[test]
fn a_wait_that_fails_to_go_out_at_start_is_returned_and_the_others_are_still_reported() {
    let Family {
        dir: _dir,
        mut fixture,
        project,
        parent,
        child,
    } = family();
    let web = attached_child(&mut fixture, &project, &parent, "web", "Web page");
    busy(&mut fixture, &parent);
    ended_at_checkpoint(&mut fixture, &child);
    ended_at_checkpoint(&mut fixture, &web);
    let mut restarted = fixture_with(fixture.store.clone());
    drop(fixture);
    for session in [&parent, &child, &web] {
        select(&mut restarted.app, &restarted.store, session.clone());
    }
    restarted.backend.fail_next_call();

    let reported = restarted.app.report_waiting_at_start();

    assert!(
        matches!(reported, Err(AppError::Backend(_))),
        "{reported:?}"
    );
    settle_store(&mut restarted);
    assert_eq!(restarted.app.session(&child).unwrap().wait_reported, None);
    assert!(restarted.app.session(&web).unwrap().wait_reported.is_some());
    assert_eq!(waits_recorded(&restarted.store, &parent), 1);
    assert!(!restarted.app.waits_for_orchestrator(&child));
    assert!(restarted.app.waits_for_orchestrator(&web));
}

#[test]
fn a_generated_prompt_for_a_session_that_does_not_exist_is_refused() {
    let Family { mut fixture, .. } = family();
    let unknown = SessionId::new();

    let delivered = fixture
        .app
        .deliver(&unknown, Generated::Wake("children started".into()));
    let next = fixture.app.deliver_next(&unknown);

    assert!(matches!(delivered, Err(AppError::UnknownSession(id)) if id == unknown));
    assert!(matches!(next, Err(AppError::UnknownSession(id)) if id == unknown));
    assert_eq!(deferred(&fixture.app, &unknown), 0);
}

/// A child reviewed after each unit that ended its turn with a question and a review open.
fn asking_with_a_review_open() -> Family {
    let mut family = family();
    let child = family.child.clone();
    family
        .fixture
        .app
        .change_session(child.clone(), |reviewed| {
            reviewed.review = crate::review::ReviewMode::EachUnit;
            reviewed.review_state = Some(crate::review::ReviewState::started("base".to_owned()));
        })
        .unwrap();
    orchestrate(&mut family.fixture, &child);
    ask_merge_or_pr(&mut family.fixture, &child);
    open_review(&mut family, &child);
    end_with(&mut family.fixture, &child, "Committed.");
    assert_eq!(status(&family.fixture.app, &child), Status::WaitingForYou);
    family
}

#[test]
fn dismissing_the_question_of_a_child_with_a_review_open_keeps_it_waiting_for_you() {
    // The review is still open, and the child waits for the user at it.
    let mut family = asking_with_a_review_open();
    let child = family.child.clone();

    family.fixture.app.cancel_question(child.clone()).unwrap();

    assert_eq!(status(&family.fixture.app, &child), Status::WaitingForYou);
    assert!(family.fixture.app.awaits_review(&child));
    let open = family
        .fixture
        .app
        .session(&child)
        .unwrap()
        .review_state
        .as_ref()
        .unwrap()
        .open
        .is_some();
    assert!(open);
    assert!(
        family
            .fixture
            .app
            .session(&child)
            .unwrap()
            .question
            .is_none()
    );
}

/// The orchestrator, waiting for the decision on its proposal of children, with a review of
/// it open as well; only a changed session can have both.
fn proposing_with_a_review_open() -> (Family, crate::ids::ProposalId) {
    let mut family = family();
    let parent = family.parent.clone();
    let proposal =
        crate::app::test_support::waiting_on_the_card(&mut family.fixture, &parent, two_children());
    family
        .fixture
        .app
        .change_session(parent, |reviewed| {
            let mut state = crate::review::ReviewState::started("base".to_owned());
            state.open(crate::review::OpenReview {
                id: crate::ids::ReviewId::new(),
                from: "base".into(),
                to: "h1".into(),
                summary: "Adds the endpoint".into(),
                requested_at: 0,
                rewritten: false,
            });
            reviewed.review_state = Some(state);
        })
        .unwrap();
    (family, proposal)
}

#[test]
fn a_session_with_an_undecided_proposal_as_well_does_not_await_only_the_review() {
    let (family, _) = proposing_with_a_review_open();
    let parent = &family.parent;

    assert_eq!(status(&family.fixture.app, parent), Status::WaitingForYou);
    assert!(
        family
            .fixture
            .app
            .session(parent)
            .unwrap()
            .review_state
            .as_ref()
            .unwrap()
            .open
            .is_some()
    );
    assert!(!family.fixture.app.awaits_review(parent));
}

#[test]
fn deciding_the_last_proposal_keeps_a_session_with_a_review_open_waiting_for_you() {
    let (mut family, proposal) = proposing_with_a_review_open();
    let parent = family.parent.clone();

    family
        .fixture
        .app
        .reject_proposal(parent.clone(), proposal, None)
        .unwrap();

    assert_eq!(status(&family.fixture.app, &parent), Status::WaitingForYou);
    assert!(family.fixture.app.awaits_review(&parent));
    assert!(
        family
            .fixture
            .app
            .session(&parent)
            .unwrap()
            .review_state
            .as_ref()
            .unwrap()
            .open
            .is_some()
    );
    // The review parks the wake, which waits.
    assert_eq!(deferred(&family.fixture.app, &parent), 1);
}

#[test]
fn deciding_the_last_proposal_keeps_a_session_with_a_question_open_waiting_for_you() {
    let mut family = family();
    let parent = family.parent.clone();
    let proposal =
        crate::app::test_support::waiting_on_the_card(&mut family.fixture, &parent, two_children());
    family
        .fixture
        .app
        .change_session(parent.clone(), |asking| {
            asking.question = Some(crate::ids::QuestionId::new());
        })
        .unwrap();

    family
        .fixture
        .app
        .reject_proposal(parent.clone(), proposal, None)
        .unwrap();

    assert_eq!(status(&family.fixture.app, &parent), Status::WaitingForYou);
    assert!(
        family
            .fixture
            .app
            .session(&parent)
            .unwrap()
            .question
            .is_some()
    );
    // The question parks the wake, which waits.
    assert_eq!(deferred(&family.fixture.app, &parent), 1);
}

#[test]
fn a_generated_prompt_for_a_session_in_a_turn_of_an_unknown_project_waits() {
    // A session the store holds under a project it names no longer: the list of that project
    // is saved with it, the project itself is not known.
    let dir = crate::app::test_support::project_dir(&["api"]);
    let project = crate::testing::discovered(&at(dir.path()));
    let mut stored = crate::app::test_support::stored_session(&project, "stray", 1);
    stored.project = crate::ids::ProjectId::new();
    let store = crate::app::test_support::store_with(&project, &[stored.clone()]);
    let mut fixture = fixture_with(store);
    let session = stored.id;
    fixture
        .app
        .change_session(session.clone(), |running| running.status = Status::Running)
        .unwrap();

    let delivered = fixture.app.deliver(
        &session,
        Generated::FromOrchestrator("Also add tests".into()),
    );

    assert!(matches!(delivered, Ok(false)), "{delivered:?}");
    assert_eq!(deferred(&fixture.app, &session), 1);
}

#[test]
fn a_result_of_the_child_without_a_wait_queued_does_not_make_its_wait_heard() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    at_task_four(&mut fixture, &child);
    reach_checkpoint(&mut fixture, &child);
    fixture.app.archive(parent.clone()).unwrap();
    end_with(&mut fixture, &child, "Task 4 is done.");
    fixture
        .app
        .change_session(parent.clone(), |restored| restored.archived = None)
        .unwrap();
    busy(&mut fixture, &parent);
    fixture
        .app
        .deliver(
            &parent,
            Generated::ChildResult {
                child: child.clone(),
                repository: repository("api"),
                title: "API endpoint".into(),
                origin: TurnOrigin::Orchestrator,
                outcome: ChildOutcome::Ended(StopReason::EndTurn),
                text: "Earlier".into(),
                state: ChildState::default(),
                settings: None,
            },
        )
        .unwrap();
    assert_eq!(deferred(&fixture.app, &parent), 1);
    assert!(queued_waits(&fixture.app, &parent).is_empty());

    assert_eq!(status(&fixture.app, &child), Status::WaitingForYou);
    assert!(!fixture.app.waits_for_orchestrator(&child));
}

#[test]
fn waits_at_start_reach_the_orchestrators_in_the_order_of_the_session_list() {
    let Family {
        dir: _dir,
        mut fixture,
        project,
        parent,
        child,
    } = family();
    let second = attached_session(&mut fixture, &project, Scope::Project);
    let web = attached_child(&mut fixture, &project, &second, "web", "Web page");
    for (orchestrator, waiting) in [(&parent, &child), (&second, &web)] {
        busy(&mut fixture, orchestrator);
        ended_at_checkpoint(&mut fixture, waiting);
    }
    let mut restarted = fixture_with(fixture.store.clone());
    drop(fixture);

    restarted.app.report_waiting_at_start().unwrap();
    settle_store(&mut restarted);

    let woken: Vec<SessionId> = restarted
        .backend
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            Call::LoadSession { session, .. } => Some(session),
            _ => None,
        })
        .collect();
    assert_eq!(woken, [parent, second]);
}

#[test]
fn waits_at_start_are_asked_of_orchestrators_only() {
    // Only stored records give a session that is no orchestrator a child.
    let dir = crate::app::test_support::project_dir(&["api", "web"]);
    let project = crate::testing::discovered(&at(dir.path()));
    let plain = crate::app::test_support::stored_session(&project, "plain", 1);
    let mut child = crate::app::test_support::stored_session(&project, "child", 2);
    child.role = Role::Child {
        parent: plain.id.clone(),
    };
    child.scope = Scope::Repository(repository("api"));
    child.status = Status::WaitingForYou;
    child.question = Some(crate::ids::QuestionId::new());
    let store = crate::app::test_support::store_with(&project, &[plain, child.clone()]);
    let backend = crate::testing::RecordingBackend::new();
    let (mut app, log) = crate::app::test_support::logging_app_on(&store, &backend);

    app.report_waiting_at_start().unwrap();

    assert!(log.take().is_empty());
    assert!(backend.calls().is_empty());
}
