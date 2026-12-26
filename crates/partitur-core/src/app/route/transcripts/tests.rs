#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use crate::testing::at;
use std::slice;
use std::sync::Arc;

use tempfile::TempDir;

use crate::app::test_support::{
    Family, Fixture, attached_child, attached_session, call_propose_title, ended_with_question,
    family, family_on, finish, fixture_with, last_prompt, orchestrate, project_dir, prompts,
    read_request, result_text, send, settle_store, stored_session, tree_node,
};
use crate::backend::{AgentUpdate, BackendEvent, ChildOutcome, StopReason, TurnOrigin};
use crate::ids::{PermissionId, SessionId};
use crate::record::TranscriptRecord;
use crate::session::Scope;
use crate::store::{LoadId, Store as _, StoreError, StoreEvent};
use crate::testing::discovered;
use crate::testing::{Call, MemoryStore, RecordingReply, apply_store};
use crate::tool_call::{PartiturTool, SessionTool, ToolCall};
use crate::transcript::Entry;
use crate::{AppError, OrchestratorTool};

/// An app over `store` with one stored project session, not opened yet, whose history holds
/// the prompt `hi`.
struct Stored {
    fixture: Fixture,
    session: SessionId,
    _dir: TempDir,
}

fn stored(store: MemoryStore) -> Stored {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let mut old = stored_session(&project, "old", 1);
    old.instructions_injected = true;
    // With its first prompt known, a prompt reads nothing from the store.
    old.first_prompt = "hi".into();
    store.save_projects(slice::from_ref(&project)).unwrap();
    store
        .save_sessions(project.id.clone(), slice::from_ref(&old))
        .unwrap();
    store
        .append_record(
            project.id,
            old.id.clone(),
            &TranscriptRecord::UserText("hi".into()),
        )
        .unwrap();
    Stored {
        fixture: fixture_with(store),
        session: old.id,
        _dir: dir,
    }
}

impl Stored {
    fn select(&mut self) {
        self.fixture
            .app
            .select_session(self.session.clone())
            .unwrap();
    }

    fn entries(&self) -> Vec<Entry> {
        self.fixture.app.loaded(&self.session).entries().to_vec()
    }

    /// The prompts the session was sent, oldest first.
    fn prompts(&self) -> Vec<String> {
        prompts(&self.fixture.backend, &self.session)
    }

    /// Answers the backend's load of the session's stored backend session.
    fn attach(&mut self) {
        let request = self
            .fixture
            .backend
            .calls()
            .into_iter()
            .find_map(|call| match call {
                Call::LoadSession { request, .. } => Some(request),
                _ => None,
            })
            .unwrap();
        self.fixture
            .app
            .apply_event(BackendEvent::SessionLoaded {
                request,
                session: self.session.clone(),
                config: Vec::new(),
            })
            .unwrap();
    }
}

/// Records the notice `text` in the stored session, as Partitur does.
fn notice(stored: &mut Stored, text: &str) {
    stored
        .fixture
        .app
        .record(&stored.session, &TranscriptRecord::Notice(text.into()))
        .unwrap();
}

/// Lets `caller` call `tool` and returns the reply, answered or not.
fn call(fixture: &mut Fixture, caller: &SessionId, tool: OrchestratorTool) -> Arc<RecordingReply> {
    let reply = RecordingReply::new();
    fixture
        .app
        .call_tool(ToolCall {
            session: caller.clone(),
            tool: PartiturTool::Orchestrator(tool),
            reply: reply.clone(),
        })
        .unwrap();
    reply
}

#[test]
fn selecting_an_unloaded_session_shows_loading() {
    let mut stored = stored(MemoryStore::new());

    stored.select();

    let view = stored.fixture.app.session_view().unwrap();
    assert!(view.loading);
    assert!(view.entries.is_empty());
    assert!(stored.fixture.app.env_view().is_some());
    assert!(stored.fixture.app.loading(&stored.session));
    settle_store(&mut stored.fixture);
    let view = stored.fixture.app.session_view().unwrap();
    assert!(!view.loading);
    assert_eq!(view.entries, [Entry::user("hi")]);
}

