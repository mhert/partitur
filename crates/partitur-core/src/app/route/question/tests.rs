#![allow(clippy::disallowed_methods)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs;
use std::sync::Arc;

use tempfile::TempDir;

use super::*;
use crate::Role;
use crate::app::generated::Generated;
use crate::app::test_support::{Guarded, app_and_files_on, app_on};
use crate::app::test_support::{deferred, queued_waits, select};
use crate::backend::{
    AgentUpdate, BackendEvent, PermissionKind, PermissionOption, PromptContent, StopReason,
    ToolKind,
};
use crate::ids::{
    BackendSessionId, PermissionId, PermissionOptionId, ProjectId, RepositoryId, ToolCallId,
};
use crate::question::{QUESTION_RECORDED, QuestionOption};
use crate::review::ReviewDecision;
use crate::session::Scope;
use crate::session::Status;
use crate::store::Store as _;
use crate::testing::{Call, MemoryStore, RecordingBackend, RecordingReply};
use crate::tool_call::{PartiturTool, ToolCall};
use crate::transcript::Entry;
use crate::{ModuleEvent, SuperpowersV7Event};

struct Fixture {
    app: Guarded,
    backend: RecordingBackend,
    store: MemoryStore,
    project: ProjectId,
    _dir: TempDir,
}

/// An open project with two git repositories, `api` and `web`.
fn fixture() -> Fixture {
    let dir = TempDir::new().unwrap();
    for name in ["api", "web"] {
        fs::create_dir_all(dir.path().join(name).join(".git")).unwrap();
    }
    let store = MemoryStore::new();
    let backend = RecordingBackend::new();
    let (mut app, files) = app_and_files_on(&store, &backend);
    let project = crate::testing::open_project(&mut app, &files, dir.path()).unwrap();
    Fixture {
        app,
        backend,
        store,
        project,
        _dir: dir,
    }
}

/// An attached session in `scope`, as though its instructions were already sent.
fn attached(fixture: &mut Fixture, scope: Scope) -> SessionId {
    let session = fixture
        .app
        .new_session(fixture.project.clone(), scope)
        .unwrap();
    let calls = fixture.backend.calls();
    let (request, _, _) = calls.last().unwrap().as_new_session().unwrap();
    fixture
        .app
        .apply_event(BackendEvent::SessionCreated {
            request,
            session: session.clone(),
            backend_session: BackendSessionId::new(format!("b-{session}")),
            config: Vec::new(),
        })
        .unwrap();
    fixture
        .app
        .change_session(session.clone(), |ready| ready.instructions_injected = true)
        .unwrap();
    session
}

fn plain(fixture: &mut Fixture) -> SessionId {
    attached(
        fixture,
        Scope::Repository(RepositoryId::try_from("api").unwrap()),
    )
}

fn question(labels: &[&str]) -> Question {
    Question {
        text: "Which way?".into(),
        options: labels
            .iter()
            .map(|label| QuestionOption {
                label: (*label).into(),
                description: None,
            })
            .collect(),
    }
}

fn call(
    fixture: &mut Fixture,
    session: &SessionId,
    tool: impl Into<PartiturTool>,
) -> Arc<RecordingReply> {
    let reply = RecordingReply::new();
    fixture
        .app
        .call_tool(ToolCall {
            session: session.clone(),
            tool: tool.into(),
            reply: reply.clone(),
        })
        .unwrap();
    reply
}

fn ask(fixture: &mut Fixture, session: &SessionId, labels: &[&str]) -> Arc<RecordingReply> {
    call(fixture, session, PartiturTool::AskUser(question(labels)))
}

fn send(fixture: &mut Fixture, session: &SessionId, update: AgentUpdate) {
    fixture
        .app
        .apply_event(BackendEvent::Update {
            session: session.clone(),
            update,
        })
        .unwrap();
}

