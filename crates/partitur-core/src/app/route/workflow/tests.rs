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
use crate::app::test_support::{Guarded, app_and_files_on, app_on, last_prompt, prompts};
use crate::app::test_support::{deferred, select};
use crate::backend::AgentUpdate;
use crate::backend::{
    BackendEvent, OrchestratorTool, PermissionKind, PermissionOption, ProposedChild, StopReason,
    ToolKind,
};
use crate::ids::RepositoryId;
use crate::ids::{
    BackendSessionId, PermissionId, PermissionOptionId, ProjectId, SessionId, ToolCallId,
};
use crate::record::TranscriptRecord;
use crate::rejection::PermissionAnswer;
use crate::session::{Scope, Status, TitleSource};
use crate::store::Store as _;
use crate::testing::{Call, MemoryStore, RecordingBackend, RecordingReply};
use crate::tool_call::{PartiturTool, ToolCall};
use crate::workflow::superpowers_v7::{CHECKPOINT, DESIGN, PLAN, State, Step};
use crate::workflow::{
    CHECKPOINT_REACHED, GATE_REQUESTED, GateCloser, GateKind, ModuleId, ModuleState, RECORDED,
};
use crate::{ModuleEvent, SuperpowersV7Event};

struct Fixture {
    app: Guarded,
    backend: RecordingBackend,
    store: MemoryStore,
    files: crate::testing::MemoryFiles,
    project: ProjectId,
    _dir: TempDir,
    // Held so the folder lives as long as the fixture.
}

impl Fixture {
    /// Opens `root` as another project and answers its scan at once.
    fn open(&mut self, root: &std::path::Path) -> ProjectId {
        crate::testing::open_project(&mut self.app, &self.files, root).unwrap()
    }
}

/// An open project with `repositories` as git repositories.
fn fixture(repositories: &[&str]) -> Fixture {
    let dir = TempDir::new().unwrap();
    for name in repositories {
        fs::create_dir_all(dir.path().join(name).join(".git")).unwrap();
    }
    let store = MemoryStore::new();
    let backend = RecordingBackend::new();
    let (mut app, files) = app_and_files_on(&store, &backend);
    let project = crate::testing::open_project(&mut app, &files, dir.path()).unwrap();
    Fixture {
        app,
        files,
        backend,
        store,
        project,
        _dir: dir,
    }
}

/// Lets the files fake answer every read the app asked for.
fn answer_files(fixture: &mut Fixture) {
    let errors = crate::testing::apply_files(&mut fixture.app, &fixture.files);
    assert!(errors.is_empty(), "{errors:?}");
}

fn created(fixture: &mut Fixture, scope: Scope) -> SessionId {
    fixture
        .app
        .new_session(fixture.project.clone(), scope)
        .unwrap()
}

/// A session in `scope` whose backend session exists.
fn attached(fixture: &mut Fixture, scope: Scope) -> SessionId {
    let session = created(fixture, scope);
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
    session
}

fn repository_session(fixture: &mut Fixture) -> SessionId {
    attached(
        fixture,
        Scope::Repository(RepositoryId::try_from("api").unwrap()),
    )
}