#[test]
fn update_during_load_appears_once() {
    let mut stored = stored(MemoryStore::held());
    let session = stored.session.clone();
    // Queued before the load: the load holds it.
    notice(&mut stored, "before");
    stored.select();
    // Queued behind the load: kept aside and applied after it.
    notice(&mut stored, "during");
    assert!(stored.fixture.app.transcript(&session).is_none());

    stored.fixture.store.release();
    settle_store(&mut stored.fixture);

    assert_eq!(
        stored.entries(),
        [
            Entry::user("hi"),
            Entry::Notice("before".into()),
            Entry::Notice("during".into())
        ]
    );
    notice(&mut stored, "after");
    assert_eq!(stored.entries().len(), 4);
}

#[test]
fn selecting_twice_or_coming_back_while_it_loads_loads_once() {
    let mut stored = stored(MemoryStore::held());
    let project = stored.fixture.store.project_of(&stored.session).unwrap();
    let other = attached_session(&mut stored.fixture, &project, Scope::Project);
    let held = stored.fixture.store.held_commands();

    stored.select();
    stored.select();
    stored.fixture.app.select_session(other).unwrap();
    stored.select();

    assert_eq!(stored.fixture.store.held_commands(), held + 1);
    stored.fixture.store.release();
    settle_store(&mut stored.fixture);
    assert_eq!(stored.entries(), [Entry::user("hi")]);
}

#[test]
fn a_load_a_newer_one_replaced_is_dropped() {
    let mut stored = stored(MemoryStore::held());
    let session = stored.session.clone();
    stored.select();
    stored.fixture.app.unload(&session);
    // Only the newer load sees this.
    notice(&mut stored, "between");
    stored.select();
    notice(&mut stored, "later");

    stored.fixture.store.release();
    settle_store(&mut stored.fixture);

    assert_eq!(
        stored.entries(),
        [
            Entry::user("hi"),
            Entry::Notice("between".into()),
            Entry::Notice("later".into())
        ]
    );
}

#[test]
fn late_read_for_deleted_session_is_ignored() {
    let mut stored = stored(MemoryStore::held());
    let session = stored.session.clone();
    stored.select();

    stored.fixture.app.delete(session.clone(), &[]).unwrap();
    stored.fixture.store.release();
    let errors = apply_store(&mut stored.fixture.app, &stored.fixture.store);

    assert!(errors.is_empty(), "{errors:?}");
    assert!(!stored.fixture.app.holds_anything_for(&session));
    assert!(stored.fixture.store.take_events().is_empty());
    assert_eq!(stored.fixture.store.held_commands(), 0);
}

#[test]
fn prompt_sent_while_loading_is_queued_then_sent() {
    let mut stored = stored(MemoryStore::held());
    stored.select();

    stored.fixture.app.submit_prompt("again").unwrap();
    // The agent answers before the history: the prompt still waits for it.
    stored.attach();

    assert!(stored.prompts().is_empty());
    stored.fixture.store.release();
    settle_store(&mut stored.fixture);
    assert_eq!(stored.prompts(), ["again"]);
    assert_eq!(stored.entries(), [Entry::user("hi"), Entry::user("again")]);
}

#[test]
fn a_prompt_to_an_attached_session_waits_while_it_loads() {
    let mut stored = stored(MemoryStore::new());
    let project = stored.fixture.store.project_of(&stored.session).unwrap();
    let attached = attached_session(&mut stored.fixture, &project, Scope::Project);
    stored.fixture.app.unload(&attached);
    stored.fixture.app.select_session(attached.clone()).unwrap();

    stored.fixture.app.submit_prompt("go").unwrap();

    assert!(prompts(&stored.fixture.backend, &attached).is_empty());
    settle_store(&mut stored.fixture);
    assert_eq!(prompts(&stored.fixture.backend, &attached), ["go"]);
    assert_eq!(
        stored.fixture.app.loaded(&attached).entries(),
        [Entry::user("go")]
    );
}

#[test]
fn a_failed_load_is_reported_and_the_prompt_sent_meanwhile_still_goes_out() {
    let mut stored = stored(MemoryStore::held());
    stored
        .fixture
        .store
        .set_corrupt_updates_of(stored.session.clone());
    stored.select();
    stored.fixture.app.submit_prompt("again").unwrap();
    stored.attach();

    stored.fixture.store.release();
    let errors = apply_store(&mut stored.fixture.app, &stored.fixture.store);

    assert!(matches!(
        errors.as_slice(),
        [AppError::Store(StoreError::Corrupt { .. })]
    ));
    assert_eq!(stored.prompts(), ["again"]);
    assert!(stored.fixture.app.transcript(&stored.session).is_none());
    assert!(!stored.fixture.app.loading(&stored.session));
}