fn end_turn(fixture: &mut Fixture, session: &SessionId) {
    send(
        fixture,
        session,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
}

fn status(fixture: &Fixture, session: &SessionId) -> Status {
    fixture.app.session(session).unwrap().status
}

/// Selects `session` and runs a turn of it that asks a question and ends.
fn asked_and_ended(fixture: &mut Fixture, session: &SessionId) {
    select(&mut fixture.app, &fixture.store, session.clone());
    fixture.app.submit_prompt("start").unwrap();
    ask(fixture, session, &["Inline", "Subagent"]);
    end_turn(fixture, session);
}

fn questions(fixture: &Fixture, session: &SessionId) -> Vec<Option<QuestionOutcome>> {
    fixture
        .app
        .loaded(session)
        .entries()
        .iter()
        .filter_map(|entry| match entry {
            Entry::Question { outcome, .. } => Some(outcome.clone()),
            _ => None,
        })
        .collect()
}

fn child_results(fixture: &Fixture, parent: &SessionId) -> usize {
    fixture
        .store
        .load_records(fixture.store.project_of(parent).unwrap(), parent.clone())
        .unwrap()
        .iter()
        .filter(|update| matches!(update, TranscriptRecord::ChildResult { .. }))
        .count()
}

#[test]
fn ask_records_the_question_and_answers_at_once() {
    let mut fixture = fixture();
    let session = plain(&mut fixture);
    select(&mut fixture.app, &fixture.store, session.clone());

    let reply = ask(&mut fixture, &session, &["Inline", "Subagent"]);

    assert_eq!(reply.answers(), [Ok(QUESTION_RECORDED.to_owned())]);
    assert_eq!(questions(&fixture, &session), [None]);
    let id = fixture.app.current_question().cloned().unwrap();
    assert_eq!(fixture.app.loaded(&session).open_question().unwrap().0, &id);
    let saved = fixture
        .store
        .load_sessions(fixture.project.clone())
        .unwrap()
        .into_iter()
        .find(|saved| saved.id == session)
        .unwrap();
    assert_eq!(saved.question, Some(id));
}

#[test]
fn no_question_is_current_without_a_selection_or_in_another_session() {
    let mut fixture = fixture();
    assert_eq!(fixture.app.current_question(), None);
    let asking = plain(&mut fixture);
    ask(&mut fixture, &asking, &["a", "b"]);
    assert!(fixture.app.question_open(&asking));
    let other = plain(&mut fixture);

    select(&mut fixture.app, &fixture.store, other);
    assert_eq!(fixture.app.current_question(), None);

    select(&mut fixture.app, &fixture.store, asking);
    assert!(fixture.app.current_question().is_some());
}

#[test]
fn an_invalid_question_is_a_tool_error_and_records_nothing() {
    let mut fixture = fixture();
    let session = plain(&mut fixture);

    let reply = ask(&mut fixture, &session, &["Only"]);

    assert_eq!(
        reply.answers(),
        [Err("ask_user takes 2 to 6 options, got 1".to_owned())]
    );
    assert!(
        !fixture
            .store
            .load_records(fixture.store.project_of(&session).unwrap(), session.clone())
            .unwrap()
            .iter()
            .any(|update| matches!(update, TranscriptRecord::QuestionAsked { .. }))
    );
    assert!(!fixture.app.question_open(&session));
}

#[test]
fn a_plain_session_may_ask() {
    let mut fixture = fixture();
    let session = plain(&mut fixture);
    assert!(
        !fixture
            .app
            .session(&session)
            .unwrap()
            .role
            .is_orchestrator()
    );

    let reply = ask(&mut fixture, &session, &["a", "b"]);

    assert_eq!(reply.answers(), [Ok(QUESTION_RECORDED.to_owned())]);
}

#[test]
fn an_unknown_session_may_not_ask() {
    let mut fixture = fixture();
    let session = fixture
        .app
        .new_session(
            fixture.project.clone(),
            Scope::Repository(RepositoryId::try_from("api").unwrap()),
        )
        .unwrap();

    let reply = ask(&mut fixture, &session, &["a", "b"]);

    assert_eq!(reply.answers(), [Err("unknown session".to_owned())]);
    assert!(!fixture.app.question_open(&session));
}

#[test]
fn a_second_question_supersedes_the_first() {
    let mut fixture = fixture();
    let session = plain(&mut fixture);
    select(&mut fixture.app, &fixture.store, session.clone());

    ask(&mut fixture, &session, &["a", "b"]);
    let first = fixture.app.current_question().cloned().unwrap();
    ask(&mut fixture, &session, &["c", "d"]);

    assert_eq!(
        questions(&fixture, &session),
        [Some(QuestionOutcome::Superseded), None]
    );
    assert_ne!(fixture.app.current_question(), Some(&first));
    assert!(fixture.app.current_question().is_some());
}

#[test]
fn a_turn_ending_with_a_question_open_waits_for_you() {
    let mut fixture = fixture();
    let session = plain(&mut fixture);
    select(&mut fixture.app, &fixture.store, session.clone());
    fixture.app.submit_prompt("start").unwrap();

    ask(&mut fixture, &session, &["a", "b"]);
    end_turn(&mut fixture, &session);

    assert_eq!(status(&fixture, &session), Status::WaitingForYou);
}

/// A request of the agent to edit `main.rs`, which it may be allowed once.
fn edit_request() -> AgentUpdate {
    AgentUpdate::PermissionRequested {
        id: PermissionId(1),
        tool_call_id: ToolCallId::new("t-1"),
        title: "Edit main.rs".into(),
        kind: ToolKind::Edit,
        options: vec![PermissionOption {
            id: PermissionOptionId::new("allow"),
            name: "Allow".into(),
            kind: PermissionKind::AllowOnce,
        }],
        name: None,
        locations: Vec::new(),
        partitur_tool: false,
        command: None,
    }
}

fn allow_edit(fixture: &mut Fixture, session: &SessionId) {
    fixture
        .app
        .answer_permission(
            session.clone(),
            PermissionId(1),
            Some(PermissionOptionId::new("allow")),
        )
        .unwrap();
}

#[test]
fn an_answered_permission_after_the_turn_keeps_waiting_for_an_open_question() {
    let mut fixture = fixture();
    let session = plain(&mut fixture);
    select(&mut fixture.app, &fixture.store, session.clone());
    fixture.app.submit_prompt("start").unwrap();
    ask(&mut fixture, &session, &["a", "b"]);
    send(&mut fixture, &session, edit_request());
    end_turn(&mut fixture, &session);

    allow_edit(&mut fixture, &session);

    assert_eq!(status(&fixture, &session), Status::WaitingForYou);
    assert!(fixture.app.question_open(&session));
}

#[test]
fn a_failed_turn_with_an_open_question_leaves_the_session_failed() {
    let mut fixture = fixture();
    let session = plain(&mut fixture);
    select(&mut fixture.app, &fixture.store, session.clone());
    fixture.app.submit_prompt("start").unwrap();
    ask(&mut fixture, &session, &["a", "b"]);

    send(&mut fixture, &session, AgentUpdate::Failed("boom".into()));

    assert!(fixture.app.question_open(&session));
    assert_eq!(status(&fixture, &session), Status::Failed);
}

#[test]
fn a_question_asked_while_a_late_permission_waits_wins_over_idle() {
    let mut fixture = fixture();
    let session = plain(&mut fixture);
    select(&mut fixture.app, &fixture.store, session.clone());
    fixture.app.submit_prompt("start").unwrap();
    end_turn(&mut fixture, &session);
    send(&mut fixture, &session, edit_request());
    ask(&mut fixture, &session, &["a", "b"]);

    allow_edit(&mut fixture, &session);

    assert_eq!(status(&fixture, &session), Status::WaitingForYou);
}

#[test]
fn a_question_dismissed_while_a_permission_outlasts_the_turn_leaves_the_session_idle() {
    let mut fixture = fixture();
    let session = plain(&mut fixture);
    select(&mut fixture.app, &fixture.store, session.clone());
    fixture.app.submit_prompt("start").unwrap();
    ask(&mut fixture, &session, &["a", "b"]);
    send(&mut fixture, &session, edit_request());
    end_turn(&mut fixture, &session);
    fixture.app.cancel_question(session.clone()).unwrap();
    assert_eq!(status(&fixture, &session), Status::WaitingForYou);

    allow_edit(&mut fixture, &session);

    assert_eq!(status(&fixture, &session), Status::Idle);
}

#[test]
fn a_question_dismissed_while_a_permission_outlasts_the_turn_takes_no_deferred_prompt() {
    let mut fixture = fixture();
    let session = plain(&mut fixture);
    select(&mut fixture.app, &fixture.store, session.clone());
    fixture.app.submit_prompt("start").unwrap();
    ask(&mut fixture, &session, &["a", "b"]);
    send(&mut fixture, &session, edit_request());
    fixture
        .app
        .deliver(&session, Generated::FromOrchestrator("Add it".into()))
        .unwrap();
    end_turn(&mut fixture, &session);
    assert!(fixture.app.permissions.outlasted(&session));
    assert_eq!(deferred(&fixture.app, &session), 1);
    let calls = fixture.backend.calls();

    fixture.app.cancel_question(session.clone()).unwrap();

    assert_eq!(deferred(&fixture.app, &session), 1);
    assert_eq!(fixture.backend.calls(), calls);
}

#[test]
fn answering_sends_the_label_as_the_users_prompt() {
    let mut fixture = fixture();
    let session = plain(&mut fixture);
    asked_and_ended(&mut fixture, &session);

    fixture
        .app
        .answer_question(session.clone(), "Inline")
        .unwrap();

    assert_eq!(
        fixture.backend.calls().last(),
        Some(&Call::Prompt {
            session: session.clone(),
            content: vec![PromptContent::Text("Inline".into())],
        })
    );
    assert_eq!(
        questions(&fixture, &session),
        [Some(QuestionOutcome::Answered("Inline".into()))]
    );
    assert!(!fixture.app.question_open(&session));
    assert_eq!(status(&fixture, &session), Status::Running);
    end_turn(&mut fixture, &session);
    assert_eq!(status(&fixture, &session), Status::Idle);
}

#[test]
fn a_blank_answer_does_nothing() {
    let mut fixture = fixture();
    let session = plain(&mut fixture);
    asked_and_ended(&mut fixture, &session);
    let calls = fixture.backend.calls().len();

    fixture.app.answer_question(session.clone(), "  ").unwrap();

    assert_eq!(fixture.backend.calls().len(), calls);
    assert!(fixture.app.question_open(&session));
    assert_eq!(status(&fixture, &session), Status::WaitingForYou);
}

#[test]
fn an_answer_during_a_turn_is_refused_and_keeps_the_question() {
    let mut fixture = fixture();
    let session = plain(&mut fixture);
    select(&mut fixture.app, &fixture.store, session.clone());
    fixture.app.submit_prompt("start").unwrap();
    ask(&mut fixture, &session, &["a", "b"]);

    let refused = fixture.app.answer_question(session.clone(), "a");

    assert!(matches!(refused, Err(AppError::TurnInProgress)));
    assert!(fixture.app.question_open(&session));
}

#[test]
fn a_prepared_prompt_answers_the_open_question_with_its_text() {
    let mut fixture = fixture();
    let session = plain(&mut fixture);
    asked_and_ended(&mut fixture, &session);

    fixture
        .app
        .submit_prepared(&session, "do X", Vec::new())
        .unwrap();

    assert_eq!(
        questions(&fixture, &session),
        [Some(QuestionOutcome::Answered("do X".into()))]
    );
    assert!(!fixture.app.question_open(&session));
}

#[test]
fn a_typed_prompt_answers_the_open_question() {
    let mut fixture = fixture();
    let session = plain(&mut fixture);
    asked_and_ended(&mut fixture, &session);

    fixture.app.submit_prompt("do X").unwrap();

    assert_eq!(
        questions(&fixture, &session),
        [Some(QuestionOutcome::Answered("do X".into()))]
    );
    assert!(!fixture.app.question_open(&session));
    end_turn(&mut fixture, &session);
    assert_eq!(status(&fixture, &session), Status::Idle);
}

#[test]
fn a_prompt_that_cannot_be_queued_leaves_the_question_open() {
    let mut fixture = fixture();
    let session = plain(&mut fixture);
    asked_and_ended(&mut fixture, &session);
    fixture.backend.fail_next_call();

    assert!(fixture.app.submit_prompt("do X").is_err());

    assert!(fixture.app.question_open(&session));
}

#[test]
fn cancel_closes_the_question_and_sends_nothing() {
    let mut fixture = fixture();
    let session = plain(&mut fixture);
    asked_and_ended(&mut fixture, &session);
    let calls = fixture.backend.calls();

    fixture.app.cancel_question(session.clone()).unwrap();

    assert_eq!(fixture.backend.calls(), calls);
    assert_eq!(
        questions(&fixture, &session),
        [Some(QuestionOutcome::Cancelled)]
    );
    assert!(!fixture.app.question_open(&session));
    assert_eq!(status(&fixture, &session), Status::Idle);
}

#[test]
fn a_question_closes_with_the_decider_that_answered_it() {
    let mut fixture = fixture();
    let session = plain(&mut fixture);
    asked_and_ended(&mut fixture, &session);
    let by_user = fixture
        .store
        .load_records(fixture.store.project_of(&session).unwrap(), session.clone())
        .unwrap();
    assert!(
        by_user
            .iter()
            .all(|update| !matches!(update, TranscriptRecord::QuestionClosed { .. }))
    );

    fixture
        .app
        .close_question(&session, QuestionOutcome::Cancelled, Decider::Orchestrator)
        .unwrap();

    let updates = fixture
        .store
        .load_records(fixture.store.project_of(&session).unwrap(), session.clone())
        .unwrap();
    assert!(matches!(
        updates.last(),
        Some(TranscriptRecord::QuestionClosed {
            outcome: QuestionOutcome::Cancelled,
            decider: Decider::Orchestrator,
            ..
        })
    ));
    asked_and_ended(&mut fixture, &session);
    fixture.app.cancel_question(session.clone()).unwrap();
    let updates = fixture
        .store
        .load_records(fixture.store.project_of(&session).unwrap(), session)
        .unwrap();
    assert!(matches!(
        updates.last(),
        Some(TranscriptRecord::QuestionClosed {
            decider: Decider::User,
            ..
        })
    ));
}

#[test]
fn cancel_keeps_waiting_for_an_open_gate() {
    let mut fixture = fixture();
    let session = plain(&mut fixture);
    select(&mut fixture.app, &fixture.store, session.clone());
    fixture.app.submit_prompt("start").unwrap();
    call(
        &mut fixture,
        &session,
        PartiturTool::from(ModuleEvent::from(
            SuperpowersV7Event::RequestDesignApproval {
                path: "design.md".into(),
            },
        )),
    );
    ask(&mut fixture, &session, &["a", "b"]);
    end_turn(&mut fixture, &session);

    fixture.app.cancel_question(session.clone()).unwrap();

    assert_eq!(status(&fixture, &session), Status::WaitingForYou);
}

#[test]
fn approving_a_gate_answers_the_open_question_with_the_approval_text() {
    let mut fixture = fixture();
    let session = plain(&mut fixture);
    select(&mut fixture.app, &fixture.store, session.clone());
    fixture.app.submit_prompt("start").unwrap();
    call(
        &mut fixture,
        &session,
        PartiturTool::from(ModuleEvent::from(
            SuperpowersV7Event::RequestDesignApproval {
                path: "design.md".into(),
            },
        )),
    );
    ask(&mut fixture, &session, &["a", "b"]);
    end_turn(&mut fixture, &session);

    fixture.app.approve_gate(session.clone()).unwrap();

    let text = "Design approved. Write the implementation plan.";
    assert_eq!(
        questions(&fixture, &session),
        [Some(QuestionOutcome::Answered(text.into()))]
    );
    assert_eq!(fixture.app.session(&session).unwrap().question, None);
    end_turn(&mut fixture, &session);
    assert_eq!(status(&fixture, &session), Status::Idle);
}

#[test]
fn cancel_keeps_waiting_for_an_undecided_proposal() {
    let mut fixture = fixture();
    let session = plain(&mut fixture);
    asked_and_ended(&mut fixture, &session);
    fixture
        .app
        .undecided
        .proposed(&session, crate::ids::ProposalId::new(), Vec::new());

    fixture.app.cancel_question(session.clone()).unwrap();

    assert_eq!(status(&fixture, &session), Status::WaitingForYou);
}

#[test]
fn cancel_keeps_waiting_for_a_permission_request() {
    let mut fixture = fixture();
    let session = plain(&mut fixture);
    asked_and_ended(&mut fixture, &session);
    fixture
        .app
        .permissions
        .held(&session, crate::ids::PermissionId(1), Vec::new());

    fixture.app.cancel_question(session.clone()).unwrap();

    assert_eq!(status(&fixture, &session), Status::WaitingForYou);
}

#[test]
fn cancel_leaves_a_running_session_running() {
    let mut fixture = fixture();
    let session = plain(&mut fixture);
    select(&mut fixture.app, &fixture.store, session.clone());
    fixture.app.submit_prompt("start").unwrap();
    ask(&mut fixture, &session, &["a", "b"]);

    fixture.app.cancel_question(session.clone()).unwrap();

    assert_eq!(status(&fixture, &session), Status::Running);
}

#[test]
fn answering_without_a_question_is_refused() {
    let mut fixture = fixture();
    let session = plain(&mut fixture);

    assert!(matches!(
        fixture.app.answer_question(session.clone(), "a"),
        Err(AppError::NoQuestion(refused)) if refused == session
    ));
    assert!(matches!(
        fixture.app.cancel_question(session.clone()),
        Err(AppError::NoQuestion(refused)) if refused == session
    ));
    assert!(matches!(
        fixture.app.cancel_question(SessionId::new()),
        Err(AppError::UnknownSession(_))
    ));
}

#[test]
fn a_child_result_waits_while_the_orchestrators_question_is_open() {
    let mut fixture = fixture();
    let parent = attached(&mut fixture, Scope::Project);
    assert!(fixture.app.session(&parent).unwrap().role.is_orchestrator());
    let child = plain(&mut fixture);
    fixture
        .app
        .change_session(child.clone(), |spawned| {
            spawned.role = Role::Child {
                parent: parent.clone(),
            };
        })
        .unwrap();
    asked_and_ended(&mut fixture, &parent);
    assert_eq!(status(&fixture, &parent), Status::WaitingForYou);

    fixture
        .app
        .deliver(&child, Generated::FromOrchestrator("Add it".into()))
        .unwrap();
    end_turn(&mut fixture, &child);

    assert_eq!(child_results(&fixture, &parent), 0);
    assert_eq!(deferred(&fixture.app, &parent), 1);
    assert!(fixture.app.question_open(&parent));
    assert_eq!(status(&fixture, &parent), Status::WaitingForYou);
}

#[test]
fn a_child_with_an_open_question_reports_that_it_waits() {
    let mut fixture = fixture();
    let parent = attached(&mut fixture, Scope::Project);
    let child = plain(&mut fixture);
    fixture
        .app
        .change_session(child.clone(), |spawned| {
            spawned.role = Role::Child {
                parent: parent.clone(),
            };
        })
        .unwrap();
    fixture
        .app
        .deliver(&child, Generated::FromOrchestrator("Add it".into()))
        .unwrap();
    ask(&mut fixture, &child, &["a", "b"]);
    end_turn(&mut fixture, &child);

    assert_eq!(child_results(&fixture, &parent), 1);
    assert_eq!(status(&fixture, &child), Status::WaitingForYou);

    fixture.app.answer_question(child.clone(), "a").unwrap();
    end_turn(&mut fixture, &child);

    // The second result waits behind the orchestrator's turn the first one started.
    end_turn(&mut fixture, &parent);
    assert_eq!(child_results(&fixture, &parent), 2);
}

#[test]
fn an_open_question_survives_a_restart() {
    let mut fixture = fixture();
    let session = plain(&mut fixture);
    asked_and_ended(&mut fixture, &session);
    let id = fixture.app.current_question().cloned().unwrap();

    let mut restarted = app_on(&fixture.store, &fixture.backend);

    assert_eq!(
        restarted.session(&session).unwrap().status,
        Status::WaitingForYou
    );
    select(&mut restarted, &fixture.store, session.clone());
    assert_eq!(restarted.current_question(), Some(&id));
    restarted
        .answer_question(session.clone(), "Inline")
        .unwrap();
    assert_eq!(restarted.loaded(&session).open_question(), None);
    assert_eq!(restarted.current_question(), None);
}

#[test]
fn a_rebuilt_workflow_view_keeps_a_session_with_a_question_waiting() {
    let mut fixture = fixture();
    let session = plain(&mut fixture);
    select(&mut fixture.app, &fixture.store, session.clone());
    fixture.app.submit_prompt("start").unwrap();
    call(
        &mut fixture,
        &session,
        PartiturTool::from(ModuleEvent::from(SuperpowersV7Event::StartBrainstorming)),
    );
    ask(&mut fixture, &session, &["a", "b"]);
    end_turn(&mut fixture, &session);
    fixture
        .app
        .change_session(session.clone(), |behind| behind.workflow = None)
        .unwrap();

    let mut restarted = app_on(&fixture.store, &fixture.backend);
    select(&mut restarted, &fixture.store, session.clone());

    assert!(restarted.session(&session).unwrap().workflow.is_some());
    assert_eq!(
        restarted.session(&session).unwrap().status,
        Status::WaitingForYou
    );
}

fn records(fixture: &Fixture, session: &SessionId) -> Vec<TranscriptRecord> {
    fixture
        .store
        .load_records(fixture.store.project_of(session).unwrap(), session.clone())
        .unwrap()
}

/// Opens a review of `session`, as its agent's request leaves it.
fn open_review(fixture: &mut Fixture, session: &SessionId) {
    fixture
        .app
        .change_session(session.clone(), |reviewed| {
            reviewed.review_state = Some(crate::review::ReviewState {
                open: Some(crate::review::OpenReview {
                    id: crate::ids::ReviewId::new(),
                    from: "base".into(),
                    to: "c1".into(),
                    summary: "up to c1".into(),
                    requested_at: 10,
                    rewritten: false,
                }),
                ..crate::review::ReviewState::started("base".into())
            });
        })
        .unwrap();
}

fn review_open(fixture: &Fixture, session: &SessionId) -> bool {
    fixture
        .app
        .session(session)
        .unwrap()
        .review_state
        .as_ref()
        .is_some_and(|state| state.open.is_some())
}

fn gate_open(fixture: &Fixture, session: &SessionId) -> bool {
    fixture
        .app
        .session(session)
        .unwrap()
        .workflow
        .as_ref()
        .is_some_and(|view| view.gate.is_some())
}

fn open_design_gate(fixture: &mut Fixture, session: &SessionId) {
    call(
        fixture,
        session,
        PartiturTool::from(ModuleEvent::from(
            SuperpowersV7Event::RequestDesignApproval {
                path: "design.md".into(),
            },
        )),
    );
}

/// A session whose ended turn left a design gate, a question and a review open.
fn gated_asking_and_reviewed(fixture: &mut Fixture) -> SessionId {
    let session = plain(fixture);
    select(&mut fixture.app, &fixture.store, session.clone());
    fixture.app.submit_prompt("start").unwrap();
    open_design_gate(fixture, &session);
    ask(fixture, &session, &["a", "b"]);
    end_turn(fixture, &session);
    open_review(fixture, &session);
    session
}

/// An orchestrator that runs a turn, and a child of it.
fn running_parent_and_child(fixture: &mut Fixture) -> (SessionId, SessionId) {
    let parent = attached(fixture, Scope::Project);
    let child = plain(fixture);
    fixture
        .app
        .change_session(child.clone(), |spawned| {
            spawned.role = Role::Child {
                parent: parent.clone(),
            };
        })
        .unwrap();
    select(&mut fixture.app, &fixture.store, parent.clone());
    fixture.app.submit_prompt("start").unwrap();
    (parent, child)
}

/// Lets `child` ask a question in a turn its orchestrator started and end it, so its wait is
/// queued behind the orchestrator's running turn.
fn child_waits_with_a_question(fixture: &mut Fixture, child: &SessionId) {
    fixture
        .app
        .deliver(child, Generated::FromOrchestrator("Add it".into()))
        .unwrap();
    ask(fixture, child, &["a", "b"]);
    end_turn(fixture, child);
}

#[test]
fn answering_checks_the_session_before_the_question_and_the_text() {
    let mut fixture = fixture();
    let session = plain(&mut fixture);
    select(&mut fixture.app, &fixture.store, session.clone());
    fixture.app.submit_prompt("start").unwrap();

    assert!(matches!(
        fixture.app.answer_question(session.clone(), "a"),
        Err(AppError::TurnInProgress)
    ));
    assert!(matches!(
        fixture.app.answer_question(session.clone(), "  "),
        Err(AppError::TurnInProgress)
    ));
    ask(&mut fixture, &session, &["a", "b"]);
    assert!(matches!(
        fixture.app.answer_question(session.clone(), "  "),
        Err(AppError::TurnInProgress)
    ));
    fixture.app.cancel_question(session.clone()).unwrap();
    end_turn(&mut fixture, &session);
    fixture.app.archive(session.clone()).unwrap();
    assert!(matches!(
        fixture.app.answer_question(session.clone(), "a"),
        Err(AppError::Archived(refused)) if refused == session
    ));
    assert!(matches!(
        fixture.app.answer_question(SessionId::new(), "a"),
        Err(AppError::UnknownSession(_))
    ));
}

#[test]
fn a_blank_answer_without_a_question_is_refused() {
    let mut fixture = fixture();
    let session = plain(&mut fixture);

    assert!(matches!(
        fixture.app.answer_question(session.clone(), "  "),
        Err(AppError::NoQuestion(refused)) if refused == session
    ));
}

#[test]
fn an_answer_closes_the_gate_the_review_and_the_question_as_the_user() {
    let mut fixture = fixture();
    let session = gated_asking_and_reviewed(&mut fixture);

    fixture
        .app
        .answer_question(session.clone(), "Inline")
        .unwrap();

    let records = records(&fixture, &session);
    let position = |wanted: &dyn Fn(&TranscriptRecord) -> bool| {
        records.iter().position(wanted).expect("record missing")
    };
    let gate = position(&|record| {
        matches!(
            record,
            TranscriptRecord::Workflow {
                event: crate::workflow::WorkflowEvent::GateClosed {
                    by: GateCloser::Prompt,
                    decider: Decider::User,
                    ..
                },
                ..
            }
        )
    });
    let review = position(&|record| {
        matches!(
            record,
            TranscriptRecord::ReviewClosed {
                decision: ReviewDecision::Superseded,
                decider: Decider::User,
                ..
            }
        )
    });
    let sent = position(&|record| *record == TranscriptRecord::UserText("Inline".into()));
    let closed = position(&|record| {
        matches!(
            record,
            TranscriptRecord::QuestionClosed {
                outcome: QuestionOutcome::Answered(text),
                decider: Decider::User,
                ..
            } if text == "Inline"
        )
    });
    assert!(gate < sent && review < sent && sent < closed);
    assert!(!gate_open(&fixture, &session));
    assert!(!review_open(&fixture, &session));
    assert!(!fixture.app.question_open(&session));
}

#[test]
fn an_answer_is_sent_and_recorded_as_typed() {
    let mut fixture = fixture();
    let session = plain(&mut fixture);
    asked_and_ended(&mut fixture, &session);

    fixture
        .app
        .answer_question(session.clone(), "  Inline ")
        .unwrap();

    assert_eq!(
        fixture.backend.calls().last(),
        Some(&Call::Prompt {
            session: session.clone(),
            content: vec![PromptContent::Text("  Inline ".into())],
        })
    );
    assert_eq!(
        questions(&fixture, &session),
        [Some(QuestionOutcome::Answered("  Inline ".into()))]
    );
    assert!(records(&fixture, &session).contains(&TranscriptRecord::UserText("  Inline ".into())));
}

#[test]
fn an_answer_the_backend_cannot_take_leaves_question_gate_and_review_open() {
    let mut fixture = fixture();
    let session = gated_asking_and_reviewed(&mut fixture);
    let history = records(&fixture, &session);
    fixture.backend.fail_next_call();

    let failed = fixture.app.answer_question(session.clone(), "Inline");

    assert!(matches!(failed, Err(AppError::Backend(_))));
    assert!(fixture.app.question_open(&session));
    assert!(gate_open(&fixture, &session));
    assert!(review_open(&fixture, &session));
    assert_eq!(records(&fixture, &session), history);
    assert_eq!(status(&fixture, &session), Status::WaitingForYou);
}

#[test]
fn cancel_keeps_a_session_with_a_review_open_waiting_for_you() {
    let mut fixture = fixture();
    let session = plain(&mut fixture);
    asked_and_ended(&mut fixture, &session);
    open_review(&mut fixture, &session);

    fixture.app.cancel_question(session.clone()).unwrap();

    assert_eq!(status(&fixture, &session), Status::WaitingForYou);
    assert!(review_open(&fixture, &session));
}

#[test]
fn cancel_leaves_a_session_that_is_not_waiting_as_it_is() {
    let mut fixture = fixture();
    let session = plain(&mut fixture);
    select(&mut fixture.app, &fixture.store, session.clone());
    fixture.app.submit_prompt("start").unwrap();
    ask(&mut fixture, &session, &["a", "b"]);
    let mut restarted = app_on(&fixture.store, &fixture.backend);
    assert_eq!(
        restarted.session(&session).unwrap().status,
        Status::Interrupted
    );

    restarted.cancel_question(session.clone()).unwrap();

    assert!(!restarted.question_open(&session));
    assert_eq!(
        restarted.session(&session).unwrap().status,
        Status::Interrupted
    );
}

#[test]
fn cancel_in_a_turn_sends_no_held_back_prompt() {
    let mut fixture = fixture();
    let (parent, child) = running_parent_and_child(&mut fixture);
    ask(&mut fixture, &parent, &["a", "b"]);
    fixture
        .app
        .deliver(&child, Generated::FromOrchestrator("Add it".into()))
        .unwrap();
    end_turn(&mut fixture, &child);
    assert_eq!(deferred(&fixture.app, &parent), 1);
    let calls = fixture.backend.calls();

    fixture.app.cancel_question(parent.clone()).unwrap();

    assert_eq!(deferred(&fixture.app, &parent), 1);
    assert_eq!(fixture.backend.calls(), calls);
    assert_eq!(status(&fixture, &parent), Status::Running);
}

#[test]
fn cancel_outside_a_turn_sends_the_prompt_the_question_held_back() {
    let mut fixture = fixture();
    let parent = attached(&mut fixture, Scope::Project);
    let child = plain(&mut fixture);
    fixture
        .app
        .change_session(child.clone(), |spawned| {
            spawned.role = Role::Child {
                parent: parent.clone(),
            };
        })
        .unwrap();
    asked_and_ended(&mut fixture, &parent);
    fixture
        .app
        .deliver(&child, Generated::FromOrchestrator("Add it".into()))
        .unwrap();
    end_turn(&mut fixture, &child);
    assert_eq!(deferred(&fixture.app, &parent), 1);
    assert_eq!(child_results(&fixture, &parent), 0);

    fixture.app.cancel_question(parent.clone()).unwrap();

    assert_eq!(deferred(&fixture.app, &parent), 0);
    assert_eq!(child_results(&fixture, &parent), 1);
    assert_eq!(status(&fixture, &parent), Status::Running);
}

#[test]
fn cancel_after_a_stopped_turn_sends_the_prompt_the_question_held_back() {
    let mut fixture = fixture();
    let (parent, child) = running_parent_and_child(&mut fixture);
    ask(&mut fixture, &parent, &["a", "b"]);
    fixture.app.cancel().unwrap();
    send(
        &mut fixture,
        &parent,
        AgentUpdate::TurnEnded(StopReason::Cancelled),
    );
    fixture
        .app
        .deliver(&child, Generated::FromOrchestrator("Add it".into()))
        .unwrap();
    end_turn(&mut fixture, &child);
    assert_eq!(deferred(&fixture.app, &parent), 1);

    fixture.app.cancel_question(parent.clone()).unwrap();

    assert_eq!(deferred(&fixture.app, &parent), 0);
    assert_eq!(child_results(&fixture, &parent), 1);
}

#[test]
fn dismissing_a_childs_question_drops_the_wait_it_queued() {
    let mut fixture = fixture();
    let (parent, child) = running_parent_and_child(&mut fixture);
    child_waits_with_a_question(&mut fixture, &child);
    assert_eq!(queued_waits(&fixture.app, &parent), [&child]);

    fixture.app.cancel_question(child.clone()).unwrap();

    assert!(queued_waits(&fixture.app, &parent).is_empty());
}

#[test]
fn answering_a_childs_question_drops_the_wait_it_queued() {
    let mut fixture = fixture();
    let (parent, child) = running_parent_and_child(&mut fixture);
    child_waits_with_a_question(&mut fixture, &child);
    assert_eq!(queued_waits(&fixture.app, &parent), [&child]);

    fixture.app.answer_question(child.clone(), "a").unwrap();

    assert!(queued_waits(&fixture.app, &parent).is_empty());
}

#[test]
fn closing_no_question_leaves_the_childs_wait_queued() {
    let mut fixture = fixture();
    let (parent, child) = running_parent_and_child(&mut fixture);
    fixture
        .app
        .deliver(&child, Generated::FromOrchestrator("Add it".into()))
        .unwrap();
    open_design_gate(&mut fixture, &child);
    end_turn(&mut fixture, &child);
    assert_eq!(queued_waits(&fixture.app, &parent), [&child]);
    let history = records(&fixture, &child);

    fixture
        .app
        .close_question(&child, QuestionOutcome::Cancelled, Decider::User)
        .unwrap();

    assert_eq!(queued_waits(&fixture.app, &parent), [&child]);
    assert_eq!(records(&fixture, &child), history);
    assert!(matches!(
        fixture
            .app
            .close_question(&SessionId::new(), QuestionOutcome::Cancelled, Decider::User),
        Err(AppError::UnknownSession(_))
    ));
}

#[test]
fn a_refused_question_leaves_the_open_one_open() {
    let mut fixture = fixture();
    let session = plain(&mut fixture);
    select(&mut fixture.app, &fixture.store, session.clone());
    ask(&mut fixture, &session, &["a", "b"]);
    let first = fixture.app.current_question().cloned().unwrap();
    let history = records(&fixture, &session);

    let reply = ask(&mut fixture, &session, &["Only"]);

    assert_eq!(
        reply.answers(),
        [Err("ask_user takes 2 to 6 options, got 1".to_owned())]
    );
    assert_eq!(fixture.app.current_question(), Some(&first));
    assert_eq!(questions(&fixture, &session), [None]);
    assert_eq!(records(&fixture, &session), history);
}

#[test]
fn a_new_question_supersedes_the_old_one_before_it_is_recorded() {
    let mut fixture = fixture();
    let session = plain(&mut fixture);
    ask(&mut fixture, &session, &["a", "b"]);
    ask(&mut fixture, &session, &["c", "d"]);

    let trail: Vec<&str> = records(&fixture, &session)
        .iter()
        .filter_map(|record| match record {
            TranscriptRecord::QuestionAsked { .. } => Some("asked"),
            TranscriptRecord::QuestionClosed {
                outcome: QuestionOutcome::Superseded,
                decider: Decider::User,
                ..
            } => Some("superseded by the user"),
            _ => None,
        })
        .collect();

    assert_eq!(trail, ["asked", "superseded by the user", "asked"]);
}

#[test]
fn a_question_that_fails_the_check_is_refused_before_the_session_is_looked_up() {
    let mut fixture = fixture();
    let stranger = SessionId::new();

    let refused = fixture.app.ask(&stranger, question(&["Only"]));
    let unknown = fixture.app.ask(&stranger, question(&["a", "b"]));

    assert_eq!(
        refused.unwrap(),
        Err("ask_user takes 2 to 6 options, got 1".to_owned())
    );
    assert!(matches!(unknown, Err(AppError::UnknownSession(id)) if id == stranger));
}

#[test]
fn a_failed_append_of_the_old_questions_closing_leaves_the_new_one_recorded_and_set() {
    let mut fixture = fixture();
    let session = plain(&mut fixture);
    select(&mut fixture.app, &fixture.store, session.clone());
    ask(&mut fixture, &session, &["a", "b"]);
    fixture.store.take_events();
    fixture.store.fail_next_append();

    ask(&mut fixture, &session, &["c", "d"]);

    assert_eq!(fixture.store.take_events().len(), 1);
    let kinds: Vec<&str> = records(&fixture, &session)
        .iter()
        .filter_map(|record| match record {
            TranscriptRecord::QuestionAsked { .. } => Some("asked"),
            TranscriptRecord::QuestionClosed { .. } => Some("closed"),
            _ => None,
        })
        .collect();
    assert_eq!(kinds, ["asked", "asked"]);
    assert!(fixture.app.question_open(&session));
}

#[test]
fn closing_a_question_appends_the_record_before_the_session_is_saved() {
    let mut fixture = fixture();
    let session = plain(&mut fixture);
    ask(&mut fixture, &session, &["a", "b"]);
    let (mut restarted, log) =
        crate::app::test_support::logging_app_on(&fixture.store, &fixture.backend);

    restarted
        .close_question(&session, QuestionOutcome::Cancelled, Decider::User)
        .unwrap();

    assert_eq!(log.take(), ["append QuestionClosed", "save sessions"]);
}

#[test]
fn asking_appends_the_record_before_the_session_is_saved() {
    let mut fixture = fixture();
    let session = plain(&mut fixture);
    let (mut restarted, log) =
        crate::app::test_support::logging_app_on(&fixture.store, &fixture.backend);

    restarted
        .ask(&session, question(&["a", "b"]))
        .unwrap()
        .unwrap();

    assert_eq!(
        log.take(),
        ["append QuestionAsked", "save sessions", "save sessions"]
    );
}