fn superpowers(event: SuperpowersV7Event) -> WorkflowEvent {
    WorkflowEvent::from(event)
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

fn report(event: SuperpowersV7Event) -> PartiturTool {
    PartiturTool::from(ModuleEvent::from(event))
}

fn saved_view(fixture: &Fixture, session: &SessionId) -> Option<crate::workflow::WorkflowStatus> {
    fixture
        .store
        .load_sessions(fixture.project.clone())
        .unwrap()
        .into_iter()
        .find(|saved| &saved.id == session)
        .unwrap()
        .workflow
}

#[test]
fn a_reported_event_is_appended_then_saved_with_the_session() {
    let mut fixture = fixture(&["api", "web"]);
    let session = repository_session(&mut fixture);

    let reply = call(
        &mut fixture,
        &session,
        report(SuperpowersV7Event::StartBrainstorming),
    );

    assert_eq!(reply.answers(), [Ok(RECORDED.to_owned())]);
    let updates = fixture
        .store
        .load_records(fixture.store.project_of(&session).unwrap(), session.clone())
        .unwrap();
    assert!(matches!(
        updates.last(),
        Some(TranscriptRecord::Workflow { event, .. })
            if *event == superpowers(SuperpowersV7Event::StartBrainstorming)
    ));
    let view = saved_view(&fixture, &session).unwrap();
    assert_eq!(superpowers_state(&view).step, Some(Step::Brainstorm));
    assert_eq!(view.applied, 1);
}

#[test]
fn a_report_reaches_a_loaded_transcript() {
    let mut fixture = fixture(&["api", "web"]);
    let session = repository_session(&mut fixture);
    select(&mut fixture.app, &fixture.store, session.clone());

    call(
        &mut fixture,
        &session,
        report(SuperpowersV7Event::StartBrainstorming),
    );

    assert_eq!(fixture.app.loaded(&session).workflow_events(), 1);
}

#[test]
fn gate_requests_answer_with_the_end_your_turn_text() {
    let mut fixture = fixture(&["api", "web"]);
    let session = repository_session(&mut fixture);

    let gate = call(
        &mut fixture,
        &session,
        report(SuperpowersV7Event::RequestDesignApproval {
            path: "design.md".into(),
        }),
    );
    let checkpoint = call(
        &mut fixture,
        &session,
        report(SuperpowersV7Event::ReachCheckpoint { after_task: 2 }),
    );

    assert_eq!(gate.answers(), [Ok(GATE_REQUESTED.to_owned())]);
    assert_eq!(checkpoint.answers(), [Ok(CHECKPOINT_REACHED.to_owned())]);
}

#[test]
fn an_orchestrator_may_report_and_a_plain_session_may_not_orchestrate() {
    let mut fixture = fixture(&["api", "web"]);
    let orchestrator = attached(&mut fixture, Scope::Project);
    assert!(
        fixture
            .app
            .session(&orchestrator)
            .unwrap()
            .role
            .is_orchestrator()
    );
    let plain = repository_session(&mut fixture);

    let reported = call(
        &mut fixture,
        &orchestrator,
        report(SuperpowersV7Event::StartBrainstorming),
    );
    let refused = call(&mut fixture, &plain, OrchestratorTool::ListChildren);

    assert_eq!(reported.answers(), [Ok(RECORDED.to_owned())]);
    assert_eq!(
        refused.answers(),
        [Err("this session is not an orchestrator".to_owned())]
    );
    assert!(saved_view(&fixture, &plain).is_none());
}

#[test]
fn reports_from_unknown_or_deleted_sessions_are_refused_and_record_nothing() {
    let mut fixture = fixture(&["api", "web"]);
    let unattached = created(
        &mut fixture,
        Scope::Repository(RepositoryId::try_from("api").unwrap()),
    );
    let deleted = repository_session(&mut fixture);
    fixture.app.delete(deleted.clone(), &[]).unwrap();

    let unknown = call(
        &mut fixture,
        &unattached,
        report(SuperpowersV7Event::StartBrainstorming),
    );
    let gone = call(
        &mut fixture,
        &deleted,
        report(SuperpowersV7Event::StartBrainstorming),
    );

    assert_eq!(unknown.answers(), [Err("unknown session".to_owned())]);
    assert_eq!(gone.answers(), [Err("the session was deleted".to_owned())]);
    assert!(
        fixture
            .store
            .load_records(fixture.store.project_of(&unattached).unwrap(), unattached)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_workflow_without_an_open_gate_loads_idle() {
    let mut fixture = fixture(&["api", "web"]);
    let session = repository_session(&mut fixture);
    fixture
        .app
        .record_workflow(&session, superpowers(design_gate()))
        .unwrap();
    fixture
        .app
        .record_workflow(&session, closed(DESIGN, GateCloser::Approve))
        .unwrap();
    assert!(saved_view(&fixture, &session).unwrap().gate.is_none());
    assert_eq!(status_of(&fixture, &session), Status::Idle);

    let restarted = app_on(&fixture.store, &fixture.backend);

    assert!(restarted.session(&session).unwrap().workflow.is_some());
    assert_eq!(restarted.session(&session).unwrap().status, Status::Idle);
}

#[test]
fn a_view_behind_its_history_is_rebuilt_when_the_transcript_loads() {
    let mut fixture = fixture(&["api", "web"]);
    let session = repository_session(&mut fixture);
    fixture
        .store
        .append_record(
            fixture.store.project_of(&session).unwrap(),
            session.clone(),
            &TranscriptRecord::AgentText("Working on it".into()),
        )
        .unwrap();
    for (at, event) in [
        (
            5,
            superpowers(SuperpowersV7Event::RequestDesignApproval {
                path: "design.md".into(),
            }),
        ),
        (
            9,
            WorkflowEvent::GateClosed {
                module: ModuleId::SuperpowersV7,
                gate: GateKind::new(DESIGN),
                by: GateCloser::Approve,
                decider: crate::Decider::User,
            },
        ),
    ] {
        fixture
            .store
            .append_record(
                fixture.store.project_of(&session).unwrap(),
                session.clone(),
                &TranscriptRecord::Workflow { at, event },
            )
            .unwrap();
    }
    assert!(saved_view(&fixture, &session).is_none());

    let mut restarted = app_on(&fixture.store, &fixture.backend);
    select(&mut restarted, &fixture.store, session.clone());

    let view = saved_view(&fixture, &session).unwrap();
    assert_eq!(superpowers_state(&view).step, Some(Step::Design));
    assert!(view.gate.is_none());
    assert_eq!(
        superpowers_state(&view).design.clone().unwrap().approved_at,
        Some(9)
    );
    assert_eq!(view.applied, 2);
}

#[test]
fn a_view_in_step_with_its_history_is_not_saved_again() {
    let mut fixture = fixture(&["api", "web"]);
    let session = repository_session(&mut fixture);
    call(
        &mut fixture,
        &session,
        report(SuperpowersV7Event::StartBrainstorming),
    );
    let mut restarted = app_on(&fixture.store, &fixture.backend);
    let saves = fixture.store.session_saves(&fixture.project);

    select(&mut restarted, &fixture.store, session);

    assert_eq!(fixture.store.session_saves(&fixture.project), saves);
}

#[test]
fn partitur_tools_are_allowed_without_asking_in_every_session() {
    let mut fixture = fixture(&["api", "web"]);
    let session = repository_session(&mut fixture);
    assert!(!fixture.app.session(&session).unwrap().auto_allow);

    fixture
        .app
        .apply_event(BackendEvent::Update {
            session: session.clone(),
            update: AgentUpdate::PermissionRequested {
                id: PermissionId(1),
                tool_call_id: ToolCallId::new("t-1"),
                title: "superpowers_v7_start_brainstorming".into(),
                kind: ToolKind::Other,
                options: vec![
                    PermissionOption {
                        id: PermissionOptionId::new("allow-once"),
                        name: "Allow".into(),
                        kind: PermissionKind::AllowOnce,
                    },
                    PermissionOption {
                        id: PermissionOptionId::new("reject"),
                        name: "Reject".into(),
                        kind: PermissionKind::RejectOnce,
                    },
                ],
                name: None,
                locations: Vec::new(),
                partitur_tool: true,
                command: None,
            },
        })
        .unwrap();

    assert!(fixture.backend.calls().iter().any(|call| matches!(
        call,
        Call::RespondPermission { answer: PermissionAnswer::Chosen(option), .. } if option.as_str() == "allow-once"
    )));
    assert_ne!(
        fixture.app.session(&session).unwrap().status,
        Status::WaitingForYou
    );
}

#[test]
fn recording_for_an_unknown_session_fails_and_changes_nothing() {
    let mut fixture = fixture(&["api", "web"]);
    let stranger = SessionId::new();

    let result = fixture.app.record_workflow(
        &stranger,
        superpowers(SuperpowersV7Event::StartBrainstorming),
    );

    assert!(matches!(result, Err(AppError::UnknownSession(id)) if id == stranger));
    assert!(!fixture.store.has_records(&stranger));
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

fn status_of(fixture: &Fixture, session: &SessionId) -> Status {
    fixture.app.session(session).unwrap().status
}

fn design_gate() -> SuperpowersV7Event {
    SuperpowersV7Event::RequestDesignApproval {
        path: "design.md".into(),
    }
}

fn plan_gate() -> SuperpowersV7Event {
    SuperpowersV7Event::RequestPlanApproval {
        path: "plan.md".into(),
        tasks: Vec::new(),
        checkpoints: Vec::new(),
    }
}

fn closed(gate: &str, by: GateCloser) -> WorkflowEvent {
    WorkflowEvent::GateClosed {
        module: ModuleId::SuperpowersV7,
        gate: GateKind::new(gate),
        by,
        decider: crate::Decider::User,
    }
}

/// The superpowers state of `status`.
fn superpowers_state(status: &crate::workflow::WorkflowStatus) -> &State {
    match &status.state {
        ModuleState::SuperpowersV7(state) => state,
        other @ ModuleState::BmadV6_12(_) => panic!("not a superpowers state: {other:?}"),
    }
}

/// Lets the user prompt `session`, and its agent report `gate` and answer `answer` before
/// the turn ends.
fn turn_at_gate(
    fixture: &mut Fixture,
    session: &SessionId,
    gate: SuperpowersV7Event,
    answer: &str,
) {
    select(&mut fixture.app, &fixture.store, session.clone());
    fixture.app.submit_prompt("Work on it").unwrap();
    answer_files(fixture);
    call(fixture, session, report(gate));
    send(fixture, session, AgentUpdate::AgentText(answer.into()));
    send(
        fixture,
        session,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
}

/// Lets the agent of `session` answer `answer` and end its running turn.
fn answer_and_end(fixture: &mut Fixture, session: &SessionId, answer: &str) {
    send(fixture, session, AgentUpdate::AgentText(answer.into()));
    send(
        fixture,
        session,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
}

/// The workflow events in the session's history, oldest first.
fn workflow_history(fixture: &Fixture, session: &SessionId) -> Vec<WorkflowEvent> {
    fixture
        .store
        .load_records(fixture.store.project_of(session).unwrap(), session.clone())
        .unwrap()
        .into_iter()
        .filter_map(|update| match update {
            TranscriptRecord::Workflow { event, .. } => Some(event),
            _ => None,
        })
        .collect()
}

/// An orchestrator and a child of it in `api`, both attached.
fn family(fixture: &mut Fixture) -> (SessionId, SessionId) {
    let orchestrator = attached(fixture, Scope::Project);
    assert!(
        fixture
            .app
            .session(&orchestrator)
            .unwrap()
            .role
            .is_orchestrator()
    );
    let child = repository_session(fixture);
    fixture
        .app
        .change_session(child.clone(), |spawned| {
            spawned.role = Role::Child {
                parent: orchestrator.clone(),
            };
        })
        .unwrap();
    (orchestrator, child)
}

/// Opens `kind`'s gate of `session` at `since`, in the view stored with the session.
fn gate_since(fixture: &mut Fixture, session: &SessionId, gate: SuperpowersV7Event, since: u64) {
    fixture
        .app
        .change_session(session.clone(), |gated| {
            gated.workflow = crate::workflow::apply(None, &superpowers(gate), since);
        })
        .unwrap();
}

#[test]
fn a_turn_that_ends_with_a_gate_open_waits_for_you() {
    let mut fixture = fixture(&["api", "web"]);
    let gated = repository_session(&mut fixture);
    let plain = repository_session(&mut fixture);

    turn_at_gate(&mut fixture, &gated, design_gate(), "The design is ready");
    select(&mut fixture.app, &fixture.store, plain.clone());
    fixture.app.submit_prompt("Work on it").unwrap();
    answer_files(&mut fixture);
    answer_and_end(&mut fixture, &plain, "Done");

    assert_eq!(status_of(&fixture, &gated), Status::WaitingForYou);
    assert_eq!(status_of(&fixture, &plain), Status::Idle);
}

#[test]
fn the_turn_an_approved_gate_starts_ends_idle() {
    let mut fixture = fixture(&["api", "web"]);
    let session = repository_session(&mut fixture);
    turn_at_gate(&mut fixture, &session, design_gate(), "The design is ready");
    assert_eq!(status_of(&fixture, &session), Status::WaitingForYou);

    fixture.app.approve_gate(session.clone()).unwrap();
    assert_eq!(status_of(&fixture, &session), Status::Running);
    answer_and_end(&mut fixture, &session, "The plan is written");

    assert_eq!(status_of(&fixture, &session), Status::Idle);
}

#[test]
fn approving_sends_the_fixed_text_and_records_the_closing() {
    let mut fixture = fixture(&["api", "web"]);
    let session = repository_session(&mut fixture);
    turn_at_gate(&mut fixture, &session, design_gate(), "The design is ready");
    let other = repository_session(&mut fixture);
    select(&mut fixture.app, &fixture.store, other);

    fixture.app.approve_gate(session.clone()).unwrap();

    let text = "Design approved. Write the implementation plan.";
    assert!(last_prompt(&fixture.backend, &session).ends_with(text));
    let updates = fixture
        .store
        .load_records(fixture.store.project_of(&session).unwrap(), session.clone())
        .unwrap();
    let [.., closing, prompt] = updates.as_slice() else {
        panic!("too few updates");
    };
    assert!(matches!(
        closing,
        TranscriptRecord::Workflow { event, .. } if *event == closed(DESIGN, GateCloser::Approve)
    ));
    assert_eq!(*prompt, TranscriptRecord::UserText(text.into()));
    let view = saved_view(&fixture, &session).unwrap();
    assert!(view.gate.is_none());
    assert!(
        superpowers_state(&view)
            .design
            .clone()
            .unwrap()
            .approved_at
            .is_some()
    );
    assert_eq!(status_of(&fixture, &session), Status::Running);
}

#[test]
fn each_gate_kind_sends_its_own_text() {
    let mut fixture = fixture(&["api", "web"]);
    let plan = repository_session(&mut fixture);
    let checkpoint = repository_session(&mut fixture);
    turn_at_gate(&mut fixture, &plan, plan_gate(), "The plan is ready");
    turn_at_gate(
        &mut fixture,
        &checkpoint,
        SuperpowersV7Event::ReachCheckpoint { after_task: 2 },
        "Task 2 is done",
    );

    fixture.app.approve_gate(plan.clone()).unwrap();
    fixture.app.approve_gate(checkpoint.clone()).unwrap();

    assert!(last_prompt(&fixture.backend, &plan).ends_with("Plan approved. Execute it."));
    assert!(last_prompt(&fixture.backend, &checkpoint).ends_with("Continue."));
    let saved = saved_view(&fixture, &plan).unwrap();
    assert!(
        superpowers_state(&saved)
            .plan
            .as_ref()
            .unwrap()
            .approved_at
            .is_some()
    );
    assert_eq!(
        workflow_history(&fixture, &checkpoint).last(),
        Some(&closed(CHECKPOINT, GateCloser::Approve))
    );
}

#[test]
fn any_prompt_closes_the_gate_as_a_prompt() {
    let mut fixture = fixture(&["api", "web"]);
    let session = repository_session(&mut fixture);
    turn_at_gate(&mut fixture, &session, design_gate(), "The design is ready");

    fixture.app.submit_prompt("  ").unwrap();
    assert_eq!(
        saved_view(&fixture, &session).unwrap().gate.unwrap().kind,
        GateKind::new(DESIGN)
    );

    fixture
        .app
        .submit_prompt("Changes to the design: x")
        .unwrap();

    assert_eq!(
        workflow_history(&fixture, &session).last(),
        Some(&closed(DESIGN, GateCloser::Prompt))
    );
    let view = saved_view(&fixture, &session).unwrap();
    assert!(view.gate.is_none());
    assert_eq!(
        superpowers_state(&view).design.clone().unwrap().approved_at,
        None
    );
    assert!(last_prompt(&fixture.backend, &session).ends_with("Changes to the design: x"));
}

#[test]
fn a_gate_closes_with_the_decider_that_answered_it() {
    let mut fixture = fixture(&["api", "web"]);
    let session = repository_session(&mut fixture);
    turn_at_gate(&mut fixture, &session, design_gate(), "The design is ready");

    fixture
        .app
        .close_gate(&session, GateCloser::Approve, Decider::Orchestrator)
        .unwrap();

    assert_eq!(
        workflow_history(&fixture, &session).last(),
        Some(&WorkflowEvent::GateClosed {
            module: ModuleId::SuperpowersV7,
            gate: GateKind::new(DESIGN),
            by: GateCloser::Approve,
            decider: Decider::Orchestrator,
        })
    );
    assert!(saved_view(&fixture, &session).unwrap().gate.is_none());
}

#[test]
fn a_turn_started_by_the_orchestrator_closes_the_gate_as_the_orchestrator() {
    let mut fixture = fixture(&["api", "web"]);
    let session = repository_session(&mut fixture);
    turn_at_gate(&mut fixture, &session, design_gate(), "The design is ready");

    fixture
        .app
        .start_turn(
            &session,
            &[TranscriptRecord::UserText("Go on".into())],
            "Go on".into(),
            Vec::new(),
            TurnOrigin::User,
            Some(Closing {
                by: GateCloser::Approve,
                decider: Decider::Orchestrator,
                review: None,
            }),
        )
        .unwrap();

    assert!(matches!(
        workflow_history(&fixture, &session).last(),
        Some(WorkflowEvent::GateClosed {
            by: GateCloser::Approve,
            decider: Decider::Orchestrator,
            ..
        })
    ));
}

#[test]
fn approving_without_a_gate_is_refused() {
    let mut fixture = fixture(&["api", "web"]);
    let session = repository_session(&mut fixture);
    let stranger = SessionId::new();

    let refused = fixture.app.approve_gate(session.clone());
    let unknown = fixture.app.approve_gate(stranger.clone());

    assert!(matches!(refused, Err(AppError::NoGate(id)) if id == session));
    assert!(matches!(unknown, Err(AppError::UnknownSession(id)) if id == stranger));
    assert!(prompts(&fixture.backend, &session).is_empty());
    assert!(workflow_history(&fixture, &session).is_empty());
}

#[test]
fn approving_during_the_turn_is_refused_and_records_nothing() {
    let mut fixture = fixture(&["api", "web"]);
    let session = repository_session(&mut fixture);
    select(&mut fixture.app, &fixture.store, session.clone());
    fixture.app.submit_prompt("Work on it").unwrap();
    answer_files(&mut fixture);
    call(&mut fixture, &session, report(design_gate()));
    assert_eq!(status_of(&fixture, &session), Status::Running);

    let refused = fixture.app.approve_gate(session.clone());

    assert!(matches!(refused, Err(AppError::TurnInProgress)));
    assert_eq!(
        workflow_history(&fixture, &session),
        [superpowers(design_gate())]
    );
    assert!(saved_view(&fixture, &session).unwrap().gate.is_some());
}

#[test]
fn an_archived_session_cannot_be_approved() {
    let mut fixture = fixture(&["api", "web"]);
    let session = repository_session(&mut fixture);
    turn_at_gate(&mut fixture, &session, design_gate(), "The design is ready");
    fixture.app.archive(session.clone()).unwrap();

    let refused = fixture.app.approve_gate(session.clone());

    assert!(matches!(refused, Err(AppError::Archived(id)) if id == session));
    assert!(saved_view(&fixture, &session).unwrap().gate.is_some());
}

#[test]
fn a_gate_open_at_quit_loads_waiting_and_approves_after_restart() {
    let mut fixture = fixture(&["api", "web"]);
    let idle = repository_session(&mut fixture);
    fixture
        .app
        .record_workflow(&idle, superpowers(plan_gate()))
        .unwrap();
    assert_eq!(status_of(&fixture, &idle), Status::Idle);
    let waiting = repository_session(&mut fixture);
    turn_at_gate(&mut fixture, &waiting, design_gate(), "The design is ready");
    let running = repository_session(&mut fixture);
    select(&mut fixture.app, &fixture.store, running.clone());
    fixture.app.submit_prompt("Work on it").unwrap();
    answer_files(&mut fixture);
    call(&mut fixture, &running, report(design_gate()));
    let plain = repository_session(&mut fixture);
    let loads = fixture.store.update_loads();

    let (mut restarted, files) = app_and_files_on(&fixture.store, &fixture.backend);

    let status = |id: &SessionId| restarted.session(id).unwrap().status;
    assert_eq!(status(&idle), Status::WaitingForYou);
    assert_eq!(status(&waiting), Status::WaitingForYou);
    assert_eq!(status(&running), Status::Interrupted);
    assert_eq!(status(&plain), Status::Idle);
    // No history is read: the waiting session's marks say it has no open permission.
    assert_eq!(fixture.store.update_loads(), loads);

    restarted.approve_gate(idle.clone()).unwrap();
    let Some(Call::LoadSession { request, .. }) = fixture.backend.calls().last().cloned() else {
        panic!("the session was not loaded");
    };
    assert!(prompts(&fixture.backend, &idle).is_empty());
    restarted
        .apply_event(BackendEvent::SessionLoaded {
            request,
            session: idle.clone(),
            config: Vec::new(),
        })
        .unwrap();
    assert!(prompts(&fixture.backend, &idle).is_empty());
    assert!(crate::testing::apply_files(&mut restarted, &files).is_empty());

    let sent = prompts(&fixture.backend, &idle);
    assert_eq!(sent.len(), 1);
    assert!(sent[0].ends_with("Plan approved. Execute it."));
    assert_eq!(restarted.session(&idle).unwrap().status, Status::Running);
}

#[test]
fn a_child_at_its_gate_reports_that_it_waits_then_its_next_result() {
    let mut fixture = fixture(&["api", "web"]);
    let (orchestrator, child) = family(&mut fixture);

    turn_at_gate(&mut fixture, &child, design_gate(), "The design is ready");
    answer_files(&mut fixture);

    let reported = prompts(&fixture.backend, &orchestrator);
    assert_eq!(reported.len(), 1);
    // The orchestrator's first prompt starts with its project block.
    assert!(
        reported[0].contains("\n\n<partitur-event>\nchild waits · "),
        "{}",
        reported[0]
    );
    assert!(reported[0].contains("The design is ready"));
    assert_eq!(status_of(&fixture, &child), Status::WaitingForYou);
    answer_and_end(&mut fixture, &orchestrator, "Noted");

    fixture.app.approve_gate(child.clone()).unwrap();
    answer_and_end(&mut fixture, &child, "The plan is written");

    let reported = prompts(&fixture.backend, &orchestrator);
    assert_eq!(reported.len(), 2);
    assert!(
        reported[1].starts_with("<partitur-event>\nchild result · "),
        "{}",
        reported[1]
    );
    assert!(reported[1].contains("The plan is written"));
    assert!(!reported[1].contains("The design is ready"));
}

#[test]
fn a_failed_child_at_its_gate_still_reports() {
    let mut fixture = fixture(&["api", "web"]);
    let (orchestrator, child) = family(&mut fixture);
    select(&mut fixture.app, &fixture.store, child.clone());
    fixture.app.submit_prompt("Work on it").unwrap();
    answer_files(&mut fixture);
    call(&mut fixture, &child, report(design_gate()));

    send(&mut fixture, &child, AgentUpdate::Failed("boom".into()));
    answer_files(&mut fixture);

    let text = last_prompt(&fixture.backend, &orchestrator);
    assert!(text.contains("(failed: boom)"), "{text}");
}

#[test]
fn send_to_child_without_a_decision_is_refused_while_the_child_waits_at_its_gate() {
    let mut fixture = fixture(&["api", "web"]);
    let (orchestrator, child) = family(&mut fixture);
    turn_at_gate(&mut fixture, &child, design_gate(), "The design is ready");
    answer_files(&mut fixture);
    let before = fixture
        .store
        .load_records(
            fixture.store.project_of(&orchestrator).unwrap(),
            orchestrator.clone(),
        )
        .unwrap();

    let reply = call(
        &mut fixture,
        &orchestrator,
        OrchestratorTool::SendToChild {
            child: child.clone(),
            prompt: "Go on".into(),
            decision: None,
        },
    );

    assert_eq!(
        reply.answers(),
        [Err(format!(
            r#"child {child} waits at its design; send decision "approve" or "changes""#
        ))]
    );
    assert_eq!(
        fixture
            .store
            .load_records(
                fixture.store.project_of(&orchestrator).unwrap(),
                orchestrator
            )
            .unwrap(),
        before
    );
    assert_eq!(prompts(&fixture.backend, &child).len(), 1);
    assert!(fixture.app.turns.deferred(&child).next().is_none());
    assert_eq!(status_of(&fixture, &child), Status::WaitingForYou);
}

#[test]
fn send_to_child_names_the_kind_of_the_gate() {
    let mut fixture = fixture(&["api", "web"]);
    let (orchestrator, child) = family(&mut fixture);
    let refusal = |fixture: &mut Fixture, gate: SuperpowersV7Event| {
        gate_since(fixture, &child, gate, 1);
        // The orchestrator was told of this gate.
        fixture
            .app
            .change_session(child.clone(), |reported| {
                reported.wait_reported = Some(crate::WaitMark::Gate { since: 1 });
            })
            .unwrap();
        call(
            fixture,
            &orchestrator,
            OrchestratorTool::SendToChild {
                child: child.clone(),
                prompt: "Go on".into(),
                decision: None,
            },
        )
        .answers()
    };

    let plan = refusal(&mut fixture, plan_gate());
    let checkpoint = refusal(
        &mut fixture,
        SuperpowersV7Event::ReachCheckpoint { after_task: 1 },
    );

    let text = |kind: &str| {
        format!(r#"child {child} waits at its {kind}; send decision "approve" or "changes""#)
    };
    assert_eq!(plan, [Err(text("plan"))]);
    assert_eq!(checkpoint, [Err(text("checkpoint"))]);
}

#[test]
fn generated_prompts_wait_while_the_session_waits_at_its_gate() {
    let mut fixture = fixture(&["api", "web"]);
    let (orchestrator, child) = family(&mut fixture);
    turn_at_gate(
        &mut fixture,
        &orchestrator,
        design_gate(),
        "The design is ready",
    );
    turn_at_gate(&mut fixture, &child, plan_gate(), "unused");
    fixture.app.approve_gate(child.clone()).unwrap();
    answer_and_end(&mut fixture, &child, "The endpoint is in");

    assert_eq!(prompts(&fixture.backend, &orchestrator).len(), 1);
    // The user approved the child's plan, which dropped its wait; its result waits.
    assert_eq!(deferred(&fixture.app, &orchestrator), 1);
    assert_eq!(status_of(&fixture, &orchestrator), Status::WaitingForYou);

    fixture.app.approve_gate(orchestrator.clone()).unwrap();
    assert!(
        last_prompt(&fixture.backend, &orchestrator)
            .ends_with("Design approved. Write the implementation plan.")
    );
    answer_and_end(&mut fixture, &orchestrator, "Writing the plan");

    let result = last_prompt(&fixture.backend, &orchestrator);
    assert!(
        result.starts_with("<partitur-event>\nchild result · "),
        "{result}"
    );
    assert!(result.contains("The endpoint is in"), "{result}");
    assert_eq!(status_of(&fixture, &orchestrator), Status::Running);
}

#[test]
fn deciding_a_proposal_keeps_an_orchestrator_waiting_at_its_gate() {
    let mut fixture = fixture(&["api", "web"]);
    let orchestrator = attached(&mut fixture, Scope::Project);
    select(&mut fixture.app, &fixture.store, orchestrator.clone());
    fixture.app.submit_prompt("Split it").unwrap();
    answer_files(&mut fixture);
    call(
        &mut fixture,
        &orchestrator,
        OrchestratorTool::ProposeChildren(vec![ProposedChild {
            suggested: crate::Suggested::default(),
            repository: RepositoryId::try_from("api").unwrap(),
            prompt: "Add the endpoint".into(),
            title: "API endpoint".into(),
            title_source: TitleSource::Given,
            base: None,
        }]),
    );
    call(&mut fixture, &orchestrator, report(design_gate()));
    answer_and_end(&mut fixture, &orchestrator, "Proposed");
    let proposal = crate::app::test_support::proposal_id(&fixture.app, &orchestrator);

    fixture
        .app
        .reject_proposal(orchestrator.clone(), proposal, None)
        .unwrap();

    assert_eq!(status_of(&fixture, &orchestrator), Status::WaitingForYou);
    assert_eq!(prompts(&fixture.backend, &orchestrator).len(), 1);
    assert_eq!(deferred(&fixture.app, &orchestrator), 1);
}

#[test]
fn next_gate_is_the_one_waiting_longest_across_projects() {
    let mut fixture = fixture(&["api", "web"]);
    let other = TempDir::new().unwrap();
    let closed_dir = TempDir::new().unwrap();
    let second = fixture.open(other.path());
    let third = fixture.open(closed_dir.path());
    let late = repository_session(&mut fixture);
    let early = fixture.app.new_session(second, Scope::Project).unwrap();
    let tied = repository_session(&mut fixture);
    let archived = repository_session(&mut fixture);
    let hidden = fixture
        .app
        .new_session(third.clone(), Scope::Project)
        .unwrap();
    assert_eq!(fixture.app.next_gate(), None);

    gate_since(&mut fixture, &late, design_gate(), 30);
    gate_since(&mut fixture, &tied, design_gate(), 30);
    assert_eq!(fixture.app.next_gate(), Some(late.clone()));
    gate_since(&mut fixture, &early, plan_gate(), 10);
    gate_since(&mut fixture, &archived, design_gate(), 5);
    fixture.app.archive(archived).unwrap();
    gate_since(&mut fixture, &hidden, design_gate(), 1);
    fixture.app.close_project(third).unwrap();

    assert_eq!(fixture.app.next_gate(), Some(early));
}

#[test]
fn ties_between_gates_go_to_the_older_session() {
    let mut fixture = fixture(&["api", "web"]);
    let newer = repository_session(&mut fixture);
    let older = repository_session(&mut fixture);
    fixture
        .app
        .change_session(older.clone(), |session| session.created_at = 1)
        .unwrap();

    gate_since(&mut fixture, &newer, design_gate(), 7);
    gate_since(&mut fixture, &older, design_gate(), 7);

    assert_eq!(fixture.app.next_gate(), Some(older));
}

#[test]
fn deciding_the_last_proposal_frees_an_orchestrator_with_no_gate_open() {
    let mut fixture = fixture(&["api", "web"]);
    let orchestrator = attached(&mut fixture, Scope::Project);
    select(&mut fixture.app, &fixture.store, orchestrator.clone());
    fixture.app.submit_prompt("Split it").unwrap();
    answer_files(&mut fixture);
    call(
        &mut fixture,
        &orchestrator,
        OrchestratorTool::ProposeChildren(vec![ProposedChild {
            suggested: crate::Suggested::default(),
            repository: RepositoryId::try_from("api").unwrap(),
            prompt: "Add the endpoint".into(),
            title: "API endpoint".into(),
            title_source: TitleSource::Given,
            base: None,
        }]),
    );
    answer_and_end(&mut fixture, &orchestrator, "Proposed");
    assert_eq!(status_of(&fixture, &orchestrator), Status::WaitingForYou);
    let proposal = crate::app::test_support::proposal_id(&fixture.app, &orchestrator);
    // In a closed project the wake waits, so the status the decision leaves shows.
    fixture.app.close_project(fixture.project.clone()).unwrap();

    fixture
        .app
        .reject_proposal(orchestrator.clone(), proposal, None)
        .unwrap();

    assert_eq!(status_of(&fixture, &orchestrator), Status::Idle);
    assert_eq!(deferred(&fixture.app, &orchestrator), 1);
}

#[test]
fn a_gate_stays_open_when_its_approval_cannot_be_sent() {
    let mut fixture = fixture(&["api", "web"]);
    let session = repository_session(&mut fixture);
    turn_at_gate(&mut fixture, &session, design_gate(), "The design is ready");
    let history = fixture
        .store
        .load_records(fixture.store.project_of(&session).unwrap(), session.clone())
        .unwrap();
    fixture.backend.fail_next_call();

    let failed = fixture.app.approve_gate(session.clone());

    assert!(matches!(failed, Err(AppError::Backend(_))));
    let view = saved_view(&fixture, &session).unwrap();
    assert_eq!(view.gate.as_ref().unwrap().kind, GateKind::new(DESIGN));
    assert_eq!(
        superpowers_state(&view).design.clone().unwrap().approved_at,
        None
    );
    assert_eq!(
        fixture
            .store
            .load_records(fixture.store.project_of(&session).unwrap(), session.clone())
            .unwrap(),
        history
    );
    assert_eq!(status_of(&fixture, &session), Status::WaitingForYou);

    fixture.app.approve_gate(session.clone()).unwrap();
    assert_eq!(
        workflow_history(&fixture, &session).last(),
        Some(&closed(DESIGN, GateCloser::Approve))
    );
}

#[test]
fn a_gate_stays_open_when_a_prompt_to_it_cannot_be_sent() {
    let mut fixture = fixture(&["api", "web"]);
    let session = repository_session(&mut fixture);
    turn_at_gate(&mut fixture, &session, design_gate(), "The design is ready");
    let history = fixture
        .store
        .load_records(fixture.store.project_of(&session).unwrap(), session.clone())
        .unwrap();
    fixture.backend.fail_next_call();

    let failed = fixture.app.submit_prompt("Changes to the design: x");

    assert!(matches!(failed, Err(AppError::Backend(_))));
    assert_eq!(
        saved_view(&fixture, &session).unwrap().gate.unwrap().kind,
        GateKind::new(DESIGN)
    );
    assert_eq!(
        fixture
            .store
            .load_records(fixture.store.project_of(&session).unwrap(), session.clone())
            .unwrap(),
        history
    );
    assert_eq!(status_of(&fixture, &session), Status::WaitingForYou);
}

#[test]
fn a_gate_stays_open_when_the_session_to_approve_cannot_be_loaded() {
    let mut fixture = fixture(&["api", "web"]);
    let session = repository_session(&mut fixture);
    fixture
        .app
        .record_workflow(&session, superpowers(plan_gate()))
        .unwrap();
    let history = fixture
        .store
        .load_records(fixture.store.project_of(&session).unwrap(), session.clone())
        .unwrap();
    let mut restarted = app_on(&fixture.store, &fixture.backend);
    fixture.backend.fail_next_call();

    let failed = restarted.approve_gate(session.clone());

    assert!(matches!(failed, Err(AppError::Backend(_))));
    assert_eq!(
        saved_view(&fixture, &session).unwrap().gate.unwrap().kind,
        GateKind::new(PLAN)
    );
    assert_eq!(
        fixture
            .store
            .load_records(fixture.store.project_of(&session).unwrap(), session.clone())
            .unwrap(),
        history
    );
}

#[test]
fn the_selected_sessions_workflow_and_approvable_gate_are_told_without_a_view() {
    let mut fixture = fixture(&["api", "web"]);
    assert_eq!(fixture.app.current_workflow(), None);
    assert_eq!(fixture.app.approvable_gate(), None);
    let session = repository_session(&mut fixture);
    select(&mut fixture.app, &fixture.store, session.clone());
    assert_eq!(fixture.app.current_workflow(), None);
    assert_eq!(fixture.app.approvable_gate(), None);

    // While the turn that opened the gate runs, the gate cannot be approved yet.
    fixture.app.submit_prompt("Work on it").unwrap();
    call(&mut fixture, &session, report(plan_gate()));
    assert_eq!(
        fixture
            .app
            .current_workflow()
            .and_then(|status| superpowers_state(status).step),
        Some(Step::Plan)
    );
    assert_eq!(fixture.app.approvable_gate(), None);

    answer_and_end(&mut fixture, &session, "The plan is ready");
    assert_eq!(fixture.app.approvable_gate(), Some(GateKind::new(PLAN)));

    fixture.app.archive(session.clone()).unwrap();
    select(&mut fixture.app, &fixture.store, session.clone());
    assert_eq!(fixture.app.approvable_gate(), None);
    assert!(fixture.app.current_workflow().is_some());
}

#[test]
fn a_gate_waiting_beside_a_permission_request_cannot_be_approved() {
    let mut fixture = fixture(&["api", "web"]);
    let session = repository_session(&mut fixture);
    turn_at_gate(&mut fixture, &session, design_gate(), "The design is ready");
    assert_eq!(fixture.app.approvable_gate(), Some(GateKind::new(DESIGN)));
    fixture.app.submit_prompt("Fix the typo first").unwrap();
    call(&mut fixture, &session, report(design_gate()));
    send(
        &mut fixture,
        &session,
        AgentUpdate::PermissionRequested {
            id: PermissionId(1),
            tool_call_id: ToolCallId::new("t-1"),
            title: "Edit design.md".into(),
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
        },
    );

    assert_eq!(status_of(&fixture, &session), Status::WaitingForYou);
    assert!(fixture.app.current_workflow().unwrap().gate.is_some());
    assert_eq!(fixture.app.approvable_gate(), None);
}

/// A restart of `fixture` after the view stored with `session` opened the design's gate and
/// `history` was appended to its history alone, as a crash between the two leaves it.
fn restarted_behind(
    fixture: &mut Fixture,
    session: &SessionId,
    history: &[TranscriptRecord],
) -> Guarded {
    fixture
        .app
        .record_workflow(session, superpowers(design_gate()))
        .unwrap();
    for update in history {
        fixture
            .store
            .append_record(
                fixture.store.project_of(session).unwrap(),
                session.clone(),
                update,
            )
            .unwrap();
    }
    app_on(&fixture.store, &fixture.backend)
}

/// The update that closes the design's gate by a prompt.
fn closed_by_prompt() -> TranscriptRecord {
    TranscriptRecord::Workflow {
        at: 9,
        event: closed(DESIGN, GateCloser::Prompt),
    }
}

#[test]
fn a_gate_the_history_closed_leaves_the_session_idle_once_rebuilt() {
    let mut fixture = fixture(&["api", "web"]);
    let session = repository_session(&mut fixture);
    let mut restarted = restarted_behind(&mut fixture, &session, &[closed_by_prompt()]);
    assert_eq!(
        restarted.session(&session).unwrap().status,
        Status::WaitingForYou
    );

    select(&mut restarted, &fixture.store, session.clone());

    assert_eq!(restarted.session(&session).unwrap().status, Status::Idle);
    let saved = fixture
        .store
        .load_sessions(fixture.project.clone())
        .unwrap()
        .into_iter()
        .find(|saved| saved.id == session)
        .unwrap();
    assert_eq!(saved.status, Status::Idle);
    assert!(saved.workflow.unwrap().gate.is_none());
}

#[test]
fn a_rebuilt_session_still_waits_for_an_open_gate_or_an_undecided_proposal() {
    let mut fixture = fixture(&["api", "web"]);
    let gated = repository_session(&mut fixture);
    let proposing = repository_session(&mut fixture);
    let brainstorming = TranscriptRecord::Workflow {
        at: 9,
        event: superpowers(SuperpowersV7Event::StartBrainstorming),
    };
    fixture
        .app
        .record_workflow(&gated, superpowers(design_gate()))
        .unwrap();
    fixture
        .store
        .append_record(
            fixture.store.project_of(&gated).unwrap(),
            gated.clone(),
            &brainstorming,
        )
        .unwrap();
    let proposal = TranscriptRecord::ChildrenProposed {
        id: crate::ids::ProposalId::new(),
        children: vec![ProposedChild {
            suggested: crate::Suggested::default(),
            repository: RepositoryId::try_from("web").unwrap(),
            prompt: "Add the page".into(),
            title: "Web page".into(),
            title_source: TitleSource::Given,
            base: None,
        }],
    };
    let mut restarted = restarted_behind(&mut fixture, &proposing, &[proposal, closed_by_prompt()]);

    select(&mut restarted, &fixture.store, gated.clone());
    select(&mut restarted, &fixture.store, proposing.clone());

    for session in [&gated, &proposing] {
        assert_eq!(
            restarted.session(session).unwrap().status,
            Status::WaitingForYou
        );
    }
    assert!(
        restarted
            .session(&gated)
            .unwrap()
            .workflow
            .as_ref()
            .unwrap()
            .gate
            .is_some()
    );
}

#[test]
fn a_rebuilt_interrupted_session_stays_interrupted() {
    let mut fixture = fixture(&["api", "web"]);
    let session = repository_session(&mut fixture);
    select(&mut fixture.app, &fixture.store, session.clone());
    fixture.app.submit_prompt("Work on it").unwrap();
    answer_files(&mut fixture);
    let mut restarted = restarted_behind(&mut fixture, &session, &[closed_by_prompt()]);
    assert_eq!(
        restarted.session(&session).unwrap().status,
        Status::Interrupted
    );

    select(&mut restarted, &fixture.store, session.clone());

    assert_eq!(
        restarted.session(&session).unwrap().status,
        Status::Interrupted
    );
}

/// A history of the superpowers workflow stored before workflows were modules: the design
/// was approved and the plan of one task waits for approval while its task starts.
const LEGACY_HISTORY: [&str; 5] = [
    r#"{"Workflow":{"at":1,"event":{"superpowers":{"start_session":{"topic":"login"}}}}}"#,
    r#"{"Workflow":{"at":2,"event":{"superpowers":{"request_design_approval":{"path":"docs/design.md"}}}}}"#,
    r#"{"Workflow":{"at":3,"event":{"gate_closed":{"gate":"design","by":"approve"}}}}"#,
    r#"{"Workflow":{"at":4,"event":{"superpowers":{"request_plan_approval":{"path":"plans/p.md","tasks":[{"n":1,"title":"Add the parser","files":["src/parse.rs"]}],"checkpoints":[]}}}}}"#,
    r#"{"Workflow":{"at":5,"event":{"superpowers":{"start_task":{"n":1,"note":null}}}}}"#,
];

/// The status stored with the session of [`LEGACY_HISTORY`] before workflows were modules.
const LEGACY_STATUS: &str = r#"{"workflow":"superpowers","topic":"login","applied":5,"updated_at":5,"step":"plan","brainstorm_at":null,"gate":{"kind":"plan","since":4},"design":{"path":"docs/design.md","rev":1,"at":2,"approved_at":3},"plan":{"path":"plans/p.md","rev":1,"at":4,"approved_at":null},"tasks":{"total":1,"done":[],"current":1,"phase":null,"checkpoints":[]},"mode":null,"outcome":null}"#;

#[test]
fn a_legacy_meta_file_keeps_its_gate_and_is_rebuilt_on_open() {
    let mut fixture = fixture(&["api", "web"]);
    let session = created(&mut fixture, Scope::Project);
    let mut meta = serde_json::to_value(fixture.app.session(&session).unwrap()).unwrap();
    meta["workflow"] = serde_json::from_str(LEGACY_STATUS).unwrap();
    let legacy: crate::session::Session = serde_json::from_value(meta).unwrap();
    fixture
        .store
        .save_sessions(fixture.project.clone(), &[legacy])
        .unwrap();
    for line in LEGACY_HISTORY {
        let update: TranscriptRecord = serde_json::from_str(line).unwrap();
        fixture
            .store
            .append_record(
                fixture.store.project_of(&session).unwrap(),
                session.clone(),
                &update,
            )
            .unwrap();
    }

    let mut restarted = app_on(&fixture.store, &fixture.backend);

    assert_eq!(
        restarted.session(&session).unwrap().status,
        Status::WaitingForYou
    );
    let loaded = restarted
        .session(&session)
        .unwrap()
        .workflow
        .clone()
        .unwrap();
    assert_eq!(loaded.applied, 0);
    assert_eq!(loaded.gate.unwrap().kind, GateKind::new(PLAN));

    select(&mut restarted, &fixture.store, session.clone());

    let view = restarted.session_view().unwrap();
    let workflow = view.workflow.unwrap();
    let plan = workflow.document("plan").unwrap();
    let titles: Vec<&str> = plan
        .tasks
        .as_ref()
        .unwrap()
        .rows
        .iter()
        .map(|row| row.title.as_str())
        .collect();
    assert_eq!(titles, ["Add the parser"]);
    assert!(workflow.gate.is_some());
    let rebuilt = saved_view(&fixture, &session).unwrap();
    assert_eq!(rebuilt.applied, 5);
    assert_eq!(rebuilt.gate.as_ref().unwrap().kind, GateKind::new(PLAN));
    assert_eq!(superpowers_state(&rebuilt).planned.len(), 1);
}

#[test]
fn a_meta_file_whose_status_does_not_parse_loads_and_is_rebuilt_on_open() {
    let mut fixture = fixture(&["api", "web"]);
    let session = created(&mut fixture, Scope::Project);
    let mut meta = serde_json::to_value(fixture.app.session(&session).unwrap()).unwrap();
    meta["workflow"] = serde_json::json!({"state": {"unknown_v1": {}}});
    let broken: crate::session::Session = serde_json::from_value(meta).unwrap();
    fixture
        .store
        .save_sessions(fixture.project.clone(), &[broken])
        .unwrap();
    for line in LEGACY_HISTORY {
        let update: TranscriptRecord = serde_json::from_str(line).unwrap();
        fixture
            .store
            .append_record(
                fixture.store.project_of(&session).unwrap(),
                session.clone(),
                &update,
            )
            .unwrap();
    }

    let mut restarted = app_on(&fixture.store, &fixture.backend);
    assert_eq!(restarted.session(&session).unwrap().workflow, None);

    select(&mut restarted, &fixture.store, session.clone());

    let rebuilt = saved_view(&fixture, &session).unwrap();
    assert_eq!(rebuilt.applied, 5);
    assert_eq!(rebuilt.gate.as_ref().unwrap().kind, GateKind::new(PLAN));
}

fn finish_task(n: u32) -> SuperpowersV7Event {
    SuperpowersV7Event::FinishTask { n, note: None }
}

#[test]
fn a_task_a_child_finishes_is_done_in_its_orchestrators_plan() {
    let mut fixture = fixture(&["api", "web"]);
    let (orchestrator, child) = family(&mut fixture);
    call(&mut fixture, &orchestrator, report(plan_gate()));

    let reply = call(&mut fixture, &child, report(finish_task(2)));

    assert_eq!(reply.answers(), [Ok(RECORDED.to_owned())]);
    assert_eq!(
        workflow_history(&fixture, &orchestrator).last(),
        Some(&superpowers(finish_task(2)))
    );
    let view = saved_view(&fixture, &orchestrator).unwrap();
    assert_eq!(superpowers_state(&view).tasks.as_ref().unwrap().done, [2]);
    let child_view = saved_view(&fixture, &child).unwrap();
    assert_eq!(
        superpowers_state(&child_view).tasks.as_ref().unwrap().done,
        [2]
    );
}

#[test]
fn a_childs_other_reports_stay_with_the_child() {
    let mut fixture = fixture(&["api", "web"]);
    let (orchestrator, child) = family(&mut fixture);
    call(&mut fixture, &orchestrator, report(plan_gate()));

    call(
        &mut fixture,
        &child,
        report(SuperpowersV7Event::StartTask { n: 2, note: None }),
    );

    assert_eq!(
        workflow_history(&fixture, &orchestrator),
        [superpowers(plan_gate())]
    );
}

#[test]
fn a_finished_task_reaches_no_orchestrator_that_follows_another_workflow() {
    let mut fixture = fixture(&["api", "web"]);
    let (orchestrator, child) = family(&mut fixture);

    call(&mut fixture, &child, report(finish_task(2)));
    assert!(workflow_history(&fixture, &orchestrator).is_empty());
    assert_eq!(saved_view(&fixture, &orchestrator), None);

    let bmad =
        WorkflowEvent::from(crate::workflow::bmad_v6_12::Event::FinishWorkflow { outcome: None });
    fixture
        .app
        .record_workflow(&orchestrator, bmad.clone())
        .unwrap();
    call(&mut fixture, &child, report(finish_task(3)));
    assert_eq!(workflow_history(&fixture, &orchestrator), [bmad]);
}

#[test]
fn a_plain_sessions_finished_task_stays_its_own() {
    let mut fixture = fixture(&["api", "web"]);
    let orchestrator = attached(&mut fixture, Scope::Project);
    call(&mut fixture, &orchestrator, report(plan_gate()));
    let plain = repository_session(&mut fixture);

    call(&mut fixture, &plain, report(finish_task(2)));

    assert_eq!(
        workflow_history(&fixture, &orchestrator),
        [superpowers(plan_gate())]
    );
}

fn records(fixture: &Fixture, session: &SessionId) -> Vec<TranscriptRecord> {
    fixture
        .store
        .load_records(fixture.store.project_of(session).unwrap(), session.clone())
        .unwrap()
}

fn open_review_of(app: &mut App, session: &SessionId, requested_at: u64) {
    app.change_session(session.clone(), |reviewed| {
        reviewed.review_state = Some(crate::review::ReviewState {
            open: Some(crate::review::OpenReview {
                id: crate::ids::ReviewId::new(),
                from: "base".into(),
                to: "c1".into(),
                summary: "up to c1".into(),
                requested_at,
                rewritten: false,
            }),
            ..crate::review::ReviewState::started("base".into())
        });
    })
    .unwrap();
}

fn review_is_open(fixture: &Fixture, session: &SessionId) -> bool {
    fixture
        .app
        .session(session)
        .unwrap()
        .review_state
        .as_ref()
        .is_some_and(|state| state.open.is_some())
}

fn ask_a_question(fixture: &mut Fixture, session: &SessionId) {
    call(
        fixture,
        session,
        PartiturTool::AskUser(crate::question::Question {
            text: "Which way?".into(),
            options: ["a", "b"]
                .map(|label| crate::question::QuestionOption {
                    label: label.into(),
                    description: None,
                })
                .to_vec(),
        }),
    );
}

/// A session whose ended turn left a design gate and a question open, and a review too.
fn gated_asking_and_reviewed(fixture: &mut Fixture) -> SessionId {
    let session = repository_session(fixture);
    select(&mut fixture.app, &fixture.store, session.clone());
    fixture.app.submit_prompt("Work on it").unwrap();
    answer_files(fixture);
    call(fixture, &session, report(design_gate()));
    ask_a_question(fixture, &session);
    answer_and_end(fixture, &session, "The design is ready");
    open_review_of(&mut fixture.app, &session, 10);
    session
}

#[test]
fn approving_checks_the_session_before_the_gate() {
    let mut fixture = fixture(&["api", "web"]);
    let session = repository_session(&mut fixture);
    select(&mut fixture.app, &fixture.store, session.clone());
    fixture.app.submit_prompt("Work on it").unwrap();
    answer_files(&mut fixture);

    assert!(matches!(
        fixture.app.approve_gate(session.clone()),
        Err(AppError::TurnInProgress)
    ));
    answer_and_end(&mut fixture, &session, "Done");
    fixture.app.archive(session.clone()).unwrap();
    assert!(matches!(
        fixture.app.approve_gate(session.clone()),
        Err(AppError::Archived(refused)) if refused == session
    ));
}

#[test]
fn approving_closes_the_gate_the_review_and_the_question_as_the_user() {
    let mut fixture = fixture(&["api", "web"]);
    let session = gated_asking_and_reviewed(&mut fixture);

    fixture.app.approve_gate(session.clone()).unwrap();

    let text = "Design approved. Write the implementation plan.";
    let records = records(&fixture, &session);
    let position = |wanted: &dyn Fn(&TranscriptRecord) -> bool| {
        records.iter().position(wanted).expect("record missing")
    };
    let gate = position(&|record| {
        matches!(
            record,
            TranscriptRecord::Workflow { event, .. }
                if *event == closed(DESIGN, GateCloser::Approve)
        )
    });
    let review = position(&|record| {
        matches!(
            record,
            TranscriptRecord::ReviewClosed {
                decision: crate::review::ReviewDecision::Superseded,
                decider: crate::Decider::User,
                ..
            }
        )
    });
    let sent = position(&|record| *record == TranscriptRecord::UserText(text.into()));
    let question = position(&|record| {
        matches!(
            record,
            TranscriptRecord::QuestionClosed {
                outcome: crate::question::QuestionOutcome::Answered(answered),
                decider: crate::Decider::User,
                ..
            } if answered == text
        )
    });
    assert!(gate < sent && review < sent && sent < question);
    assert!(!review_is_open(&fixture, &session));
}

#[test]
fn an_approval_the_backend_cannot_take_leaves_question_and_review_open() {
    let mut fixture = fixture(&["api", "web"]);
    let session = gated_asking_and_reviewed(&mut fixture);
    let history = records(&fixture, &session);
    fixture.backend.fail_next_call();

    let failed = fixture.app.approve_gate(session.clone());

    assert!(matches!(failed, Err(AppError::Backend(_))));
    assert!(fixture.app.question_open(&session));
    assert!(review_is_open(&fixture, &session));
    assert!(saved_view(&fixture, &session).unwrap().gate.is_some());
    assert_eq!(records(&fixture, &session), history);
}

/// An orchestrator in a turn, and a child of it that ran a turn the orchestrator started and
/// ended it with its design gate open, so its wait is queued behind the orchestrator's turn.
fn child_waits_at_its_gate(fixture: &mut Fixture) -> (SessionId, SessionId) {
    let (orchestrator, child) = family(fixture);
    select(&mut fixture.app, &fixture.store, orchestrator.clone());
    fixture.app.submit_prompt("Start").unwrap();
    answer_files(fixture);
    fixture
        .app
        .deliver(
            &child,
            crate::app::generated::Generated::FromOrchestrator("Add it".into()),
        )
        .unwrap();
    answer_files(fixture);
    call(fixture, &child, report(design_gate()));
    answer_and_end(fixture, &child, "The design is ready");
    assert_eq!(
        crate::app::test_support::queued_waits(&fixture.app, &orchestrator),
        [&child]
    );
    (orchestrator, child)
}

#[test]
fn closing_a_gate_drops_the_wait_the_child_queued() {
    let mut fixture = fixture(&["api", "web"]);
    let (orchestrator, child) = child_waits_at_its_gate(&mut fixture);

    fixture
        .app
        .close_gate(&child, GateCloser::Approve, Decider::Orchestrator)
        .unwrap();

    assert!(crate::app::test_support::queued_waits(&fixture.app, &orchestrator).is_empty());
}

#[test]
fn closing_no_gate_leaves_the_childs_wait_queued_and_records_nothing() {
    let mut fixture = fixture(&["api", "web"]);
    let (orchestrator, child) = child_waits_at_its_gate(&mut fixture);
    fixture
        .app
        .close_gate(&child, GateCloser::Approve, Decider::Orchestrator)
        .unwrap();
    fixture
        .app
        .deliver(
            &child,
            crate::app::generated::Generated::FromOrchestrator("Again".into()),
        )
        .unwrap();
    answer_files(&mut fixture);
    ask_a_question(&mut fixture, &child);
    answer_and_end(&mut fixture, &child, "A question");
    assert_eq!(
        crate::app::test_support::queued_waits(&fixture.app, &orchestrator),
        [&child]
    );
    let history = records(&fixture, &child);

    fixture
        .app
        .close_gate(&child, GateCloser::Approve, Decider::Orchestrator)
        .unwrap();

    assert_eq!(
        crate::app::test_support::queued_waits(&fixture.app, &orchestrator),
        [&child]
    );
    assert_eq!(records(&fixture, &child), history);
}

#[test]
fn next_gate_counts_a_review_and_takes_the_earlier_of_gate_and_review() {
    let mut fixture = fixture(&["api", "web"]);
    let gated = repository_session(&mut fixture);
    let reviewed = repository_session(&mut fixture);
    let both_late_gate = repository_session(&mut fixture);
    let both_late_review = repository_session(&mut fixture);
    gate_since(&mut fixture, &gated, design_gate(), 10);
    open_review_of(&mut fixture.app, &reviewed, 5);
    assert_eq!(fixture.app.next_gate(), Some(reviewed.clone()));

    gate_since(&mut fixture, &both_late_gate, design_gate(), 20);
    open_review_of(&mut fixture.app, &both_late_gate, 4);
    assert_eq!(fixture.app.next_gate(), Some(both_late_gate));

    gate_since(&mut fixture, &both_late_review, design_gate(), 2);
    open_review_of(&mut fixture.app, &both_late_review, 30);
    assert_eq!(fixture.app.next_gate(), Some(both_late_review));
}

#[test]
fn next_gate_skips_a_session_that_waits_for_its_orchestrator() {
    let mut fixture = fixture(&["api", "web"]);
    let (orchestrator, child) = family(&mut fixture);
    turn_at_gate(&mut fixture, &child, design_gate(), "The design is ready");
    answer_files(&mut fixture);
    assert_eq!(prompts(&fixture.backend, &orchestrator).len(), 1);
    assert_eq!(status_of(&fixture, &child), Status::WaitingForYou);
    assert_eq!(fixture.app.next_gate(), None);

    let later = repository_session(&mut fixture);
    gate_since(&mut fixture, &later, design_gate(), 4_000_000_000);

    assert_eq!(fixture.app.next_gate(), Some(later));
}

#[test]
fn a_child_finishing_a_task_for_an_unknown_orchestrator_is_still_recorded() {
    let mut fixture = fixture(&["api", "web"]);
    let child = repository_session(&mut fixture);
    fixture
        .app
        .change_session(child.clone(), |orphan| {
            orphan.role = Role::Child {
                parent: SessionId::new(),
            };
        })
        .unwrap();

    let reply = call(&mut fixture, &child, report(finish_task(2)));

    assert_eq!(reply.answers(), [Ok(RECORDED.to_owned())]);
    assert_eq!(
        workflow_history(&fixture, &child),
        [superpowers(finish_task(2))]
    );
}

#[test]
fn a_recorded_event_is_stamped_with_the_time_the_view_uses() {
    use crate::clock::Clock as _;

    let mut fixture = fixture(&["api", "web"]);
    let session = repository_session(&mut fixture);

    call(&mut fixture, &session, report(design_gate()));

    let now = crate::testing::FixedClock::default().now();
    let Some(TranscriptRecord::Workflow { at, .. }) = records(&fixture, &session).pop() else {
        panic!("no workflow record");
    };
    assert_eq!(at, now);
    assert_eq!(
        saved_view(&fixture, &session).unwrap().gate.unwrap().since,
        now
    );
}

/// A restart of `fixture` after the view stored with `session` opened the design's gate and
/// its history closed it, `status` being stored with the session.
fn restarted_after_a_closed_gate(
    fixture: &mut Fixture,
    session: &SessionId,
    more_history: &[TranscriptRecord],
) -> Guarded {
    let mut history = vec![closed_by_prompt()];
    history.extend_from_slice(more_history);
    restarted_behind(fixture, session, &history)
}

#[test]
fn a_view_ahead_of_its_history_is_rebuilt_too() {
    let mut fixture = fixture(&["api", "web"]);
    let session = repository_session(&mut fixture);
    fixture
        .store
        .append_record(
            fixture.store.project_of(&session).unwrap(),
            session.clone(),
            &TranscriptRecord::Workflow {
                at: 3,
                event: superpowers(SuperpowersV7Event::StartBrainstorming),
            },
        )
        .unwrap();
    fixture
        .app
        .change_session(session.clone(), |ahead| {
            ahead.workflow = crate::workflow::apply(
                crate::workflow::apply(
                    None,
                    &superpowers(SuperpowersV7Event::StartBrainstorming),
                    3,
                ),
                &superpowers(design_gate()),
                5,
            );
            ahead.status = Status::WaitingForYou;
        })
        .unwrap();
    assert_eq!(saved_view(&fixture, &session).unwrap().applied, 2);
    let mut restarted = app_on(&fixture.store, &fixture.backend);

    select(&mut restarted, &fixture.store, session.clone());

    let view = saved_view(&fixture, &session).unwrap();
    assert_eq!(view.applied, 1);
    assert!(view.gate.is_none());
    assert_eq!(restarted.session(&session).unwrap().status, Status::Idle);
}

#[test]
fn a_view_without_any_history_is_rebuilt_to_none() {
    let mut fixture = fixture(&["api", "web"]);
    let session = repository_session(&mut fixture);
    fixture
        .app
        .change_session(session.clone(), |ahead| {
            ahead.workflow = crate::workflow::apply(None, &superpowers(design_gate()), 5);
            ahead.status = Status::WaitingForYou;
        })
        .unwrap();
    let mut restarted = app_on(&fixture.store, &fixture.backend);

    select(&mut restarted, &fixture.store, session.clone());

    assert_eq!(saved_view(&fixture, &session), None);
    assert_eq!(restarted.session(&session).unwrap().status, Status::Idle);
}

#[test]
fn a_rebuilt_session_with_an_undecided_settings_proposal_still_waits() {
    let mut fixture = fixture(&["api", "web"]);
    let session = repository_session(&mut fixture);
    let proposal = TranscriptRecord::SettingsProposed {
        id: crate::ids::ProposalId::new(),
        children: vec![crate::child_settings::ProposedSettings {
            child: SessionId::new(),
            suggested: crate::Suggested::default(),
        }],
    };
    let mut restarted = restarted_after_a_closed_gate(&mut fixture, &session, &[proposal]);

    select(&mut restarted, &fixture.store, session.clone());

    assert_eq!(
        restarted.session(&session).unwrap().status,
        Status::WaitingForYou
    );
    assert!(saved_view(&fixture, &session).unwrap().gate.is_none());
}

#[test]
fn a_rebuilt_session_with_a_permission_request_waiting_still_waits() {
    let mut fixture = fixture(&["api", "web"]);
    let session = repository_session(&mut fixture);
    let mut restarted = restarted_after_a_closed_gate(&mut fixture, &session, &[]);
    restarted
        .permissions
        .held(&session, PermissionId(1), Vec::new());

    select(&mut restarted, &fixture.store, session.clone());

    assert_eq!(
        restarted.session(&session).unwrap().status,
        Status::WaitingForYou
    );
    assert!(saved_view(&fixture, &session).unwrap().gate.is_none());
}

#[test]
fn a_rebuilt_session_with_a_review_open_still_waits() {
    let mut fixture = fixture(&["api", "web"]);
    let session = repository_session(&mut fixture);
    let mut restarted = restarted_after_a_closed_gate(&mut fixture, &session, &[]);
    open_review_of(&mut restarted, &session, 10);

    select(&mut restarted, &fixture.store, session.clone());

    assert_eq!(
        restarted.session(&session).unwrap().status,
        Status::WaitingForYou
    );
    assert!(saved_view(&fixture, &session).unwrap().gate.is_none());
}

#[test]
fn a_proposal_only_the_app_remembers_does_not_keep_a_rebuilt_session_waiting() {
    let mut fixture = fixture(&["api", "web"]);
    let session = repository_session(&mut fixture);
    let mut restarted = restarted_after_a_closed_gate(&mut fixture, &session, &[]);
    restarted
        .undecided
        .proposed(&session, crate::ids::ProposalId::new(), Vec::new());

    select(&mut restarted, &fixture.store, session.clone());

    assert_eq!(restarted.session(&session).unwrap().status, Status::Idle);
}

#[test]
fn a_session_without_a_parent_records_its_finished_task_once() {
    let mut fixture = fixture(&["api", "web"]);
    let plain = repository_session(&mut fixture);

    call(&mut fixture, &plain, report(finish_task(2)));

    assert_eq!(
        workflow_history(&fixture, &plain),
        [superpowers(finish_task(2))]
    );
}

#[test]
fn a_report_is_recorded_before_the_orchestrator_is_told() {
    let mut fixture = fixture(&["api", "web"]);
    let (orchestrator, child) = family(&mut fixture);
    call(&mut fixture, &orchestrator, report(plan_gate()));
    fixture.store.take_events();
    fixture.store.fail_next_append();

    call(&mut fixture, &child, report(finish_task(2)));

    let failed: Vec<_> = fixture
        .store
        .take_events()
        .into_iter()
        .filter_map(|event| match event {
            crate::StoreEvent::Failed { session, .. } => Some(session),
            _ => None,
        })
        .collect();
    assert_eq!(failed, [Some(child)]);
    assert_eq!(
        workflow_history(&fixture, &orchestrator).last(),
        Some(&superpowers(finish_task(2)))
    );
}

/// A clock that shows one more second on every reading.
struct Ticking(std::sync::atomic::AtomicU64);

impl crate::clock::Clock for Ticking {
    fn now(&self) -> u64 {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    }
}

#[test]
fn one_clock_reading_stamps_both_the_record_and_the_view() {
    let mut fixture = fixture(&["api", "web"]);
    let session = repository_session(&mut fixture);
    let (backends, default) = crate::testing::single_claude();
    let mut restarted = App::load(
        Box::new(fixture.backend.clone()),
        Box::new(fixture.store.clone()),
        Box::new(fixture.store.clone()),
        Box::new(crate::testing::MemoryGit::new()),
        Box::new(crate::testing::MemoryFiles::on_disk().with_settings_from(fixture.store.clone())),
        backends,
        default,
        crate::settings::GlobalSettings::default(),
        Box::new(Ticking(std::sync::atomic::AtomicU64::new(1000))),
    )
    .unwrap();

    restarted
        .record_workflow(&session, superpowers(design_gate()))
        .unwrap();

    let Some(TranscriptRecord::Workflow { at, .. }) = records(&fixture, &session).pop() else {
        panic!("no workflow record");
    };
    let since = restarted
        .session(&session)
        .unwrap()
        .workflow
        .as_ref()
        .unwrap()
        .gate
        .as_ref()
        .unwrap()
        .since;
    assert_eq!(since, at);
}

#[test]
fn refreshing_an_unknown_session_is_refused() {
    let mut fixture = fixture(&["api", "web"]);
    let stranger = SessionId::new();

    let refused =
        fixture
            .app
            .refresh_workflow(&stranger, &crate::transcript::Transcript::default(), &[]);

    assert!(matches!(refused, Err(AppError::UnknownSession(id)) if id == stranger));
}

#[test]
fn a_workflow_record_is_appended_before_the_view_is_saved() {
    let mut fixture = fixture(&["api", "web"]);
    let session = repository_session(&mut fixture);
    let (mut restarted, log) =
        crate::app::test_support::logging_app_on(&fixture.store, &fixture.backend);

    restarted
        .record_workflow(&session, superpowers(design_gate()))
        .unwrap();

    assert_eq!(
        log.take(),
        ["append Workflow", "save sessions", "save sessions"]
    );
}

#[test]
fn a_session_rebuilt_to_idle_keeps_its_last_activity_and_is_saved_once() {
    let mut fixture = fixture(&["api", "web"]);
    let session = repository_session(&mut fixture);
    fixture
        .app
        .record_workflow(&session, superpowers(design_gate()))
        .unwrap();
    fixture
        .store
        .append_record(
            fixture.store.project_of(&session).unwrap(),
            session.clone(),
            &closed_by_prompt(),
        )
        .unwrap();
    // Every event notifies, so a notice the rebuild caused would show.
    let mut layer = crate::settings::SettingsLayer::default();
    let every: Vec<String> = crate::notify_event::NotifyEvent::ALL
        .iter()
        .map(|event| event.name().to_owned())
        .collect();
    layer
        .set_list(crate::settings::Level::Project, "notify", &every)
        .unwrap();
    fixture
        .store
        .set_default_settings(crate::settings::ProjectSettings {
            project: layer,
            ..crate::settings::ProjectSettings::default()
        });
    let clock = crate::testing::FixedClock::new(1_800_000_000);
    let (mut restarted, log) =
        crate::app::test_support::logging_app_at(&fixture.store, &fixture.backend, clock);
    let notifier = crate::testing::RecordingNotifier::new();
    restarted.set_notifier(Box::new(notifier.clone()));
    restarted.set_window_focused(false);
    restarted.sync_notifications();
    let waiting = restarted.session(&session).unwrap().clone();
    assert_eq!(waiting.status, Status::WaitingForYou);

    select(&mut restarted, &fixture.store, session.clone());
    restarted.sync_notifications();

    // The status is written past `set_status`: the last activity stays as it was although
    // the clock reads later, the one save carries the status and the view, and nothing is
    // notified.
    assert_eq!(log.take(), ["load", "save sessions"]);
    let saved = fixture
        .store
        .load_sessions(fixture.project.clone())
        .unwrap()
        .into_iter()
        .find(|saved| saved.id == session)
        .unwrap();
    assert_eq!(saved.status, Status::Idle);
    assert_eq!(saved.last_activity, waiting.last_activity);
    assert_ne!(saved.last_activity, 1_800_000_000);
    assert!(saved.workflow.unwrap().gate.is_none());
    assert_eq!(
        restarted.session(&session).unwrap().last_activity,
        waiting.last_activity
    );
    assert!(notifier.calls().is_empty());
}