#[test]
fn child_result_waits_for_the_parent_transcript() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    fixture.app.unload(&parent);

    finish(&mut fixture, &child, "All done");

    assert!(prompts(&fixture.backend, &parent).is_empty());
    assert!(fixture.app.loading(&parent));
    settle_store(&mut fixture);
    assert_eq!(
        last_prompt(&fixture.backend, &parent),
        result_text(
            &child,
            TurnOrigin::Orchestrator,
            &ChildOutcome::Ended(StopReason::EndTurn),
            "All done"
        )
    );
}

#[test]
fn a_child_result_waits_for_the_childs_transcript_and_reads_its_last_answer() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    fixture.app.unload(&child);
    send(&mut fixture, &child, AgentUpdate::AgentText("All".into()));
    send(&mut fixture, &child, AgentUpdate::AgentText(" done".into()));

    send(
        &mut fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );

    assert!(prompts(&fixture.backend, &parent).is_empty());
    assert!(fixture.app.loading(&child));
    settle_store(&mut fixture);
    assert_eq!(
        last_prompt(&fixture.backend, &parent),
        result_text(
            &child,
            TurnOrigin::Orchestrator,
            &ChildOutcome::Ended(StopReason::EndTurn),
            "All done"
        )
    );
}

#[test]
fn what_waits_runs_after_the_loads_own_writes() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    let project = fixture.store.project_of(&parent).unwrap();
    // A permission request a quit left unanswered.
    fixture
        .store
        .append_record(project.clone(), parent.clone(), &read_request().into())
        .unwrap();
    fixture.app.unload(&parent);

    finish(&mut fixture, &child, "All done");
    settle_store(&mut fixture);

    let records = fixture.store.load_records(project, parent).unwrap();
    let lapsed = records.iter().position(|record| {
        *record
            == TranscriptRecord::PermissionAnswered {
                id: PermissionId(1),
                option: None,
            }
    });
    let result = records
        .iter()
        .position(|record| matches!(record, TranscriptRecord::ChildResult { .. }));
    assert!(lapsed.unwrap() < result.unwrap(), "{records:?}");
}

#[test]
fn get_child_result_waits_for_the_childs_transcript() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    finish(&mut fixture, &child, "All done");
    fixture.app.unload(&child);

    let reply = call(
        &mut fixture,
        &parent,
        OrchestratorTool::GetChildResult {
            child: child.clone(),
        },
    );

    assert!(reply.answers().is_empty());
    settle_store(&mut fixture);
    assert_eq!(
        reply.answers(),
        [Ok(format!("child {child} · idle\n\nAll done"))]
    );
}

#[test]
fn list_children_waits_for_a_child_with_a_question_open() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    ended_with_question(&mut fixture, &child);
    let loaded = call(&mut fixture, &parent, OrchestratorTool::ListChildren).answers();
    fixture.app.unload(&child);

    let reply = call(&mut fixture, &parent, OrchestratorTool::ListChildren);

    assert!(reply.answers().is_empty());
    settle_store(&mut fixture);
    assert_eq!(reply.answers(), loaded);
}

#[test]
fn a_title_proposal_waits_for_the_parents_transcript() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    fixture.app.unload(&parent);

    let answer = call_propose_title(&mut fixture, &child, "Endpoint");

    assert!(answer.is_ok());
    assert!(fixture.app.transcript(&parent).is_some());
    assert!(
        fixture
            .app
            .loaded(&parent)
            .entries()
            .iter()
            .any(|entry| matches!(entry, Entry::TitleProposal(_)))
    );
}

#[test]
fn a_call_waiting_for_a_deleted_sessions_transcript_is_answered() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family_on(MemoryStore::held());
    finish(&mut fixture, &child, "All done");
    fixture.app.unload(&child);
    let reply = call(
        &mut fixture,
        &parent,
        OrchestratorTool::GetChildResult {
            child: child.clone(),
        },
    );

    fixture.app.delete(parent, &[]).unwrap();

    assert_eq!(reply.answers(), [Err("the session was deleted".to_owned())]);
    fixture.store.release();
    settle_store(&mut fixture);
    assert!(!fixture.app.holds_anything_for(&child));
}

#[test]
fn a_failed_load_answers_the_calls_that_waited_with_the_failure() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    finish(&mut fixture, &child, "All done");
    fixture.app.unload(&child);
    fixture.store.set_corrupt_updates_of(child.clone());
    let expected = fixture
        .store
        .load_records(fixture.store.project_of(&child).unwrap(), child.clone())
        .unwrap_err()
        .to_string();
    let reply = call(
        &mut fixture,
        &parent,
        OrchestratorTool::GetChildResult {
            child: child.clone(),
        },
    );
    // A result that waits for the same load is dropped with it.
    send(
        &mut fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    let sent = prompts(&fixture.backend, &parent).len();

    let errors = apply_store(&mut fixture.app, &fixture.store);

    assert!(matches!(
        errors.as_slice(),
        [AppError::Store(StoreError::Corrupt { .. })]
    ));
    assert_eq!(reply.answers(), [Err(expected)]);
    assert_eq!(prompts(&fixture.backend, &parent).len(), sent);
}

#[test]
fn a_prompt_sent_while_loading_waits_for_the_agent_when_the_history_comes_first() {
    let mut stored = stored(MemoryStore::held());
    stored.select();
    stored.fixture.app.submit_prompt("again").unwrap();

    stored.fixture.store.release();
    settle_store(&mut stored.fixture);

    assert!(stored.prompts().is_empty());
    stored.attach();
    assert_eq!(stored.prompts(), ["again"]);
    assert_eq!(stored.entries(), [Entry::user("hi"), Entry::user("again")]);
}

#[test]
fn list_children_answers_at_once_when_no_child_has_a_question_open() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    fixture.app.unload(&child);

    let reply = call(&mut fixture, &parent, OrchestratorTool::ListChildren);

    assert_eq!(reply.answers().len(), 1);
    assert!(!fixture.app.loading(&child));
    assert!(fixture.store.take_events().is_empty());
}

#[test]
fn a_session_without_a_parent_loads_nothing_when_its_turn_ends() {
    let Family {
        mut fixture,
        project,
        ..
    } = family();
    let plain = attached_session(
        &mut fixture,
        &project,
        Scope::Repository(crate::app::test_support::repository("web")),
    );
    fixture.app.unload(&plain);

    send(
        &mut fixture,
        &plain,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );

    assert!(!fixture.app.loading(&plain));
    assert!(fixture.store.take_events().is_empty());
}

#[test]
fn a_report_reads_the_childs_turn_as_it_ended_not_the_prompt_after_it() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    fixture.app.unload(&child);
    send(
        &mut fixture,
        &child,
        AgentUpdate::AgentText("All done".into()),
    );
    // Waits for the turn's end, then goes out at once, as it always did.
    fixture
        .app
        .deliver(
            &child,
            crate::app::generated::Generated::FromOrchestrator("next".into()),
        )
        .unwrap();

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
            "All done"
        )
    );
    assert!(
        fixture
            .app
            .loaded(&child)
            .entries()
            .contains(&Entry::OrchestratorPrompt("next".into()))
    );
}

#[test]
fn a_failed_load_shows_in_the_view_and_selecting_again_retries() {
    let mut stored = stored(MemoryStore::new());
    stored.fixture.store.set_corrupt_updates(true);
    stored.select();
    assert_eq!(
        apply_store(&mut stored.fixture.app, &stored.fixture.store).len(),
        1
    );

    let view = stored.fixture.app.session_view().unwrap();
    assert!(view.load_failed);
    assert!(!view.loading);
    assert!(view.entries.is_empty());
    assert!(stored.fixture.app.env_view().is_some());

    stored.fixture.store.set_corrupt_updates(false);
    stored.select();
    assert!(stored.fixture.app.session_view().unwrap().loading);
    settle_store(&mut stored.fixture);
    let view = stored.fixture.app.session_view().unwrap();
    assert!(!view.load_failed);
    assert_eq!(view.entries, [Entry::user("hi")]);
}

/// The records `session` has in the store, oldest first.
fn stored_records(fixture: &Fixture, session: &SessionId) -> Vec<TranscriptRecord> {
    let project = fixture.store.project_of(session).unwrap();
    fixture
        .store
        .load_records(project, session.clone())
        .unwrap()
}

#[test]
fn a_record_to_an_unloaded_session_is_stored_only_and_comes_with_its_load() {
    let mut stored = stored(MemoryStore::new());
    let session = stored.session.clone();

    notice(&mut stored, "meanwhile");

    // Stored at once, and kept nowhere else: nothing is applied or kept aside.
    assert_eq!(
        stored_records(&stored.fixture, &session),
        [
            TranscriptRecord::UserText("hi".into()),
            TranscriptRecord::Notice("meanwhile".into())
        ]
    );
    assert!(stored.fixture.app.transcript(&session).is_none());
    assert!(!stored.fixture.app.loading(&session));
    stored.select();
    settle_store(&mut stored.fixture);
    assert_eq!(
        stored.entries(),
        [Entry::user("hi"), Entry::Notice("meanwhile".into())]
    );
}

#[test]
fn a_record_after_a_failed_load_is_stored_only_and_comes_with_the_next_load() {
    let mut stored = stored(MemoryStore::new());
    let session = stored.session.clone();
    stored.fixture.store.set_corrupt_updates(true);
    stored.select();
    assert_eq!(
        apply_store(&mut stored.fixture.app, &stored.fixture.store).len(),
        1
    );

    notice(&mut stored, "after the failure");

    // Not applied: the view still shows nothing, and no load is on its way.
    let view = stored.fixture.app.session_view().unwrap();
    assert!(view.load_failed);
    assert!(view.entries.is_empty());
    assert!(!stored.fixture.app.loading(&session));
    assert!(stored.fixture.store.take_events().is_empty());
    stored.fixture.store.set_corrupt_updates(false);
    stored.select();
    settle_store(&mut stored.fixture);
    // Not kept aside either: it shows once.
    assert_eq!(
        stored.entries(),
        [Entry::user("hi"), Entry::Notice("after the failure".into())]
    );
    assert_eq!(stored_records(&stored.fixture, &session).len(), 2);
}

#[test]
fn a_record_during_a_load_is_stored_once_behind_the_load() {
    let mut stored = stored(MemoryStore::held());
    let session = stored.session.clone();
    stored.select();
    let held = stored.fixture.store.held_commands();

    notice(&mut stored, "during");

    // Queued for the store at once, behind the load.
    assert!(stored.fixture.store.held_commands() > held);
    stored.fixture.store.release();
    settle_store(&mut stored.fixture);
    let during = TranscriptRecord::Notice("during".into());
    let records = stored_records(&stored.fixture, &session);
    assert_eq!(
        records.iter().filter(|record| **record == during).count(),
        1
    );
    assert_eq!(
        stored.entries(),
        [Entry::user("hi"), Entry::Notice("during".into())]
    );
}

#[test]
fn a_late_answer_of_a_load_a_retry_replaced_is_dropped() {
    let mut stored = stored(MemoryStore::held());
    let session = stored.session.clone();
    stored.fixture.store.set_corrupt_updates(true);
    stored.select();
    stored.fixture.store.release();
    let failed = stored.fixture.store.take_events();
    assert_eq!(failed.len(), 1);
    assert!(
        stored
            .fixture
            .app
            .apply_store_event(failed[0].clone())
            .is_err()
    );
    assert!(stored.fixture.app.session_view().unwrap().load_failed);
    // The retry queues a second load; the first one's answer arrives again behind it.
    stored.fixture.store.set_corrupt_updates(false);
    stored.select();
    assert!(stored.fixture.app.loading(&session));

    let late = stored.fixture.app.apply_store_event(failed[0].clone());

    assert!(late.is_ok(), "{late:?}");
    assert!(stored.fixture.app.loading(&session));
    let view = stored.fixture.app.session_view().unwrap();
    assert!(view.loading);
    assert!(!view.load_failed);
    stored.fixture.store.release();
    settle_store(&mut stored.fixture);
    assert_eq!(stored.entries(), [Entry::user("hi")]);
}

#[test]
fn a_load_nobody_asked_for_is_ignored() {
    let mut stored = stored(MemoryStore::new());
    let session = stored.session.clone();
    let events = || StoreEvent::Loaded {
        request: LoadId(4242),
        session: session.clone(),
        records: Ok(vec![TranscriptRecord::UserText("somebody else's".into())]),
    };

    // A session never selected.
    stored.fixture.app.apply_store_event(events()).unwrap();
    assert!(stored.fixture.app.transcript(&session).is_none());
    assert!(!stored.fixture.app.loading(&session));
    // A session that was opened and dropped from memory.
    stored.select();
    settle_store(&mut stored.fixture);
    stored.fixture.app.unload(&session);
    stored.fixture.app.apply_store_event(events()).unwrap();
    assert!(stored.fixture.app.transcript(&session).is_none());
    assert!(!stored.fixture.app.loading(&session));
    assert!(stored.fixture.app.session_view().is_none());
    // A session that is loaded keeps its transcript.
    stored.select();
    settle_store(&mut stored.fixture);
    stored.fixture.app.apply_store_event(events()).unwrap();
    assert_eq!(stored.entries(), [Entry::user("hi")]);
    assert!(stored.fixture.store.take_events().is_empty());
}

/// Lets `child` propose the title `title` for itself and returns the reply, answered or not.
fn propose_title(fixture: &mut Fixture, child: &SessionId, title: &str) -> Arc<RecordingReply> {
    let reply = RecordingReply::new();
    fixture
        .app
        .call_tool(ToolCall {
            session: child.clone(),
            tool: SessionTool::ProposeTitle {
                title: title.into(),
            }
            .into(),
            reply: reply.clone(),
        })
        .unwrap();
    reply
}

/// The line that names each prompt `session` was sent, oldest first: its first line, and for
/// one of Partitur's events the first line between the event's tags.
fn prompt_heads(fixture: &Fixture, session: &SessionId) -> Vec<String> {
    prompts(&fixture.backend, session)
        .iter()
        .map(|prompt| {
            prompt
                .strip_prefix("<partitur-event>\n")
                .unwrap_or(prompt)
                .lines()
                .next()
                .unwrap_or_default()
                .to_owned()
        })
        .collect()
}

/// Ends the turn of `session` and lets whatever was deferred for it go out, one prompt a turn.
fn end_turns(fixture: &mut Fixture, session: &SessionId, turns: usize) {
    for _ in 0..turns {
        send(
            fixture,
            session,
            AgentUpdate::TurnEnded(StopReason::EndTurn),
        );
    }
}

#[test]
fn what_waited_runs_in_the_order_it_came_behind_the_prompts_sent_meanwhile() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();
    let web = attached_child(&mut fixture, &project, &parent, "web", "Web page");
    fixture.app.unload(&parent);
    fixture.app.select_session(parent.clone()).unwrap();
    fixture.app.submit_prompt("again").unwrap();
    let title = propose_title(&mut fixture, &child, "Endpoint");
    finish(&mut fixture, &child, "All done");
    orchestrate(&mut fixture, &web);
    send(
        &mut fixture,
        &web,
        AgentUpdate::AgentText("web done".into()),
    );
    send(
        &mut fixture,
        &web,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    assert!(prompts(&fixture.backend, &parent).is_empty());
    assert!(title.answers().is_empty());

    settle_store(&mut fixture);

    // The parent runs the prompt sent meanwhile, so what waited is deferred, in order.
    assert_eq!(prompt_heads(&fixture, &parent), ["again"]);
    assert_eq!(title.answers().len(), 1);
    end_turns(&mut fixture, &parent, 3);
    assert_eq!(
        prompt_heads(&fixture, &parent),
        [
            "again",
            "title proposal · api · API endpoint",
            "child result · api · API endpoint",
            "child result · web · Web page",
        ]
    );
}

#[test]
fn an_error_of_what_waited_does_not_stop_the_next() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();
    let web = attached_child(&mut fixture, &project, &parent, "web", "Web page");
    fixture.app.unload(&parent);
    finish(&mut fixture, &child, "All done");
    orchestrate(&mut fixture, &web);
    send(
        &mut fixture,
        &web,
        AgentUpdate::AgentText("web done".into()),
    );
    send(
        &mut fixture,
        &web,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    // The first result to go out is the one that fails.
    fixture.backend.fail_next_call();

    let errors = apply_store(&mut fixture.app, &fixture.store);

    assert!(
        matches!(errors.as_slice(), [AppError::Backend(_)]),
        "{errors:?}"
    );
    assert_eq!(
        prompt_heads(&fixture, &parent),
        [
            "child result · api · API endpoint",
            "child result · web · Web page"
        ]
    );
}

#[test]
fn a_failed_load_drops_the_deliveries_that_waited_but_sends_the_prompts_meanwhile() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    fixture.app.unload(&parent);
    fixture.store.set_corrupt_updates_of(parent.clone());
    fixture.app.select_session(parent.clone()).unwrap();
    fixture.app.submit_prompt("again").unwrap();
    finish(&mut fixture, &child, "All done");

    let errors = apply_store(&mut fixture.app, &fixture.store);

    assert!(matches!(
        errors.as_slice(),
        [AppError::Store(StoreError::Corrupt { .. })]
    ));
    assert_eq!(prompt_heads(&fixture, &parent), ["again"]);
    end_turns(&mut fixture, &parent, 2);
    assert_eq!(prompt_heads(&fixture, &parent), ["again"]);
    assert!(fixture.app.session_view().unwrap().load_failed);
}

#[test]
fn a_deleted_sessions_load_drops_what_waited_for_it() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family_on(MemoryStore::held());
    fixture.app.unload(&parent);
    finish(&mut fixture, &child, "All done");
    let title = propose_title(&mut fixture, &child, "Endpoint");

    fixture.app.delete(parent.clone(), &[]).unwrap();
    fixture.store.release();
    let errors = apply_store(&mut fixture.app, &fixture.store);

    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(title.answers(), [Err("the session was deleted".to_owned())]);
    assert!(prompts(&fixture.backend, &parent).is_empty());
    assert!(fixture.app.transcript(&parent).is_none());
}

#[test]
fn needing_a_transcript_again_while_it_loads_queues_no_second_load() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family_on(MemoryStore::held());
    fixture.app.unload(&parent);
    fixture.store.release();
    let loads = fixture.store.update_loads();

    finish(&mut fixture, &child, "All done");
    let title = propose_title(&mut fixture, &child, "Endpoint");
    fixture.store.release();
    settle_store(&mut fixture);

    assert_eq!(fixture.store.update_loads(), loads + 1);
    assert_eq!(title.answers().len(), 1);
    assert!(fixture.app.transcript(&parent).is_some());
    assert_eq!(
        prompt_heads(&fixture, &parent),
        ["child result · api · API endpoint"]
    );
}

#[test]
fn a_failed_load_is_retried_when_a_call_needs_the_transcript_again() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    fixture.app.unload(&parent);
    fixture.store.set_corrupt_updates(true);
    fixture.app.select_session(parent.clone()).unwrap();
    assert_eq!(apply_store(&mut fixture.app, &fixture.store).len(), 1);
    assert!(fixture.app.session_view().unwrap().load_failed);
    fixture.store.set_corrupt_updates(false);

    // Until something needs the transcript, nothing is asked for.
    assert!(!fixture.app.loading(&parent));
    assert!(fixture.store.take_events().is_empty());
    let title = propose_title(&mut fixture, &child, "Endpoint");

    assert!(fixture.app.loading(&parent));
    assert!(title.answers().is_empty());
    let view = fixture.app.session_view().unwrap();
    assert!(view.loading);
    assert!(!view.load_failed);
    settle_store(&mut fixture);
    assert_eq!(title.answers().len(), 1);
    assert!(
        fixture
            .app
            .loaded(&parent)
            .entries()
            .iter()
            .any(|entry| matches!(entry, Entry::TitleProposal(_)))
    );
    assert!(!fixture.app.session_view().unwrap().load_failed);
}

#[test]
fn the_view_of_a_session_is_none_while_unopened_and_loading_is_not_failed() {
    let mut stored = stored(MemoryStore::new());
    let session = stored.session.clone();
    stored.select();
    settle_store(&mut stored.fixture);
    stored.fixture.app.unload(&session);

    // Selected but never asked for in this process: no view at all.
    assert!(stored.fixture.app.session_view().is_none());
    assert!(stored.fixture.app.env_view().is_none());
    stored.select();
    let view = stored.fixture.app.session_view().unwrap();
    assert!(view.loading);
    assert!(!view.load_failed);
    assert!(view.entries.is_empty());
    assert!(stored.fixture.app.env_view().is_some());
    settle_store(&mut stored.fixture);
    let view = stored.fixture.app.session_view().unwrap();
    assert!(!view.loading);
    assert!(!view.load_failed);
}

#[test]
fn the_tree_reads_only_a_loaded_transcript() {
    let mut stored = stored(MemoryStore::new());
    let session = stored.session.clone();
    let project = stored.fixture.store.project_of(&session).unwrap();
    stored
        .fixture
        .store
        .append_record(
            project,
            session.clone(),
            &TranscriptRecord::Usage {
                used: 10,
                size: 100,
            },
        )
        .unwrap();
    stored.fixture.store.set_corrupt_updates(true);
    stored.select();
    // While it loads, as after a failure, the tree knows no usage.
    assert_eq!(tree_node(&stored.fixture.app, &session).usage, None);
    assert_eq!(
        apply_store(&mut stored.fixture.app, &stored.fixture.store).len(),
        1
    );
    assert_eq!(tree_node(&stored.fixture.app, &session).usage, None);

    stored.fixture.store.set_corrupt_updates(false);
    stored.select();
    assert_eq!(tree_node(&stored.fixture.app, &session).usage, None);
    settle_store(&mut stored.fixture);

    assert_eq!(
        tree_node(&stored.fixture.app, &session).usage,
        Some((10, 100))
    );
    assert_eq!(
        stored.fixture.app.session_view().unwrap().usage,
        Some((10, 100))
    );
}

#[test]
fn a_report_reads_what_the_child_got_while_its_load_was_on_its_way() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family_on(MemoryStore::held());
    orchestrate(&mut fixture, &child);
    fixture.app.unload(&child);
    fixture.app.select_session(child.clone()).unwrap();
    // Kept aside behind the load: the report's cut counts it, not what comes after the turn.
    send(
        &mut fixture,
        &child,
        AgentUpdate::AgentText("All done".into()),
    );
    send(
        &mut fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    fixture
        .app
        .deliver(
            &child,
            crate::app::generated::Generated::FromOrchestrator("next".into()),
        )
        .unwrap();
    assert!(prompts(&fixture.backend, &parent).is_empty());

    fixture.store.release();
    settle_store(&mut fixture);

    assert_eq!(
        last_prompt(&fixture.backend, &parent),
        result_text(
            &child,
            TurnOrigin::Orchestrator,
            &ChildOutcome::Ended(StopReason::EndTurn),
            "All done"
        )
    );
    assert!(
        fixture
            .app
            .loaded(&child)
            .entries()
            .contains(&Entry::OrchestratorPrompt("next".into()))
    );
}

#[test]
fn an_error_of_the_prompts_sent_meanwhile_does_not_stop_what_waited() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    fixture.app.unload(&parent);
    fixture.app.select_session(parent.clone()).unwrap();
    fixture.app.submit_prompt("again").unwrap();
    let title = propose_title(&mut fixture, &child, "Endpoint");
    finish(&mut fixture, &child, "All done");
    // The prompt sent meanwhile is the first call the arriving load makes, and it fails.
    fixture.backend.fail_next_call();

    let errors = apply_store(&mut fixture.app, &fixture.store);

    assert!(
        matches!(errors.as_slice(), [AppError::Backend(_)]),
        "{errors:?}"
    );
    // What waited ran all the same: the tool call is answered and the result is deferred.
    assert_eq!(title.answers().len(), 1);
    assert!(fixture.app.transcript(&parent).is_some());
    end_turns(&mut fixture, &parent, 2);
    assert_eq!(
        prompt_heads(&fixture, &parent),
        [
            "again",
            "title proposal · api · API endpoint",
            "child result · api · API endpoint"
        ]
    );
}

#[test]
fn a_failed_load_returns_the_error_of_the_prompts_sent_meanwhile_before_its_own() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    fixture.app.unload(&parent);
    fixture.store.set_corrupt_updates_of(parent.clone());
    fixture.app.select_session(parent.clone()).unwrap();
    fixture.app.submit_prompt("again").unwrap();
    let title = propose_title(&mut fixture, &child, "Endpoint");
    fixture.backend.fail_next_call();

    let errors = apply_store(&mut fixture.app, &fixture.store);

    // The prompt's error comes back, the load's does not; the failure shows all the same and
    // the call that waited is answered with it.
    assert!(
        matches!(errors.as_slice(), [AppError::Backend(_)]),
        "{errors:?}"
    );
    assert!(fixture.app.session_view().unwrap().load_failed);
    let answers = title.answers();
    assert_eq!(answers.len(), 1);
    assert!(answers[0].is_err());
    assert_eq!(prompt_heads(&fixture, &parent), ["again"]);
}
