#![allow(clippy::disallowed_methods)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use crate::rejection::{PermissionAnswer, Rejection};
use crate::testing::at;
use std::fs;

use tempfile::TempDir;

use super::*;
use crate::SuperpowersV7Event;
use crate::app::at_load::INTERRUPTED;
use crate::app::test_support::select;
use crate::app::test_support::{
    Family, Fixture, app_on, attached_session, backend_id, backends_a_and_b, call_propose, closed,
    family, fixture, fixture_on, fixture_with, new_session_request, next_git_id, only_request,
    project_dir, prompts, rejected, saved, send, settle_store, store_with, stored_session,
    superpowers, tree_node, try_load_on, try_load_unmarked_on, two_children,
};
use crate::app::test_support::{answer_files, disk_chain, disk_project_block};
use crate::archive::Archived;
use crate::backend::SessionFailure;
use crate::backend::{
    ConfigCategory, ConfigChoice, PermissionKind, PermissionOption, PromptContent, StopReason,
    ToolKind,
};
use crate::files::{FilesAnswer, FilesEvent, FilesQuery, FilesRequestId, ProjectListing};
use crate::git::{GitAnswer, GitEvent, Head, RepoInfo, WorktreeInfo};
use crate::ids::{
    BackendId, BackendInfo, BackendSessionId, ConfigId, ConfigValueId, GitRequestId, PermissionId,
    PermissionOptionId, ToolCallId,
};
use crate::instructions::{InstructionScope, inject};
use crate::orchestrator::denial_notice;
use crate::question::{Question, QuestionOption};
use crate::session::Role;
use crate::session::{BranchChoice, BranchMode};
use crate::session::{Fold, title_from_prompt};
use crate::settings::{Level, ProjectSettings, RepositorySettings, SettingsLayer};
use crate::testing::{
    Call, GitCall, GitOp, MemoryFiles, MemoryGit, MemoryStore, RecordingBackend, apply_store,
    discovered, settle, single_claude,
};
use crate::tool_call::{PartiturTool, ToolRole};
use crate::transcript::Entry;
use crate::view_model::SessionSummary;
use crate::view_model::{ChoiceView, InstructionFileView, OpeningNode, SessionNode};

fn model_option() -> ConfigOption {
    ConfigOption {
        id: ConfigId::new("model"),
        name: "Model".into(),
        category: ConfigCategory::Model,
        current: ConfigValueId::new("fast"),
        choices: vec![ConfigChoice {
            id: ConfigValueId::new("fast"),
            name: "Fast".into(),
        }],
    }
}

fn titles(nodes: &[SessionNode]) -> Vec<&str> {
    nodes.iter().map(|node| node.title.as_str()).collect()
}

fn session_status(app: &App, id: &SessionId) -> Status {
    app.sessions.get(id).unwrap().status
}

#[test]
fn load_marks_sessions_left_in_a_turn_as_interrupted() {
    let dir = project_dir(&["api"]);
    let project = discovered(&at(dir.path()));
    let mut running = stored_session(&project, "running", 1);
    running.status = Status::Running;
    let mut waiting = stored_session(&project, "waiting", 2);
    waiting.status = Status::WaitingForYou;
    let mut finished = stored_session(&project, "finished", 3);
    finished.status = Status::Idle;
    let mut failed = stored_session(&project, "failed", 4);
    failed.status = Status::Failed;
    let idle = stored_session(&project, "idle", 5);
    let mut archived = stored_session(&project, "archived", 6);
    archived.status = Status::Running;
    archived.archived = Some(Archived { at: 10 });
    let store = MemoryStore::new();
    store.save_projects(std::slice::from_ref(&project)).unwrap();
    store
        .save_sessions(
            project.id.clone(),
            &[
                running.clone(),
                waiting.clone(),
                finished.clone(),
                failed.clone(),
                idle.clone(),
                archived.clone(),
            ],
        )
        .unwrap();
    let asked = TranscriptRecord::from(permission(1, &[("allow", PermissionKind::AllowOnce)]));
    store
        .append_record(waiting.project.clone(), waiting.id.clone(), &asked)
        .unwrap();

    let fixture = fixture_with(store.clone());

    let tree = fixture.app.tree();
    assert_eq!(tree.projects.len(), 1);
    assert_eq!(tree.projects[0].id, project.id);
    let status_of = |id: &SessionId| session_status(&fixture.app, id);
    assert_eq!(status_of(&running.id), Status::Interrupted);
    assert_eq!(status_of(&waiting.id), Status::Interrupted);
    assert_eq!(status_of(&archived.id), Status::Interrupted);
    assert_eq!(status_of(&finished.id), Status::Idle);
    assert_eq!(status_of(&failed.id), Status::Idle);
    assert_eq!(status_of(&idle.id), Status::Idle);
    let notice = TranscriptRecord::Notice(INTERRUPTED.into());
    for noted in [&running, &archived] {
        assert_eq!(
            store
                .load_records(noted.project.clone(), noted.id.clone())
                .unwrap(),
            std::slice::from_ref(&notice)
        );
    }
    assert_eq!(
        store
            .load_records(waiting.project.clone(), waiting.id.clone())
            .unwrap(),
        [asked, notice]
    );
    for quiet in [&finished, &failed, &idle] {
        assert!(
            store
                .load_records(quiet.project.clone(), quiet.id.clone())
                .unwrap()
                .is_empty()
        );
    }
    let restored = fixture.app.sessions.get(&archived.id).unwrap();
    assert_eq!(restored.archived, Some(Archived { at: 10 }));
    let saved = store.load_sessions(project.id.clone()).unwrap();
    assert_eq!(
        saved.iter().find(|s| s.id == running.id).unwrap().status,
        Status::Interrupted
    );
    let restored = fixture.app.sessions.get(&running.id).unwrap();
    assert_eq!(restored.backend_session, running.backend_session);
    assert!(fixture.backend.calls().is_empty());
    assert_eq!(fixture.app.current_session(), None);
}

#[test]
fn an_interrupted_session_is_noted_once_across_restarts() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let mut running = stored_session(&project, "running", 1);
    running.status = Status::Running;
    let store = MemoryStore::new();
    store.save_projects(std::slice::from_ref(&project)).unwrap();
    store
        .save_sessions(project.id.clone(), std::slice::from_ref(&running))
        .unwrap();

    drop(fixture_with(store.clone()));
    let again = fixture_with(store.clone());

    assert_eq!(
        store
            .load_records(running.project.clone(), running.id.clone())
            .unwrap(),
        [TranscriptRecord::Notice(INTERRUPTED.into())]
    );
    assert_eq!(session_status(&again.app, &running.id), Status::Interrupted);
}

#[test]
fn a_load_that_finds_nothing_left_in_a_turn_saves_nothing() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let mut finished = stored_session(&project, "finished", 1);
    finished.status = Status::Idle;
    let store = MemoryStore::new();
    store.save_projects(std::slice::from_ref(&project)).unwrap();
    store
        .save_sessions(project.id.clone(), std::slice::from_ref(&finished))
        .unwrap();

    drop(fixture_with(store.clone()));

    assert_eq!(
        store.load_sessions(project.id.clone()).unwrap()[0].status,
        Status::Idle
    );
}

#[test]
fn a_load_fails_when_a_waiting_session_without_marks_has_unreadable_records() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let mut waiting = stored_session(&project, "waiting", 1);
    waiting.status = Status::WaitingForYou;
    let mut marked = stored_session(&project, "marked", 2);
    marked.status = Status::WaitingForYou;
    marked.history = Some(HistoryMarks::default());
    let store = store_with(&project, &[marked.clone()]);
    store.set_corrupt_updates(true);

    // The marks answer, so no record is read and nothing is left in a turn.
    let loaded = try_load_on(&store).unwrap();

    assert_eq!(session_status(&loaded, &marked.id), Status::Idle);
    assert_eq!(store.update_loads(), 0);
    drop(loaded);

    let store = store_with(&project, &[waiting.clone()]);
    store.set_corrupt_updates(true);
    let saves = store.session_saves(&project.id);

    let failed = try_load_on(&store);

    assert!(matches!(
        failed,
        Err(AppError::Store(StoreError::Corrupt { .. }))
    ));
    assert_eq!(store.update_loads(), 1);
    assert_eq!(store.session_saves(&project.id), saves);
    assert_eq!(
        saved(&store, &project.id, &waiting.id).status,
        Status::WaitingForYou
    );
}

#[test]
fn a_waiting_session_without_marks_is_left_in_a_turn_by_its_stored_records() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let mut asked = stored_session(&project, "asked", 1);
    asked.status = Status::WaitingForYou;
    let mut answered = stored_session(&project, "answered", 2);
    answered.status = Status::WaitingForYou;
    let mut silent = stored_session(&project, "silent", 3);
    silent.status = Status::WaitingForYou;
    let store = store_with(&project, &[asked.clone(), answered.clone(), silent.clone()]);
    let request = permission(1, &[("allow", PermissionKind::AllowOnce)]);
    for (session, records) in [
        (&asked, vec![TranscriptRecord::from(request.clone())]),
        (
            &answered,
            vec![
                TranscriptRecord::from(request),
                TranscriptRecord::PermissionAnswered {
                    id: PermissionId(1),
                    option: None,
                },
            ],
        ),
        (&silent, Vec::new()),
    ] {
        for record in &records {
            store
                .append_record(project.id.clone(), session.id.clone(), record)
                .unwrap();
        }
    }
    // The store keeps no marks, so the records say what they would.
    let loaded = try_load_unmarked_on(&store).unwrap();

    assert_eq!(session_status(&loaded, &asked.id), Status::Interrupted);
    assert_eq!(session_status(&loaded, &answered.id), Status::Idle);
    assert_eq!(session_status(&loaded, &silent.id), Status::Idle);
    assert_eq!(store.update_loads(), 3);
}

#[test]
fn a_load_that_cannot_note_the_interruption_saves_nothing() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let mut running = stored_session(&project, "running", 1);
    running.status = Status::Running;
    let store = store_with(&project, &[running.clone()]);
    let saves = store.session_saves(&project.id);
    store.fail_next_append();

    let failed = try_load_on(&store);

    assert!(matches!(failed, Err(AppError::Store(_))));
    assert_eq!(store.session_saves(&project.id), saves);
    assert_eq!(
        saved(&store, &project.id, &running.id).status,
        Status::Running
    );
    assert!(
        store
            .load_records(project.id.clone(), running.id.clone())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn prompting_an_interrupted_session_resumes_it() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);

    let mut restarted = fixture_with(fixture.store.clone());
    assert_eq!(
        session_status(&restarted.app, &session),
        Status::Interrupted
    );
    select(&mut restarted.app, &restarted.store, session.clone());
    assert!(entries(&restarted.app).contains(&Entry::Notice(INTERRUPTED.into())));

    restarted.app.submit_prompt("go on").unwrap();

    assert_eq!(session_status(&restarted.app, &session), Status::Running);
    load_request(&restarted.backend);
}

/// Loads `sessions` of `project` on a fresh store; those stored as running come back
/// interrupted.
fn loaded(projects: &[(Project, Vec<Session>)]) -> Fixture {
    let store = MemoryStore::new();
    let all: Vec<Project> = projects
        .iter()
        .map(|(project, _)| project.clone())
        .collect();
    store.save_projects(&all).unwrap();
    for (project, sessions) in projects {
        store.save_sessions(project.id.clone(), sessions).unwrap();
    }
    fixture_with(store)
}

fn left_running(project: &Project, title: &str, created_at: u64) -> Session {
    let mut session = stored_session(project, title, created_at);
    session.status = Status::Running;
    session
}

fn prompts_of(backend: &RecordingBackend) -> usize {
    backend
        .calls()
        .iter()
        .filter(|call| matches!(call, Call::Prompt { .. } | Call::LoadSession { .. }))
        .count()
}

#[test]
fn resume_sends_the_resume_prompt_to_an_interrupted_session() {
    assert_eq!(RESUME_PROMPT, "Continue where you left off.");
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);
    let mut restarted = fixture_with(fixture.store.clone());
    select(&mut restarted.app, &restarted.store, session.clone());
    assert!(restarted.app.session_view().unwrap().resumable);

    restarted.app.resume(&session).unwrap();

    assert_eq!(session_status(&restarted.app, &session), Status::Running);
    load_request(&restarted.backend);
    assert!(!restarted.app.session_view().unwrap().resumable);
    assert!(
        entries(&restarted.app)
            .iter()
            .any(|entry| matches!(entry, Entry::User { text, .. } if text == RESUME_PROMPT))
    );
}

#[test]
fn resume_leaves_a_session_that_is_not_interrupted_alone() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let idle = stored_session(&project, "idle", 1);
    let failed = stored_session(&project, "failed", 2);
    let mut fixture = loaded(&[(project, vec![idle.clone(), failed.clone()])]);
    // A failed session loads idle, so it fails after the start.
    fixture
        .app
        .set_status(failed.id.clone(), Status::Failed)
        .unwrap();

    fixture.app.resume(&idle.id).unwrap();
    fixture.app.resume(&failed.id).unwrap();

    assert_eq!(session_status(&fixture.app, &idle.id), Status::Idle);
    assert_eq!(session_status(&fixture.app, &failed.id), Status::Failed);
    assert_eq!(prompts_of(&fixture.backend), 0);
}

#[test]
fn resume_leaves_an_interrupted_session_that_waits_for_an_answer_alone() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let mut asking = left_running(&project, "asking", 1);
    asking.question = Some(crate::ids::QuestionId::new());
    let plain = left_running(&project, "plain", 2);
    let mut fixture = loaded(&[(project, vec![asking.clone(), plain.clone()])]);
    assert_eq!(
        session_status(&fixture.app, &asking.id),
        Status::Interrupted
    );
    assert!(!fixture.app.resumable(&asking.id));
    assert!(fixture.app.resumable(&plain.id));
    assert!(!fixture.app.resumable(&SessionId::new()));

    fixture.app.resume(&asking.id).unwrap();
    fixture.app.resume_all().unwrap();

    assert_eq!(
        session_status(&fixture.app, &asking.id),
        Status::Interrupted
    );
    assert!(fixture.app.session(&asking.id).unwrap().question.is_some());
    assert_eq!(session_status(&fixture.app, &plain.id), Status::Running);
    answer_files(&mut fixture);
}

#[test]
fn resume_of_an_unknown_session_is_an_error() {
    let mut fixture = fixture();

    assert!(fixture.app.resume(&SessionId::new()).is_err());
}

#[test]
fn resume_all_resumes_every_live_interrupted_session_of_open_projects() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let first = left_running(&project, "first", 1);
    let second = left_running(&project, "second", 2);
    let idle = stored_session(&project, "idle", 3);
    let mut archived = left_running(&project, "archived", 4);
    archived.archived = Some(Archived { at: 10 });
    let other = project_dir(&[]);
    let mut shut = discovered(&at(other.path()));
    shut.closed = true;
    let in_shut = left_running(&shut, "in shut", 5);
    let mut fixture = loaded(&[
        (
            project,
            vec![
                first.clone(),
                second.clone(),
                idle.clone(),
                archived.clone(),
            ],
        ),
        (shut, vec![in_shut.clone()]),
    ]);
    assert_eq!(
        session_status(&fixture.app, &in_shut.id),
        Status::Interrupted
    );

    fixture.app.resume_all().unwrap();

    let status_of = |id: &SessionId| session_status(&fixture.app, id);
    assert_eq!(status_of(&first.id), Status::Running);
    assert_eq!(status_of(&second.id), Status::Running);
    assert_eq!(status_of(&idle.id), Status::Idle);
    assert_eq!(status_of(&archived.id), Status::Interrupted);
    assert_eq!(status_of(&in_shut.id), Status::Interrupted);
    answer_files(&mut fixture);
}

#[test]
fn resume_all_goes_on_past_a_session_it_cannot_resume() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let mut gone = left_running(&project, "gone", 1);
    gone.backend = backend_id("gone");
    let kept = left_running(&project, "kept", 2);
    let mut fixture = loaded(&[(project, vec![gone.clone(), kept.clone()])]);

    let result = fixture.app.resume_all();

    assert!(matches!(result, Err(AppError::UnknownBackend(_))));
    assert_eq!(session_status(&fixture.app, &gone.id), Status::Interrupted);
    assert_eq!(session_status(&fixture.app, &kept.id), Status::Running);
    answer_files(&mut fixture);
}

/// The sessions the backend was asked to load, in the order it was asked.
fn loaded_sessions(backend: &RecordingBackend) -> Vec<SessionId> {
    backend
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            Call::LoadSession { session, .. } => Some(session),
            _ => None,
        })
        .collect()
}

#[test]
fn resume_leaves_an_interrupted_session_at_a_gate_or_with_a_review_open_alone() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let mut gated = left_running(&project, "gated", 1);
    gated.workflow = crate::workflow::apply(
        None,
        &crate::workflow::WorkflowEvent::from(crate::SuperpowersV7Event::RequestDesignApproval {
            path: "design.md".into(),
        }),
        100,
    );
    let mut reviewed = left_running(&project, "reviewed", 2);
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
    let plain = left_running(&project, "plain", 3);
    let mut fixture = loaded(&[(
        project,
        vec![gated.clone(), reviewed.clone(), plain.clone()],
    )]);
    assert!(fixture.app.session(&gated.id).unwrap().workflow.is_some());
    assert!(!fixture.app.resumable(&gated.id));
    assert!(!fixture.app.resumable(&reviewed.id));
    assert!(fixture.app.resumable(&plain.id));

    fixture.app.resume(&gated.id).unwrap();
    fixture.app.resume(&reviewed.id).unwrap();

    assert_eq!(session_status(&fixture.app, &gated.id), Status::Interrupted);
    assert_eq!(
        session_status(&fixture.app, &reviewed.id),
        Status::Interrupted
    );
    assert_eq!(prompts_of(&fixture.backend), 0);
}

#[test]
fn resume_leaves_an_interrupted_orchestrator_with_an_undecided_proposal_alone() {
    let Family {
        mut fixture,
        parent,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, parent.clone());
    fixture.app.submit_prompt("Plan it").unwrap();
    call_propose(&mut fixture, &parent, two_children()).unwrap();
    let mut restarted = fixture_with(fixture.store.clone());
    select(&mut restarted.app, &restarted.store, parent.clone());
    settle_store(&mut restarted);
    assert_eq!(session_status(&restarted.app, &parent), Status::Interrupted);
    let before = prompts_of(&restarted.backend);

    assert!(!restarted.app.resumable(&parent));
    restarted.app.resume(&parent).unwrap();
    restarted.app.resume_all().unwrap();

    assert_eq!(session_status(&restarted.app, &parent), Status::Interrupted);
    assert_eq!(prompts_of(&restarted.backend), before);
}

#[test]
fn resume_answers_the_unknown_session_and_then_the_refusal_of_the_first_failed_check() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let mut archived = left_running(&project, "archived", 1);
    archived.archived = Some(Archived { at: 10 });
    let mut gone = left_running(&project, "gone", 2);
    gone.backend = backend_id("gone");
    let mut archived_and_gone = left_running(&project, "archived and gone", 3);
    archived_and_gone.archived = Some(Archived { at: 10 });
    archived_and_gone.backend = backend_id("gone");
    let mut fixture = loaded(&[(
        project,
        vec![archived.clone(), gone.clone(), archived_and_gone.clone()],
    )]);
    let unknown = SessionId::new();

    assert!(matches!(
        fixture.app.resume(&unknown),
        Err(AppError::UnknownSession(id)) if id == unknown
    ));
    assert!(matches!(
        fixture.app.resume(&archived.id),
        Err(AppError::Archived(id)) if id == archived.id
    ));
    assert!(matches!(
        fixture.app.resume(&gone.id),
        Err(AppError::UnknownBackend(backend)) if backend == backend_id("gone")
    ));
    assert!(matches!(
        fixture.app.resume(&archived_and_gone.id),
        Err(AppError::Archived(id)) if id == archived_and_gone.id
    ));
    for id in [&archived.id, &gone.id, &archived_and_gone.id] {
        assert_eq!(session_status(&fixture.app, id), Status::Interrupted);
    }
    assert_eq!(prompts_of(&fixture.backend), 0);
}

#[test]
fn resume_all_resumes_in_the_apps_order_and_returns_the_first_error() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let mut first_gone = left_running(&project, "first gone", 1);
    first_gone.backend = backend_id("gone-first");
    let first_kept = left_running(&project, "first kept", 2);
    let mut second_gone = left_running(&project, "second gone", 3);
    second_gone.backend = backend_id("gone-second");
    let second_kept = left_running(&project, "second kept", 4);
    let mut fixture = loaded(&[(
        project,
        vec![
            first_gone.clone(),
            first_kept.clone(),
            second_gone.clone(),
            second_kept.clone(),
        ],
    )]);
    let result = fixture.app.resume_all();

    assert!(matches!(
        result,
        Err(AppError::UnknownBackend(backend)) if backend == backend_id("gone-first")
    ));
    assert_eq!(
        loaded_sessions(&fixture.backend),
        vec![first_kept.id, second_kept.id]
    );
    answer_files(&mut fixture);
}

#[test]
fn load_rejects_an_empty_backend_list_and_an_unknown_default() {
    let load = |backends: Vec<BackendInfo>, default: BackendId| {
        let memory = MemoryStore::new();
        App::load(
            Box::new(RecordingBackend::new()),
            Box::new(memory.clone()),
            Box::new(memory),
            Box::new(MemoryGit::new()),
            Box::new(MemoryFiles::new()),
            backends,
            default,
            GlobalSettings::default(),
            Box::new(crate::testing::FixedClock::default()),
        )
    };

    let empty = load(Vec::new(), backend_id("a"));
    let unknown = load(backends_a_and_b(), backend_id("c"));
    let known = load(backends_a_and_b(), backend_id("b")).unwrap();

    assert!(matches!(empty, Err(AppError::NoBackends)));
    assert!(matches!(unknown, Err(AppError::NoBackends)));
    assert_eq!(known.backends(), backends_a_and_b().as_slice());
    assert_eq!(known.default_backend(), &backend_id("b"));
    assert_eq!(
        AppError::NoBackends.to_string(),
        "no configured backend matches the default backend"
    );
    assert_eq!(
        AppError::UnknownBackend(backend_id("c")).to_string(),
        "backend c is no longer configured; pick another backend for this session"
    );
}

#[test]
fn sessions_without_a_backend_get_the_default_on_load_and_are_saved_once() {
    let dir = project_dir(&[]);
    let other_dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let other = discovered(&at(other_dir.path()));
    let mut json = serde_json::to_value(stored_session(&project, "old", 1)).unwrap();
    json.as_object_mut().unwrap().remove("backend");
    let old: Session = serde_json::from_value(json).unwrap();
    assert!(old.backend.is_unset());
    let mut on_b = stored_session(&project, "on b", 2);
    on_b.backend = backend_id("b");
    let mut untouched = stored_session(&other, "untouched", 3);
    untouched.backend = backend_id("b");
    let store = MemoryStore::new();
    store
        .save_projects(&[project.clone(), other.clone()])
        .unwrap();
    store
        .save_sessions(project.id.clone(), &[old.clone(), on_b.clone()])
        .unwrap();
    store
        .save_sessions(other.id.clone(), std::slice::from_ref(&untouched))
        .unwrap();

    let fixture = fixture_on(store.clone(), backends_a_and_b(), backend_id("a"));

    let backend_of = |id: &SessionId| fixture.app.sessions.get(id).unwrap().backend.clone();
    assert_eq!(backend_of(&old.id), backend_id("a"));
    assert_eq!(backend_of(&on_b.id), backend_id("b"));
    assert_eq!(backend_of(&untouched.id), backend_id("b"));
    assert_eq!(saved(&store, &project.id, &old.id).backend, backend_id("a"));
    assert_eq!(
        saved(&store, &project.id, &on_b.id).backend,
        backend_id("b")
    );
    // One save when seeding, one for the migration; the other project only its seed.
    assert_eq!(store.session_saves(&project.id), 2);
    assert_eq!(store.session_saves(&other.id), 1);
}

#[test]
fn opening_a_project_twice_returns_the_same_id_after_a_rescan() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let first = fixture.open(&at(dir.path()));
    fs::create_dir_all(dir.path().join("api/.git")).unwrap();

    let second = fixture.open(&at(dir.path().join(".")));

    assert_eq!(first, second);
    let tree = fixture.app.tree();
    assert_eq!(tree.projects.len(), 1);
    assert_eq!(tree.projects[0].repositories.len(), 1);
    assert_eq!(fixture.store.load_projects().unwrap().len(), 1);
    assert_eq!(
        fixture.store.load_projects().unwrap()[0].repositories.len(),
        1
    );
}

#[test]
fn opening_projects_keeps_open_order_and_saves_them() {
    let first_dir = project_dir(&[]);
    let second_dir = project_dir(&[]);
    let mut fixture = fixture();

    let first = fixture.open(&at(first_dir.path()));
    let second = fixture.open(&at(second_dir.path()));

    assert_ne!(first, second);
    let ids: Vec<_> = fixture
        .app
        .tree()
        .projects
        .into_iter()
        .map(|p| p.id)
        .collect();
    assert_eq!(ids, vec![first.clone(), second.clone()]);
    let saved: Vec<_> = fixture
        .store
        .load_projects()
        .unwrap()
        .into_iter()
        .map(|p| p.id)
        .collect();
    assert_eq!(saved, vec![first, second]);
}

#[test]
fn opening_something_that_is_not_a_directory_fails() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();

    let result =
        crate::testing::open_project(&mut fixture.app, &fixture.files, dir.path().join("missing"));

    assert!(matches!(
        result,
        Err(AppError::Files(FilesError::NotADirectory { .. }))
    ));
    assert!(fixture.app.tree().projects.is_empty());
    assert!(fixture.app.tree().opening.is_empty());
    assert!(fixture.store.load_projects().unwrap().is_empty());
}

/// A fixture whose files port answers from memory, holding the folder `/work/shop` with the
/// repositories `api` and `web`.
fn in_memory() -> Fixture {
    let mut fixture = fixture();
    let files = MemoryFiles::new().with_settings_from(fixture.store.clone());
    for repository in ["api", "web"] {
        files.add_folder(format!("/work/shop/{repository}/.git"));
    }
    fixture.app.files = Box::new(files.clone());
    fixture.files = files;
    fixture
}

#[test]
fn opening_a_project_is_pending_until_scanned() {
    let mut fixture = in_memory();

    fixture.app.open_project(&at("/work/shop"));

    let tree = fixture.app.tree();
    assert!(tree.projects.is_empty());
    assert_eq!(
        tree.opening,
        [OpeningNode {
            name: "shop".into(),
            folder: at("/work/shop"),
        }]
    );
    assert!(fixture.store.load_projects().unwrap().is_empty());
    assert_eq!(
        fixture.files.queries(),
        [
            FilesQuery::Scan(at("/work/shop")),
            FilesQuery::Resolve(Vec::new()),
        ]
    );

    // The scan found a new project; it waits for its settings.
    for event in fixture.files.answer() {
        assert_eq!(fixture.app.apply_files_event(event).unwrap(), None);
    }
    assert!(fixture.app.tree().projects.is_empty());
    assert_eq!(fixture.app.tree().opening.len(), 1);
    assert_eq!(fixture.store.settings_loads(), 0);

    let mut opened = None;
    for event in fixture.files.answer() {
        opened = fixture.app.apply_files_event(event).unwrap();
    }

    let project = opened.unwrap();
    let tree = fixture.app.tree();
    assert!(tree.opening.is_empty());
    assert_eq!(tree.projects[0].id, project);
    assert_eq!(tree.projects[0].name, "shop");
    let names: Vec<_> = tree.projects[0]
        .repositories
        .iter()
        .map(|repository| repository.name.as_str())
        .collect();
    assert_eq!(names, ["api", "web"]);
    assert_eq!(fixture.store.settings_loads(), 1);
    assert!(fixture.app.project_settings(&project).is_ok());
    assert_eq!(fixture.store.load_projects().unwrap()[0].id, project);
}

#[test]
fn scan_failure_reports_the_error() {
    let mut fixture = in_memory();

    fixture.app.open_project(&at("/work/gone"));
    let errors = crate::testing::apply_files(&mut fixture.app, &fixture.files);

    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].to_string(), "/work/gone is not a directory");
    let tree = fixture.app.tree();
    assert!(tree.opening.is_empty());
    assert!(tree.projects.is_empty());
    assert_eq!(fixture.store.settings_loads(), 0);
}

#[test]
fn settings_that_cannot_be_read_still_open_the_project() {
    let mut fixture = in_memory();
    fixture.store.fail_next_settings_load();

    let project =
        crate::testing::open_project(&mut fixture.app, &fixture.files, at("/work/shop")).unwrap();

    assert!(
        fixture
            .app
            .project_settings(&project)
            .unwrap_err()
            .to_string()
            .contains("settings.toml")
    );
    assert_eq!(fixture.app.tree().projects.len(), 1);
}

#[test]
fn picking_a_folder_again_while_it_opens_asks_nothing_more() {
    let mut fixture = in_memory();

    fixture.app.open_project(&at("/work/shop"));
    fixture.app.open_project(&at("/work/shop"));

    assert_eq!(fixture.files.waiting(), 1);
    assert_eq!(fixture.app.tree().opening.len(), 1);
    assert!(crate::testing::apply_files(&mut fixture.app, &fixture.files).is_empty());
    assert_eq!(fixture.app.tree().projects.len(), 1);
    assert!(fixture.app.tree().opening.is_empty());
}

#[test]
fn two_spellings_of_one_folder_make_one_project() {
    let dir = project_dir(&["api"]);
    let mut fixture = fixture();

    fixture.app.open_project(&at(dir.path()));
    fixture.app.open_project(&at(dir.path().join("api/..")));
    assert_eq!(fixture.app.tree().opening.len(), 2);
    // Both scans arrive before either project has its settings.
    assert!(crate::testing::apply_files(&mut fixture.app, &fixture.files).is_empty());

    let tree = fixture.app.tree();
    assert_eq!(tree.projects.len(), 1);
    assert!(tree.opening.is_empty());
    assert_eq!(fixture.store.load_projects().unwrap().len(), 1);
    assert_eq!(fixture.store.settings_loads(), 1);

    // A third spelling, once the project is there, finds it.
    let again = fixture.open(&at(dir.path().join("api/../api/..")));
    assert_eq!(again, tree.projects[0].id);
    assert_eq!(fixture.app.tree().projects.len(), 1);
}

#[test]
fn a_known_project_is_found_by_its_resolved_folder() {
    let dir = project_dir(&["api"]);
    let mut project = discovered(&at(dir.path()));
    // As stored before roots were canonical.
    project.root = at(dir.path().join("api/.."));
    let store = store_with(&project, &[]);
    let mut fixture = fixture_with(store);

    let reopened = fixture.open(&at(dir.path()));

    assert_eq!(reopened, project.id);
    assert_eq!(fixture.store.load_projects().unwrap().len(), 1);
    assert_eq!(fixture.store.settings_loads(), 1);
}

#[test]
fn reopening_a_project_whose_folder_is_gone_reports_it_and_keeps_the_project() {
    let dir = project_dir(&["api"]);
    let root = at(dir.path());
    let mut fixture = fixture();
    let project = fixture.open(&root);
    fixture.app.close_project(project.clone()).unwrap();
    let saved = fixture.store.load_projects().unwrap();
    drop(dir);

    let error = crate::testing::open_project(&mut fixture.app, &fixture.files, &root).unwrap_err();

    assert_eq!(
        error.to_string(),
        format!("{} is not a directory", root.display())
    );
    assert!(fixture.app.tree().projects.is_empty());
    assert!(fixture.app.tree().opening.is_empty());
    assert_eq!(fixture.app.sessions.projects(), saved);
    assert_eq!(fixture.store.load_projects().unwrap(), saved);
}

#[test]
fn a_folder_without_a_name_opens_under_its_path() {
    let mut fixture = in_memory();

    fixture.app.open_project(&at("/"));

    assert_eq!(fixture.app.tree().opening[0].name, "/");
}

#[test]
fn an_answer_to_no_opening_is_dropped() {
    let mut fixture = in_memory();

    let dropped = fixture.app.apply_files_event(FilesEvent::Answered {
        request: FilesRequestId(99),
        answers: Vec::new(),
    });

    assert!(matches!(dropped, Ok(None)));
}

#[test]
fn an_answer_that_arrives_twice_is_dropped_the_second_time() {
    let mut fixture = in_memory();
    fixture
        .app
        .ask_files(vec![FilesQuery::Resolve(vec![at("/work")])]);
    let events = fixture.files.answer();
    assert_eq!(events.len(), 1);
    let event = events.into_iter().next().unwrap();

    let first = fixture.app.apply_files_event(event.clone());
    let second = fixture.app.apply_files_event(event);

    assert!(matches!(first, Ok(None)));
    assert!(matches!(second, Ok(None)));
    assert_eq!(fixture.app.take_files_answers().len(), 1);
}

#[test]
fn an_answer_to_a_superseded_context_read_is_dropped() {
    let dir = project_dir(&["api"]);
    fs::write(dir.path().join("AGENTS.md"), "rules").unwrap();
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let api = Scope::Repository(RepositoryId::try_from("api").unwrap());
    let session = fixture.app.new_session(project, api).unwrap();
    let (request, _, _) = new_session_request(&fixture.backend);
    fixture
        .app
        .apply_event(BackendEvent::SessionCreated {
            request,
            session: session.clone(),
            backend_session: BackendSessionId::new("b-1"),
            config: Vec::new(),
        })
        .unwrap();
    select(&mut fixture.app, &fixture.store, session);
    // Showing the Env tab reads the context again, superseding the read attaching asked for.
    fixture.app.set_env_open(true);
    let events = fixture.files.answer();
    assert_eq!(events.len(), 2);
    let mut events = events.into_iter();
    let superseded = events.next().unwrap();
    let latest = events.next().unwrap();

    let dropped = fixture.app.apply_files_event(superseded);

    assert!(matches!(dropped, Ok(None)));
    let view = fixture.app.env_view().unwrap();
    assert!(view.instruction_files.is_empty());

    fixture.app.apply_files_event(latest).unwrap();

    let view = fixture.app.env_view().unwrap();
    assert!(!view.instruction_files.is_empty());
}

#[test]
fn answers_that_answer_nothing_end_the_opening() {
    let mut fixture = in_memory();

    fixture.app.open_project(&at("/work/shop"));
    let unanswered = fixture.app.apply_files_event(FilesEvent::Answered {
        request: FilesRequestId(1),
        answers: Vec::new(),
    });

    assert_eq!(
        unanswered.unwrap_err().to_string(),
        "the file system is unavailable: the scan was not answered"
    );
    assert!(fixture.app.tree().opening.is_empty());

    // A scan without the resolved folders still opens the project, and settings answered
    // with something else are kept as an error.
    fixture.app.open_project(&at("/work/shop"));
    let listing = ProjectListing {
        root: at("/work/shop"),
        entries: Vec::new(),
        children: Vec::new(),
    };
    let scanned = fixture.app.apply_files_event(FilesEvent::Answered {
        request: FilesRequestId(2),
        answers: vec![Ok(FilesAnswer::Scanned(listing))],
    });
    assert!(matches!(scanned, Ok(None)));
    let project = fixture
        .app
        .apply_files_event(FilesEvent::Answered {
            request: FilesRequestId(3),
            answers: vec![Ok(FilesAnswer::Read(None))],
        })
        .unwrap()
        .unwrap();
    assert_eq!(
        fixture
            .app
            .project_settings(&project)
            .unwrap_err()
            .to_string(),
        "the settings were not answered"
    );
}

#[test]
fn a_new_project_session_runs_in_the_root_and_a_repository_session_in_the_repository() {
    let dir = project_dir(&["api"]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let repository = RepositoryId::try_from("api").unwrap();

    let in_project = fixture
        .app
        .new_session(project.clone(), Scope::Project)
        .unwrap();
    let (_, _, project_cwd) = new_session_request(&fixture.backend);
    let in_repository = fixture
        .app
        .new_session(project, Scope::Repository(repository.clone()))
        .unwrap();
    let (_, _, repository_cwd) = new_session_request(&fixture.backend);

    assert_eq!(project_cwd, at(dir.path()));
    assert_eq!(repository_cwd, at(dir.path().join("api")));
    let stored = fixture.app.sessions.all().to_vec();
    let project_session = stored.iter().find(|s| s.id == in_project).unwrap();
    let repository_session = stored.iter().find(|s| s.id == in_repository).unwrap();
    assert_eq!(project_session.scope, Scope::Project);
    assert_eq!(project_session.cwd, at(dir.path()));
    assert_eq!(repository_session.scope, Scope::Repository(repository));
    assert_eq!(repository_session.cwd, at(dir.path().join("api")));
}

#[test]
fn new_session_asks_the_backend_for_a_session_and_becomes_current() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));

    let first = fixture
        .app
        .new_session(project.clone(), Scope::Project)
        .unwrap();
    let (first_request, requested, cwd) = new_session_request(&fixture.backend);
    let second = fixture
        .app
        .new_session(project.clone(), Scope::Project)
        .unwrap();
    let (second_request, _, _) = new_session_request(&fixture.backend);

    assert_eq!(requested, first);
    assert_eq!(cwd, at(dir.path()));
    assert_ne!(first_request, second_request);
    assert_eq!(fixture.backend.calls().len(), 2);
    assert_eq!(fixture.app.current_session(), Some(second.clone()));
    let session = fixture.app.sessions.get(&first).unwrap();
    assert_eq!(session.title, "untitled");
    assert_eq!(session.status, Status::Idle);
    assert_eq!(session.project, project);
    assert_eq!(session.backend_session, None);
    assert_eq!(session.role.parent(), None);
    assert!(!session.auto_allow);
    assert!(!session.instructions_injected);
    assert_eq!(session.created_at, fixture.clock.now());
    assert_eq!(
        fixture.store.load_sessions(project).unwrap(),
        fixture.app.sessions.all()
    );
    assert!(fixture.app.requests.holds(first_request));
    assert!(fixture.app.transcript(&first).is_some());
}

#[test]
fn new_sessions_run_on_the_default_backend() {
    let dir = project_dir(&[]);
    let mut fixture = fixture_on(MemoryStore::new(), backends_a_and_b(), backend_id("b"));
    let project = fixture.open(&at(dir.path()));

    let session = fixture
        .app
        .new_session(project.clone(), Scope::Project)
        .unwrap();

    let (request, _, _) = new_session_request(&fixture.backend);
    assert_eq!(
        fixture.backend.calls(),
        [Call::NewSession {
            request,
            session: session.clone(),
            backend: backend_id("b"),
            cwd: at(partitur_process::canonical(dir.path()).unwrap()),
            role: ToolRole::Plain,
        }]
    );
    assert_eq!(
        saved(&fixture.store, &project, &session).backend,
        backend_id("b")
    );
}

#[test]
fn new_session_rejects_unknown_projects_and_repositories() {
    let dir = project_dir(&["api"]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let unknown_project = ProjectId::new();
    let unknown_repository = RepositoryId::try_from("ghost").unwrap();

    let no_project = fixture
        .app
        .new_session(unknown_project.clone(), Scope::Project);
    let no_repository = fixture
        .app
        .new_session(project, Scope::Repository(unknown_repository.clone()));

    assert!(matches!(no_project, Err(AppError::UnknownProject(id)) if id == unknown_project));
    assert!(
        matches!(no_repository, Err(AppError::UnknownRepository(id)) if id == unknown_repository)
    );
    assert!(fixture.backend.calls().is_empty());
    assert!(fixture.app.sessions.all().is_empty());
}

#[test]
fn a_backend_that_cannot_queue_the_create_leaves_no_session_behind() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let before = fixture
        .app
        .new_session(project.clone(), Scope::Project)
        .unwrap();
    fixture.backend.fail_next_call();

    let result = fixture.app.new_session(project.clone(), Scope::Project);

    assert!(matches!(
        result,
        Err(AppError::Backend(BackendError::Unavailable(_)))
    ));
    assert_eq!(fixture.app.current_session(), Some(before));
    assert_eq!(fixture.app.sessions.all().len(), 1);
    assert_eq!(fixture.app.requests.len(), 1);
    assert_eq!(fixture.store.load_sessions(project).unwrap().len(), 1);
}

#[test]
fn session_created_records_the_backend_id_and_config_options() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = fixture
        .app
        .new_session(project.clone(), Scope::Project)
        .unwrap();
    let (request, _, _) = new_session_request(&fixture.backend);

    fixture
        .app
        .apply_event(BackendEvent::SessionCreated {
            request,
            session: session.clone(),
            backend_session: BackendSessionId::new("b-1"),
            config: vec![model_option()],
        })
        .unwrap();

    let stored = fixture.store.load_sessions(project).unwrap();
    assert_eq!(
        stored[0].backend_session,
        Some(BackendSessionId::new("b-1"))
    );
    assert_eq!(
        fixture.app.sessions.all()[0].backend_session,
        Some(BackendSessionId::new("b-1"))
    );
    assert_eq!(fixture.app.config_of(&session), vec![model_option()]);
    assert_eq!(fixture.app.requests.len(), 0);
}

#[test]
fn session_loaded_remembers_the_config_options_and_clears_the_pending_request() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = fixture.app.new_session(project, Scope::Project).unwrap();
    let backend_session = BackendSessionId::new("kept");
    fixture
        .app
        .sessions
        .update(&session, |kept| {
            kept.backend_session = Some(backend_session.clone());
        })
        .unwrap();
    fixture.app.requests.clear();
    fixture
        .app
        .requests
        .sent(RequestId(99), session.clone(), Request::Load);

    fixture
        .app
        .apply_event(BackendEvent::SessionLoaded {
            request: RequestId(99),
            session: session.clone(),
            config: vec![model_option()],
        })
        .unwrap();

    assert_eq!(fixture.app.config_of(&session), vec![model_option()]);
    assert_eq!(fixture.app.requests.len(), 0);
    assert_eq!(
        fixture.app.sessions.all()[0].backend_session,
        Some(backend_session)
    );
}

#[test]
fn events_for_unknown_sessions_are_rejected() {
    let mut fixture = fixture();
    let ghost = SessionId::new();
    let events = [
        BackendEvent::SessionCreated {
            request: RequestId(1),
            session: ghost.clone(),
            backend_session: BackendSessionId::new("b"),
            config: Vec::new(),
        },
        BackendEvent::SessionLoaded {
            request: RequestId(1),
            session: ghost.clone(),
            config: Vec::new(),
        },
        BackendEvent::Update {
            session: ghost.clone(),
            update: AgentUpdate::AgentText("hi".into()),
        },
        BackendEvent::RequestFailed {
            request: RequestId(1),
            session: ghost.clone(),
            error: SessionFailure::RequestFailed("boom".into()),
        },
        BackendEvent::SessionClosed {
            session: ghost.clone(),
            error: SessionFailure::RequestFailed("boom".into()),
        },
    ];

    for event in events {
        let result = fixture.app.apply_event(event);
        assert!(matches!(result, Err(AppError::UnknownSession(id)) if id == ghost));
    }

    assert!(fixture.app.no_config());
    assert!(!fixture.store.has_records(&ghost));
}

#[test]
fn a_failed_create_marks_the_session_failed_with_a_notice() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = fixture
        .app
        .new_session(project.clone(), Scope::Project)
        .unwrap();
    let (request, _, _) = new_session_request(&fixture.backend);

    fixture
        .app
        .apply_event(BackendEvent::RequestFailed {
            request,
            session: session.clone(),
            error: SessionFailure::RequestFailed("agent did not start".into()),
        })
        .unwrap();

    assert_eq!(session_status(&fixture.app, &session), Status::Failed);
    assert_eq!(
        fixture.store.load_sessions(project).unwrap()[0].status,
        Status::Failed
    );
    assert_eq!(
        fixture.app.loaded(&session).entries(),
        [Entry::Notice("agent did not start".into())]
    );
    assert_eq!(
        fixture
            .store
            .load_records(fixture.store.project_of(&session).unwrap(), session)
            .unwrap(),
        vec![TranscriptRecord::Notice("agent did not start".into())]
    );
    assert_eq!(fixture.app.requests.len(), 0);
}

#[test]
fn updates_are_persisted_and_applied_to_a_loaded_transcript() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());

    fixture
        .app
        .apply_event(BackendEvent::Update {
            session: session.clone(),
            update: AgentUpdate::AgentText("hello".into()),
        })
        .unwrap();

    assert_eq!(
        fixture.app.loaded(&session).entries(),
        [Entry::Agent("hello".into())]
    );
    assert_eq!(
        fixture
            .store
            .load_records(fixture.store.project_of(&session).unwrap(), session)
            .unwrap(),
        vec![TranscriptRecord::AgentText("hello".into())]
    );
}

#[test]
fn streamed_text_does_not_wait_for_the_store() {
    let dir = project_dir(&[]);
    let mut fixture = fixture_with(MemoryStore::held());
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.store.release();

    fixture
        .app
        .apply_event(BackendEvent::Update {
            session: session.clone(),
            update: AgentUpdate::AgentText("hello".into()),
        })
        .unwrap();

    assert_eq!(
        fixture.app.loaded(&session).entries(),
        [Entry::Agent("hello".into())]
    );
    assert!(!fixture.store.has_records(&session));
    // The record, and the session list with the history marks it changed.
    assert_eq!(fixture.store.held_commands(), 2);
    fixture.store.release();
    assert_eq!(
        fixture.store.load_records(project, session).unwrap(),
        vec![TranscriptRecord::AgentText("hello".into())]
    );
    assert_eq!(fixture.store.take_events(), []);
}

#[test]
fn a_failed_write_still_shows_and_is_reported_as_a_store_error() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.store.fail_next_append();

    fixture
        .app
        .apply_event(BackendEvent::Update {
            session: session.clone(),
            update: AgentUpdate::AgentText("hello".into()),
        })
        .unwrap();

    assert_eq!(
        fixture.app.loaded(&session).entries(),
        [Entry::Agent("hello".into())]
    );
    let errors = apply_store(&mut fixture.app, &fixture.store);
    assert!(
        matches!(errors.as_slice(), [AppError::Store(StoreError::Io { .. })]),
        "{errors:?}"
    );
    assert_eq!(
        errors[0].to_string(),
        format!("cannot access memory/{session}.jsonl: simulated failure")
    );
    send(
        &mut fixture,
        &session,
        AgentUpdate::AgentText("again".into()),
    );
    assert!(apply_store(&mut fixture.app, &fixture.store).is_empty());
    assert_eq!(
        fixture.store.load_records(project, session).unwrap(),
        vec![TranscriptRecord::AgentText("again".into())]
    );
}

#[test]
fn a_shared_store_failure_keeps_its_text_and_a_load_is_no_error() {
    let mut fixture = fixture();
    let command = StoreCommand::SaveProjects(Vec::new());
    let full = || StoreError::Io {
        path: "/data/projects.json".into(),
        source: std::io::Error::other("the disk is full"),
    };
    let text = "cannot access /data/projects.json: the disk is full";

    let only = StoreEvent::failed(&command, full());
    let error = fixture.app.apply_store_event(only).unwrap_err();
    assert!(matches!(error, AppError::Store(StoreError::Io { .. })));
    assert_eq!(error.to_string(), text);

    let shared = StoreEvent::failed(&command, full());
    let _kept = shared.clone();
    let error = fixture.app.apply_store_event(shared).unwrap_err();
    assert!(matches!(error, AppError::Store(StoreError::Unavailable(_))));
    assert_eq!(error.to_string(), text);

    let loaded = StoreEvent::Loaded {
        request: crate::store::LoadId(1),
        session: SessionId::new(),
        records: Ok(Vec::new()),
    };
    assert!(fixture.app.apply_store_event(loaded).is_ok());
}

#[test]
fn an_agent_title_names_an_untitled_session() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    let saves = fixture.store.session_saves(&project);

    send(
        &mut fixture,
        &session,
        AgentUpdate::Title("Worktree support".into()),
    );

    assert_eq!(
        fixture.app.session(&session).unwrap().title,
        "Worktree support"
    );
    assert_eq!(
        fixture.app.session(&session).unwrap().title_source,
        crate::TitleSource::Derived
    );
    let stored = fixture.store.load_sessions(project.clone()).unwrap();
    assert_eq!(stored[0].title, "Worktree support");
    assert_eq!(fixture.store.session_saves(&project), saves + 1);
    assert!(
        fixture
            .store
            .load_records(fixture.store.project_of(&session).unwrap(), session)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn an_agent_title_never_replaces_a_given_title() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture
        .app
        .change_session(session.clone(), |session| {
            "Mine".clone_into(&mut session.title);
            session.title_source = crate::TitleSource::Given;
        })
        .unwrap();
    let saves = fixture.store.session_saves(&project);

    send(
        &mut fixture,
        &session,
        AgentUpdate::Title("Worktree support".into()),
    );

    assert_eq!(fixture.app.session(&session).unwrap().title, "Mine");
    assert_eq!(fixture.store.session_saves(&project), saves);
    assert!(
        fixture
            .store
            .load_records(fixture.store.project_of(&session).unwrap(), session)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn an_agent_title_for_a_deleted_session_is_ignored() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.delete(session.clone(), &[]).unwrap();

    send(
        &mut fixture,
        &session,
        AgentUpdate::Title("Worktree support".into()),
    );

    assert!(!fixture.store.has_records(&session));
}

#[test]
fn updates_for_a_session_not_yet_opened_are_only_persisted() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let stored = stored_session(&project, "old", 1);
    let store = MemoryStore::new();
    store.save_projects(std::slice::from_ref(&project)).unwrap();
    store
        .save_sessions(project.id, std::slice::from_ref(&stored))
        .unwrap();
    let mut fixture = fixture_with(store);
    // Its connection is open although its transcript was never shown.
    fixture.app.agents.attached(&stored.id);

    fixture
        .app
        .apply_event(BackendEvent::Update {
            session: stored.id.clone(),
            update: AgentUpdate::AgentText("late".into()),
        })
        .unwrap();
    assert!(fixture.app.transcript(&stored.id).is_none());
    select(&mut fixture.app, &fixture.store, stored.id.clone());

    assert_eq!(
        fixture.app.loaded(&stored.id).entries(),
        [Entry::Agent("late".into())]
    );
}

#[test]
fn a_permission_left_unanswered_by_a_quit_is_cancelled_when_its_transcript_loads() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);
    send(
        &mut fixture,
        &session,
        permission(1, &[("allow", PermissionKind::AllowOnce)]),
    );
    assert_eq!(
        session_status(&fixture.app, &session),
        Status::WaitingForYou
    );

    let mut restarted = fixture_with(fixture.store.clone());
    select(&mut restarted.app, &restarted.store, session.clone());

    let entries = entries(&restarted.app);
    assert_eq!(entries.len(), 3);
    assert_eq!(answer_of(&entries[1]), None);
    assert_eq!(entries[2], Entry::Notice(INTERRUPTED.into()));
    assert_eq!(
        answered_updates(&restarted.store, &session),
        [TranscriptRecord::PermissionAnswered {
            id: PermissionId(1),
            option: None,
        }]
    );
    assert!(!restarted.app.session_view().unwrap().running());
}

#[test]
fn every_permission_left_unanswered_by_a_quit_is_cancelled_when_its_transcript_loads() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);
    for id in [1, 2, 3] {
        send(
            &mut fixture,
            &session,
            permission(id, &[("allow", PermissionKind::AllowOnce)]),
        );
    }

    let mut restarted = fixture_with(fixture.store.clone());
    select(&mut restarted.app, &restarted.store, session.clone());

    let cancelled = answered_updates(&restarted.store, &session);
    assert_eq!(
        cancelled,
        [1, 2, 3].map(|id| TranscriptRecord::PermissionAnswered {
            id: PermissionId(id),
            option: None,
        })
    );
    assert!(!restarted.app.session_view().unwrap().running());
}

#[test]
fn a_permission_a_session_still_waits_on_stays_open_when_its_transcript_loads() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let stored = stored_session(&project, "old", 1);
    let store = MemoryStore::new();
    store.save_projects(std::slice::from_ref(&project)).unwrap();
    store
        .save_sessions(project.id, std::slice::from_ref(&stored))
        .unwrap();
    let mut fixture = fixture_with(store);
    // Its connection is open although its transcript was never shown.
    fixture.app.agents.attached(&stored.id);
    send(
        &mut fixture,
        &stored.id,
        permission(1, &[("allow", PermissionKind::AllowOnce)]),
    );
    assert!(fixture.app.transcript(&stored.id).is_none());

    select(&mut fixture.app, &fixture.store, stored.id.clone());

    assert!(matches!(
        entries(&fixture.app).as_slice(),
        [Entry::Permission { answer: None, .. }]
    ));
    assert_eq!(answered_updates(&fixture.store, &stored.id), []);
    assert!(fixture.app.session_view().unwrap().running());
}

#[test]
fn the_tree_lists_sessions_newest_first_under_their_project() {
    let dir = project_dir(&["api", "web"]);
    let other_dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let other = discovered(&at(other_dir.path()));
    let oldest = stored_session(&project, "oldest", 10);
    let newest = stored_session(&project, "newest", 30);
    let middle = stored_session(&project, "middle", 20);
    let tie_first = stored_session(&project, "tie-first", 30);
    let mut api = stored_session(&project, "api", 5);
    api.scope = Scope::Repository(RepositoryId::try_from("api").unwrap());
    let elsewhere = stored_session(&other, "elsewhere", 99);
    let store = MemoryStore::new();
    store
        .save_projects(&[project.clone(), other.clone()])
        .unwrap();
    store
        .save_sessions(
            project.id.clone(),
            &[oldest, newest, middle, tie_first, api],
        )
        .unwrap();
    store.save_sessions(other.id.clone(), &[elsewhere]).unwrap();

    let tree = fixture_with(store).app.tree();

    let first = &tree.projects[0];
    assert_eq!(first.name, project.name);
    assert_eq!(first.root, project.root);
    assert!(first.instruction_files.is_empty());
    assert_eq!(
        titles(&first.sessions),
        ["tie-first", "newest", "middle", "oldest", "api"]
    );
    assert_eq!(first.sessions[0].scope_label, "");
    assert_eq!(first.sessions[4].scope_label, "api");
    assert_eq!(first.repositories.len(), 2);
    assert_eq!(first.repositories[0].name, "api");
    assert_eq!(
        first.repositories[0].id,
        RepositoryId::try_from("api").unwrap()
    );
    assert!(first.repositories[0].instruction_files.is_empty());
    assert_eq!(titles(&tree.projects[1].sessions), ["elsewhere"]);
}

#[test]
fn the_tree_flags_instruction_files_and_nests_children_under_their_parent() {
    let dir = project_dir(&["api"]);
    fs::write(dir.path().join("AGENTS.md"), "rules").unwrap();
    fs::write(dir.path().join("api/AGENTS.md"), "rules").unwrap();
    let project = discovered(&at(dir.path()));
    let parent = stored_session(&project, "parent", 10);
    let mut older_child = stored_session(&project, "older child", 11);
    older_child.role = Role::Child {
        parent: parent.id.clone(),
    };
    let mut newer_child = stored_session(&project, "newer child", 12);
    newer_child.role = Role::Child {
        parent: parent.id.clone(),
    };
    let mut grandchild = stored_session(&project, "grandchild", 13);
    grandchild.role = Role::Child {
        parent: newer_child.id.clone(),
    };
    let store = MemoryStore::new();
    store.save_projects(std::slice::from_ref(&project)).unwrap();
    store
        .save_sessions(project.id, &[parent, older_child, newer_child, grandchild])
        .unwrap();

    let tree = fixture_with(store).app.tree();

    let node = &tree.projects[0];
    assert_eq!(node.instruction_files, ["AGENTS.md"]);
    assert_eq!(node.repositories[0].instruction_files, ["AGENTS.md"]);
    assert_eq!(titles(&node.sessions), ["parent"]);
    let children = &node.sessions[0].children;
    assert_eq!(titles(children), ["newer child", "older child"]);
    assert_eq!(titles(&children[0].children), ["grandchild"]);
    assert!(children[1].children.is_empty());
}

#[test]
fn a_session_of_a_vanished_repository_is_labelled_with_the_repository_id() {
    let dir = project_dir(&["api"]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    fixture
        .app
        .new_session(
            project.clone(),
            Scope::Repository(RepositoryId::try_from("api").unwrap()),
        )
        .unwrap();
    fs::remove_dir_all(dir.path().join("api/.git")).unwrap();
    fixture.open(&at(dir.path()));

    let tree = fixture.app.tree();

    assert!(tree.projects[0].repositories.is_empty());
    assert_eq!(tree.projects[0].sessions[0].scope_label, "api");
}

#[test]
fn selecting_a_session_loads_its_transcript_once() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let first = stored_session(&project, "first", 1);
    let second = stored_session(&project, "second", 2);
    let store = MemoryStore::new();
    store.save_projects(std::slice::from_ref(&project)).unwrap();
    store
        .save_sessions(project.id, &[first.clone(), second.clone()])
        .unwrap();
    store
        .append_record(
            first.project.clone(),
            first.id.clone(),
            &TranscriptRecord::UserText("hi".into()),
        )
        .unwrap();
    let mut fixture = fixture_with(store);

    select(&mut fixture.app, &fixture.store, first.id.clone());
    select(&mut fixture.app, &fixture.store, second.id.clone());
    select(&mut fixture.app, &fixture.store, first.id.clone());

    assert_eq!(fixture.store.update_loads(), 2);
    assert_eq!(fixture.app.current_session(), Some(first.id.clone()));
    assert_eq!(fixture.app.loaded(&first.id).entries(), [Entry::user("hi")]);
    assert!(fixture.app.loaded(&second.id).entries().is_empty());
}

#[test]
fn selecting_an_unknown_session_is_refused_and_a_corrupt_log_is_reported_once_loaded() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let good = stored_session(&project, "good", 1);
    let bad = stored_session(&project, "bad", 2);
    let store = MemoryStore::new();
    store.save_projects(std::slice::from_ref(&project)).unwrap();
    store
        .save_sessions(project.id, &[good.clone(), bad.clone()])
        .unwrap();
    let mut fixture = fixture_with(store);
    select(&mut fixture.app, &fixture.store, good.id.clone());
    fixture.store.set_corrupt_updates(true);

    let unknown = fixture.app.select_session(SessionId::new());
    assert!(matches!(unknown, Err(AppError::UnknownSession(_))));
    assert_eq!(fixture.app.current_session(), Some(good.id));

    fixture.app.select_session(bad.id.clone()).unwrap();
    let corrupt = apply_store(&mut fixture.app, &fixture.store);

    assert!(matches!(
        corrupt.as_slice(),
        [AppError::Store(StoreError::Corrupt { .. })]
    ));
    assert_eq!(fixture.app.current_session(), Some(bad.id.clone()));
    assert!(fixture.app.transcript(&bad.id).is_none());
    assert!(!fixture.app.loading(&bad.id));
    assert!(fixture.app.session_view().unwrap().load_failed);
}

#[test]
fn closing_a_project_hides_it_but_keeps_the_others() {
    let dir = project_dir(&[]);
    let other_dir = project_dir(&[]);
    let mut fixture = fixture();
    let closed = fixture.open(&at(dir.path()));
    let kept = fixture.open(&at(other_dir.path()));
    let closed_session = fixture
        .app
        .new_session(closed.clone(), Scope::Project)
        .unwrap();
    fixture
        .app
        .new_session(kept.clone(), Scope::Project)
        .unwrap();
    select(&mut fixture.app, &fixture.store, closed_session);

    fixture.app.close_project(closed.clone()).unwrap();

    let tree = fixture.app.tree();
    assert_eq!(tree.projects.len(), 1);
    assert_eq!(tree.projects[0].id, kept);
    assert_eq!(tree.projects[0].sessions.len(), 1);
    assert_eq!(fixture.app.current_session(), None);
    let saved: Vec<_> = fixture
        .store
        .load_projects()
        .unwrap()
        .into_iter()
        .map(|project| (project.id, project.closed))
        .collect();
    assert_eq!(saved, [(closed.clone(), true), (kept.clone(), false)]);
    assert_eq!(
        fixture.store.load_sessions(closed.clone()).unwrap().len(),
        1
    );
    assert_eq!(fixture.store.load_sessions(kept).unwrap().len(), 1);
    assert!(matches!(
        fixture.app.close_project(closed.clone()),
        Err(AppError::UnknownProject(id)) if id == closed
    ));
}

#[test]
fn closing_a_project_keeps_its_sessions_and_reopening_restores_them() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.submit_prompt("go").unwrap();
    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    fixture.app.close_project(project.clone()).unwrap();
    fs::create_dir_all(dir.path().join("api/.git")).unwrap();

    let reopened = fixture.open(&at(dir.path().join(".")));

    assert_eq!(reopened, project);
    let tree = fixture.app.tree();
    assert_eq!(tree.projects.len(), 1);
    assert_eq!(tree.projects[0].repositories.len(), 1);
    assert_eq!(titles(&tree.projects[0].sessions), ["untitled"]);
    assert!(!fixture.store.load_projects().unwrap()[0].closed);

    fixture.app.close_project(project.clone()).unwrap();
    let mut restarted = fixture_with(fixture.store.clone());
    assert!(restarted.app.tree().projects.is_empty());

    let reopened = restarted.open(&at(dir.path()));

    assert_eq!(reopened, project);
    let tree = restarted.app.tree();
    assert_eq!(titles(&tree.projects[0].sessions), ["untitled"]);
    select(&mut restarted.app, &restarted.store, session);
    assert_eq!(
        entries(&restarted.app),
        [Entry::user("go"), Entry::TurnEnded(StopReason::EndTurn)]
    );
}

#[test]
fn closing_a_project_cancels_its_running_sessions() {
    let dir = project_dir(&[]);
    let other_dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let other = fixture.open(&at(other_dir.path()));
    let options = [("allow", PermissionKind::AllowOnce)];
    let running = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.submit_prompt("run").unwrap();
    answer_files(&mut fixture);
    let waiting = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.submit_prompt("wait").unwrap();
    answer_files(&mut fixture);
    send(&mut fixture, &waiting, permission(1, &options));
    created_session(&mut fixture, &project, Scope::Project, Vec::new());
    created_session(&mut fixture, &other, Scope::Project, Vec::new());
    fixture.app.submit_prompt("elsewhere").unwrap();
    answer_files(&mut fixture);
    let cancel = |session: &SessionId| Call::Cancel {
        session: session.clone(),
    };
    let before = fixture.backend.calls().len();

    fixture.backend.fail_next_call();
    let unavailable = fixture.app.close_project(project.clone());

    assert!(matches!(
        unavailable,
        Err(AppError::Backend(BackendError::Unavailable(_)))
    ));
    assert_eq!(fixture.app.tree().projects.len(), 2);
    assert_eq!(fixture.backend.calls()[before..], [cancel(&running)]);

    let before = fixture.backend.calls().len();
    fixture
        .backend
        .fail_next_call_with(BackendError::UnknownSession(running.clone()));
    fixture.app.close_project(project).unwrap();

    assert_eq!(
        fixture.backend.calls()[before..],
        [
            cancel(&running),
            Call::RespondPermission {
                session: waiting.clone(),
                permission: PermissionId(1),
                answer: PermissionAnswer::Cancelled,
            },
            cancel(&waiting),
        ]
    );
    assert_eq!(fixture.app.tree().projects.len(), 1);
    send(
        &mut fixture,
        &running,
        AgentUpdate::TurnEnded(StopReason::Cancelled),
    );
    assert_eq!(session_status(&fixture.app, &running), Status::Idle);
}

#[test]
fn closing_a_project_stops_the_background_tasks_of_its_idle_sessions() {
    let (_dir, mut fixture, project, unknown) = ended_with_background(1);
    let finished = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);
    send(&mut fixture, &finished, AgentUpdate::RunningBackground(2));
    send(
        &mut fixture,
        &finished,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    assert_eq!(session_status(&fixture.app, &finished), Status::Idle);
    let before = fixture.backend.calls().len();
    fixture
        .backend
        .fail_next_call_with(BackendError::UnknownSession(unknown.clone()));

    fixture.app.close_project(project).unwrap();

    let cancel = |session: &SessionId| Call::Cancel {
        session: session.clone(),
    };
    assert_eq!(
        fixture.backend.calls()[before..],
        [cancel(&unknown), cancel(&finished)]
    );
    assert!(fixture.app.tree().projects.is_empty());
}

#[test]
fn a_relative_root_is_stored_canonical() {
    let dir = project_dir(&["api"]);
    let canonical = at(partitur_process::canonical(dir.path()).unwrap());
    let mut fixture = fixture();

    let project = fixture.open(&at(dir.path().join("api").join("..")));

    let saved = fixture.store.load_projects().unwrap();
    assert_eq!(saved[0].id, project);
    assert_eq!(saved[0].root, canonical);
    assert_eq!(saved[0].repositories[0].path, canonical.join("api"));
    assert_eq!(fixture.open(&canonical.join(".")), project);
}

#[test]
fn closing_a_project_stops_no_session_that_is_not_in_a_turn() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let stored: Vec<Session> = [Status::Idle, Status::Interrupted, Status::Running]
        .into_iter()
        .enumerate()
        .map(|(index, status)| {
            let mut session = stored_session(&project, &format!("{status:?}"), index as u64);
            session.status = status;
            session
        })
        .collect();
    let mut fixture = fixture_with(store_with(&project, &stored));
    // The one left running was interrupted by the start, so none of them is in a turn.
    assert!(
        stored
            .iter()
            .all(|session| session_status(&fixture.app, &session.id) != Status::Running)
    );
    let before = fixture.backend.calls().len();

    fixture.app.close_project(project.id.clone()).unwrap();

    assert_eq!(fixture.backend.calls().len(), before);
    assert!(fixture.app.tree().projects.is_empty());
}

#[test]
fn closing_a_project_stops_no_finished_or_failed_session_without_background_tasks() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let (project, finished) = finished_session(&mut fixture, &dir);
    let failed = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);
    send(&mut fixture, &failed, AgentUpdate::Failed("broke".into()));
    assert_eq!(session_status(&fixture.app, &finished), Status::Idle);
    assert_eq!(session_status(&fixture.app, &failed), Status::Failed);
    let before = fixture.backend.calls().len();

    fixture.app.close_project(project).unwrap();

    assert_eq!(fixture.backend.calls().len(), before);
    assert!(fixture.app.tree().projects.is_empty());
}

#[test]
fn closing_a_project_keeps_the_current_session_of_another_project() {
    let dir = project_dir(&[]);
    let other_dir = project_dir(&[]);
    let mut fixture = fixture();
    let closed = fixture.open(&at(dir.path()));
    let kept = fixture.open(&at(other_dir.path()));
    fixture
        .app
        .new_session(closed.clone(), Scope::Project)
        .unwrap();
    let kept_session = fixture.app.new_session(kept, Scope::Project).unwrap();

    fixture.app.close_project(closed).unwrap();

    assert_eq!(fixture.app.current_session(), Some(kept_session));
}

#[test]
fn closing_an_unknown_project_fails() {
    let mut fixture = fixture();
    let ghost = ProjectId::new();

    let result = fixture.app.close_project(ghost.clone());

    assert!(matches!(result, Err(AppError::UnknownProject(id)) if id == ghost));
}

#[test]
fn title_from_prompt_takes_the_first_line_and_cuts_at_sixty() {
    let sixty = "a".repeat(60);
    let long = "é".repeat(61);

    assert_eq!(title_from_prompt("Fix the build"), "Fix the build");
    assert_eq!(
        title_from_prompt("\n \t\n  Fix it  \nthen deploy"),
        "Fix it"
    );
    assert_eq!(title_from_prompt(&sixty), sixty);
    assert_eq!(title_from_prompt(&long), format!("{}…", "é".repeat(60)));
    assert_eq!(title_from_prompt(""), "");
    assert_eq!(title_from_prompt(" \n \n"), "");
}

// Prompting, permissions, config and the session and env view-models. These tests go through
// the public surface only: methods, view-models, the fakes and the store.

const RESUMED: &str = "resumed without the agent's memory of earlier turns";

/// Starts a session in `project` and lets the backend create it with `config`.
fn created_session(
    fixture: &mut Fixture,
    project: &ProjectId,
    scope: Scope,
    config: Vec<ConfigOption>,
) -> SessionId {
    let session = fixture.app.new_session(project.clone(), scope).unwrap();
    let (request, _, _) = new_session_request(&fixture.backend);
    fixture
        .app
        .apply_event(BackendEvent::SessionCreated {
            request,
            session: session.clone(),
            backend_session: BackendSessionId::new("b-1"),
            config,
        })
        .unwrap();
    session
}

fn last_call(backend: &RecordingBackend) -> Call {
    backend.calls().last().unwrap().clone()
}

fn prompt_call(session: &SessionId, text: &str) -> Call {
    Call::Prompt {
        session: session.clone(),
        content: vec![PromptContent::Text(text.into())],
    }
}

/// The request id of the last `load_session` call.
pub(super) fn load_request(backend: &RecordingBackend) -> RequestId {
    match last_call(backend) {
        Call::LoadSession { request, .. } => request,
        other => panic!("expected a load, got {other:?}"),
    }
}

fn status(app: &App) -> Status {
    app.session_view().unwrap().status
}

fn entries(app: &App) -> Vec<Entry> {
    app.session_view().unwrap().entries.to_vec()
}

fn choice(id: &str, name: &str) -> ConfigChoice {
    ConfigChoice {
        id: ConfigValueId::new(id),
        name: name.into(),
    }
}

fn option(
    id: &str,
    category: ConfigCategory,
    current: &str,
    choices: &[(&str, &str)],
) -> ConfigOption {
    ConfigOption {
        id: ConfigId::new(id),
        name: id.into(),
        category,
        current: ConfigValueId::new(current),
        choices: choices.iter().map(|(id, name)| choice(id, name)).collect(),
    }
}

/// The options an agent reports while it runs `model`, as claude-agent-acp builds them: the
/// Effort option lists only the efforts the current model supports, on `high`, and is
/// missing for `haiku`, which has none. `sonnet` lacks the `xhigh` that `opus` offers.
pub(super) fn agent_options(model: &str) -> Vec<ConfigOption> {
    let models = [("sonnet", "Sonnet"), ("opus", "Opus"), ("haiku", "Haiku")];
    let efforts: &[(&str, &str)] = match model {
        "opus" => &[("low", "Low"), ("high", "High"), ("xhigh", "Extra high")],
        "haiku" => &[],
        _ => &[("low", "Low"), ("high", "High")],
    };
    let mut options = vec![option("model", ConfigCategory::Model, model, &models)];
    if !efforts.is_empty() {
        options.push(option("effort", ConfigCategory::Effort, "high", efforts));
    }
    options
}

fn permission(id: u64, options: &[(&str, PermissionKind)]) -> AgentUpdate {
    permission_for(id, "Edit main.rs", ToolKind::Edit, None, options)
}

/// A permission request for the call `title` of `kind`, from the tool `name`.
fn permission_for(
    id: u64,
    title: &str,
    kind: ToolKind,
    name: Option<&str>,
    options: &[(&str, PermissionKind)],
) -> AgentUpdate {
    AgentUpdate::PermissionRequested {
        id: PermissionId(id),
        tool_call_id: ToolCallId::new("t-1"),
        title: title.into(),
        kind,
        options: options
            .iter()
            .map(|(id, kind)| PermissionOption {
                id: PermissionOptionId::new(*id),
                name: (*id).into(),
                kind: *kind,
            })
            .collect(),
        name: name.map(str::to_owned),
        locations: Vec::new(),
        partitur_tool: false,
        command: None,
    }
}

/// The option a settled permission entry was answered with, `None` when it was cancelled.
fn answer_of(entry: &Entry) -> Option<PermissionOptionId> {
    match entry {
        Entry::Permission {
            answer: Some(option),
            ..
        } => option.clone(),
        other => panic!("expected a settled permission, got {other:?}"),
    }
}

fn answered_updates(store: &MemoryStore, session: &SessionId) -> Vec<TranscriptRecord> {
    store
        .load_records(store.project_of(session).unwrap(), session.clone())
        .unwrap()
        .into_iter()
        .filter(|update| matches!(update, TranscriptRecord::PermissionAnswered { .. }))
        .collect()
}

#[test]
fn the_first_prompt_injects_instructions_and_keeps_the_title() {
    let dir = project_dir(&["api"]);
    fs::write(dir.path().join("AGENTS.md"), [0xff, 0xfe]).unwrap();
    fs::write(dir.path().join("api/AGENTS.md"), "api rules").unwrap();
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let api = RepositoryId::try_from("api").unwrap();
    let session = created_session(&mut fixture, &project, Scope::Repository(api), Vec::new());
    let discovered = discovered(&at(dir.path()));
    let chain = disk_chain(&discovered, discovered.repositories.first());
    assert_eq!(chain.files.len(), 1);
    let skipped = &chain.skipped[0];
    let notice = format!(
        "instruction file skipped: {}: {}",
        skipped.path.display(),
        skipped.reason
    );

    fixture.app.submit_prompt("Fix the build\nnow").unwrap();
    answer_files(&mut fixture);

    assert_eq!(
        last_call(&fixture.backend),
        prompt_call(&session, &inject(&chain, "Fix the build\nnow"))
    );
    let view = fixture.app.session_view().unwrap();
    assert_eq!(view.breadcrumb.last().unwrap(), "untitled");
    assert_eq!(view.status, Status::Running);
    assert_eq!(
        view.entries,
        [
            Entry::user("Fix the build\nnow"),
            Entry::Notice(notice.clone())
        ]
    );
    assert_eq!(
        fixture
            .store
            .load_records(fixture.store.project_of(&session).unwrap(), session.clone())
            .unwrap(),
        vec![
            TranscriptRecord::UserText("Fix the build\nnow".into()),
            TranscriptRecord::Notice(notice)
        ]
    );
    let saved = saved(&fixture.store, &project, &session);
    assert!(saved.instructions_injected);
    assert_eq!(saved.title, "untitled");
    assert_eq!(saved.status, Status::Running);
}

#[test]
fn the_first_prompt_records_prompt_and_skill_and_leaves_the_title() {
    let dir = project_dir(&["api"]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());

    fixture
        .app
        .submit_prompt("/brainstorming Worktree support")
        .unwrap();
    let finished = fixture.app.session(&session).unwrap().clone();
    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    fixture.app.submit_prompt("and more").unwrap();
    answer_files(&mut fixture);

    let after = saved(&fixture.store, &project, &session);
    assert_eq!(finished.first_prompt, "/brainstorming Worktree support");
    assert_eq!(finished.skill.as_deref(), Some("/brainstorming"));
    assert_eq!(finished.title, "untitled");
    assert_eq!(after.first_prompt, "/brainstorming Worktree support");
    assert_eq!(after.skill.as_deref(), Some("/brainstorming"));
    assert_eq!(after.title, "untitled");
}

/// The history marks the store holds for `session`.
fn stored_marks(fixture: &Fixture, project: &ProjectId, session: &SessionId) -> HistoryMarks {
    saved(&fixture.store, project, session).history.unwrap()
}

#[test]
fn has_history_is_set_by_first_record() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    assert_eq!(
        stored_marks(&fixture, &project, &session),
        HistoryMarks::default()
    );

    send(
        &mut fixture,
        &session,
        AgentUpdate::Notice("heads up".into()),
    );
    let noticed = stored_marks(&fixture, &project, &session);
    assert!(noticed.has_entries);
    assert!(!noticed.has_history);
    assert!(fixture.app.has_entries(&session).unwrap());
    assert!(!fixture.app.has_history(&session).unwrap());

    let saves = fixture.store.session_saves(&project);
    send(&mut fixture, &session, AgentUpdate::AgentText("hi".into()));
    assert!(stored_marks(&fixture, &project, &session).has_history);
    assert!(fixture.app.has_history(&session).unwrap());
    assert_eq!(fixture.store.session_saves(&project), saves + 1);

    // A record that changes no mark saves no session list.
    send(
        &mut fixture,
        &session,
        AgentUpdate::AgentText(" there".into()),
    );
    assert_eq!(fixture.store.session_saves(&project), saves + 1);
}

#[test]
fn has_history_reads_no_records() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let talked = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    send(&mut fixture, &talked, AgentUpdate::AgentText("hi".into()));
    let noted = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    send(&mut fixture, &noted, AgentUpdate::Notice("heads up".into()));
    let quiet = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    let loads = fixture.store.update_loads();

    let restarted = app_on(&fixture.store, &fixture.backend);

    assert!(restarted.has_history(&talked).unwrap());
    assert!(restarted.has_entries(&talked).unwrap());
    assert!(!restarted.has_history(&noted).unwrap());
    assert!(restarted.has_entries(&noted).unwrap());
    assert!(!restarted.has_history(&quiet).unwrap());
    assert!(!restarted.has_entries(&quiet).unwrap());
    assert_eq!(fixture.store.update_loads(), loads);
}

/// Whether the stored `session` was left in a turn, by the rule of `at_load` over a read of its
/// records that mirrors the one [`App::load`] makes from `store`. It is not that read: the
/// wiring is pinned by the two `App::load` tests
/// `a_load_fails_when_a_waiting_session_without_marks_has_unreadable_records` and
/// `a_waiting_session_without_marks_is_left_in_a_turn_by_its_stored_records`.
fn left_in_turn_on(store: &dyn Store, session: &Session) -> Result<bool, StoreError> {
    at_load::left_in_turn(session, || {
        store.load_records(session.project.clone(), session.id.clone())
    })
}

#[test]
fn left_in_turn_follows_open_permission_requests() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    let options = [("allow", PermissionKind::AllowOnce)];
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);
    send(&mut fixture, &session, permission(1, &options));
    assert_eq!(
        stored_marks(&fixture, &project, &session).open_permissions,
        [PermissionId(1)]
    );
    let stored = saved(&fixture.store, &project, &session);
    assert_eq!(stored.status, Status::WaitingForYou);
    let loads = fixture.store.update_loads();

    let restarted = app_on(&fixture.store, &fixture.backend);
    assert_eq!(session_status(&restarted, &session), Status::Interrupted);
    assert_eq!(fixture.store.update_loads(), loads);
    drop(restarted);

    fixture
        .app
        .answer_permission(session.clone(), PermissionId(1), None)
        .unwrap();
    let answered = saved(&fixture.store, &project, &session);
    assert!(!answered.history.as_ref().unwrap().has_open_permission());
    let waiting = Session {
        status: Status::WaitingForYou,
        ..answered
    };
    assert!(!left_in_turn_on(&fixture.store, &waiting).unwrap());
    assert!(left_in_turn_on(&fixture.store, &stored).unwrap());
    assert_eq!(fixture.store.update_loads(), loads);
}

#[test]
fn a_waiting_session_without_marks_is_read_at_start() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let mut waiting = stored_session(&project, "waiting", 1);
    waiting.status = Status::WaitingForYou;
    let store = store_with(&project, std::slice::from_ref(&waiting));
    let asked = TranscriptRecord::from(permission(1, &[("allow", PermissionKind::AllowOnce)]));
    store
        .append_record(waiting.project.clone(), waiting.id.clone(), &asked)
        .unwrap();

    assert!(left_in_turn_on(&store, &waiting).unwrap());
    assert_eq!(store.update_loads(), 1);
    store.set_corrupt_updates(true);
    assert!(matches!(
        left_in_turn_on(&store, &waiting),
        Err(StoreError::Corrupt { .. })
    ));
}

#[test]
fn the_interrupted_notice_is_marked() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let mut running = stored_session(&project, "running", 1);
    running.status = Status::Running;
    running.history = Some(HistoryMarks::default());
    let store = store_with(&project, std::slice::from_ref(&running));

    let fixture = fixture_with(store);

    let marks = stored_marks(&fixture, &project.id, &running.id);
    assert!(marks.has_entries);
    assert!(!marks.has_history);
}

#[test]
fn a_lapsed_permission_is_marked_answered() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let asked = TranscriptRecord::from(permission(1, &[("allow", PermissionKind::AllowOnce)]));
    let mut old = stored_session(&project, "old", 1);
    old.status = Status::Interrupted;
    old.history = Some(HistoryMarks::of([&asked]));
    let store = store_with(&project, std::slice::from_ref(&old));
    store
        .append_record(old.project.clone(), old.id.clone(), &asked)
        .unwrap();
    let mut fixture = fixture_with(store);
    let open = |app: &App| {
        app.session(&old.id)
            .unwrap()
            .history
            .as_ref()
            .unwrap()
            .has_open_permission()
    };
    assert!(open(&fixture.app));

    select(&mut fixture.app, &fixture.store, old.id.clone());

    assert!(!open(&fixture.app));
    assert!(!stored_marks(&fixture, &project.id, &old.id).has_open_permission());
}

#[test]
fn a_loaded_history_heals_marks_it_outgrew() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let mut stale = stored_session(&project, "stale", 1);
    stale.history = Some(HistoryMarks::default());
    let mut right = stored_session(&project, "right", 2);
    right.history = Some(HistoryMarks::default());
    let store = store_with(&project, &[stale.clone(), right.clone()]);
    // Appended with no save of the list after it, as a crash between the two leaves it.
    store
        .append_record(
            project.id.clone(),
            stale.id.clone(),
            &TranscriptRecord::UserText("before".into()),
        )
        .unwrap();
    let mut fixture = fixture_with(store);
    assert!(!fixture.app.has_history(&stale.id).unwrap());
    let saves = fixture.store.session_saves(&project.id);

    select(&mut fixture.app, &fixture.store, right.id.clone());
    assert_eq!(
        fixture.store.session_saves(&project.id),
        saves,
        "nothing to heal"
    );
    select(&mut fixture.app, &fixture.store, stale.id.clone());

    assert!(fixture.app.has_history(&stale.id).unwrap());
    assert!(stored_marks(&fixture, &project.id, &stale.id).has_history);
    assert_eq!(fixture.store.session_saves(&project.id), saves + 1);
}

#[test]
fn a_session_with_history_never_takes_a_later_prompt_as_its_first() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let old = stored_session(&project, "old", 1);
    let store = store_with(&project, std::slice::from_ref(&old));
    store
        .append_record(
            old.project.clone(),
            old.id.clone(),
            &TranscriptRecord::UserText("before".into()),
        )
        .unwrap();
    let mut fixture = fixture_with(store);
    select(&mut fixture.app, &fixture.store, old.id.clone());

    fixture.app.submit_prompt("/brainstorming later").unwrap();
    answer_files(&mut fixture);

    let after = saved(&fixture.store, &project.id, &old.id);
    assert_eq!(after.first_prompt, "");
    assert_eq!(after.skill, None);
}

#[test]
fn an_attachment_only_first_prompt_leaves_the_first_prompt_empty() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());

    fixture
        .app
        .submit_prepared(&session, "", vec![prepared_shot()])
        .unwrap();

    answer_files(&mut fixture);
    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    fixture.app.submit_prompt("/brainstorming later").unwrap();

    let after = saved(&fixture.store, &project, &session);
    assert_eq!(after.first_prompt, "");
    assert_eq!(after.skill, None);
}

#[test]
fn a_notice_before_the_first_prompt_does_not_make_it_a_later_one() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    send(
        &mut fixture,
        &session,
        AgentUpdate::Notice("heads up".into()),
    );

    fixture.app.submit_prompt("/brainstorming first").unwrap();
    answer_files(&mut fixture);

    let after = saved(&fixture.store, &project, &session);
    assert_eq!(after.first_prompt, "/brainstorming first");
    assert_eq!(after.skill.as_deref(), Some("/brainstorming"));
}

#[test]
fn later_prompts_are_sent_without_instructions() {
    let dir = project_dir(&[]);
    fs::write(dir.path().join("AGENTS.md"), "rules").unwrap();
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());

    fixture.app.submit_prompt("one").unwrap();
    answer_files(&mut fixture);
    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    fixture.app.submit_prompt("two").unwrap();
    answer_files(&mut fixture);

    assert_eq!(last_call(&fixture.backend), prompt_call(&session, "two"));
    let view = fixture.app.session_view().unwrap();
    assert_eq!(view.breadcrumb.last().unwrap(), "untitled");
    assert_eq!(
        view.entries,
        [
            Entry::user("one"),
            Entry::TurnEnded(StopReason::EndTurn),
            Entry::user("two")
        ]
    );
}

#[test]
fn a_restored_session_is_loaded_on_its_own_backend() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let mut old = stored_session(&project, "old", 1);
    old.backend = backend_id("b");
    let mut fixture = fixture_on(
        store_with(&project, std::slice::from_ref(&old)),
        backends_a_and_b(),
        backend_id("a"),
    );
    select(&mut fixture.app, &fixture.store, old.id.clone());

    fixture.app.submit_prompt("again").unwrap();
    answer_files(&mut fixture);

    let request = load_request(&fixture.backend);
    assert_eq!(
        last_call(&fixture.backend),
        Call::LoadSession {
            request,
            session: old.id.clone(),
            backend: backend_id("b"),
            backend_session: old.backend_session.clone().unwrap(),
            cwd: project.root.clone(),
            role: ToolRole::Plain,
        }
    );

    // A stored session that no longer loads is replaced on the same backend.
    fixture
        .app
        .apply_event(BackendEvent::RequestFailed {
            request,
            session: old.id.clone(),
            error: SessionFailure::RequestFailed("gone".into()),
        })
        .unwrap();

    let (fresh, _, _) = new_session_request(&fixture.backend);
    assert_eq!(
        last_call(&fixture.backend),
        Call::NewSession {
            request: fresh,
            session: old.id.clone(),
            backend: backend_id("b"),
            cwd: project.root.clone(),
            role: ToolRole::Plain,
        }
    );
}

#[test]
fn a_load_the_backend_cannot_queue_leaves_the_stored_session_unchanged() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let old = stored_session(&project, "old", 1);
    let mut fixture = fixture_with(store_with(&project, std::slice::from_ref(&old)));
    select(&mut fixture.app, &fixture.store, old.id.clone());
    fixture.backend.fail_next_call();

    let result = fixture.app.submit_prompt("again");

    assert!(matches!(
        result,
        Err(AppError::Backend(BackendError::Unavailable(_)))
    ));
    assert!(matches!(
        last_call(&fixture.backend),
        Call::LoadSession { .. }
    ));
    assert_eq!(fixture.app.requests.len(), 0);
    assert!(fixture.app.nothing_queued());
    assert_eq!(status(&fixture.app), Status::Idle);
    assert!(entries(&fixture.app).is_empty());
}

#[test]
fn a_prompt_on_a_stored_session_loads_it_first_and_sends_after_loaded() {
    let dir = project_dir(&[]);
    fs::write(dir.path().join("AGENTS.md"), "rules").unwrap();
    let project = discovered(&at(dir.path()));
    let mut old = stored_session(&project, "old", 1);
    old.instructions_injected = true;
    let mut fixture = fixture_with(store_with(&project, std::slice::from_ref(&old)));
    select(&mut fixture.app, &fixture.store, old.id.clone());

    fixture.app.submit_prompt("again").unwrap();

    let request = load_request(&fixture.backend);
    assert_eq!(
        fixture.backend.calls(),
        [Call::LoadSession {
            request,
            session: old.id.clone(),
            backend: old.backend.clone(),
            backend_session: old.backend_session.clone().unwrap(),
            cwd: project.root.clone(),
            role: ToolRole::Plain,
        }]
    );
    assert_eq!(status(&fixture.app), Status::Running);
    assert_eq!(entries(&fixture.app), [Entry::user("again")]);

    fixture
        .app
        .apply_event(BackendEvent::SessionLoaded {
            request,
            session: old.id.clone(),
            config: Vec::new(),
        })
        .unwrap();
    assert_eq!(last_call(&fixture.backend), prompt_call(&old.id, "again"));

    send(
        &mut fixture,
        &old.id,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    fixture.app.submit_prompt("more").unwrap();
    assert_eq!(fixture.backend.calls().len(), 3);
    assert_eq!(last_call(&fixture.backend), prompt_call(&old.id, "more"));
    assert_eq!(saved(&fixture.store, &project.id, &old.id).title, "old");
}

#[test]
fn a_failed_load_falls_back_to_a_new_session_and_sends_the_queued_prompt() {
    let dir = project_dir(&[]);
    fs::write(dir.path().join("AGENTS.md"), "rules").unwrap();
    let project = discovered(&at(dir.path()));
    let mut old = stored_session(&project, "old", 1);
    old.instructions_injected = true;
    let store = store_with(&project, std::slice::from_ref(&old));
    store
        .append_record(
            old.project.clone(),
            old.id.clone(),
            &TranscriptRecord::UserText("before".into()),
        )
        .unwrap();
    store
        .append_record(
            old.project.clone(),
            old.id.clone(),
            &TranscriptRecord::AgentText("earlier answer".into()),
        )
        .unwrap();
    let mut fixture = fixture_with(store);
    select(&mut fixture.app, &fixture.store, old.id.clone());
    fixture.app.submit_prompt("again").unwrap();
    answer_files(&mut fixture);

    fixture
        .app
        .apply_event(BackendEvent::RequestFailed {
            request: load_request(&fixture.backend),
            session: old.id.clone(),
            error: SessionFailure::RequestFailed("session not found".into()),
        })
        .unwrap();

    let (request, created, cwd) = new_session_request(&fixture.backend);
    assert_eq!(created, old.id);
    assert_eq!(cwd, project.root);
    assert_eq!(fixture.backend.calls().len(), 2);
    assert_eq!(status(&fixture.app), Status::Running);
    assert!(!saved(&fixture.store, &project.id, &old.id).instructions_injected);

    fixture
        .app
        .apply_event(BackendEvent::SessionCreated {
            request,
            session: old.id.clone(),
            backend_session: BackendSessionId::new("fresh"),
            config: Vec::new(),
        })
        .unwrap();
    answer_files(&mut fixture);

    let chain = disk_chain(&project, None);
    assert_eq!(chain.files.len(), 1);
    assert_eq!(
        last_call(&fixture.backend),
        prompt_call(&old.id, &inject(&chain, "again"))
    );
    assert_eq!(
        entries(&fixture.app),
        [
            Entry::user("before"),
            Entry::Agent("earlier answer".into()),
            Entry::user("again"),
            Entry::Notice(RESUMED.into())
        ]
    );
    assert_eq!(
        fixture
            .store
            .load_records(old.project.clone(), old.id.clone())
            .unwrap()
            .last(),
        Some(&TranscriptRecord::Notice(RESUMED.into()))
    );
    let saved = saved(&fixture.store, &project.id, &old.id);
    assert_eq!(saved.backend_session, Some(BackendSessionId::new("fresh")));
    assert!(saved.instructions_injected);
}

#[test]
fn a_failed_create_drops_the_queued_prompt_and_a_retry_creates_again() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = fixture.app.new_session(project, Scope::Project).unwrap();
    let (request, _, _) = new_session_request(&fixture.backend);
    fixture.app.submit_prompt("lost").unwrap();
    answer_files(&mut fixture);
    assert_eq!(fixture.backend.calls().len(), 1);

    fixture
        .app
        .apply_event(BackendEvent::RequestFailed {
            request,
            session: session.clone(),
            error: SessionFailure::RequestFailed("agent did not start".into()),
        })
        .unwrap();
    assert_eq!(status(&fixture.app), Status::Failed);
    fixture.app.submit_prompt("retry").unwrap();
    answer_files(&mut fixture);
    let (retry, _, _) = new_session_request(&fixture.backend);
    assert_eq!(status(&fixture.app), Status::Running);
    fixture
        .app
        .apply_event(BackendEvent::SessionCreated {
            request: retry,
            session: session.clone(),
            backend_session: BackendSessionId::new("b-2"),
            config: Vec::new(),
        })
        .unwrap();
    answer_files(&mut fixture);

    assert_eq!(fixture.backend.calls().len(), 3);
    assert_eq!(last_call(&fixture.backend), prompt_call(&session, "retry"));
}

#[test]
fn an_empty_prompt_is_a_no_op() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());

    fixture.app.submit_prompt("").unwrap();
    fixture.app.submit_prompt(" \n\t").unwrap();

    assert_eq!(fixture.backend.calls().len(), 1);
    let view = fixture.app.session_view().unwrap();
    assert!(view.entries.is_empty());
    assert_eq!(view.status, Status::Idle);
    assert_eq!(view.breadcrumb.last().unwrap(), "untitled");
    assert!(
        fixture
            .store
            .load_records(fixture.store.project_of(&session).unwrap(), session)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn prompting_or_cancelling_without_a_selected_session_fails() {
    let mut fixture = fixture();

    let prompt = fixture.app.submit_prompt("hi");
    let cancel = fixture.app.cancel();

    assert!(matches!(prompt, Err(AppError::NoCurrentSession)));
    assert!(matches!(cancel, Err(AppError::NoCurrentSession)));
    assert!(fixture.backend.calls().is_empty());
}

#[test]
fn a_permission_request_sets_waiting_and_an_answer_sets_running() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    let options = [
        ("allow", PermissionKind::AllowOnce),
        ("reject", PermissionKind::RejectOnce),
    ];
    let allow = PermissionOptionId::new("allow");
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);

    send(&mut fixture, &session, permission(1, &options));
    send(&mut fixture, &session, permission(2, &options));
    assert_eq!(status(&fixture.app), Status::WaitingForYou);
    assert_eq!(
        saved(&fixture.store, &project, &session).status,
        Status::WaitingForYou
    );

    fixture
        .app
        .answer_permission(session.clone(), PermissionId(1), Some(allow.clone()))
        .unwrap();
    assert_eq!(
        last_call(&fixture.backend),
        Call::RespondPermission {
            session: session.clone(),
            permission: PermissionId(1),
            answer: PermissionAnswer::Chosen(allow.clone()),
        }
    );
    assert_eq!(status(&fixture.app), Status::WaitingForYou);

    fixture
        .app
        .answer_permission(session.clone(), PermissionId(2), None)
        .unwrap();
    assert_eq!(
        last_call(&fixture.backend),
        Call::RespondPermission {
            session: session.clone(),
            permission: PermissionId(2),
            answer: PermissionAnswer::Cancelled,
        }
    );
    assert_eq!(status(&fixture.app), Status::Running);
    assert_eq!(
        saved(&fixture.store, &project, &session).status,
        Status::Running
    );
    let entries = entries(&fixture.app);
    assert_eq!(answer_of(&entries[1]), Some(allow.clone()));
    assert_eq!(answer_of(&entries[2]), None);
    assert_eq!(
        answered_updates(&fixture.store, &session),
        [
            TranscriptRecord::PermissionAnswered {
                id: PermissionId(1),
                option: Some(allow)
            },
            TranscriptRecord::PermissionAnswered {
                id: PermissionId(2),
                option: None
            }
        ]
    );
}

#[test]
fn the_session_view_lists_the_repositories_and_the_orchestrator_flag() {
    let dir = project_dir(&["api", "web"]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    created_session(&mut fixture, &project, Scope::Project, Vec::new());

    let view = fixture.app.session_view().unwrap();

    let names: Vec<_> = view.repositories.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["api", "web"]);
    assert!(view.orchestrator);
    assert!(!view.attention);
}

#[test]
fn the_session_view_leaves_out_a_root_repository_and_flags_no_orchestrator() {
    let dir = project_dir(&[]);
    fs::create_dir_all(dir.path().join(".git")).unwrap();
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    created_session(&mut fixture, &project, Scope::Project, Vec::new());

    let view = fixture.app.session_view().unwrap();

    assert!(view.repositories.is_empty());
    assert!(!view.orchestrator);
}

#[test]
fn the_session_view_shows_an_orchestrators_child_defaults() {
    let dir = project_dir(&["api", "web"]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let orchestrator = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    assert_eq!(fixture.app.session_view().unwrap().child_defaults, None);
    let defaults = BranchChoice {
        mode: BranchMode::Worktree,
        branch: "feat/x".into(),
        base: Some("main".into()),
        fetch: false,
        existing: None,
    };
    fixture
        .app
        .sessions
        .update(&orchestrator, |session| {
            session.child_defaults = Some(defaults.clone());
        })
        .unwrap();

    let view = fixture.app.session_view().unwrap();

    assert_eq!(view.child_defaults, Some(defaults));
}

#[test]
fn an_answer_nothing_waits_for_is_ignored() {
    let dir = project_dir(&["api"]);
    let mut fixture = fixture();
    fixture.open(&at(dir.path()));
    let before = fixture.app.tree();

    let answered = fixture.app.apply_git_event(GitEvent::Answered {
        request: GitRequestId(99),
        answers: vec![Ok(GitAnswer::Changes(0))],
    });
    let ran = fixture.app.apply_git_event(GitEvent::Ran {
        request: GitRequestId(100),
        done: 0,
        result: Ok(()),
    });

    assert!(answered.is_ok());
    assert!(ran.is_ok());
    assert_eq!(fixture.app.tree(), before);
}

#[test]
fn settling_feeds_every_waiting_answer_to_the_app() {
    let mut fixture = fixture();
    fixture.git.query(GitRequestId(1), Vec::new()).unwrap();
    fixture.git.run(GitRequestId(2), Vec::new()).unwrap();

    let errors = settle(&mut fixture.app, &fixture.git);

    assert!(errors.is_empty());
    assert_eq!(fixture.git.waiting(), 0);
}

#[test]
fn the_session_view_knows_when_a_child_waits() {
    let dir = project_dir(&["api", "web"]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let parent = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    let api = RepositoryId::try_from("api").unwrap();
    let child = created_session(&mut fixture, &project, Scope::Repository(api), Vec::new());
    fixture
        .app
        .sessions
        .update(&child, |session| {
            session.role = Role::Child {
                parent: parent.clone(),
            };
        })
        .unwrap();
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);
    send(
        &mut fixture,
        &child,
        permission(1, &[("allow", PermissionKind::AllowOnce)]),
    );
    select(&mut fixture.app, &fixture.store, parent);

    let view = fixture.app.session_view().unwrap();

    assert!(view.attention);
    assert_ne!(view.status, Status::WaitingForYou);
    assert!(view.repositories.iter().any(|r| r.name == "web"));
}

#[test]
fn auto_allow_answers_with_allow_once_without_waiting() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.set_auto_allow(session.clone(), true).unwrap();
    assert!(fixture.app.session_view().unwrap().auto_allow);
    assert!(saved(&fixture.store, &project, &session).auto_allow);
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);

    send(
        &mut fixture,
        &session,
        permission(
            1,
            &[
                ("reject", PermissionKind::RejectOnce),
                ("always", PermissionKind::AllowAlways),
                ("once", PermissionKind::AllowOnce),
            ],
        ),
    );
    assert_eq!(
        last_call(&fixture.backend),
        Call::RespondPermission {
            session: session.clone(),
            permission: PermissionId(1),
            answer: PermissionAnswer::Chosen(PermissionOptionId::new("once")),
        }
    );
    assert_eq!(status(&fixture.app), Status::Running);
    assert_eq!(
        answer_of(&entries(&fixture.app)[1]),
        Some(PermissionOptionId::new("once"))
    );

    send(
        &mut fixture,
        &session,
        permission(
            2,
            &[
                ("reject", PermissionKind::RejectAlways),
                ("always", PermissionKind::AllowAlways),
            ],
        ),
    );
    assert_eq!(
        last_call(&fixture.backend),
        Call::RespondPermission {
            session: session.clone(),
            permission: PermissionId(2),
            answer: PermissionAnswer::Chosen(PermissionOptionId::new("always")),
        }
    );
    assert_eq!(answered_updates(&fixture.store, &session).len(), 2);

    let calls = fixture.backend.calls().len();
    send(
        &mut fixture,
        &session,
        permission(3, &[("reject", PermissionKind::RejectOnce)]),
    );
    assert_eq!(fixture.backend.calls().len(), calls);
    assert_eq!(status(&fixture.app), Status::WaitingForYou);

    fixture.app.set_auto_allow(session.clone(), false).unwrap();
    assert!(!fixture.app.session_view().unwrap().auto_allow);
    assert!(matches!(
        fixture.app.set_auto_allow(SessionId::new(), true),
        Err(AppError::UnknownSession(_))
    ));
}

#[test]
fn a_late_permission_answer_is_ignored() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    let options = [("allow", PermissionKind::AllowOnce)];
    let allow = || Some(PermissionOptionId::new("allow"));
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);
    send(&mut fixture, &session, permission(1, &options));
    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::Cancelled),
    );
    fixture.app.submit_prompt("again").unwrap();
    answer_files(&mut fixture);
    send(&mut fixture, &session, permission(2, &options));
    send(
        &mut fixture,
        &session,
        AgentUpdate::Failed("crashed".into()),
    );
    fixture.app.submit_prompt("once more").unwrap();
    answer_files(&mut fixture);
    send(&mut fixture, &session, permission(3, &options));
    fixture
        .app
        .answer_permission(session.clone(), PermissionId(3), allow())
        .unwrap();
    let calls = fixture.backend.calls().len();

    for id in [1, 2, 3] {
        fixture
            .app
            .answer_permission(session.clone(), PermissionId(id), allow())
            .unwrap();
    }
    fixture
        .app
        .answer_permission(SessionId::new(), PermissionId(3), allow())
        .unwrap();

    assert_eq!(fixture.backend.calls().len(), calls);
    assert_eq!(status(&fixture.app), Status::Running);
    let lapsed = |id| TranscriptRecord::PermissionAnswered {
        id: PermissionId(id),
        option: None,
    };
    assert_eq!(
        answered_updates(&fixture.store, &session),
        [
            lapsed(1),
            lapsed(2),
            TranscriptRecord::PermissionAnswered {
                id: PermissionId(3),
                option: allow()
            }
        ]
    );
}

/// A session of an open project, prompted with `go` and its first answer from the files port
/// in.
fn prompted_session(fixture: &mut Fixture, dir: &MachinePath) -> SessionId {
    let project = fixture.open(dir);
    let session = created_session(fixture, &project, Scope::Project, Vec::new());
    fixture.app.submit_prompt("go").unwrap();
    answer_files(fixture);
    session
}

/// The record of the request `id` answered with `option`, `None` for a cancel or a lapse.
fn answered(id: u64, option: Option<&str>) -> TranscriptRecord {
    TranscriptRecord::PermissionAnswered {
        id: PermissionId(id),
        option: option.map(PermissionOptionId::new),
    }
}

const ALLOW_ONCE: [(&str, PermissionKind); 1] = [("allow", PermissionKind::AllowOnce)];

#[test]
fn a_permission_still_waiting_when_the_turn_ends_stays_open() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let session = prompted_session(&mut fixture, &at(dir.path()));
    send(&mut fixture, &session, permission(1, &ALLOW_ONCE));
    let calls = fixture.backend.calls().len();

    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );

    assert_eq!(fixture.backend.calls().len(), calls);
    assert_eq!(status(&fixture.app), Status::WaitingForYou);
    assert!(matches!(
        entries(&fixture.app)[1],
        Entry::Permission { answer: None, .. }
    ));
    assert!(answered_updates(&fixture.store, &session).is_empty());
    assert!(matches!(
        fixture.app.submit_prompt("too early"),
        Err(AppError::TurnInProgress)
    ));

    fixture
        .app
        .answer_permission(
            session.clone(),
            PermissionId(1),
            Some(PermissionOptionId::new("allow")),
        )
        .unwrap();

    assert_eq!(
        fixture.backend.calls()[calls..],
        [Call::RespondPermission {
            session: session.clone(),
            permission: PermissionId(1),
            answer: PermissionAnswer::Chosen(PermissionOptionId::new("allow")),
        }]
    );
    assert_eq!(status(&fixture.app), Status::Idle);
    assert_eq!(
        answered_updates(&fixture.store, &session),
        [answered(1, Some("allow"))]
    );
    fixture.app.submit_prompt("again").unwrap();
}

#[test]
fn a_permission_waiting_at_a_cancelled_turn_end_is_cancelled_with_the_agent() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let session = prompted_session(&mut fixture, &at(dir.path()));
    send(&mut fixture, &session, permission(1, &ALLOW_ONCE));
    send(&mut fixture, &session, permission(2, &ALLOW_ONCE));
    let calls = fixture.backend.calls().len();

    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::Cancelled),
    );

    let cancel = |id| Call::RespondPermission {
        session: session.clone(),
        permission: PermissionId(id),
        answer: PermissionAnswer::Cancelled,
    };
    assert_eq!(fixture.backend.calls()[calls..], [cancel(1), cancel(2)]);
    assert_eq!(status(&fixture.app), Status::Idle);
    assert_eq!(
        answered_updates(&fixture.store, &session),
        [answered(1, None), answered(2, None)]
    );
    fixture.app.submit_prompt("again").unwrap();
}

#[test]
fn a_cancel_the_backend_refuses_at_a_cancelled_turn_end_lapses() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let session = prompted_session(&mut fixture, &at(dir.path()));
    send(&mut fixture, &session, permission(1, &ALLOW_ONCE));
    send(&mut fixture, &session, permission(2, &ALLOW_ONCE));
    fixture.backend.fail_next_call();

    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::Cancelled),
    );

    assert_eq!(status(&fixture.app), Status::Idle);
    assert_eq!(
        answered_updates(&fixture.store, &session),
        [answered(2, None), answered(1, None)]
    );
    assert!(!fixture.app.permissions.any_of(&session));
    fixture.app.submit_prompt("again").unwrap();
}

#[test]
fn a_permission_waiting_when_the_turn_fails_lapses() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let session = prompted_session(&mut fixture, &at(dir.path()));
    send(&mut fixture, &session, permission(3, &ALLOW_ONCE));
    let calls = fixture.backend.calls().len();

    send(
        &mut fixture,
        &session,
        AgentUpdate::Failed("crashed".into()),
    );

    assert_eq!(fixture.backend.calls().len(), calls);
    assert_eq!(status(&fixture.app), Status::Failed);
    assert_eq!(
        answered_updates(&fixture.store, &session),
        [answered(3, None)]
    );
    let reloaded = Transcript::from_updates(
        &fixture
            .store
            .load_records(fixture.store.project_of(&session).unwrap(), session)
            .unwrap(),
    );
    assert!(
        reloaded
            .entries()
            .iter()
            .all(|entry| !matches!(entry, Entry::Permission { answer: None, .. }))
    );
}

#[test]
fn a_permission_after_the_turn_returns_the_session_to_its_status() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let session = prompted_session(&mut fixture, &at(dir.path()));
    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    assert_eq!(status(&fixture.app), Status::Idle);

    send(&mut fixture, &session, permission(1, &ALLOW_ONCE));
    send(&mut fixture, &session, permission(2, &ALLOW_ONCE));
    assert_eq!(status(&fixture.app), Status::WaitingForYou);

    fixture
        .app
        .answer_permission(
            session.clone(),
            PermissionId(1),
            Some(PermissionOptionId::new("allow")),
        )
        .unwrap();
    assert_eq!(status(&fixture.app), Status::WaitingForYou);

    fixture
        .app
        .answer_permission(session.clone(), PermissionId(2), None)
        .unwrap();
    assert_eq!(status(&fixture.app), Status::Idle);
    fixture.app.submit_prompt("again").unwrap();
}

/// A session of a project of its own that never ran a turn, idle, with the plan gate open
/// when `gated`.
fn idle_session_at_gate(fixture: &mut Fixture, dir: &MachinePath, gated: bool) -> SessionId {
    let project = fixture.open(dir);
    let session = created_session(fixture, &project, Scope::Project, Vec::new());
    if gated {
        fixture
            .app
            .record_workflow(
                &session,
                crate::workflow::WorkflowEvent::from(
                    crate::SuperpowersV7Event::RequestPlanApproval {
                        path: "plan.md".into(),
                        tasks: Vec::new(),
                        checkpoints: Vec::new(),
                    },
                ),
            )
            .unwrap();
    }
    assert_eq!(status(&fixture.app), Status::Idle);
    session
}

#[test]
fn a_late_permission_of_an_idle_session_with_a_gate_open_returns_it_to_waiting_for_you() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let session = idle_session_at_gate(&mut fixture, &at(dir.path()), true);

    send(&mut fixture, &session, permission(1, &ALLOW_ONCE));
    assert_eq!(status(&fixture.app), Status::WaitingForYou);
    fixture
        .app
        .answer_permission(
            session.clone(),
            PermissionId(1),
            Some(PermissionOptionId::new("allow")),
        )
        .unwrap();

    // The remembered `Idle` is read again: the open gate still waits for you.
    assert_eq!(status(&fixture.app), Status::WaitingForYou);
}

#[test]
fn a_late_permission_of_an_idle_session_with_nothing_open_returns_it_to_idle() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let session = idle_session_at_gate(&mut fixture, &at(dir.path()), false);

    send(&mut fixture, &session, permission(1, &ALLOW_ONCE));
    assert_eq!(status(&fixture.app), Status::WaitingForYou);
    fixture
        .app
        .answer_permission(
            session.clone(),
            PermissionId(1),
            Some(PermissionOptionId::new("allow")),
        )
        .unwrap();

    assert_eq!(status(&fixture.app), Status::Idle);
}

#[test]
fn a_permission_after_a_failed_turn_returns_the_session_to_failed() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let session = prompted_session(&mut fixture, &at(dir.path()));
    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    send(&mut fixture, &session, permission(1, &ALLOW_ONCE));
    send(
        &mut fixture,
        &session,
        AgentUpdate::Failed("crashed".into()),
    );
    assert_eq!(status(&fixture.app), Status::Failed);

    send(&mut fixture, &session, permission(2, &ALLOW_ONCE));
    fixture
        .app
        .answer_permission(session.clone(), PermissionId(2), None)
        .unwrap();

    assert_eq!(status(&fixture.app), Status::Failed);
}

#[test]
fn a_permission_answered_at_once_after_the_turn_leaves_the_status_alone() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let session = prompted_session(&mut fixture, &at(dir.path()));
    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    fixture.app.set_auto_allow(session.clone(), true).unwrap();

    send(&mut fixture, &session, permission(1, &ALLOW_ONCE));

    assert_eq!(
        answered_updates(&fixture.store, &session),
        [answered(1, Some("allow"))]
    );
    assert_eq!(status(&fixture.app), Status::Idle);
}

#[test]
fn stop_cancels_a_late_permission_and_leaves_the_session_idle() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let session = prompted_session(&mut fixture, &at(dir.path()));
    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    send(&mut fixture, &session, permission(1, &ALLOW_ONCE));

    fixture.app.cancel().unwrap();

    assert_eq!(
        answered_updates(&fixture.store, &session),
        [answered(1, None)]
    );
    assert_eq!(status(&fixture.app), Status::Idle);
}

#[test]
fn a_prompt_while_a_turn_runs_is_refused() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    let options = [("allow", PermissionKind::AllowOnce)];
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);
    let calls = fixture.backend.calls();
    let updates = fixture
        .store
        .load_records(fixture.store.project_of(&session).unwrap(), session.clone())
        .unwrap();
    let before = entries(&fixture.app);

    let running = fixture.app.submit_prompt("more");

    assert!(matches!(running, Err(AppError::TurnInProgress)));
    assert_eq!(fixture.backend.calls(), calls);
    assert_eq!(entries(&fixture.app), before);
    assert_eq!(
        fixture
            .store
            .load_records(fixture.store.project_of(&session).unwrap(), session.clone())
            .unwrap(),
        updates
    );

    send(&mut fixture, &session, permission(1, &options));
    let calls = fixture.backend.calls();
    let updates = fixture
        .store
        .load_records(fixture.store.project_of(&session).unwrap(), session.clone())
        .unwrap();
    let before = entries(&fixture.app);

    let waiting = fixture.app.submit_prompt("more");

    assert!(matches!(waiting, Err(AppError::TurnInProgress)));
    assert_eq!(status(&fixture.app), Status::WaitingForYou);
    assert!(fixture.app.session_view().unwrap().running());
    assert_eq!(fixture.backend.calls(), calls);
    assert_eq!(entries(&fixture.app), before);
    assert_eq!(
        fixture
            .store
            .load_records(fixture.store.project_of(&session).unwrap(), session)
            .unwrap(),
        updates
    );
    assert_eq!(
        AppError::TurnInProgress.to_string(),
        "a turn is still running; stop it or wait for it to end"
    );
}

#[test]
fn turn_ended_sets_idle_and_failed_sets_failed() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);
    assert!(fixture.app.session_view().unwrap().running());

    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    assert_eq!(status(&fixture.app), Status::Idle);
    assert!(!fixture.app.session_view().unwrap().running());
    assert_eq!(
        saved(&fixture.store, &project, &session).status,
        Status::Idle
    );

    fixture.app.submit_prompt("again").unwrap();
    answer_files(&mut fixture);
    send(
        &mut fixture,
        &session,
        AgentUpdate::Failed("crashed".into()),
    );
    assert_eq!(status(&fixture.app), Status::Failed);
    assert_eq!(
        saved(&fixture.store, &project, &session).status,
        Status::Failed
    );
    assert_eq!(
        entries(&fixture.app).last(),
        Some(&Entry::Failed("crashed".into()))
    );
}

#[test]
fn cancel_asks_the_backend_and_the_turn_end_settles_the_status() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);

    fixture.app.cancel().unwrap();
    assert_eq!(
        last_call(&fixture.backend),
        Call::Cancel {
            session: session.clone()
        }
    );
    assert_eq!(status(&fixture.app), Status::Running);

    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::Cancelled),
    );
    assert_eq!(status(&fixture.app), Status::Idle);
}

#[test]
fn cancelling_a_queued_prompt_drops_it() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let old = stored_session(&project, "old", 1);
    let mut fixture = fixture_with(store_with(&project, std::slice::from_ref(&old)));
    select(&mut fixture.app, &fixture.store, old.id.clone());
    fixture.app.submit_prompt("again").unwrap();
    let request = load_request(&fixture.backend);

    fixture.app.cancel().unwrap();
    assert_eq!(status(&fixture.app), Status::Idle);
    assert_eq!(
        saved(&fixture.store, &project.id, &old.id).status,
        Status::Idle
    );
    fixture
        .app
        .apply_event(BackendEvent::SessionLoaded {
            request,
            session: old.id.clone(),
            config: Vec::new(),
        })
        .unwrap();

    assert_eq!(fixture.backend.calls().len(), 1);
}

#[test]
fn set_model_sends_the_model_config_option() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let models = [("fast", "Fast"), ("opus", "Opus")];
    let efforts = [("low", "Low"), ("high", "High")];
    let session = created_session(
        &mut fixture,
        &project,
        Scope::Project,
        vec![
            option("mode", ConfigCategory::Mode, "default", &[]),
            option("model", ConfigCategory::Model, "fast", &models),
        ],
    );

    fixture
        .app
        .set_model(session.clone(), ConfigValueId::new("opus"))
        .unwrap();
    assert_eq!(
        last_call(&fixture.backend),
        Call::SetConfig {
            session: session.clone(),
            option: ConfigId::new("model"),
            value: ConfigValueId::new("opus"),
        }
    );
    assert_eq!(
        saved(&fixture.store, &project, &session).model,
        Some(ConfigValueId::new("opus"))
    );
    assert_eq!(
        fixture
            .app
            .session_view()
            .unwrap()
            .model
            .unwrap()
            .current_name,
        "Opus"
    );

    let calls = fixture.backend.calls().len();
    let no_effort = fixture
        .app
        .set_effort(session.clone(), ConfigValueId::new("high"));
    assert!(matches!(
        no_effort,
        Err(AppError::NoSuchConfig(ConfigCategory::Effort))
    ));
    assert_eq!(fixture.backend.calls().len(), calls);
    assert!(matches!(
        fixture
            .app
            .set_model(SessionId::new(), ConfigValueId::new("opus")),
        Err(AppError::UnknownSession(_))
    ));

    send(
        &mut fixture,
        &session,
        AgentUpdate::ConfigOptions(vec![
            option("effort", ConfigCategory::Effort, "low", &efforts),
            option("model", ConfigCategory::Model, "fast", &models),
        ]),
    );
    let synced = saved(&fixture.store, &project, &session);
    assert_eq!(synced.model, Some(ConfigValueId::new("fast")));
    assert_eq!(synced.effort, Some(ConfigValueId::new("low")));

    fixture
        .app
        .set_effort(session.clone(), ConfigValueId::new("high"))
        .unwrap();
    assert_eq!(
        last_call(&fixture.backend),
        Call::SetConfig {
            session: session.clone(),
            option: ConfigId::new("effort"),
            value: ConfigValueId::new("high"),
        }
    );
    let view = fixture.app.session_view().unwrap();
    assert_eq!(view.effort.unwrap().current, ConfigValueId::new("high"));
    assert_eq!(view.model.unwrap().current, ConfigValueId::new("fast"));
    assert_eq!(
        saved(&fixture.store, &project, &session).effort,
        Some(ConfigValueId::new("high"))
    );
}

#[test]
fn the_session_view_borrows_entries_and_carries_choices() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let parent = stored_session(&project, "parent", 1);
    let mut child = stored_session(&project, "child", 2);
    child.role = Role::Child {
        parent: parent.id.clone(),
    };
    let mut fixture = fixture_with(store_with(&project, &[parent.clone(), child.clone()]));
    assert!(fixture.app.session_view().is_none());
    select(&mut fixture.app, &fixture.store, child.id.clone());
    fixture.app.submit_prompt("hi").unwrap();
    answer_files(&mut fixture);
    let models = [("fast", "Fast"), ("opus", "Opus")];
    let efforts = [("low", "Low"), ("high", "High")];
    fixture
        .app
        .apply_event(BackendEvent::SessionLoaded {
            request: load_request(&fixture.backend),
            session: child.id.clone(),
            config: vec![
                option("model", ConfigCategory::Model, "fast", &models),
                option("effort", ConfigCategory::Effort, "max", &efforts),
            ],
        })
        .unwrap();
    answer_files(&mut fixture);
    send(
        &mut fixture,
        &child.id,
        AgentUpdate::Usage {
            used: 10,
            size: 100,
        },
    );

    let view = fixture.app.session_view().unwrap();

    assert_eq!(view.id, child.id);
    assert_eq!(view.breadcrumb, [project.name.as_str(), "parent", "child"]);
    assert_eq!(view.status, Status::Running);
    assert!(view.running());
    assert!(!view.auto_allow);
    assert_eq!(view.entries, [Entry::user("hi")]);
    assert!(std::ptr::eq(
        view.entries,
        fixture.app.session_view().unwrap().entries
    ));
    assert_eq!(view.revision, 2);
    assert_eq!(view.usage, Some((10, 100)));
    // The tree knows the usage of the session whose transcript is loaded, and of no other.
    let tree = fixture.app.tree();
    let parent_node = &tree.projects[0].sessions[0];
    assert_eq!(parent_node.usage, None);
    assert_eq!(parent_node.children[0].usage, Some((10, 100)));
    assert_eq!(
        view.model,
        Some(ChoiceView {
            current: ConfigValueId::new("fast"),
            current_name: "Fast".into(),
            choices: vec![choice("fast", "Fast"), choice("opus", "Opus")],
        })
    );
    assert_eq!(
        view.effort,
        Some(ChoiceView {
            current: ConfigValueId::new("max"),
            current_name: "max".into(),
            choices: vec![choice("low", "Low"), choice("high", "High")],
        })
    );

    select(&mut fixture.app, &fixture.store, parent.id.clone());
    let view = fixture.app.session_view().unwrap();
    assert_eq!(view.breadcrumb, [project.name.as_str(), "parent"]);
    assert_eq!(view.status, Status::Idle);
    assert!(!view.running());
    assert_eq!(view.model, None);
    assert_eq!(view.effort, None);
    assert_eq!(view.usage, None);
    assert_eq!(view.revision, 0);
}

#[test]
fn the_env_view_lists_injected_and_skipped_instruction_files() {
    let dir = project_dir(&["api"]);
    fs::write(dir.path().join("AGENTS.md"), "global rules").unwrap();
    fs::write(dir.path().join("api/AGENTS.md"), [0xff, 0xfe]).unwrap();
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    assert!(fixture.app.env_view().is_none());
    let models = [("fast", "Fast")];
    created_session(
        &mut fixture,
        &project,
        Scope::Repository(RepositoryId::try_from("api").unwrap()),
        vec![option("model", ConfigCategory::Model, "fast", &models)],
    );
    let discovered = discovered(&at(dir.path()));
    let reason = disk_chain(&discovered, discovered.repositories.first()).skipped[0]
        .reason
        .clone();
    let files = |injected| {
        vec![
            InstructionFileView {
                path: at(dir.path().join("AGENTS.md")),
                scope: InstructionScope::Global,
                injected,
                skipped_reason: None,
            },
            InstructionFileView {
                path: at(dir.path().join("api/AGENTS.md")),
                scope: InstructionScope::Repository,
                injected: false,
                skipped_reason: Some(reason.clone()),
            },
        ]
    };

    assert!(fixture.app.env_view().unwrap().instruction_files.is_empty());
    answer_files(&mut fixture);
    let before = fixture.app.env_view().unwrap();
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);
    let after = fixture.app.env_view().unwrap();

    assert_eq!(before.instruction_files, files(false));
    assert_eq!(after.instruction_files, files(true));
    assert_eq!(before.breadcrumb, [discovered.name.as_str(), "untitled"]);
    assert_eq!(after.breadcrumb, [discovered.name.as_str(), "untitled"]);
    assert_eq!(after.backend, "claude");
    assert_eq!(after.command.as_deref(), Some("claude-agent-acp"));
    assert_eq!(after.cwd, at(dir.path().join("api")));
    assert_eq!(after.model.as_deref(), Some("Fast"));
    assert_eq!(after.effort, None);
}

#[test]
fn an_update_the_store_rejects_still_shows_and_is_reported() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let old = stored_session(&project, "old", 1);
    let mut fixture = fixture_with(store_with(&project, std::slice::from_ref(&old)));
    select(&mut fixture.app, &fixture.store, old.id.clone());
    fixture.app.agents.attached(&old.id);
    fixture.store.save_sessions(project.id, &[]).unwrap();

    fixture
        .app
        .apply_event(BackendEvent::Update {
            session: old.id,
            update: AgentUpdate::AgentText("kept".into()),
        })
        .unwrap();

    let view = fixture.app.session_view().unwrap();
    assert_eq!(view.entries, [Entry::Agent("kept".into())]);
    let errors = apply_store(&mut fixture.app, &fixture.store);
    assert!(
        matches!(
            errors.as_slice(),
            [AppError::Store(StoreError::Corrupt { .. })]
        ),
        "{errors:?}"
    );
}

#[test]
fn closing_a_project_drops_its_waiting_permissions_but_keeps_the_others() {
    let dir = project_dir(&[]);
    let other_dir = project_dir(&[]);
    let mut fixture = fixture();
    let closed = fixture.open(&at(dir.path()));
    let kept = fixture.open(&at(other_dir.path()));
    let options = [("allow", PermissionKind::AllowOnce)];
    let closed_session = created_session(&mut fixture, &closed, Scope::Project, Vec::new());
    send(&mut fixture, &closed_session, permission(1, &options));
    let kept_session = created_session(&mut fixture, &kept, Scope::Project, Vec::new());
    send(&mut fixture, &kept_session, permission(1, &options));

    fixture.app.close_project(closed).unwrap();
    let calls = fixture.backend.calls().len();
    fixture
        .app
        .answer_permission(closed_session, PermissionId(1), None)
        .unwrap();
    assert_eq!(fixture.backend.calls().len(), calls);
    fixture
        .app
        .answer_permission(kept_session.clone(), PermissionId(1), None)
        .unwrap();

    assert_eq!(
        last_call(&fixture.backend),
        Call::RespondPermission {
            session: kept_session,
            permission: PermissionId(1),
            answer: PermissionAnswer::Cancelled,
        }
    );
    assert_eq!(status(&fixture.app), Status::Idle);
}

#[test]
fn cancel_answers_waiting_permissions_before_cancelling_the_turn() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    let options = [("allow", PermissionKind::AllowOnce)];
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);
    send(&mut fixture, &session, permission(2, &options));
    send(&mut fixture, &session, permission(1, &options));
    let before = fixture.backend.calls().len();

    fixture.app.cancel().unwrap();

    let cancelled = |id| Call::RespondPermission {
        session: session.clone(),
        permission: PermissionId(id),
        answer: PermissionAnswer::Cancelled,
    };
    assert_eq!(
        fixture.backend.calls()[before..],
        [
            cancelled(1),
            cancelled(2),
            Call::Cancel {
                session: session.clone()
            }
        ]
    );
    let entries = entries(&fixture.app);
    assert_eq!(answer_of(&entries[1]), None);
    assert_eq!(answer_of(&entries[2]), None);
    assert_eq!(status(&fixture.app), Status::Running);
    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::Cancelled),
    );
    assert_eq!(status(&fixture.app), Status::Idle);
}

#[test]
fn no_second_load_goes_out_while_the_first_is_unanswered() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let old = stored_session(&project, "old", 1);
    let mut fixture = fixture_with(store_with(&project, std::slice::from_ref(&old)));
    select(&mut fixture.app, &fixture.store, old.id.clone());
    let loads = |fixture: &Fixture| {
        fixture
            .backend
            .calls()
            .iter()
            .filter(|call| matches!(call, Call::LoadSession { .. }))
            .count()
    };
    fixture.app.submit_prompt("one").unwrap();
    answer_files(&mut fixture);
    let request = load_request(&fixture.backend);
    assert_eq!(loads(&fixture), 1);
    // The turn is stopped before the agent answered the load, and the user prompts again.
    fixture.app.cancel().unwrap();
    assert_eq!(status(&fixture.app), Status::Idle);

    fixture.app.submit_prompt("two").unwrap();
    answer_files(&mut fixture);

    assert_eq!(loads(&fixture), 1);
    assert!(
        fixture
            .backend
            .calls()
            .iter()
            .all(|call| !matches!(call, Call::NewSession { .. }))
    );
    fixture
        .app
        .apply_event(BackendEvent::SessionLoaded {
            request,
            session: old.id.clone(),
            config: Vec::new(),
        })
        .unwrap();
    answer_files(&mut fixture);
    assert!(fixture.app.agents.is_attached(&old.id));
    assert!(matches!(
        last_call(&fixture.backend),
        Call::Prompt { session, .. } if session == old.id
    ));
}

#[test]
fn a_create_answered_once_is_not_applied_again_by_a_duplicate_answer() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = fixture.app.new_session(project, Scope::Project).unwrap();
    let (request, _, _) = new_session_request(&fixture.backend);
    fixture.app.submit_prompt("go").unwrap();
    fixture
        .app
        .apply_event(BackendEvent::SessionCreated {
            request,
            session: session.clone(),
            backend_session: BackendSessionId::new("first"),
            config: Vec::new(),
        })
        .unwrap();
    answer_files(&mut fixture);
    let calls = fixture.backend.calls();

    for event in [
        BackendEvent::SessionCreated {
            request,
            session: session.clone(),
            backend_session: BackendSessionId::new("second"),
            config: Vec::new(),
        },
        BackendEvent::RequestFailed {
            request,
            session: session.clone(),
            error: SessionFailure::RequestFailed("again".into()),
        },
    ] {
        fixture.app.apply_event(event).unwrap();
    }

    assert_eq!(fixture.backend.calls(), calls);
    assert_eq!(
        fixture.app.session(&session).unwrap().backend_session,
        Some(BackendSessionId::new("first"))
    );
    assert_eq!(status(&fixture.app), Status::Running);
}

#[test]
fn a_load_answered_once_is_not_applied_again_by_a_duplicate_answer() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let old = stored_session(&project, "old", 1);
    let mut fixture = fixture_with(store_with(&project, std::slice::from_ref(&old)));
    select(&mut fixture.app, &fixture.store, old.id.clone());
    fixture.app.submit_prompt("again").unwrap();
    answer_files(&mut fixture);
    let request = load_request(&fixture.backend);
    fixture
        .app
        .apply_event(BackendEvent::SessionLoaded {
            request,
            session: old.id.clone(),
            config: Vec::new(),
        })
        .unwrap();
    answer_files(&mut fixture);
    let calls = fixture.backend.calls();

    for event in [
        BackendEvent::SessionLoaded {
            request,
            session: old.id.clone(),
            config: vec![model_option()],
        },
        BackendEvent::RequestFailed {
            request,
            session: old.id.clone(),
            error: SessionFailure::RequestFailed("again".into()),
        },
    ] {
        fixture.app.apply_event(event).unwrap();
    }

    assert_eq!(fixture.backend.calls(), calls);
    assert_eq!(fixture.app.session_view().unwrap().model, None);
    assert_eq!(status(&fixture.app), Status::Running);
}

#[test]
fn an_answered_load_does_not_block_the_next_load() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let old = stored_session(&project, "old", 1);
    let mut fixture = fixture_with(store_with(&project, std::slice::from_ref(&old)));
    select(&mut fixture.app, &fixture.store, old.id.clone());
    fixture.app.submit_prompt("one").unwrap();
    answer_files(&mut fixture);
    let first = load_request(&fixture.backend);
    fixture
        .app
        .apply_event(BackendEvent::SessionLoaded {
            request: first,
            session: old.id.clone(),
            config: Vec::new(),
        })
        .unwrap();
    answer_files(&mut fixture);
    fixture
        .app
        .apply_event(BackendEvent::SessionClosed {
            session: old.id.clone(),
            error: SessionFailure::AgentExited,
        })
        .unwrap();

    fixture.app.submit_prompt("two").unwrap();
    answer_files(&mut fixture);

    let second = load_request(&fixture.backend);
    assert_ne!(second, first);
    assert!(matches!(
        last_call(&fixture.backend),
        Call::LoadSession { request, .. } if request == second
    ));
}

#[test]
fn a_status_remembered_before_a_cancelled_end_is_forgotten() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let session = prompted_session(&mut fixture, &at(dir.path()));
    send(
        &mut fixture,
        &session,
        AgentUpdate::Failed("crashed".into()),
    );
    assert_eq!(status(&fixture.app), Status::Failed);
    // Two requests outside a turn remember `Failed`; the agent refuses the first cancel.
    send(&mut fixture, &session, permission(1, &ALLOW_ONCE));
    send(&mut fixture, &session, permission(2, &ALLOW_ONCE));
    fixture.backend.fail_next_call();
    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::Cancelled),
    );
    assert_eq!(status(&fixture.app), Status::Idle);

    send(&mut fixture, &session, permission(3, &ALLOW_ONCE));
    fixture
        .app
        .answer_permission(session.clone(), PermissionId(3), None)
        .unwrap();

    assert_eq!(status(&fixture.app), Status::Idle);
}

#[test]
fn a_status_remembered_before_a_backend_switch_is_forgotten() {
    let dir = project_dir(&["api", "web"]);
    let mut fixture = fixture_on(MemoryStore::new(), backends_a_and_b(), backend_id("a"));
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);
    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    assert_eq!(status(&fixture.app), Status::Idle);
    // An orchestrator's read waits for its paths to be resolved: the status stays `Idle`
    // and the session is not in a turn, so it can switch.
    let mut request = permission_for(1, "Read main.rs", ToolKind::Read, None, &ALLOW_ONCE);
    if let AgentUpdate::PermissionRequested { locations, .. } = &mut request {
        locations.push(dir.path().join("api/src/main.rs"));
    }
    send(&mut fixture, &session, request);
    assert_eq!(status(&fixture.app), Status::Idle);

    fixture
        .app
        .switch_backend(session.clone(), backend_id("b"))
        .unwrap();
    assert_eq!(status(&fixture.app), Status::Idle);
    let (created, _, _) = new_session_request(&fixture.backend);
    fixture
        .app
        .apply_event(BackendEvent::SessionCreated {
            request: created,
            session: session.clone(),
            backend_session: BackendSessionId::new("b-new"),
            config: Vec::new(),
        })
        .unwrap();
    answer_files(&mut fixture);
    send(&mut fixture, &session, permission(2, &ALLOW_ONCE));
    fixture
        .app
        .answer_permission(session.clone(), PermissionId(2), None)
        .unwrap();

    assert_eq!(status(&fixture.app), Status::Idle);
}

#[test]
fn updates_for_a_session_this_process_never_opened_are_dropped() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let mut stored = stored_session(&project, "old", 1);
    stored.status = Status::Idle;
    let mut fixture = fixture_with(store_with(&project, std::slice::from_ref(&stored)));
    let session = stored.id.clone();
    let before = fixture.app.session(&session).unwrap().status;
    let saves = fixture.store.session_saves(&project.id);

    for update in [
        permission(1, &ALLOW_ONCE),
        AgentUpdate::TurnStarted,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
        AgentUpdate::TurnEnded(StopReason::Cancelled),
        AgentUpdate::Failed("crashed".into()),
    ] {
        send(&mut fixture, &session, update);
    }
    fixture
        .app
        .answer_permission(session.clone(), PermissionId(1), None)
        .unwrap();

    assert_eq!(fixture.app.session(&session).unwrap().status, before);
    assert!(fixture.backend.calls().is_empty());
    assert_eq!(fixture.store.session_saves(&project.id), saves);
    assert!(
        fixture
            .store
            .load_records(project.id.clone(), session.clone())
            .unwrap()
            .is_empty()
    );
    assert!(!fixture.app.agents.is_attached(&session));
}

#[test]
fn a_restored_model_is_reapplied_after_the_load_when_the_backend_differs() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let mut old = stored_session(&project, "old", 1);
    old.model = Some(ConfigValueId::new("opus"));
    old.effort = Some(ConfigValueId::new("high"));
    let mut fixture = fixture_with(store_with(&project, std::slice::from_ref(&old)));
    select(&mut fixture.app, &fixture.store, old.id.clone());
    fixture.app.submit_prompt("again").unwrap();
    answer_files(&mut fixture);
    let models = [("sonnet", "Sonnet"), ("opus", "Opus")];
    let efforts = [("low", "Low"), ("high", "High")];

    fixture
        .app
        .apply_event(BackendEvent::SessionLoaded {
            request: load_request(&fixture.backend),
            session: old.id.clone(),
            config: vec![
                option("model", ConfigCategory::Model, "sonnet", &models),
                option("effort", ConfigCategory::Effort, "high", &efforts),
            ],
        })
        .unwrap();
    answer_files(&mut fixture);
    send(
        &mut fixture,
        &old.id,
        AgentUpdate::ConfigOptions(vec![
            option("model", ConfigCategory::Model, "opus", &models),
            option("effort", ConfigCategory::Effort, "high", &efforts),
        ]),
    );

    assert_eq!(
        fixture.backend.calls()[1..],
        [
            Call::SetConfig {
                session: old.id.clone(),
                option: ConfigId::new("model"),
                value: ConfigValueId::new("opus"),
            },
            prompt_call(&old.id, "again")
        ]
    );
    let view = fixture.app.session_view().unwrap();
    assert_eq!(view.model.unwrap().current, ConfigValueId::new("opus"));
    assert_eq!(view.effort.unwrap().current, ConfigValueId::new("high"));
}

#[test]
fn a_restored_model_the_backend_does_not_offer_is_left_alone() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let mut old = stored_session(&project, "old", 1);
    old.model = Some(ConfigValueId::new("opus"));
    let mut fixture = fixture_with(store_with(&project, std::slice::from_ref(&old)));
    select(&mut fixture.app, &fixture.store, old.id.clone());
    fixture.app.submit_prompt("again").unwrap();
    answer_files(&mut fixture);

    fixture
        .app
        .apply_event(BackendEvent::SessionLoaded {
            request: load_request(&fixture.backend),
            session: old.id.clone(),
            config: vec![option("effort", ConfigCategory::Effort, "low", &[])],
        })
        .unwrap();
    answer_files(&mut fixture);

    assert_eq!(
        fixture.backend.calls()[1..],
        [prompt_call(&old.id, "again")]
    );
    assert_eq!(
        saved(&fixture.store, &project.id, &old.id).model,
        Some(ConfigValueId::new("opus"))
    );
}

/// A stored session recording `model` and `effort`, prompted with `again` and loaded by an
/// agent that starts on `sonnet`.
fn resumed_on_sonnet(model: &str, effort: &str) -> (TempDir, Fixture, ProjectId, SessionId) {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let mut old = stored_session(&project, "old", 1);
    old.model = Some(ConfigValueId::new(model));
    old.effort = Some(ConfigValueId::new(effort));
    let mut fixture = fixture_with(store_with(&project, std::slice::from_ref(&old)));
    select(&mut fixture.app, &fixture.store, old.id.clone());
    fixture.app.submit_prompt("again").unwrap();
    fixture
        .app
        .apply_event(BackendEvent::SessionLoaded {
            request: load_request(&fixture.backend),
            session: old.id.clone(),
            config: agent_options("sonnet"),
        })
        .unwrap();
    answer_files(&mut fixture);
    (dir, fixture, project.id, old.id)
}

fn set_call(session: &SessionId, option: &str, value: &str) -> Call {
    Call::SetConfig {
        session: session.clone(),
        option: ConfigId::new(option),
        value: ConfigValueId::new(value),
    }
}

#[test]
fn a_resumed_effort_waits_for_the_options_of_the_model_it_switches_to() {
    let (_dir, mut fixture, project, session) = resumed_on_sonnet("opus", "xhigh");

    assert_eq!(
        fixture.backend.calls()[1..],
        [set_call(&session, "model", "opus")]
    );
    let waiting = saved(&fixture.store, &project, &session);
    assert_eq!(waiting.model, Some(ConfigValueId::new("opus")));
    assert_eq!(waiting.effort, Some(ConfigValueId::new("xhigh")));

    send(
        &mut fixture,
        &session,
        AgentUpdate::ConfigOptions(agent_options("opus")),
    );

    assert_eq!(
        fixture.backend.calls()[2..],
        [
            set_call(&session, "effort", "xhigh"),
            prompt_call(&session, "again")
        ]
    );
    let applied = saved(&fixture.store, &project, &session);
    assert_eq!(applied.model, Some(ConfigValueId::new("opus")));
    assert_eq!(applied.effort, Some(ConfigValueId::new("xhigh")));

    let calls = fixture.backend.calls().len();
    send(
        &mut fixture,
        &session,
        AgentUpdate::ConfigOptions(agent_options("opus")),
    );

    assert_eq!(fixture.backend.calls().len(), calls);
    let reported = saved(&fixture.store, &project, &session);
    assert_eq!(reported.model, Some(ConfigValueId::new("opus")));
    assert_eq!(reported.effort, Some(ConfigValueId::new("high")));
}

#[test]
fn a_prompt_sent_while_loading_waits_for_a_model_change_on_its_way() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let mut old = stored_session(&project, "old", 1);
    old.model = Some(ConfigValueId::new("opus"));
    old.effort = Some(ConfigValueId::new("xhigh"));
    let store = MemoryStore::held();
    store.save_projects(std::slice::from_ref(&project)).unwrap();
    store
        .save_sessions(project.id.clone(), std::slice::from_ref(&old))
        .unwrap();
    let mut fixture = fixture_with(store);
    fixture.app.select_session(old.id.clone()).unwrap();
    fixture.app.submit_prompt("again").unwrap();
    answer_files(&mut fixture);
    // The agent answers first and the model change goes out; the history is still on its way.
    fixture
        .app
        .apply_event(BackendEvent::SessionLoaded {
            request: load_request(&fixture.backend),
            session: old.id.clone(),
            config: agent_options("sonnet"),
        })
        .unwrap();
    answer_files(&mut fixture);
    assert!(fixture.app.effort_pending(&old.id));

    fixture.store.release();
    let errors = apply_store(&mut fixture.app, &fixture.store);

    // The history arrived, but the prompt waits for the options of the new model.
    assert!(errors.is_empty(), "{errors:?}");
    assert!(fixture.app.transcript(&old.id).is_some());
    assert_eq!(
        fixture.backend.calls()[1..],
        [set_call(&old.id, "model", "opus")]
    );
    send(
        &mut fixture,
        &old.id,
        AgentUpdate::ConfigOptions(agent_options("opus")),
    );
    assert_eq!(
        fixture.backend.calls()[2..],
        [
            set_call(&old.id, "effort", "xhigh"),
            prompt_call(&old.id, "again")
        ]
    );
}

#[test]
fn deleting_a_session_with_pending_effort_forgets_it() {
    let (_dir, mut fixture, _project, session) = resumed_on_sonnet("opus", "xhigh");
    assert!(fixture.app.effort_pending(&session));

    fixture.app.delete(session.clone(), &[]).unwrap();

    assert!(!fixture.app.holds_anything_for(&session));
}

#[test]
fn a_resumed_effort_the_new_model_does_not_offer_becomes_the_agents_current_one() {
    let (_dir, mut fixture, project, session) = resumed_on_sonnet("opus", "max");

    send(
        &mut fixture,
        &session,
        AgentUpdate::ConfigOptions(agent_options("opus")),
    );

    assert_eq!(
        fixture.backend.calls()[1..],
        [
            set_call(&session, "model", "opus"),
            prompt_call(&session, "again")
        ]
    );
    let resumed = saved(&fixture.store, &project, &session);
    assert_eq!(resumed.effort, Some(ConfigValueId::new("high")));

    let (_dir, mut fixture, project, session) = resumed_on_sonnet("haiku", "xhigh");

    send(
        &mut fixture,
        &session,
        AgentUpdate::ConfigOptions(agent_options("haiku")),
    );

    assert_eq!(
        fixture.backend.calls()[1..],
        [
            set_call(&session, "model", "haiku"),
            prompt_call(&session, "again")
        ]
    );
    let resumed = saved(&fixture.store, &project, &session);
    assert_eq!(resumed.model, Some(ConfigValueId::new("haiku")));
    assert_eq!(resumed.effort, None);
}

#[test]
fn a_resumed_effort_on_the_agents_current_model_is_checked_at_once() {
    let (_dir, fixture, project, session) = resumed_on_sonnet("sonnet", "xhigh");

    assert_eq!(
        fixture.backend.calls()[1..],
        [prompt_call(&session, "again")]
    );
    let resumed = saved(&fixture.store, &project, &session);
    assert_eq!(resumed.effort, Some(ConfigValueId::new("high")));
}

#[test]
fn a_rejected_model_change_releases_the_held_prompts() {
    let (_dir, mut fixture, project, session) = resumed_on_sonnet("opus", "xhigh");

    send(&mut fixture, &session, rejected("model", "opus"));

    assert_eq!(
        fixture.backend.calls()[1..],
        [
            set_call(&session, "model", "opus"),
            prompt_call(&session, "again")
        ]
    );
    let resumed = saved(&fixture.store, &project, &session);
    assert_eq!(resumed.model, Some(ConfigValueId::new("sonnet")));
    assert_eq!(resumed.effort, Some(ConfigValueId::new("high")));
    assert!(
        entries(&fixture.app).contains(&Entry::Notice("could not change model: refused".into()))
    );
    let view = fixture.app.session_view().unwrap();
    assert_eq!(view.model.unwrap().current, ConfigValueId::new("sonnet"));
    assert_eq!(view.effort.unwrap().current, ConfigValueId::new("high"));
}

#[test]
fn a_rejected_effort_change_keeps_the_agents_effort() {
    let (_dir, mut fixture, project, session) = resumed_on_sonnet("sonnet", "low");
    assert_eq!(
        fixture.backend.calls()[1..],
        [
            set_call(&session, "effort", "low"),
            prompt_call(&session, "again")
        ]
    );

    send(&mut fixture, &session, rejected("effort", "low"));

    assert_eq!(fixture.backend.calls().len(), 3);
    let resumed = saved(&fixture.store, &project, &session);
    assert_eq!(resumed.model, Some(ConfigValueId::new("sonnet")));
    assert_eq!(resumed.effort, Some(ConfigValueId::new("high")));
    assert_eq!(
        entries(&fixture.app).last(),
        Some(&Entry::Notice("could not change effort: refused".into()))
    );

    // Partitur never changes the mode: its rejection changes nothing but the transcript.
    send(&mut fixture, &session, rejected("mode", "plan"));

    assert_eq!(fixture.backend.calls().len(), 3);
    assert_eq!(
        saved(&fixture.store, &project, &session).effort,
        Some(ConfigValueId::new("high"))
    );
    assert_eq!(
        entries(&fixture.app).last(),
        Some(&Entry::Notice("could not change mode: refused".into()))
    );
}

/// [`resumed_on_sonnet`] with `opus` and `xhigh`, whose model change is on its way, and
/// with the effort `low` picked meanwhile.
fn switching_with_an_effort_picked() -> (TempDir, Fixture, ProjectId, SessionId) {
    let (dir, mut fixture, project, session) = resumed_on_sonnet("opus", "xhigh");
    fixture
        .app
        .set_effort(session.clone(), ConfigValueId::new("low"))
        .unwrap();
    assert_eq!(
        fixture.backend.calls()[1..],
        [
            set_call(&session, "model", "opus"),
            set_call(&session, "effort", "low")
        ]
    );
    (dir, fixture, project, session)
}

#[test]
fn a_rejected_model_leaves_an_effort_change_on_its_way_alone() {
    let (_dir, mut fixture, project, session) = switching_with_an_effort_picked();

    send(&mut fixture, &session, rejected("model", "opus"));

    assert_eq!(last_call(&fixture.backend), prompt_call(&session, "again"));
    let resumed = saved(&fixture.store, &project, &session);
    assert_eq!(resumed.model, Some(ConfigValueId::new("sonnet")));
    assert_eq!(resumed.effort, Some(ConfigValueId::new("low")));

    send(&mut fixture, &session, rejected("effort", "low"));

    let resumed = saved(&fixture.store, &project, &session);
    assert_eq!(resumed.effort, Some(ConfigValueId::new("high")));
    let view = fixture.app.session_view().unwrap();
    assert_eq!(view.effort.unwrap().current, ConfigValueId::new("high"));
}

#[test]
fn a_rejected_effort_keeps_the_prompts_waiting_for_the_model() {
    let (_dir, mut fixture, project, session) = switching_with_an_effort_picked();

    send(&mut fixture, &session, rejected("effort", "low"));

    assert_eq!(fixture.backend.calls().len(), 3);
    let waiting = saved(&fixture.store, &project, &session);
    assert_eq!(waiting.model, Some(ConfigValueId::new("opus")));
    assert_eq!(waiting.effort, Some(ConfigValueId::new("high")));

    send(&mut fixture, &session, rejected("model", "opus"));

    assert_eq!(last_call(&fixture.backend), prompt_call(&session, "again"));
    let resumed = saved(&fixture.store, &project, &session);
    assert_eq!(resumed.model, Some(ConfigValueId::new("sonnet")));
    assert_eq!(resumed.effort, Some(ConfigValueId::new("high")));
    let view = fixture.app.session_view().unwrap();
    assert_eq!(view.model.unwrap().current, ConfigValueId::new("sonnet"));
}

#[test]
fn a_session_deleted_meanwhile_leaves_the_changes_of_another_on_their_way() {
    let (_dir, mut fixture, project, session) = resumed_on_sonnet("opus", "xhigh");
    let other = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.delete(other, &[]).unwrap();

    send(&mut fixture, &session, rejected("model", "opus"));

    let resumed = saved(&fixture.store, &project, &session);
    assert_eq!(resumed.model, Some(ConfigValueId::new("sonnet")));
}

#[test]
fn a_rejected_change_falls_back_to_the_value_the_agent_reported_last() {
    let (_dir, mut fixture, project, session) = resumed_on_sonnet("sonnet", "high");
    fixture
        .app
        .set_model(session.clone(), ConfigValueId::new("opus"))
        .unwrap();
    send(
        &mut fixture,
        &session,
        AgentUpdate::ConfigOptions(agent_options("opus")),
    );

    fixture
        .app
        .set_model(session.clone(), ConfigValueId::new("haiku"))
        .unwrap();
    fixture
        .app
        .set_model(session.clone(), ConfigValueId::new("sonnet"))
        .unwrap();
    // The rejection of an earlier pick leaves the latest one on its way.
    send(&mut fixture, &session, rejected("model", "haiku"));

    let changed = saved(&fixture.store, &project, &session);
    assert_eq!(changed.model, Some(ConfigValueId::new("sonnet")));

    send(&mut fixture, &session, rejected("model", "sonnet"));

    let changed = saved(&fixture.store, &project, &session);
    assert_eq!(changed.model, Some(ConfigValueId::new("opus")));
}

#[test]
fn a_rejection_of_a_change_nobody_made_leaves_the_record_alone() {
    let (_dir, mut fixture, project, session) = resumed_on_sonnet("sonnet", "high");
    fixture
        .app
        .change_session(session.clone(), |recorded| {
            recorded.model = Some(ConfigValueId::new("opus"));
            recorded.effort = Some(ConfigValueId::new("low"));
        })
        .unwrap();

    send(&mut fixture, &session, rejected("model", "haiku"));
    send(&mut fixture, &session, rejected("effort", "low"));

    let kept = saved(&fixture.store, &project, &session);
    assert_eq!(kept.model, Some(ConfigValueId::new("opus")));
    assert_eq!(kept.effort, Some(ConfigValueId::new("low")));
}

#[test]
fn the_first_option_of_a_category_gives_the_recorded_value() {
    let (_dir, mut fixture, project, session) = resumed_on_sonnet("sonnet", "high");

    send(
        &mut fixture,
        &session,
        AgentUpdate::ConfigOptions(vec![
            option(
                "model",
                ConfigCategory::Model,
                "opus",
                &[("sonnet", "Sonnet"), ("opus", "Opus")],
            ),
            option(
                "fallback",
                ConfigCategory::Model,
                "sonnet",
                &[("sonnet", "Sonnet"), ("opus", "Opus")],
            ),
            option(
                "effort",
                ConfigCategory::Effort,
                "low",
                &[("low", "Low"), ("high", "High")],
            ),
            option(
                "more",
                ConfigCategory::Effort,
                "high",
                &[("low", "Low"), ("high", "High")],
            ),
        ]),
    );

    let recorded = saved(&fixture.store, &project, &session);
    assert_eq!(recorded.model, Some(ConfigValueId::new("opus")));
    assert_eq!(recorded.effort, Some(ConfigValueId::new("low")));
}

#[test]
fn a_recorded_value_the_agent_does_not_list_is_replaced_by_its_current_one() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let mut old = stored_session(&project, "old", 1);
    old.model = Some(ConfigValueId::new("opus"));
    let mut fixture = fixture_with(store_with(&project, std::slice::from_ref(&old)));
    select(&mut fixture.app, &fixture.store, old.id.clone());
    fixture.app.submit_prompt("again").unwrap();
    answer_files(&mut fixture);

    fixture
        .app
        .apply_event(BackendEvent::SessionLoaded {
            request: load_request(&fixture.backend),
            session: old.id.clone(),
            config: vec![option(
                "model",
                ConfigCategory::Model,
                "sonnet",
                &[("sonnet", "Sonnet")],
            )],
        })
        .unwrap();
    answer_files(&mut fixture);

    assert_eq!(
        fixture.backend.calls()[1..],
        [prompt_call(&old.id, "again")]
    );
    assert_eq!(
        saved(&fixture.store, &project.id, &old.id).model,
        Some(ConfigValueId::new("sonnet"))
    );
}

#[test]
fn enabling_auto_allow_answers_requests_already_waiting() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);
    send(
        &mut fixture,
        &session,
        permission(
            1,
            &[
                ("reject", PermissionKind::RejectOnce),
                ("once", PermissionKind::AllowOnce),
            ],
        ),
    );
    let before = fixture.backend.calls().len();
    fixture.app.set_auto_allow(session.clone(), false).unwrap();
    assert_eq!(fixture.backend.calls().len(), before);
    assert_eq!(status(&fixture.app), Status::WaitingForYou);

    fixture.app.set_auto_allow(session.clone(), true).unwrap();
    assert_eq!(
        last_call(&fixture.backend),
        Call::RespondPermission {
            session: session.clone(),
            permission: PermissionId(1),
            answer: PermissionAnswer::Chosen(PermissionOptionId::new("once")),
        }
    );
    assert_eq!(status(&fixture.app), Status::Running);
    assert_eq!(
        saved(&fixture.store, &project, &session).status,
        Status::Running
    );

    fixture.app.set_auto_allow(session.clone(), false).unwrap();
    send(
        &mut fixture,
        &session,
        permission(2, &[("reject", PermissionKind::RejectOnce)]),
    );
    send(
        &mut fixture,
        &session,
        permission(3, &[("always", PermissionKind::AllowAlways)]),
    );
    let before = fixture.backend.calls().len();
    fixture.app.set_auto_allow(session.clone(), true).unwrap();

    assert_eq!(
        fixture.backend.calls()[before..],
        [Call::RespondPermission {
            session: session.clone(),
            permission: PermissionId(3),
            answer: PermissionAnswer::Chosen(PermissionOptionId::new("always")),
        }]
    );
    assert_eq!(status(&fixture.app), Status::WaitingForYou);
    assert_eq!(answered_updates(&fixture.store, &session).len(), 2);
}

#[test]
fn session_created_saves_the_backend_id_even_when_sending_the_queued_prompt_fails() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = fixture
        .app
        .new_session(project.clone(), Scope::Project)
        .unwrap();
    let (request, _, _) = new_session_request(&fixture.backend);
    fixture.app.submit_prompt("go").unwrap();
    fixture
        .app
        .apply_event(BackendEvent::SessionCreated {
            request,
            session: session.clone(),
            backend_session: BackendSessionId::new("b-1"),
            config: Vec::new(),
        })
        .unwrap();
    fixture.backend.fail_next_call();

    let errors = crate::testing::apply_files(&mut fixture.app, &fixture.files);

    assert!(matches!(errors[..], [AppError::Backend(_)]), "{errors:?}");
    assert_eq!(
        saved(&fixture.store, &project, &session).backend_session,
        Some(BackendSessionId::new("b-1"))
    );
}

#[test]
fn a_closed_connection_fails_the_turn_and_the_next_prompt_reloads_the_session() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    let (_, _, cwd) = new_session_request(&fixture.backend);
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);
    send(
        &mut fixture,
        &session,
        permission(1, &[("allow", PermissionKind::AllowOnce)]),
    );
    assert_eq!(status(&fixture.app), Status::WaitingForYou);
    let before = fixture.backend.calls().len();

    fixture
        .app
        .apply_event(BackendEvent::SessionClosed {
            session: session.clone(),
            error: SessionFailure::AgentExited,
        })
        .unwrap();

    // The backend session is gone, so the permission is settled locally only.
    assert_eq!(fixture.backend.calls().len(), before);
    assert_eq!(status(&fixture.app), Status::Failed);
    assert_eq!(
        saved(&fixture.store, &project, &session).status,
        Status::Failed
    );
    let updates = fixture
        .store
        .load_records(fixture.store.project_of(&session).unwrap(), session.clone())
        .unwrap();
    assert_eq!(
        updates[updates.len() - 2..],
        [
            TranscriptRecord::PermissionAnswered {
                id: PermissionId(1),
                option: None
            },
            TranscriptRecord::Notice("connection to the agent closed: the agent exited".into()),
        ]
    );
    assert_eq!(answer_of(&entries(&fixture.app)[1]), None);
    // The waiting request is forgotten: a late answer goes nowhere.
    fixture
        .app
        .answer_permission(session.clone(), PermissionId(1), None)
        .unwrap();
    assert_eq!(fixture.backend.calls().len(), before);

    fixture.app.submit_prompt("again").unwrap();
    answer_files(&mut fixture);
    let request = load_request(&fixture.backend);
    assert_eq!(
        last_call(&fixture.backend),
        Call::LoadSession {
            request,
            session: session.clone(),
            backend: backend_id("claude"),
            backend_session: BackendSessionId::new("b-1"),
            cwd,
            role: ToolRole::Plain,
        }
    );
    fixture
        .app
        .apply_event(BackendEvent::SessionLoaded {
            request,
            session: session.clone(),
            config: Vec::new(),
        })
        .unwrap();
    assert_eq!(last_call(&fixture.backend), prompt_call(&session, "again"));
    assert_eq!(status(&fixture.app), Status::Running);
}

#[test]
fn a_closed_connection_leaves_a_finished_session_alone_but_reloads_it() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);
    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );

    fixture
        .app
        .apply_event(BackendEvent::SessionClosed {
            session: session.clone(),
            error: SessionFailure::AgentExited,
        })
        .unwrap();

    assert_eq!(status(&fixture.app), Status::Idle);
    assert_eq!(
        entries(&fixture.app).last(),
        Some(&Entry::Notice(
            "connection to the agent closed: the agent exited".into()
        ))
    );
    fixture.app.submit_prompt("next").unwrap();
    answer_files(&mut fixture);
    assert!(matches!(
        last_call(&fixture.backend),
        Call::LoadSession { .. }
    ));
}

const SWITCHED_TO_B: &str = "switched to b; the new agent has no memory of earlier turns";

/// A fixture on backends `a` and `b`, defaulting to `a`, holding `sessions` of `project`.
fn fixture_a_and_b(project: &Project, sessions: &[Session]) -> Fixture {
    fixture_on(
        store_with(project, sessions),
        backends_a_and_b(),
        backend_id("a"),
    )
}

#[test]
fn switching_a_session_without_entries_creates_on_the_new_backend_without_a_notice() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let mut old = stored_session(&project, "old", 1);
    old.backend = backend_id("a");
    old.backend_session = None;
    old.history = Some(crate::HistoryMarks::default());
    let mut fixture = fixture_a_and_b(&project, std::slice::from_ref(&old));
    select(&mut fixture.app, &fixture.store, old.id.clone());

    fixture
        .app
        .switch_backend(old.id.clone(), backend_id("b"))
        .unwrap();

    let stamped = saved(&fixture.store, &project.id, &old.id).last_activity;
    let expected = Session {
        backend: backend_id("b"),
        last_activity: stamped,
        ..old.clone()
    };
    assert!(stamped > 0);
    assert_eq!(saved(&fixture.store, &project.id, &old.id), expected);
    assert_eq!(fixture.app.sessions.all(), [expected]);
    assert!(entries(&fixture.app).is_empty());
    assert!(
        fixture
            .store
            .load_records(old.project.clone(), old.id.clone())
            .unwrap()
            .is_empty()
    );
    let (request, _, _) = new_session_request(&fixture.backend);
    assert_eq!(
        fixture.backend.calls(),
        [Call::NewSession {
            request,
            session: old.id.clone(),
            backend: backend_id("b"),
            cwd: project.root.clone(),
            role: ToolRole::Plain,
        }]
    );
    // A create on its way is not a running turn.
    assert_eq!(status(&fixture.app), Status::Idle);
    assert!(!fixture.app.session_view().unwrap().running());
}

#[test]
fn switching_a_session_with_entries_notices_that_the_new_agent_forgets_them() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let mut old = stored_session(&project, "old", 1);
    old.backend = backend_id("a");
    let store = store_with(&project, std::slice::from_ref(&old));
    store
        .append_record(
            old.project.clone(),
            old.id.clone(),
            &TranscriptRecord::UserText("hi".into()),
        )
        .unwrap();
    let mut fixture = fixture_on(store, backends_a_and_b(), backend_id("a"));

    // Not selected, so its transcript is read from the store to see that it has entries.
    fixture
        .app
        .switch_backend(old.id.clone(), backend_id("b"))
        .unwrap();

    assert_eq!(
        fixture
            .store
            .load_records(old.project.clone(), old.id.clone())
            .unwrap(),
        [
            TranscriptRecord::UserText("hi".into()),
            TranscriptRecord::Notice(SWITCHED_TO_B.into())
        ]
    );
    select(&mut fixture.app, &fixture.store, old.id.clone());
    assert_eq!(
        entries(&fixture.app),
        [Entry::user("hi"), Entry::Notice(SWITCHED_TO_B.into())]
    );
    // The stored backend session belongs to the old backend: a create, not a load.
    assert_eq!(
        saved(&fixture.store, &project.id, &old.id).backend_session,
        None
    );
    assert!(matches!(
        last_call(&fixture.backend),
        Call::NewSession { backend, .. } if backend == backend_id("b")
    ));
}

#[test]
fn a_switch_whose_new_agent_cannot_be_asked_for_leaves_the_session_idle_on_the_new_backend() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let mut old = stored_session(&project, "old", 1);
    old.backend = backend_id("a");
    let store = store_with(&project, std::slice::from_ref(&old));
    let mut fixture = fixture_on(store, backends_a_and_b(), backend_id("a"));
    fixture
        .app
        .change_session(old.id.clone(), |changed| changed.status = Status::Idle)
        .unwrap();
    fixture.backend.fail_next_call();

    let result = fixture.app.switch_backend(old.id.clone(), backend_id("b"));

    assert!(matches!(result, Err(AppError::Backend(_))));
    let switched = fixture.app.session(&old.id).unwrap();
    assert_eq!(switched.backend, backend_id("b"));
    assert_eq!(switched.status, Status::Idle);
    assert_eq!(
        saved(&fixture.store, &project.id, &old.id).status,
        Status::Idle
    );
}

#[test]
fn a_switch_whose_history_could_not_be_read_at_start_changes_nothing() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let mut old = stored_session(&project, "old", 1);
    old.backend = backend_id("a");
    let store = store_with(&project, std::slice::from_ref(&old));
    store.set_corrupt_updates(true);
    let mut fixture = fixture_on(store, backends_a_and_b(), backend_id("a"));
    assert_eq!(
        fixture.app.sessions.all(),
        [old.clone()],
        "no marks without a history"
    );

    let switched = fixture.app.switch_backend(old.id.clone(), backend_id("b"));

    assert!(matches!(switched, Err(AppError::Store(_))));
    assert_eq!(saved(&fixture.store, &project.id, &old.id), old);
    assert_eq!(fixture.app.sessions.all(), [old]);
    assert!(fixture.backend.calls().is_empty());
}

#[test]
fn a_switch_whose_create_cannot_be_queued_is_kept_and_the_next_prompt_creates_again() {
    let dir = project_dir(&[]);
    let mut fixture = fixture_on(MemoryStore::new(), backends_a_and_b(), backend_id("a"));
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.backend.fail_next_call();

    let switched = fixture.app.switch_backend(session.clone(), backend_id("b"));

    assert!(matches!(
        switched,
        Err(AppError::Backend(BackendError::Unavailable(_)))
    ));
    let stored = saved(&fixture.store, &project, &session);
    assert_eq!(stored.backend, backend_id("b"));
    assert_eq!(stored.backend_session, None);
    assert_eq!(stored.status, Status::Idle);
    assert_eq!(fixture.app.requests.len(), 0);

    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);
    assert!(matches!(
        last_call(&fixture.backend),
        Call::NewSession { backend, .. } if backend == backend_id("b")
    ));
    assert_eq!(status(&fixture.app), Status::Running);
}

#[test]
fn switching_to_an_unconfigured_backend_or_an_unknown_session_is_refused() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let mut old = stored_session(&project, "old", 1);
    old.history = Some(crate::HistoryMarks::default());
    let mut fixture = fixture_a_and_b(&project, std::slice::from_ref(&old));
    let ghost = SessionId::new();

    let unconfigured = fixture.app.switch_backend(old.id.clone(), backend_id("c"));
    let unknown = fixture.app.switch_backend(ghost.clone(), backend_id("b"));

    assert!(matches!(unconfigured, Err(AppError::UnknownBackend(id)) if id == backend_id("c")));
    assert!(matches!(unknown, Err(AppError::UnknownSession(id)) if id == ghost));
    assert_eq!(saved(&fixture.store, &project.id, &old.id), old);
    assert!(
        fixture
            .store
            .load_records(old.project.clone(), old.id)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn switching_is_refused_while_running_or_waiting() {
    let dir = project_dir(&[]);
    let mut fixture = fixture_on(MemoryStore::new(), backends_a_and_b(), backend_id("a"));
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);

    let running = fixture.app.switch_backend(session.clone(), backend_id("b"));
    send(
        &mut fixture,
        &session,
        permission(1, &[("allow", PermissionKind::AllowOnce)]),
    );
    let waiting = fixture.app.switch_backend(session.clone(), backend_id("b"));

    assert!(matches!(running, Err(AppError::TurnInProgress)));
    assert!(matches!(waiting, Err(AppError::TurnInProgress)));
    let stored = saved(&fixture.store, &project, &session);
    assert_eq!(stored.backend, backend_id("a"));
    assert_eq!(stored.backend_session, Some(BackendSessionId::new("b-1")));
    assert_eq!(stored.status, Status::WaitingForYou);
    assert!(
        !entries(&fixture.app)
            .iter()
            .any(|entry| matches!(entry, Entry::Notice(_)))
    );
}

#[test]
fn switching_to_the_same_backend_is_a_no_op() {
    let dir = project_dir(&[]);
    let mut fixture = fixture_on(MemoryStore::new(), backends_a_and_b(), backend_id("a"));
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    let before = saved(&fixture.store, &project, &session);

    fixture
        .app
        .switch_backend(session.clone(), backend_id("a"))
        .unwrap();

    assert_eq!(saved(&fixture.store, &project, &session), before);
    assert!(
        fixture
            .store
            .load_records(fixture.store.project_of(&session).unwrap(), session.clone())
            .unwrap()
            .is_empty()
    );
    // Still attached: the next prompt goes straight to the backend session.
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);
    assert!(matches!(last_call(&fixture.backend), Call::Prompt { .. }));
}

#[test]
fn switching_an_attached_session_detaches_and_creates_on_the_new_backend_at_once() {
    let dir = project_dir(&[]);
    fs::write(dir.path().join("AGENTS.md"), "rules").unwrap();
    let mut fixture = fixture_on(MemoryStore::new(), backends_a_and_b(), backend_id("a"));
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    let (_, _, cwd) = new_session_request(&fixture.backend);
    fixture.app.submit_prompt("one").unwrap();
    answer_files(&mut fixture);
    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );

    fixture
        .app
        .switch_backend(session.clone(), backend_id("b"))
        .unwrap();

    let stored = saved(&fixture.store, &project, &session);
    assert_eq!(stored.backend, backend_id("b"));
    assert_eq!(stored.backend_session, None);
    assert!(!stored.instructions_injected);
    assert_eq!(stored.status, Status::Idle);
    assert_eq!(status(&fixture.app), Status::Idle);
    assert_eq!(
        entries(&fixture.app).last(),
        Some(&Entry::Notice(SWITCHED_TO_B.into()))
    );
    let (request, _, _) = new_session_request(&fixture.backend);
    assert_eq!(
        last_call(&fixture.backend),
        Call::NewSession {
            request,
            session: session.clone(),
            backend: backend_id("b"),
            cwd,
            role: ToolRole::Plain,
        }
    );

    fixture
        .app
        .apply_event(BackendEvent::SessionCreated {
            request,
            session: session.clone(),
            backend_session: BackendSessionId::new("b-2"),
            config: Vec::new(),
        })
        .unwrap();
    assert_eq!(status(&fixture.app), Status::Idle);
    assert_eq!(
        saved(&fixture.store, &project, &session).backend_session,
        Some(BackendSessionId::new("b-2"))
    );

    // The new agent is attached, so the prompt goes straight to it, with the instructions.
    fixture.app.submit_prompt("two").unwrap();
    answer_files(&mut fixture);
    let discovered = discovered(&at(dir.path()));
    let chain = disk_chain(&discovered, None);
    assert_eq!(
        last_call(&fixture.backend),
        prompt_call(&session, &inject(&chain, "two"))
    );
}

#[test]
fn a_late_creation_from_the_old_backend_delivers_no_prompt_after_a_switch() {
    let dir = project_dir(&[]);
    let mut fixture = fixture_on(MemoryStore::new(), backends_a_and_b(), backend_id("a"));
    let project = fixture.open(&at(dir.path()));
    let session = fixture
        .app
        .new_session(project.clone(), Scope::Project)
        .unwrap();
    let (old_request, _, _) = new_session_request(&fixture.backend);

    fixture
        .app
        .switch_backend(session.clone(), backend_id("b"))
        .unwrap();
    let (request, _, _) = new_session_request(&fixture.backend);
    assert_ne!(request, old_request);
    // The prompt waits for the new backend's create, which is already on its way.
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);
    let calls = fixture.backend.calls().len();
    assert!(matches!(
        last_call(&fixture.backend),
        Call::NewSession { backend, .. } if backend == backend_id("b")
    ));

    // The old backend's answer comes too late: it neither attaches nor takes the prompt.
    fixture
        .app
        .apply_event(BackendEvent::SessionCreated {
            request: old_request,
            session: session.clone(),
            backend_session: BackendSessionId::new("old"),
            config: Vec::new(),
        })
        .unwrap();
    answer_files(&mut fixture);

    assert_eq!(fixture.backend.calls().len(), calls);
    assert!(!fixture.app.agents.is_attached(&session));
    assert_eq!(
        saved(&fixture.store, &project, &session).backend_session,
        None
    );
    fixture
        .app
        .apply_event(BackendEvent::SessionCreated {
            request,
            session: session.clone(),
            backend_session: BackendSessionId::new("new"),
            config: Vec::new(),
        })
        .unwrap();
    answer_files(&mut fixture);
    assert_eq!(fixture.backend.calls().len(), calls + 1);
    assert!(matches!(last_call(&fixture.backend), Call::Prompt { .. }));
    assert_eq!(
        saved(&fixture.store, &project, &session).backend_session,
        Some(BackendSessionId::new("new"))
    );
}

#[test]
fn switching_closes_waiting_permissions() {
    let dir = project_dir(&[]);
    let mut fixture = fixture_on(MemoryStore::new(), backends_a_and_b(), backend_id("a"));
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    send(
        &mut fixture,
        &session,
        permission(1, &[("allow", PermissionKind::AllowOnce)]),
    );
    // Every event that ends a turn settles its permission requests; force a finished
    // session that still has one, so switching is shown to close it all the same.
    let first = fixture.app.sessions.all()[0].id.clone();
    fixture
        .app
        .sessions
        .update(&first, |failed| failed.status = Status::Failed)
        .unwrap();

    fixture
        .app
        .switch_backend(session.clone(), backend_id("b"))
        .unwrap();

    let updates = fixture
        .store
        .load_records(fixture.store.project_of(&session).unwrap(), session.clone())
        .unwrap();
    assert_eq!(
        updates[updates.len() - 2..],
        [
            TranscriptRecord::PermissionAnswered {
                id: PermissionId(1),
                option: None
            },
            TranscriptRecord::Notice(SWITCHED_TO_B.into()),
        ]
    );
    assert_eq!(answer_of(&entries(&fixture.app)[0]), None);
    assert_eq!(status(&fixture.app), Status::Idle);
    // The agent is gone, so the backend is not told; a late answer goes nowhere. The only
    // calls are the two creates, on `a` and then on `b`.
    fixture
        .app
        .answer_permission(session.clone(), PermissionId(1), None)
        .unwrap();
    assert_eq!(fixture.backend.calls().len(), 2);
    assert!(matches!(
        last_call(&fixture.backend),
        Call::NewSession { backend, .. } if backend == backend_id("b")
    ));
}

#[test]
fn prompting_a_session_on_a_removed_backend_is_an_error() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let mut old = stored_session(&project, "old", 1);
    old.backend = backend_id("gone");
    let mut fixture = fixture_a_and_b(&project, std::slice::from_ref(&old));
    select(&mut fixture.app, &fixture.store, old.id.clone());

    let prompt = fixture.app.submit_prompt("hi");
    let blank = fixture.app.submit_prompt("");

    assert!(matches!(prompt, Err(AppError::UnknownBackend(id)) if id == backend_id("gone")));
    assert!(matches!(blank, Err(AppError::UnknownBackend(id)) if id == backend_id("gone")));
    assert!(fixture.backend.calls().is_empty());
    assert!(entries(&fixture.app).is_empty());
    assert_eq!(status(&fixture.app), Status::Idle);
}

#[test]
fn late_events_for_a_forgotten_request_are_ignored() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    let before = saved(&fixture.store, &project, &session);
    let forgotten = RequestId(99);

    let events = [
        BackendEvent::SessionCreated {
            request: forgotten,
            session: session.clone(),
            backend_session: BackendSessionId::new("other"),
            config: vec![model_option()],
        },
        BackendEvent::SessionLoaded {
            request: forgotten,
            session: session.clone(),
            config: vec![model_option()],
        },
        BackendEvent::RequestFailed {
            request: forgotten,
            session: session.clone(),
            error: SessionFailure::RequestFailed("boom".into()),
        },
    ];
    for event in events {
        fixture.app.apply_event(event).unwrap();
    }

    assert_eq!(saved(&fixture.store, &project, &session), before);
    assert_eq!(fixture.app.session_view().unwrap().model, None);
    assert_eq!(status(&fixture.app), Status::Idle);
    assert!(
        fixture
            .store
            .load_records(fixture.store.project_of(&session).unwrap(), session)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn the_view_models_carry_backends_and_command() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let mut on_a = stored_session(&project, "on a", 1);
    on_a.backend = backend_id("a");
    let mut on_gone = stored_session(&project, "on gone", 2);
    on_gone.backend = backend_id("gone");
    let mut fixture = fixture_a_and_b(&project, &[on_a.clone(), on_gone.clone()]);

    let tree = fixture.app.tree();
    let rows: Vec<(&str, &str)> = tree.projects[0]
        .sessions
        .iter()
        .map(|node| (node.title.as_str(), node.backend.as_str()))
        .collect();
    assert_eq!(rows, [("on gone", "gone"), ("on a", "a")]);

    select(&mut fixture.app, &fixture.store, on_a.id.clone());
    let view = fixture.app.session_view().unwrap();
    assert_eq!(view.backends, backends_a_and_b());
    assert_eq!(view.backend, backend_id("a"));
    let env = fixture.app.env_view().unwrap();
    assert_eq!(env.backend, "a");
    assert_eq!(env.command.as_deref(), Some("agent-a"));

    select(&mut fixture.app, &fixture.store, on_gone.id.clone());
    let view = fixture.app.session_view().unwrap();
    assert_eq!(view.backends, backends_a_and_b());
    assert_eq!(view.backend, backend_id("gone"));
    let env = fixture.app.env_view().unwrap();
    assert_eq!(env.backend, "gone");
    assert_eq!(env.command, None);
}

#[test]
fn switching_forgets_the_old_backends_options() {
    let dir = project_dir(&[]);
    let mut fixture = fixture_on(MemoryStore::new(), backends_a_and_b(), backend_id("a"));
    let project = fixture.open(&at(dir.path()));
    let models = [("fast", "Fast"), ("opus", "Opus")];
    let efforts = [("low", "Low"), ("high", "High")];
    let config = || {
        vec![
            option("model", ConfigCategory::Model, "fast", &models),
            option("effort", ConfigCategory::Effort, "low", &efforts),
        ]
    };
    let session = created_session(&mut fixture, &project, Scope::Project, config());
    fixture
        .app
        .set_model(session.clone(), ConfigValueId::new("opus"))
        .unwrap();
    fixture
        .app
        .set_effort(session.clone(), ConfigValueId::new("high"))
        .unwrap();

    fixture
        .app
        .switch_backend(session.clone(), backend_id("b"))
        .unwrap();

    let view = fixture.app.session_view().unwrap();
    assert_eq!(view.model, None);
    assert_eq!(view.effort, None);
    let stored = saved(&fixture.store, &project, &session);
    assert_eq!(stored.model, None);
    assert_eq!(stored.effort, None);
    // The old agent is no longer reachable through its options.
    let calls = fixture.backend.calls().len();
    let model = fixture
        .app
        .set_model(session.clone(), ConfigValueId::new("opus"));
    let effort = fixture
        .app
        .set_effort(session.clone(), ConfigValueId::new("high"));
    assert!(matches!(
        model,
        Err(AppError::NoSuchConfig(ConfigCategory::Model))
    ));
    assert!(matches!(
        effort,
        Err(AppError::NoSuchConfig(ConfigCategory::Effort))
    ));
    assert_eq!(fixture.backend.calls().len(), calls);

    // The new backend was asked for a session at the switch; its own current values stand
    // as soon as it reports them, and nothing is re-applied from the old one.
    let (request, _, _) = new_session_request(&fixture.backend);
    fixture
        .app
        .apply_event(BackendEvent::SessionCreated {
            request,
            session: session.clone(),
            backend_session: BackendSessionId::new("b-2"),
            config: config(),
        })
        .unwrap();
    assert_eq!(fixture.backend.calls().len(), calls);
    assert!(matches!(
        last_call(&fixture.backend),
        Call::NewSession { .. }
    ));
    let view = fixture.app.session_view().unwrap();
    assert_eq!(view.model.unwrap().current, ConfigValueId::new("fast"));
    assert_eq!(view.effort.unwrap().current, ConfigValueId::new("low"));
    assert_eq!(status(&fixture.app), Status::Idle);
}

#[test]
fn events_from_a_detached_backend_are_ignored() {
    let dir = project_dir(&[]);
    let mut fixture = fixture_on(MemoryStore::new(), backends_a_and_b(), backend_id("a"));
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture
        .app
        .switch_backend(session.clone(), backend_id("b"))
        .unwrap();
    let before = saved(&fixture.store, &project, &session);
    let updates = fixture
        .store
        .load_records(fixture.store.project_of(&session).unwrap(), session.clone())
        .unwrap();

    // The old backend's connection is still winding down and reports late.
    fixture
        .app
        .apply_event(BackendEvent::Update {
            session: session.clone(),
            update: AgentUpdate::ConfigOptions(vec![model_option()]),
        })
        .unwrap();
    fixture
        .app
        .apply_event(BackendEvent::SessionClosed {
            session: session.clone(),
            error: SessionFailure::AgentExited,
        })
        .unwrap();

    let view = fixture.app.session_view().unwrap();
    assert_eq!(view.model, None);
    assert_eq!(view.status, Status::Idle);
    assert!(entries(&fixture.app).is_empty());
    assert_eq!(saved(&fixture.store, &project, &session), before);
    assert_eq!(
        fixture
            .store
            .load_records(fixture.store.project_of(&session).unwrap(), session)
            .unwrap(),
        updates
    );
}

#[test]
fn a_session_being_created_still_receives_its_creation() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = fixture
        .app
        .new_session(project.clone(), Scope::Project)
        .unwrap();
    let (request, _, _) = new_session_request(&fixture.backend);

    fixture
        .app
        .apply_event(BackendEvent::SessionCreated {
            request,
            session: session.clone(),
            backend_session: BackendSessionId::new("b-1"),
            config: vec![model_option()],
        })
        .unwrap();
    send(
        &mut fixture,
        &session,
        AgentUpdate::AgentText("hello".into()),
    );

    assert!(fixture.app.agents.is_attached(&session));
    assert_eq!(entries(&fixture.app), [Entry::Agent("hello".into())]);
    assert_eq!(
        fixture.app.session_view().unwrap().model.unwrap().current,
        ConfigValueId::new("fast")
    );
}

#[test]
fn a_project_session_in_a_two_repository_project_is_an_orchestrator() {
    let two = project_dir(&["api", "web"]);
    let one = project_dir(&["api"]);
    let mut fixture = fixture();
    let project = fixture.open(&at(two.path()));
    let single = fixture.open(&at(one.path()));

    let orchestrator = fixture
        .app
        .new_session(project.clone(), Scope::Project)
        .unwrap();
    let orchestrator_call = last_call(&fixture.backend);
    let plain = fixture
        .app
        .new_session(single.clone(), Scope::Project)
        .unwrap();
    let plain_call = last_call(&fixture.backend);

    assert!(
        fixture
            .app
            .session(&orchestrator)
            .unwrap()
            .role
            .is_orchestrator()
    );
    assert!(
        saved(&fixture.store, &project, &orchestrator)
            .role
            .is_orchestrator()
    );
    assert!(matches!(
        orchestrator_call,
        Call::NewSession {
            role: ToolRole::Orchestrator,
            ..
        }
    ));
    assert!(!fixture.app.session(&plain).unwrap().role.is_orchestrator());
    assert!(
        !saved(&fixture.store, &single, &plain)
            .role
            .is_orchestrator()
    );
    assert!(matches!(
        plain_call,
        Call::NewSession {
            role: ToolRole::Plain,
            ..
        }
    ));
}

#[test]
fn the_first_orchestrator_prompt_carries_the_project_block_after_the_global_instructions() {
    let dir = project_dir(&["api", "web"]);
    fs::write(dir.path().join("AGENTS.md"), "global rules").unwrap();
    fs::write(dir.path().join("api/AGENTS.md"), "Keep the API compatible.").unwrap();
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    let opened = fixture.app.project(&project).unwrap().clone();
    let chain = disk_chain(&opened, None);
    assert_eq!(chain.files.len(), 1);

    fixture.app.submit_prompt("Plan it").unwrap();
    answer_files(&mut fixture);
    let first = last_call(&fixture.backend);
    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    fixture.app.submit_prompt("Next").unwrap();
    answer_files(&mut fixture);

    let text = inject(
        &chain,
        &format!("{}\n\nPlan it", disk_project_block(&opened, &opened.root)),
    );
    assert_eq!(first, prompt_call(&session, &text));
    assert_eq!(last_call(&fixture.backend), prompt_call(&session, "Next"));
    assert_eq!(entries(&fixture.app)[0], Entry::user("Plan it"));
}

#[test]
fn changing_permission_requests_are_denied_in_orchestrator_sessions() {
    let dir = project_dir(&["api", "web"]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    let options = [
        ("allow", PermissionKind::AllowOnce),
        ("reject", PermissionKind::RejectOnce),
    ];
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);

    send(
        &mut fixture,
        &session,
        permission_for(1, "Remove it", ToolKind::Delete, None, &options),
    );

    assert_eq!(
        last_call(&fixture.backend),
        Call::RespondPermission {
            session: session.clone(),
            permission: PermissionId(1),
            answer: PermissionAnswer::Rejected {
                option: Some(PermissionOptionId::new("reject")),
                rejection: Rejection::by_rule(),
            },
        }
    );
    assert_eq!(
        entries(&fixture.app).last(),
        Some(&Entry::Notice(
            "denied: an orchestrator session may inspect but never change; delegate \"Remove it\" (delete) to a child session".into()
        ))
    );
    assert_eq!(status(&fixture.app), Status::Running);

    send(
        &mut fixture,
        &session,
        permission_for(2, "Read main.rs", ToolKind::Read, None, &options),
    );

    assert_eq!(status(&fixture.app), Status::WaitingForYou);
}

#[test]
fn plain_project_session_in_multi_repo_project_stays_plain() {
    let dir = project_dir(&["api", "web"]);
    let project = discovered(&at(dir.path()));
    assert_eq!(project.repositories.len(), 2);
    let stored = stored_session(&project, "imported", 1);
    assert_eq!(stored.scope, Scope::Project);
    assert_eq!(stored.role, Role::Plain);
    let store = store_with(&project, std::slice::from_ref(&stored));
    let mut fixture = fixture_with(store);
    fixture.app.agents.attached(&stored.id);

    let session = fixture.app.session(&stored.id).unwrap();
    assert!(!session.role.is_orchestrator());
    assert_eq!(session.tool_role(), ToolRole::Plain);

    select(&mut fixture.app, &fixture.store, stored.id.clone());
    let options = [
        ("allow", PermissionKind::AllowOnce),
        ("reject", PermissionKind::RejectOnce),
    ];
    send(
        &mut fixture,
        &stored.id,
        permission_for(1, "Run cargo test", ToolKind::Execute, None, &options),
    );
    answer_files(&mut fixture);

    assert_eq!(status(&fixture.app), Status::WaitingForYou);
    assert!(
        entries(&fixture.app)
            .iter()
            .all(|entry| !matches!(entry, Entry::Notice(_)))
    );
}

#[test]
fn a_restrained_request_is_denied_even_with_auto_allow_on() {
    let dir = project_dir(&["api", "web"]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.set_auto_allow(session.clone(), true).unwrap();
    let options = [
        ("allow-once", PermissionKind::AllowOnce),
        ("reject", PermissionKind::RejectOnce),
    ];
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);

    send(
        &mut fixture,
        &session,
        permission_for(1, "Remove it", ToolKind::Delete, None, &options),
    );

    assert_eq!(
        last_call(&fixture.backend),
        Call::RespondPermission {
            session: session.clone(),
            permission: PermissionId(1),
            answer: PermissionAnswer::Rejected {
                option: Some(PermissionOptionId::new("reject")),
                rejection: Rejection::by_rule(),
            },
        }
    );
    assert_eq!(
        entries(&fixture.app).last(),
        Some(&Entry::Notice(denial_notice("delete", "Remove it")))
    );

    send(
        &mut fixture,
        &session,
        permission_for(2, "Read main.rs", ToolKind::Read, None, &options),
    );

    assert_eq!(
        last_call(&fixture.backend),
        Call::RespondPermission {
            session,
            permission: PermissionId(2),
            answer: PermissionAnswer::Chosen(PermissionOptionId::new("allow-once")),
        }
    );
    assert_eq!(status(&fixture.app), Status::Running);
}

#[test]
fn a_restrained_request_without_a_reject_option_is_cancelled() {
    let dir = project_dir(&["api", "web"]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);

    send(
        &mut fixture,
        &session,
        permission_for(
            1,
            "Edit main.rs",
            ToolKind::Edit,
            None,
            &[("allow", PermissionKind::AllowOnce)],
        ),
    );

    assert_eq!(
        last_call(&fixture.backend),
        Call::RespondPermission {
            session,
            permission: PermissionId(1),
            answer: PermissionAnswer::Rejected {
                option: None,
                rejection: Rejection::by_rule(),
            },
        }
    );
}

#[test]
fn partitur_tool_calls_are_allowed_without_asking() {
    let dir = project_dir(&["api", "web"]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    assert!(!fixture.app.session(&session).unwrap().auto_allow);
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);

    let mut request = permission_for(
        1,
        "propose_children",
        ToolKind::Other,
        Some("mcp__partitur__propose_children"),
        &[
            ("reject", PermissionKind::RejectOnce),
            ("allow", PermissionKind::AllowOnce),
        ],
    );
    if let AgentUpdate::PermissionRequested { partitur_tool, .. } = &mut request {
        *partitur_tool = true;
    }
    send(&mut fixture, &session, request);

    assert_eq!(
        last_call(&fixture.backend),
        Call::RespondPermission {
            session,
            permission: PermissionId(1),
            answer: PermissionAnswer::Chosen(PermissionOptionId::new("allow")),
        }
    );
    assert_eq!(status(&fixture.app), Status::Running);
}

#[test]
fn a_partitur_tool_call_without_an_allowing_option_is_asked() {
    let dir = project_dir(&["api", "web"]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);
    let calls = fixture.backend.calls().len();

    let mut request = permission_for(
        1,
        "propose_children",
        ToolKind::Edit,
        Some("mcp__partitur__propose_children"),
        &[("reject", PermissionKind::RejectOnce)],
    );
    if let AgentUpdate::PermissionRequested { partitur_tool, .. } = &mut request {
        *partitur_tool = true;
    }
    send(&mut fixture, &session, request);

    assert_eq!(fixture.backend.calls().len(), calls);
    assert_eq!(status(&fixture.app), Status::WaitingForYou);
    assert!(
        entries(&fixture.app)
            .iter()
            .all(|entry| !matches!(entry, Entry::Notice(_)))
    );
}

#[test]
fn a_partitur_named_request_without_the_flag_is_restrained() {
    let dir = project_dir(&["api", "web"]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);

    send(
        &mut fixture,
        &session,
        permission_for(
            1,
            "propose_children",
            ToolKind::Edit,
            Some("mcp__partitur__propose_children"),
            &[
                ("allow", PermissionKind::AllowOnce),
                ("reject", PermissionKind::RejectOnce),
            ],
        ),
    );

    assert_eq!(
        last_call(&fixture.backend),
        Call::RespondPermission {
            session,
            permission: PermissionId(1),
            answer: PermissionAnswer::Rejected {
                option: Some(PermissionOptionId::new("reject")),
                rejection: Rejection::by_rule(),
            },
        }
    );
    assert_eq!(
        entries(&fixture.app).last(),
        Some(&Entry::Notice(denial_notice("edit", "propose_children")))
    );
}

#[test]
fn repository_sessions_are_not_restrained() {
    let dir = project_dir(&["api", "web"]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let api = RepositoryId::try_from("api").unwrap();
    let session = created_session(&mut fixture, &project, Scope::Repository(api), Vec::new());
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);
    let calls = fixture.backend.calls().len();

    send(
        &mut fixture,
        &session,
        permission_for(
            1,
            "Run cargo test",
            ToolKind::Execute,
            None,
            &[
                ("allow", PermissionKind::AllowOnce),
                ("reject", PermissionKind::RejectOnce),
            ],
        ),
    );

    assert_eq!(fixture.backend.calls().len(), calls);
    assert_eq!(status(&fixture.app), Status::WaitingForYou);
}

#[test]
fn agent_turn_makes_an_idle_session_running() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);
    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    assert_eq!(status(&fixture.app), Status::Idle);

    send(&mut fixture, &session, AgentUpdate::TurnStarted);

    assert_eq!(status(&fixture.app), Status::Running);
    assert_eq!(entries(&fixture.app).last(), Some(&Entry::AgentTurn));
    assert_eq!(
        fixture
            .store
            .load_records(fixture.store.project_of(&session).unwrap(), session)
            .unwrap()
            .last(),
        Some(&TranscriptRecord::TurnStarted)
    );
}

#[test]
fn turn_started_during_a_prompted_turn_records_nothing() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);
    let before = entries(&fixture.app);
    let updates = fixture
        .store
        .load_records(fixture.store.project_of(&session).unwrap(), session.clone())
        .unwrap();

    send(&mut fixture, &session, AgentUpdate::TurnStarted);

    assert_eq!(status(&fixture.app), Status::Running);
    assert_eq!(entries(&fixture.app), before);
    assert_eq!(
        fixture
            .store
            .load_records(fixture.store.project_of(&session).unwrap(), session)
            .unwrap(),
        updates
    );
}

#[test]
fn user_prompt_during_agent_turn_is_refused() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);
    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    send(&mut fixture, &session, AgentUpdate::TurnStarted);

    let refused = fixture.app.submit_prompt("more");

    assert!(matches!(refused, Err(AppError::TurnInProgress)));
}

#[test]
fn a_status_change_stamps_last_activity() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    let created = fixture.clock.now();
    fixture.clock.advance(5_000);

    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);

    let stored = saved(&fixture.store, &project, &session);
    assert_eq!(stored.last_activity, created + 5_000);
    assert_eq!(stored.active_at(), created + 5_000);
}

// Archiving and restoring sessions.

fn archived(app: &App, id: &SessionId) -> Option<Archived> {
    app.sessions.get(id).unwrap().archived
}

/// An open project with a session that finished a turn.
fn finished_session(fixture: &mut Fixture, dir: &TempDir) -> (ProjectId, SessionId) {
    let project = fixture.open(&at(dir.path()));
    let session = created_session(fixture, &project, Scope::Project, Vec::new());
    fixture.app.submit_prompt("go").unwrap();
    answer_files(fixture);
    send(
        fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    (project, session)
}

#[test]
fn archiving_an_idle_session_keeps_its_status_and_saves_the_mark() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let (project, session) = finished_session(&mut fixture, &dir);

    fixture.app.archive(session.clone()).unwrap();

    let stored = saved(&fixture.store, &project, &session);
    assert_eq!(stored.status, Status::Idle);
    assert_eq!(fixture.app.current_session(), Some(session));
}

#[test]
fn archiving_records_the_clocks_time() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let (project, session) = finished_session(&mut fixture, &dir);
    fixture.clock.set(1_234);

    fixture.app.archive(session.clone()).unwrap();

    let stored = saved(&fixture.store, &project, &session);
    assert_eq!(stored.archived, Some(Archived { at: 1_234 }));
}

#[test]
fn creating_a_session_stamps_it_with_the_clocks_time() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    fixture.clock.set(777);
    let project = fixture.open(&at(dir.path()));

    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());

    assert_eq!(saved(&fixture.store, &project, &session).created_at, 777);
}

#[test]
fn the_live_sessions_leave_out_the_archived_ones() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let (project, archived) = finished_session(&mut fixture, &dir);
    let live = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    assert_eq!(
        fixture.app.live_sessions(),
        [archived.clone(), live.clone()]
    );

    fixture.app.archive(archived).unwrap();

    assert_eq!(fixture.app.live_sessions(), [live]);
}

#[test]
fn archiving_a_running_session_stops_its_turn() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);

    fixture.app.archive(session.clone()).unwrap();

    assert_eq!(
        last_call(&fixture.backend),
        Call::Cancel {
            session: session.clone()
        }
    );
    assert!(archived(&fixture.app, &session).is_some());
    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::Cancelled),
    );
    assert_eq!(session_status(&fixture.app, &session), Status::Idle);
    assert!(archived(&fixture.app, &session).is_some());
}

#[test]
fn deleting_a_session_with_a_request_that_came_outside_a_turn_leaves_nothing() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let session = prompted_session(&mut fixture, &at(dir.path()));
    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    send(&mut fixture, &session, permission(1, &ALLOW_ONCE));
    assert_eq!(status(&fixture.app), Status::WaitingForYou);

    fixture.app.delete(session.clone(), &[]).unwrap();

    assert!(!fixture.app.holds_anything_for(&session));
}

#[test]
fn deleting_a_session_with_a_request_that_outlasted_its_turn_leaves_nothing() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let session = prompted_session(&mut fixture, &at(dir.path()));
    send(&mut fixture, &session, permission(1, &ALLOW_ONCE));
    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    assert_eq!(status(&fixture.app), Status::WaitingForYou);

    fixture.app.delete(session.clone(), &[]).unwrap();

    assert!(!fixture.app.holds_anything_for(&session));
}

#[test]
fn deleting_a_session_with_a_request_in_its_turn_leaves_nothing() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let session = prompted_session(&mut fixture, &at(dir.path()));
    send(&mut fixture, &session, permission(1, &ALLOW_ONCE));

    fixture.app.delete(session.clone(), &[]).unwrap();

    assert!(!fixture.app.holds_anything_for(&session));
}

#[test]
fn deleting_a_session_whose_backend_session_is_being_created_leaves_nothing() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = fixture.app.new_session(project, Scope::Project).unwrap();
    fixture.app.submit_prompt("go").unwrap();
    let (request, _, _) = new_session_request(&fixture.backend);

    fixture.app.delete(session.clone(), &[]).unwrap();
    assert!(!fixture.app.holds_anything_for(&session));
    fixture
        .app
        .apply_event(BackendEvent::SessionCreated {
            request,
            session: session.clone(),
            backend_session: BackendSessionId::new("b-1"),
            config: Vec::new(),
        })
        .unwrap();

    assert!(!fixture.app.holds_anything_for(&session));
}

#[test]
fn archiving_a_session_that_waits_for_a_permission_answers_it_first() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);
    send(
        &mut fixture,
        &session,
        permission(1, &[("allow", PermissionKind::AllowOnce)]),
    );
    let before = fixture.backend.calls().len();

    fixture.app.archive(session.clone()).unwrap();

    assert_eq!(
        fixture.backend.calls()[before..],
        [
            Call::RespondPermission {
                session: session.clone(),
                permission: PermissionId(1),
                answer: PermissionAnswer::Cancelled,
            },
            Call::Cancel { session },
        ]
    );
}

#[test]
fn a_failed_stop_leaves_the_family_live() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);
    let saves = fixture.store.session_saves(&project);

    fixture.backend.fail_next_call();
    let refused = fixture.app.archive(session.clone());

    assert!(matches!(
        refused,
        Err(AppError::Backend(BackendError::Unavailable(_)))
    ));
    assert_eq!(archived(&fixture.app, &session), None);
    assert_eq!(saved(&fixture.store, &project, &session).archived, None);
    assert_eq!(fixture.store.session_saves(&project), saves + 1);
}

#[test]
fn an_unknown_backend_session_does_not_block_archiving() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.submit_prompt("go").unwrap();

    fixture
        .backend
        .fail_next_call_with(BackendError::UnknownSession(session.clone()));
    fixture.app.archive(session.clone()).unwrap();

    assert!(saved(&fixture.store, &project, &session).archived.is_some());
}

#[test]
fn an_archived_session_takes_no_prompt() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let (_, session) = finished_session(&mut fixture, &dir);
    fixture.app.archive(session.clone()).unwrap();
    let before = fixture.backend.calls().len();

    let refused = fixture.app.submit_prompt("more");

    assert!(matches!(refused, Err(AppError::Archived(id)) if id == session));
    assert_eq!(fixture.backend.calls().len(), before);
}

#[test]
fn archiving_twice_is_refused() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let (_, session) = finished_session(&mut fixture, &dir);
    fixture.app.archive(session.clone()).unwrap();
    let first = archived(&fixture.app, &session);

    let refused = fixture.app.archive(session.clone());

    assert!(matches!(refused, Err(AppError::Archived(id)) if id == session));
    assert_eq!(archived(&fixture.app, &session), first);
}

#[test]
fn archiving_or_restoring_an_unknown_session_fails() {
    let mut fixture = fixture();
    let unknown = SessionId::new();

    assert!(matches!(
        fixture.app.archive(unknown.clone()),
        Err(AppError::UnknownSession(id)) if id == unknown
    ));
    assert!(matches!(
        fixture.app.restore(unknown.clone()),
        Err(AppError::UnknownSession(id)) if id == unknown
    ));
}

#[test]
fn restoring_brings_back_the_previous_status() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);
    send(&mut fixture, &session, AgentUpdate::Failed("broke".into()));
    fixture.app.archive(session.clone()).unwrap();

    fixture.app.restore(session.clone()).unwrap();

    assert_eq!(archived(&fixture.app, &session), None);
    let stored = saved(&fixture.store, &project, &session);
    assert_eq!(stored.archived, None);
    assert_eq!(stored.status, Status::Failed);
    fixture.app.submit_prompt("again").unwrap();
    answer_files(&mut fixture);
}

#[test]
fn restoring_a_live_session_changes_nothing() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let (project, session) = finished_session(&mut fixture, &dir);
    let saves = fixture.store.session_saves(&project);

    fixture.app.restore(session.clone()).unwrap();

    assert_eq!(fixture.store.session_saves(&project), saves);
    assert_eq!(archived(&fixture.app, &session), None);
}

#[test]
fn an_archived_session_stays_archived_after_reload() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let (_, session) = finished_session(&mut fixture, &dir);
    fixture.app.archive(session.clone()).unwrap();
    let mark = archived(&fixture.app, &session);

    let reloaded = fixture_with(fixture.store.clone());

    assert!(mark.is_some());
    assert_eq!(archived(&reloaded.app, &session), mark);
}

#[test]
fn session_and_env_models_tell_that_the_session_is_archived() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let (_, session) = finished_session(&mut fixture, &dir);
    assert_eq!(fixture.app.session_view().unwrap().archived, None);
    assert_eq!(fixture.app.env_view().unwrap().archived, None);

    fixture.app.archive(session.clone()).unwrap();

    let mark = archived(&fixture.app, &session);
    assert!(mark.is_some());
    assert_eq!(fixture.app.session_view().unwrap().archived, mark);
    assert_eq!(fixture.app.env_view().unwrap().archived, mark);
}

#[test]
fn the_archive_summary_of_an_idle_session() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let (_, session) = finished_session(&mut fixture, &dir);

    let summary = fixture.app.archive_summary(&session).unwrap();

    assert_eq!(
        summary,
        SessionSummary {
            id: session,
            title: "untitled".into(),
            project: dir
                .path()
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            orchestrator: false,
            children: 0,
            status: Status::Idle,
            background: 0,
            stops: false,
            cleanup: Vec::new(),
        }
    );
}

#[test]
fn the_archive_summary_tells_when_a_waiting_session_is_stopped() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);
    send(
        &mut fixture,
        &session,
        permission(1, &[("allow", PermissionKind::AllowOnce)]),
    );

    let summary = fixture.app.archive_summary(&session).unwrap();

    assert!(summary.stops);
    assert_eq!(summary.status, Status::WaitingForYou);
}

#[test]
fn the_archive_summary_refuses_what_archiving_refuses() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let (_, session) = finished_session(&mut fixture, &dir);
    let unknown = SessionId::new();
    fixture.app.archive(session.clone()).unwrap();

    assert!(matches!(
        fixture.app.archive_summary(&session),
        Err(AppError::Archived(id)) if id == session
    ));
    assert!(matches!(
        fixture.app.archive_summary(&unknown),
        Err(AppError::UnknownSession(id)) if id == unknown
    ));
}

// Deleting sessions.

/// The ids of the sessions the store holds for `project`.
fn stored_ids(store: &MemoryStore, project: &ProjectId) -> Vec<SessionId> {
    store
        .load_sessions(project.clone())
        .unwrap()
        .into_iter()
        .map(|session| session.id)
        .collect()
}

#[test]
fn deleting_a_session_removes_it_and_its_transcript_and_closes_it() {
    let dir = project_dir(&[]);
    let elsewhere = project_dir(&[]);
    let mut fixture = fixture();
    let other_project = fixture.open(&at(elsewhere.path()));
    let unrelated = created_session(&mut fixture, &other_project, Scope::Project, Vec::new());
    let project = fixture.open(&at(dir.path()));
    let kept = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    let (_, session) = finished_session(&mut fixture, &dir);
    assert!(
        !fixture
            .store
            .load_records(fixture.store.project_of(&session).unwrap(), session.clone())
            .unwrap()
            .is_empty()
    );

    fixture.app.delete(session.clone(), &[]).unwrap();

    assert_eq!(
        stored_ids(&fixture.store, &project),
        std::slice::from_ref(&kept)
    );
    assert_eq!(stored_ids(&fixture.store, &other_project), [unrelated]);
    assert!(!fixture.store.has_records(&session));
    assert_eq!(closed(&fixture.backend), std::slice::from_ref(&session));
    assert_eq!(fixture.app.current_session(), None);
    assert!(fixture.app.session_view().is_none());
    let tree = fixture.app.tree();
    let node = tree
        .projects
        .iter()
        .find(|node| node.id == project)
        .unwrap();
    assert_eq!(titles(&node.sessions), ["untitled"]);
    assert!(matches!(
        fixture.app.select_session(session.clone()),
        Err(AppError::UnknownSession(id)) if id == session
    ));
    let reloaded = fixture_with(fixture.store.clone());
    assert!(reloaded.app.session(&session).is_err());
    assert!(reloaded.app.session(&kept).is_ok());
}

#[test]
fn deleting_another_session_keeps_the_current_one_selected() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let (project, deleted) = finished_session(&mut fixture, &dir);
    let current = created_session(&mut fixture, &project, Scope::Project, Vec::new());

    fixture.app.delete(deleted, &[]).unwrap();

    assert_eq!(fixture.app.current_session(), Some(current));
    assert!(fixture.app.session_view().is_some());
}

#[test]
fn an_archived_session_can_be_deleted() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let (project, session) = finished_session(&mut fixture, &dir);
    assert!(fixture.store.has_records(&session));
    fixture.app.archive(session.clone()).unwrap();

    fixture.app.delete(session.clone(), &[]).unwrap();

    assert!(stored_ids(&fixture.store, &project).is_empty());
    assert!(fixture.app.tree().projects[0].archived.is_empty());
    assert!(!fixture.store.has_records(&session));
}

#[test]
fn deleting_an_unknown_session_fails() {
    let mut fixture = fixture();
    let unknown = SessionId::new();

    assert!(matches!(
        fixture.app.delete(unknown.clone(), &[]),
        Err(AppError::UnknownSession(id)) if id == unknown
    ));
    assert!(closed(&fixture.backend).is_empty());
}

#[test]
fn a_failed_save_still_deletes_the_session_and_is_reported() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let (_project, session) = finished_session(&mut fixture, &dir);

    fixture.store.fail_next_session_save();
    fixture.app.delete(session.clone(), &[]).unwrap();

    assert!(fixture.app.session(&session).is_err());
    assert_eq!(closed(&fixture.backend), std::slice::from_ref(&session));
    assert!(!fixture.store.has_records(&session));
    let errors = apply_store(&mut fixture.app, &fixture.store);
    assert!(
        matches!(errors.as_slice(), [AppError::Store(StoreError::Io { .. })]),
        "{errors:?}"
    );
}

#[test]
fn a_failed_close_still_deletes_the_transcript_and_is_reported() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let (project, session) = finished_session(&mut fixture, &dir);
    assert!(fixture.store.has_records(&session));

    fixture.backend.fail_next_call();
    let result = fixture.app.delete(session.clone(), &[]);

    assert!(matches!(
        result,
        Err(AppError::Backend(BackendError::Unavailable(_)))
    ));
    assert!(stored_ids(&fixture.store, &project).is_empty());
    assert!(!fixture.store.has_records(&session));
    assert!(fixture.app.session(&session).is_err());
}

#[test]
fn a_failed_transcript_delete_is_reported_after_closing() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let (project, session) = finished_session(&mut fixture, &dir);

    fixture.store.fail_next_delete();
    fixture.app.delete(session.clone(), &[]).unwrap();

    let errors = apply_store(&mut fixture.app, &fixture.store);
    assert!(
        matches!(errors.as_slice(), [AppError::Store(StoreError::Io { .. })]),
        "{errors:?}"
    );
    assert_eq!(closed(&fixture.backend), std::slice::from_ref(&session));
    assert!(stored_ids(&fixture.store, &project).is_empty());
    assert!(fixture.app.session(&session).is_err());
}

#[test]
fn the_close_error_is_returned_and_the_delete_error_reported_later() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let (_, session) = finished_session(&mut fixture, &dir);

    fixture.backend.fail_next_call();
    fixture.store.fail_next_delete();
    let result = fixture.app.delete(session, &[]);

    assert!(matches!(
        result,
        Err(AppError::Backend(BackendError::Unavailable(_)))
    ));
    let errors = apply_store(&mut fixture.app, &fixture.store);
    assert!(
        matches!(errors.as_slice(), [AppError::Store(StoreError::Io { .. })]),
        "{errors:?}"
    );
}

#[test]
fn a_running_session_is_closed_and_its_late_events_are_ignored() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.submit_prompt("go").unwrap();
    send(
        &mut fixture,
        &session,
        permission(1, &[("allow", PermissionKind::AllowOnce)]),
    );

    fixture.app.delete(session.clone(), &[]).unwrap();

    assert_eq!(
        last_call(&fixture.backend),
        Call::CloseSession {
            session: session.clone()
        }
    );
    let calls = fixture.backend.calls().len();
    let late = [
        BackendEvent::Update {
            session: session.clone(),
            update: AgentUpdate::AgentText("late".into()),
        },
        BackendEvent::Update {
            session: session.clone(),
            update: AgentUpdate::TurnEnded(StopReason::Cancelled),
        },
        BackendEvent::SessionClosed {
            session: session.clone(),
            error: SessionFailure::AgentExited,
        },
        BackendEvent::SessionLoaded {
            request: RequestId(1),
            session: session.clone(),
            config: Vec::new(),
        },
        BackendEvent::RequestFailed {
            request: RequestId(1),
            session: session.clone(),
            error: SessionFailure::RequestFailed("gone".into()),
        },
    ];
    for event in late {
        fixture.app.apply_event(event).unwrap();
    }
    assert_eq!(fixture.backend.calls().len(), calls);
    assert!(!fixture.store.has_records(&session));
    assert!(fixture.app.session(&session).is_err());
}

#[test]
fn a_session_deleted_while_being_created_ignores_its_creation() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = fixture.app.new_session(project, Scope::Project).unwrap();
    fixture.app.submit_prompt("go").unwrap();
    let (request, _, _) = new_session_request(&fixture.backend);

    fixture.app.delete(session.clone(), &[]).unwrap();
    fixture
        .app
        .apply_event(BackendEvent::SessionCreated {
            request,
            session: session.clone(),
            backend_session: BackendSessionId::new("b-1"),
            config: Vec::new(),
        })
        .unwrap();

    assert_eq!(
        last_call(&fixture.backend),
        Call::CloseSession {
            session: session.clone()
        }
    );
    assert_eq!(fixture.app.requests.len(), 0);
    assert!(fixture.app.nothing_queued());
    assert!(!fixture.app.agents.is_attached(&session));
}

#[test]
fn deleting_a_session_leaves_what_others_wait_for() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let waiting = created_session(&mut fixture, &project, Scope::Project, vec![model_option()]);
    fixture.app.submit_prompt("go").unwrap();
    send(
        &mut fixture,
        &waiting,
        permission(1, &[("allow", PermissionKind::AllowOnce)]),
    );
    let creating = fixture
        .app
        .new_session(project.clone(), Scope::Project)
        .unwrap();
    let (request, _, _) = new_session_request(&fixture.backend);
    let (_, deleted) = finished_session(&mut fixture, &dir);
    send(
        &mut fixture,
        &deleted,
        permission(2, &[("allow", PermissionKind::AllowOnce)]),
    );

    fixture.app.delete(deleted.clone(), &[]).unwrap();

    assert_eq!(
        fixture.app.permissions.of(&waiting).len(),
        1,
        "the other session's request still waits"
    );
    assert!(fixture.app.permissions.of(&deleted).is_empty());
    assert!(!fixture.app.config_of(&waiting).is_empty());
    assert!(fixture.app.config_of(&deleted).is_empty());
    assert!(fixture.app.transcript(&deleted).is_none());
    assert!(fixture.app.turns.origin(&deleted).is_none());
    assert!(fixture.app.turns.origin(&waiting).is_some());
    fixture
        .app
        .apply_event(BackendEvent::SessionCreated {
            request,
            session: creating.clone(),
            backend_session: BackendSessionId::new("b-2"),
            config: Vec::new(),
        })
        .unwrap();
    assert!(fixture.app.agents.is_attached(&creating));
}

// ---- Pins for the move of the session and project lists into a repository ----
//
// They observe the order of the lists through what the store saved and the tree shows, the
// families through the order in which a delete closes and an archive stops sessions, and the
// saves through the store's count of saved session lists. None of them reads the lists of
// `App` itself.

/// A session of `project` in `scope` that is attached and titled `title`.
fn titled(fixture: &mut Fixture, project: &ProjectId, scope: Scope, title: &str) -> SessionId {
    let session = crate::app::test_support::attached_session(fixture, project, scope);
    fixture.app.rename_session(session.clone(), title).unwrap();
    session
}

/// An attached top-level session of `project` working in `web`, titled `title`.
fn plain_titled(fixture: &mut Fixture, project: &ProjectId, title: &str) -> SessionId {
    let web = Scope::Repository(RepositoryId::try_from("web").unwrap());
    titled(fixture, project, web, title)
}

/// An attached orchestrator of `project`, titled `title`.
fn orchestrator_titled(fixture: &mut Fixture, project: &ProjectId, title: &str) -> SessionId {
    titled(fixture, project, Scope::Project, title)
}

/// An attached child of `parent` working in `api`, titled `title`.
fn child_titled(
    fixture: &mut Fixture,
    project: &ProjectId,
    parent: &SessionId,
    title: &str,
) -> SessionId {
    crate::app::test_support::attached_child(fixture, project, parent, "api", title)
}

/// The titles of the sessions of `project` as the store holds them, in saved order.
fn stored_titles(store: &MemoryStore, project: &ProjectId) -> Vec<String> {
    store
        .load_sessions(project.clone())
        .unwrap()
        .into_iter()
        .map(|session| session.title)
        .collect()
}

/// The titles of the sessions of `project` the store holds as archived, in saved order.
fn stored_archived_titles(store: &MemoryStore, project: &ProjectId) -> Vec<String> {
    store
        .load_sessions(project.clone())
        .unwrap()
        .into_iter()
        .filter(|session| session.archived.is_some())
        .map(|session| session.title)
        .collect()
}

/// The titles of the live sessions of `project` in the tree, each followed by its children.
fn tree_titles(app: &App, project: &ProjectId) -> Vec<String> {
    fn walk(nodes: &[SessionNode], titles: &mut Vec<String>) {
        for node in nodes {
            titles.push(node.title.clone());
            walk(&node.children, titles);
        }
    }
    let tree = app.tree();
    let node = tree
        .projects
        .iter()
        .find(|node| &node.id == project)
        .unwrap();
    let mut titles = Vec::new();
    walk(&node.sessions, &mut titles);
    titles
}

/// The titles of the archived sessions of `project` in the tree, each followed by its children.
fn tree_archived_titles(app: &App, project: &ProjectId) -> Vec<String> {
    fn walk(nodes: &[SessionNode], titles: &mut Vec<String>) {
        for node in nodes {
            titles.push(node.title.clone());
            walk(&node.children, titles);
        }
    }
    let tree = app.tree();
    let node = tree
        .projects
        .iter()
        .find(|node| &node.id == project)
        .unwrap();
    let mut titles = Vec::new();
    walk(&node.archived, &mut titles);
    titles
}

fn strings(titles: &[&str]) -> Vec<String> {
    titles.iter().map(|title| (*title).to_owned()).collect()
}

/// A project of two repositories, `api` and `web`, with the sessions "A" (an orchestrator),
/// "a1" (its child), "p1", "B" (an orchestrator), "b1" (its child), "p2", "C" (an
/// orchestrator) and "c1" (its child), added in that order, and another project with one
/// session "other".
struct Crowd {
    dirs: (TempDir, TempDir),
    fixture: Fixture,
    project: ProjectId,
    elsewhere: ProjectId,
    sessions: Vec<(&'static str, SessionId)>,
}

impl Crowd {
    fn new() -> Self {
        let (dir, other_dir) = (project_dir(&["api", "web"]), project_dir(&["api", "web"]));
        let mut fixture = fixture();
        let elsewhere = fixture.open(&at(other_dir.path()));
        plain_titled(&mut fixture, &elsewhere, "other");
        let project = fixture.open(&at(dir.path()));
        let mut sessions = Vec::new();
        let a = orchestrator_titled(&mut fixture, &project, "A");
        sessions.push(("a1", child_titled(&mut fixture, &project, &a, "a1")));
        sessions.push(("A", a));
        sessions.push(("p1", plain_titled(&mut fixture, &project, "p1")));
        let b = orchestrator_titled(&mut fixture, &project, "B");
        sessions.push(("b1", child_titled(&mut fixture, &project, &b, "b1")));
        sessions.push(("B", b));
        sessions.push(("p2", plain_titled(&mut fixture, &project, "p2")));
        let c = orchestrator_titled(&mut fixture, &project, "C");
        sessions.push(("c1", child_titled(&mut fixture, &project, &c, "c1")));
        sessions.push(("C", c));
        Self {
            dirs: (dir, other_dir),
            fixture,
            project,
            elsewhere,
            sessions,
        }
    }

    fn id(&self, title: &str) -> SessionId {
        self.sessions
            .iter()
            .find(|(known, _)| *known == title)
            .map(|(_, id)| id.clone())
            .unwrap()
    }

    fn stored(&self) -> Vec<String> {
        stored_titles(&self.fixture.store, &self.project)
    }

    fn saves(&self) -> usize {
        self.fixture.store.session_saves(&self.project)
    }

    fn saves_elsewhere(&self) -> usize {
        self.fixture.store.session_saves(&self.elsewhere)
    }
}

/// After "B" was deleted: every survivor, also those behind it, is found as itself, and an
/// event of one of them changes that session and no other.
fn survivors_of_the_middle_delete_are_themselves(crowd: &mut Crowd) {
    // Every survivor, also those behind the removed ones, is found as itself.
    for title in ["A", "a1", "p1", "p2", "C", "c1"] {
        let found = crowd.fixture.app.session(&crowd.id(title)).unwrap();
        assert_eq!((&found.id, found.title.as_str()), (&crowd.id(title), title));
    }
    assert!(crowd.fixture.app.session(&crowd.id("B")).is_err());
    assert!(crowd.fixture.app.session(&crowd.id("b1")).is_err());
    // An event of a session behind them lands on exactly that session.
    let untouched: Vec<Status> = ["A", "a1", "C"]
        .iter()
        .map(|title| saved(&crowd.fixture.store, &crowd.project, &crowd.id(title)).status)
        .collect();
    for title in ["p2", "p1"] {
        crowd.fixture.app.select_session(crowd.id(title)).unwrap();
        crowd.fixture.app.submit_prompt("go").unwrap();
        answer_files(&mut crowd.fixture);
    }
    let status = |crowd: &Crowd, title: &str| {
        saved(&crowd.fixture.store, &crowd.project, &crowd.id(title)).status
    };
    for title in ["p2", "p1"] {
        assert_eq!(status(crowd, title), Status::Running, "{title}");
    }
    let now: Vec<Status> = ["A", "a1", "C"]
        .iter()
        .map(|title| status(crowd, title))
        .collect();
    assert_eq!(now, untouched);
    let ending = crowd.id("p2");
    send(
        &mut crowd.fixture,
        &ending,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    assert_ne!(status(crowd, "p2"), Status::Running);
    assert_eq!(status(crowd, "p1"), Status::Running);
    let now: Vec<Status> = ["A", "a1", "C"]
        .iter()
        .map(|title| status(crowd, title))
        .collect();
    assert_eq!(now, untouched);
}

#[test]
fn the_sessions_of_a_project_keep_their_order_after_families_at_every_place_are_deleted() {
    let mut crowd = Crowd::new();
    let all = ["A", "a1", "p1", "B", "b1", "p2", "C", "c1"];
    assert_eq!(crowd.stored(), strings(&all));
    let before = tree_titles(&crowd.fixture.app, &crowd.project);
    // All of them were last active at the same time, so the later one is shown first.
    assert_eq!(
        before,
        strings(&["C", "c1", "p2", "B", "b1", "p1", "A", "a1"])
    );
    let elsewhere = crowd.saves_elsewhere();

    // The family in the middle: one save, without it, in the order of adding.
    let saves = crowd.saves();
    crowd.fixture.app.delete(crowd.id("B"), &[]).unwrap();
    assert_eq!(crowd.saves(), saves + 1);
    assert_eq!(crowd.stored(), strings(&["A", "a1", "p1", "p2", "C", "c1"]));
    let kept: Vec<String> = before
        .iter()
        .filter(|title| !["B", "b1"].contains(&title.as_str()))
        .cloned()
        .collect();
    assert_eq!(tree_titles(&crowd.fixture.app, &crowd.project), kept);
    survivors_of_the_middle_delete_are_themselves(&mut crowd);

    // A session that stood behind the removed ones is found and changed in place.
    let saves = crowd.saves();
    crowd
        .fixture
        .app
        .rename_session(crowd.id("p2"), "p2 renamed")
        .unwrap();
    assert_eq!(crowd.saves(), saves + 1);
    assert_eq!(
        crowd.stored(),
        strings(&["A", "a1", "p1", "p2 renamed", "C", "c1"])
    );
    let saves = crowd.saves();
    crowd.fixture.app.toggle_children(crowd.id("C")).unwrap();
    assert_eq!(crowd.saves(), saves + 1);
    let saved_c = saved(&crowd.fixture.store, &crowd.project, &crowd.id("C"));
    assert_eq!(saved_c.children, Fold::Open);
    assert_eq!(crowd.stored().len(), 6);

    // The family at the start.
    let saves = crowd.saves();
    crowd.fixture.app.delete(crowd.id("A"), &[]).unwrap();
    assert_eq!(crowd.saves(), saves + 1);
    assert_eq!(crowd.stored(), strings(&["p1", "p2 renamed", "C", "c1"]));
    let saves = crowd.saves();
    crowd
        .fixture
        .app
        .rename_session(crowd.id("c1"), "c1 renamed")
        .unwrap();
    assert_eq!(crowd.saves(), saves + 1);
    assert_eq!(
        crowd.stored(),
        strings(&["p1", "p2 renamed", "C", "c1 renamed"])
    );

    // The family at the end.
    let saves = crowd.saves();
    crowd.fixture.app.delete(crowd.id("C"), &[]).unwrap();
    assert_eq!(crowd.saves(), saves + 1);
    assert_eq!(crowd.stored(), strings(&["p1", "p2 renamed"]));
    crowd
        .fixture
        .app
        .rename_session(crowd.id("p2"), "p2 again")
        .unwrap();
    assert_eq!(crowd.stored(), strings(&["p1", "p2 again"]));

    // A session added afterwards is found and saved last.
    let added = crowd
        .fixture
        .app
        .new_session(crowd.project.clone(), Scope::Project)
        .unwrap();
    assert_eq!(crowd.stored().len(), 3);
    assert_eq!(
        crowd.stored().last().map(String::as_str),
        Some(NEW_SESSION_TITLE)
    );
    let saves = crowd.saves();
    crowd
        .fixture
        .app
        .rename_session(added.clone(), "added")
        .unwrap();
    assert_eq!(crowd.saves(), saves + 1);
    assert_eq!(crowd.stored(), strings(&["p1", "p2 again", "added"]));
    let tree = tree_titles(&crowd.fixture.app, &crowd.project);
    assert_eq!(tree.len(), 3);
    assert!(tree.contains(&"added".to_owned()));

    // The other project saw none of it.
    assert_eq!(crowd.saves_elsewhere(), elsewhere);
    assert_eq!(
        stored_titles(&crowd.fixture.store, &crowd.elsewhere),
        strings(&["other"])
    );
}

#[test]
fn a_deleted_session_is_unknown_to_every_way_of_asking_for_it() {
    let mut crowd = Crowd::new();
    crowd.fixture.app.delete(crowd.id("A"), &[]).unwrap();
    let saves = crowd.saves();

    for title in ["A", "a1"] {
        let gone = crowd.id(title);
        let app = &mut crowd.fixture.app;
        assert!(matches!(
            app.rename_session(gone.clone(), "x"),
            Err(AppError::UnknownSession(id)) if id == gone
        ));
        assert!(matches!(
            app.toggle_children(gone.clone()),
            Err(AppError::UnknownSession(id)) if id == gone
        ));
        assert!(matches!(
            app.select_session(gone.clone()),
            Err(AppError::UnknownSession(id)) if id == gone
        ));
        assert!(matches!(
            app.archive(gone.clone()),
            Err(AppError::UnknownSession(id)) if id == gone
        ));
        assert!(matches!(
            app.restore(gone.clone()),
            Err(AppError::UnknownSession(id)) if id == gone
        ));
        assert!(matches!(
            app.delete(gone.clone(), &[]),
            Err(AppError::UnknownSession(id)) if id == gone
        ));
    }

    assert_eq!(crowd.saves(), saves);
    assert_eq!(crowd.stored(), strings(&["p1", "B", "b1", "p2", "C", "c1"]));
}

#[test]
fn archiving_and_restoring_keep_the_order_and_save_once_each() {
    let mut crowd = Crowd::new();
    let all = strings(&["A", "a1", "p1", "B", "b1", "p2", "C", "c1"]);
    let live = tree_titles(&crowd.fixture.app, &crowd.project);
    let elsewhere = crowd.saves_elsewhere();

    let saves = crowd.saves();
    crowd.fixture.app.archive(crowd.id("B")).unwrap();
    assert_eq!(crowd.saves(), saves + 1);
    assert_eq!(crowd.stored(), all);
    assert_eq!(
        stored_archived_titles(&crowd.fixture.store, &crowd.project),
        strings(&["B", "b1"])
    );
    assert_eq!(
        tree_archived_titles(&crowd.fixture.app, &crowd.project),
        strings(&["B", "b1"])
    );
    let still_live: Vec<String> = live
        .iter()
        .filter(|title| !["B", "b1"].contains(&title.as_str()))
        .cloned()
        .collect();
    assert_eq!(tree_titles(&crowd.fixture.app, &crowd.project), still_live);

    // Something added while the family is archived goes last.
    let added = plain_titled(&mut crowd.fixture, &crowd.project, "added");
    let mut with_added = all.clone();
    with_added.push("added".to_owned());
    assert_eq!(crowd.stored(), with_added);

    let saves = crowd.saves();
    crowd.fixture.app.restore(crowd.id("B")).unwrap();
    assert_eq!(crowd.saves(), saves + 1);
    assert_eq!(crowd.stored(), with_added);
    assert!(stored_archived_titles(&crowd.fixture.store, &crowd.project).is_empty());
    assert!(tree_archived_titles(&crowd.fixture.app, &crowd.project).is_empty());
    let mut live_again = live.clone();
    live_again.push("added".to_owned());
    let mut shown = tree_titles(&crowd.fixture.app, &crowd.project);
    shown.sort();
    live_again.sort();
    assert_eq!(shown, live_again);

    // A session behind the restored family is still found.
    crowd
        .fixture
        .app
        .rename_session(added, "added too")
        .unwrap();
    assert_eq!(crowd.stored().last().map(String::as_str), Some("added too"));

    // The family at the start, then a delete of the one archived.
    crowd.fixture.app.archive(crowd.id("A")).unwrap();
    assert_eq!(
        stored_archived_titles(&crowd.fixture.store, &crowd.project),
        strings(&["A", "a1"])
    );
    crowd.fixture.app.delete(crowd.id("A"), &[]).unwrap();
    assert_eq!(
        crowd.stored(),
        strings(&["p1", "B", "b1", "p2", "C", "c1", "added too"])
    );
    assert_eq!(crowd.saves_elsewhere(), elsewhere);
}

/// A project of two repositories with the orchestrators "A" and "B", the plain sessions "p1"
/// and "p2" and the children below them added interleaved, in this order of adding:
/// A, p1, a1, B, a2, b1, a2g (a child of a2), p2, a1g (a child of a1).
struct Tangle {
    _dir: TempDir,
    fixture: Fixture,
    project: ProjectId,
    sessions: Vec<(&'static str, SessionId)>,
}

impl Tangle {
    fn new() -> Self {
        let dir = project_dir(&["api", "web"]);
        let mut fixture = fixture();
        let project = fixture.open(&at(dir.path()));
        let mut sessions = Vec::new();
        let a = orchestrator_titled(&mut fixture, &project, "A");
        sessions.push(("p1", plain_titled(&mut fixture, &project, "p1")));
        let a1 = child_titled(&mut fixture, &project, &a, "a1");
        let b = orchestrator_titled(&mut fixture, &project, "B");
        let a2 = child_titled(&mut fixture, &project, &a, "a2");
        sessions.push(("b1", child_titled(&mut fixture, &project, &b, "b1")));
        sessions.push(("a2g", child_titled(&mut fixture, &project, &a2, "a2g")));
        sessions.push(("p2", plain_titled(&mut fixture, &project, "p2")));
        sessions.push(("a1g", child_titled(&mut fixture, &project, &a1, "a1g")));
        sessions.extend([("A", a), ("a1", a1), ("B", b), ("a2", a2)]);
        Self {
            _dir: dir,
            fixture,
            project,
            sessions,
        }
    }

    fn id(&self, title: &str) -> SessionId {
        self.sessions
            .iter()
            .find(|(known, _)| *known == title)
            .map(|(_, id)| id.clone())
            .unwrap()
    }

    /// The ids of `titles`, in that order.
    fn ids(&self, titles: &[&str]) -> Vec<SessionId> {
        titles.iter().map(|title| self.id(title)).collect()
    }

    /// Lets the session run a turn, so that an archive has to stop it.
    fn run(&mut self, title: &str) {
        let session = self.id(title);
        self.fixture.app.select_session(session).unwrap();
        self.fixture.app.submit_prompt("go").unwrap();
        answer_files(&mut self.fixture);
    }
}

#[test]
fn a_delete_takes_a_family_depth_first_whatever_stands_between_its_members() {
    let mut tangle = Tangle::new();
    assert_eq!(
        stored_titles(&tangle.fixture.store, &tangle.project),
        strings(&["A", "p1", "a1", "B", "a2", "b1", "a2g", "p2", "a1g"])
    );

    tangle.fixture.app.delete(tangle.id("A"), &[]).unwrap();

    assert_eq!(
        closed(&tangle.fixture.backend),
        tangle.ids(&["A", "a1", "a1g", "a2", "a2g"])
    );
    assert_eq!(
        stored_titles(&tangle.fixture.store, &tangle.project),
        strings(&["p1", "B", "b1", "p2"])
    );
    for gone in ["A", "a1", "a1g", "a2", "a2g"] {
        assert!(!tangle.fixture.store.has_records(&tangle.id(gone)));
        assert!(matches!(
            tangle.fixture.app.select_session(tangle.id(gone)),
            Err(AppError::UnknownSession(_))
        ));
    }
    for kept in ["p1", "B", "b1", "p2"] {
        let found = tangle.fixture.app.session(&tangle.id(kept)).unwrap();
        assert_eq!((&found.id, found.title.as_str()), (&tangle.id(kept), kept));
        tangle.fixture.app.select_session(tangle.id(kept)).unwrap();
    }
}

#[test]
fn deleting_the_other_family_closes_only_its_members_in_family_order() {
    let mut tangle = Tangle::new();

    tangle.fixture.app.delete(tangle.id("B"), &[]).unwrap();

    assert_eq!(closed(&tangle.fixture.backend), tangle.ids(&["B", "b1"]));
    assert_eq!(
        stored_titles(&tangle.fixture.store, &tangle.project),
        strings(&["A", "p1", "a1", "a2", "a2g", "p2", "a1g"])
    );
}

#[test]
fn an_archive_takes_the_family_and_stops_its_turns_in_the_order_of_the_list() {
    let mut tangle = Tangle::new();
    for title in ["p1", "A", "a1", "a2", "a2g", "a1g", "b1"] {
        tangle.run(title);
    }
    let before = tangle.fixture.backend.calls().len();

    tangle.fixture.app.archive(tangle.id("A")).unwrap();

    let stopped: Vec<SessionId> = tangle.fixture.backend.calls()[before..]
        .iter()
        .filter_map(|call| match call {
            Call::Cancel { session } => Some(session.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(stopped, tangle.ids(&["A", "a1", "a2", "a2g", "a1g"]));
    assert_eq!(
        stored_archived_titles(&tangle.fixture.store, &tangle.project),
        strings(&["A", "a1", "a2", "a2g", "a1g"])
    );
    assert_eq!(
        stored_titles(&tangle.fixture.store, &tangle.project),
        strings(&["A", "p1", "a1", "B", "a2", "b1", "a2g", "p2", "a1g"])
    );
    let mut shown = tree_archived_titles(&tangle.fixture.app, &tangle.project);
    shown.sort();
    assert_eq!(shown, strings(&["A", "a1", "a1g", "a2", "a2g"]));
}

#[test]
fn restoring_takes_every_member_of_the_family_back_and_no_other() {
    let mut tangle = Tangle::new();
    tangle.fixture.app.archive(tangle.id("B")).unwrap();
    tangle.fixture.app.archive(tangle.id("A")).unwrap();
    assert_eq!(
        stored_archived_titles(&tangle.fixture.store, &tangle.project).len(),
        7
    );

    tangle.fixture.app.restore(tangle.id("A")).unwrap();

    assert_eq!(
        stored_archived_titles(&tangle.fixture.store, &tangle.project),
        strings(&["B", "b1"])
    );
}

#[test]
fn deleting_a_family_that_holds_the_current_session_deselects_it_another_delete_does_not() {
    let mut tangle = Tangle::new();
    let [a, b, p1, p2, a2g] = ["A", "B", "p1", "p2", "a2g"].map(|title| tangle.id(title));
    let app = &mut tangle.fixture.app;
    app.select_session(a2g.clone()).unwrap();

    app.delete(b, &[]).unwrap();
    assert_eq!(app.current_session(), Some(a2g));
    assert!(app.session_view().is_some());

    app.delete(a, &[]).unwrap();
    assert_eq!(app.current_session(), None);
    assert!(app.session_view().is_none());

    app.select_session(p1.clone()).unwrap();
    app.delete(p2, &[]).unwrap();
    assert_eq!(app.current_session(), Some(p1.clone()));
    app.delete(p1, &[]).unwrap();
    assert_eq!(app.current_session(), None);
}

#[test]
fn closing_a_project_deselects_only_a_current_session_of_that_project() {
    let mut crowd = Crowd::new();
    let other = crowd
        .fixture
        .app
        .tree()
        .projects
        .iter()
        .find(|node| node.id == crowd.elsewhere)
        .map(|node| node.sessions[0].id.clone())
        .unwrap();
    let app = &mut crowd.fixture.app;

    // The current session of the other project stays.
    app.select_session(other.clone()).unwrap();
    app.close_project(crowd.project.clone()).unwrap();
    assert_eq!(app.current_session(), Some(other.clone()));

    // The current session of the closed project goes, and reopening does not bring it back.
    let root = at(crowd.dirs.0.path());
    crowd.fixture.open(&root);
    let app = &mut crowd.fixture.app;
    app.select_session(crowd.sessions[0].1.clone()).unwrap();
    app.close_project(crowd.elsewhere.clone()).unwrap();
    assert_eq!(app.current_session(), Some(crowd.sessions[0].1.clone()));
    app.close_project(crowd.project.clone()).unwrap();
    assert_eq!(app.current_session(), None);
    assert!(app.session_view().is_none());
    crowd.fixture.open(&root);
    assert_eq!(crowd.fixture.app.current_session(), None);
}

#[test]
fn what_a_deleted_family_still_sends_is_refused_however_much_happens_after() {
    let mut tangle = Tangle::new();
    let family = ["A", "a1", "a1g", "a2", "a2g"];
    tangle.fixture.app.delete(tangle.id("A"), &[]).unwrap();
    // Later changes of the lists must not make a deleted id known again.
    let added = tangle
        .fixture
        .app
        .new_session(tangle.project.clone(), Scope::Project)
        .unwrap();
    tangle.fixture.app.delete(tangle.id("p2"), &[]).unwrap();
    tangle.fixture.app.archive(tangle.id("B")).unwrap();
    tangle.fixture.app.restore(tangle.id("B")).unwrap();
    tangle.fixture.app.rename_session(added, "added").unwrap();
    let calls = tangle.fixture.backend.calls().len();

    for title in family {
        let gone = tangle.id(title);
        for update in [
            AgentUpdate::AgentText("late".into()),
            AgentUpdate::TurnEnded(StopReason::EndTurn),
        ] {
            tangle
                .fixture
                .app
                .apply_event(BackendEvent::Update {
                    session: gone.clone(),
                    update,
                })
                .unwrap();
        }
        tangle
            .fixture
            .app
            .apply_event(BackendEvent::SessionClosed {
                session: gone.clone(),
                error: SessionFailure::AgentExited,
            })
            .unwrap();
        let answer = crate::app::test_support::call_session_tool(
            &mut tangle.fixture,
            &gone,
            crate::tool_call::SessionTool::Rename {
                title: "late".into(),
                session: None,
            },
        );
        assert_eq!(answer, Err("the session was deleted".to_owned()));
        assert!(!tangle.fixture.store.has_records(&gone));
    }

    assert_eq!(tangle.fixture.backend.calls().len(), calls);
    assert_eq!(
        stored_titles(&tangle.fixture.store, &tangle.project),
        strings(&["p1", "B", "b1", "added"])
    );
}

#[test]
fn projects_are_saved_in_the_order_they_were_opened_whatever_is_closed_reopened_or_toggled() {
    let dirs = [project_dir(&[]), project_dir(&[]), project_dir(&[])];
    let mut fixture = fixture_with(MemoryStore::held());
    let ids: Vec<ProjectId> = dirs
        .iter()
        .map(|dir| fixture.open(&at(dir.path())))
        .collect();
    let stored = |fixture: &Fixture| -> Vec<ProjectId> {
        fixture
            .store
            .load_projects()
            .unwrap()
            .into_iter()
            .map(|project| project.id)
            .collect()
    };
    let shown = |fixture: &Fixture| -> Vec<ProjectId> {
        fixture
            .app
            .tree()
            .projects
            .into_iter()
            .map(|node| node.id)
            .collect()
    };
    assert_eq!(stored(&fixture), ids);
    assert_eq!(shown(&fixture), ids);

    // Each of them saves the list once.
    fixture.app.close_project(ids[1].clone()).unwrap();
    assert_eq!(fixture.store.held_commands(), 1);
    assert_eq!(stored(&fixture), ids);
    assert_eq!(shown(&fixture), [ids[0].clone(), ids[2].clone()]);

    fixture.app.toggle_project(ids[2].clone()).unwrap();
    assert_eq!(fixture.store.held_commands(), 1);
    assert_eq!(stored(&fixture), ids);
    assert_eq!(fixture.store.load_projects().unwrap()[2].fold, Fold::Folded);

    fixture.open(&at(dirs[1].path()));
    assert_eq!(fixture.store.held_commands(), 1);
    assert_eq!(stored(&fixture), ids);
    assert_eq!(shown(&fixture), ids);
    assert!(!fixture.store.load_projects().unwrap()[1].closed);

    // A project opened afterwards stands last, and every earlier one is still found.
    let late = project_dir(&[]);
    let added = fixture.open(&at(late.path()));
    let mut all = ids.clone();
    all.push(added);
    assert_eq!(stored(&fixture), all);
    assert_eq!(shown(&fixture), all);
    fixture.app.close_project(ids[0].clone()).unwrap();
    fixture.app.toggle_project(ids[0].clone()).unwrap();
    fixture.store.release();
    assert_eq!(stored(&fixture), all);

    // A project nobody knows saves nothing.
    let ghost = ProjectId::new();
    assert!(matches!(
        fixture.app.toggle_project(ghost.clone()),
        Err(AppError::UnknownProject(id)) if id == ghost
    ));
    assert!(matches!(
        fixture.app.close_project(ghost.clone()),
        Err(AppError::UnknownProject(id)) if id == ghost
    ));
    assert_eq!(fixture.store.held_commands(), 0);
}

#[test]
fn a_change_saves_the_list_of_the_sessions_project_once_with_the_change_in_it() {
    let mut crowd = Crowd::new();
    let elsewhere = crowd.saves_elsewhere();
    let saves = crowd.saves();

    crowd.fixture.app.toggle_children(crowd.id("b1")).unwrap();

    assert_eq!(crowd.saves(), saves + 1);
    assert_eq!(crowd.saves_elsewhere(), elsewhere);
    let toggled = saved(&crowd.fixture.store, &crowd.project, &crowd.id("b1"));
    assert_eq!(toggled.children, Fold::Open);
    let untouched = saved(&crowd.fixture.store, &crowd.project, &crowd.id("c1"));
    assert_eq!(untouched.children, Fold::Folded);
    assert_eq!(crowd.stored().len(), 8);

    crowd
        .fixture
        .app
        .rename_session(crowd.id("c1"), "renamed")
        .unwrap();

    assert_eq!(crowd.saves(), saves + 2);
    assert_eq!(crowd.saves_elsewhere(), elsewhere);
    assert_eq!(crowd.stored()[7], "renamed");

    // An id nobody knows changes and saves nothing, in no project.
    let ghost = SessionId::new();
    assert!(matches!(
        crowd.fixture.app.toggle_children(ghost.clone()),
        Err(AppError::UnknownSession(id)) if id == ghost
    ));
    assert!(matches!(
        crowd.fixture.app.rename_session(ghost.clone(), "x"),
        Err(AppError::UnknownSession(id)) if id == ghost
    ));
    assert_eq!(crowd.saves(), saves + 2);
    assert_eq!(crowd.saves_elsewhere(), elsewhere);
}

#[test]
fn a_reading_saves_the_folder_and_the_first_branch_only_when_they_changed() {
    let dir = project_dir(&["api"]);
    let root = dir.path();
    let mut fixture = fixture();
    let project = fixture.open(&at(root));
    let session = created_session(
        &mut fixture,
        &project,
        Scope::Repository(RepositoryId::try_from("api").unwrap()),
        Vec::new(),
    );
    fixture
        .git
        .add_repository(root.join("api"), api_repo(&at(root), on("dev"), None));
    let saves = fixture.store.session_saves(&project);

    // The first reading remembers the branch: one save, with it in.
    fixture.app.set_env_open(true);
    answer_git(&mut fixture);
    assert_eq!(fixture.store.session_saves(&project), saves + 1);
    let kept = saved(&fixture.store, &project, &session);
    assert_eq!(kept.seen_branch.as_deref(), Some("dev"));
    assert_eq!(kept.resolved_cwd, None);

    // The same reading again, and one on another branch, change nothing.
    fixture.app.check_env_git();
    answer_git(&mut fixture);
    fixture
        .git
        .add_repository(root.join("api"), api_repo(&at(root), on("main"), None));
    fixture.app.check_env_git();
    answer_git(&mut fixture);
    assert_eq!(fixture.store.session_saves(&project), saves + 1);
    let kept = saved(&fixture.store, &project, &session);
    assert_eq!(kept.seen_branch.as_deref(), Some("dev"));

    // A folder git resolves to another spelling is saved once, then not again.
    let alias = root.join("api-alias");
    fixture.git.set_toplevel(root.join("api"), &alias);
    fixture.app.check_env_git();
    answer_git(&mut fixture);
    assert_eq!(fixture.store.session_saves(&project), saves + 2);
    let kept = saved(&fixture.store, &project, &session);
    assert_eq!(kept.resolved_cwd, Some(at(alias)));
    fixture.app.check_env_git();
    answer_git(&mut fixture);
    assert_eq!(fixture.store.session_saves(&project), saves + 2);
}

#[test]
fn a_folder_and_a_branch_save_nothing_for_a_session_that_is_gone_or_works_elsewhere() {
    // The session works in a worktree, so it has no first branch to remember.
    let (mut fixture, _dir) = checked_worktree(on("feat/x"));
    let id = fixture.app.current_session().unwrap();
    let project = fixture.app.session(&id).unwrap().project.clone();
    let saves = fixture.store.session_saves(&project);

    fixture.app.remember_branch(&id, "dev".into());
    assert_eq!(fixture.store.session_saves(&project), saves);
    assert_eq!(saved(&fixture.store, &project, &id).seen_branch, None);

    // A session that is gone changes and saves nothing, in no project.
    fixture.app.keep_folder(&SessionId::new(), at("/elsewhere"));
    fixture.app.remember_branch(&SessionId::new(), "dev".into());
    assert_eq!(fixture.store.session_saves(&project), saves);

    // A folder is saved once with the session, and the same one again is not saved.
    fixture.app.keep_folder(&id, at("/elsewhere"));
    assert_eq!(fixture.store.session_saves(&project), saves + 1);
    assert_eq!(
        saved(&fixture.store, &project, &id).resolved_cwd,
        Some(at("/elsewhere"))
    );
    fixture.app.keep_folder(&id, at("/elsewhere"));
    assert_eq!(fixture.store.session_saves(&project), saves + 1);
}

/// The stored sessions "a", "b", "b1" (a child of "b"), "c" and "d" of `project`, oldest first.
fn stored_family_list(project: &Project, names: [&str; 5], first: u64) -> Vec<Session> {
    let mut sessions: Vec<Session> = names
        .iter()
        .zip(first..)
        .map(|(title, at)| stored_session(project, title, at))
        .collect();
    let parent = sessions[1].id.clone();
    sessions[2].role = Role::Child { parent };
    sessions
}

#[test]
fn sessions_loaded_at_the_start_keep_their_order_and_are_found_after_a_delete() {
    let (dir, other_dir) = (project_dir(&[]), project_dir(&[]));
    let (first, second) = (
        discovered(&at(dir.path())),
        discovered(&at(other_dir.path())),
    );
    let mine = stored_family_list(&first, ["a", "b", "b1", "c", "d"], 1);
    let theirs = stored_family_list(&second, ["w", "x", "x1", "y", "z"], 11);
    let store = MemoryStore::new();
    store
        .save_projects(&[first.clone(), second.clone()])
        .unwrap();
    store.save_sessions(first.id.clone(), &mine).unwrap();
    store.save_sessions(second.id.clone(), &theirs).unwrap();
    let mut fixture = fixture_with(store);
    let titles_of = |fixture: &Fixture, project: &ProjectId| stored_titles(&fixture.store, project);

    // The load keeps the order: in the tree, and in what the store holds.
    assert_eq!(
        tree_titles(&fixture.app, &first.id),
        strings(&["d", "c", "b", "b1", "a"])
    );
    assert_eq!(
        tree_titles(&fixture.app, &second.id),
        strings(&["z", "y", "x", "x1", "w"])
    );
    assert_eq!(
        titles_of(&fixture, &first.id),
        strings(&["a", "b", "b1", "c", "d"])
    );
    assert_eq!(
        titles_of(&fixture, &second.id),
        strings(&["w", "x", "x1", "y", "z"])
    );
    for session in mine.iter().chain(&theirs) {
        assert_eq!(
            fixture.app.session(&session.id).unwrap().title,
            session.title
        );
    }

    // A family in the middle of the first project goes: one save, without it, in order.
    let (saves, saves_other) = (
        fixture.store.session_saves(&first.id),
        fixture.store.session_saves(&second.id),
    );
    fixture.app.delete(mine[1].id.clone(), &[]).unwrap();
    assert_eq!(fixture.store.session_saves(&first.id), saves + 1);
    assert_eq!(titles_of(&fixture, &first.id), strings(&["a", "c", "d"]));
    assert_eq!(fixture.store.session_saves(&second.id), saves_other);
    assert_eq!(
        titles_of(&fixture, &second.id),
        strings(&["w", "x", "x1", "y", "z"])
    );

    // A session behind it changes in place, and so does one of the other project.
    fixture
        .app
        .rename_session(mine[4].id.clone(), "d renamed")
        .unwrap();
    assert_eq!(fixture.store.session_saves(&first.id), saves + 2);
    assert_eq!(fixture.store.session_saves(&second.id), saves_other);
    assert_eq!(
        titles_of(&fixture, &first.id),
        strings(&["a", "c", "d renamed"])
    );
    fixture
        .app
        .rename_session(theirs[3].id.clone(), "y renamed")
        .unwrap();
    assert_eq!(fixture.store.session_saves(&first.id), saves + 2);
    assert_eq!(fixture.store.session_saves(&second.id), saves_other + 1);
    assert_eq!(
        titles_of(&fixture, &second.id),
        strings(&["w", "x", "x1", "y renamed", "z"])
    );
    assert_eq!(
        titles_of(&fixture, &first.id),
        strings(&["a", "c", "d renamed"])
    );
    assert_eq!(fixture.app.session(&mine[3].id).unwrap().title, "c");
    assert_eq!(fixture.app.session(&theirs[4].id).unwrap().title, "z");

    // The deleted ids are unknown, and a session added afterwards is found and saved last.
    for gone in [&mine[1].id, &mine[2].id] {
        assert!(matches!(
            fixture.app.rename_session(gone.clone(), "x"),
            Err(AppError::UnknownSession(id)) if &id == gone
        ));
    }
    let added = fixture
        .app
        .new_session(first.id.clone(), Scope::Project)
        .unwrap();
    assert_eq!(
        titles_of(&fixture, &first.id),
        strings(&["a", "c", "d renamed", NEW_SESSION_TITLE])
    );
    fixture.app.rename_session(added, "added").unwrap();
    assert_eq!(
        titles_of(&fixture, &first.id),
        strings(&["a", "c", "d renamed", "added"])
    );
    assert_eq!(
        titles_of(&fixture, &second.id),
        strings(&["w", "x", "x1", "y renamed", "z"])
    );
}

#[test]
fn a_session_resumed_on_another_model_saves_once_with_the_value_it_ends_up_on() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let mut old = stored_session(&project, "old", 1);
    old.model = Some(ConfigValueId::new("opus"));
    let mut fixture = fixture_with(store_with(&project, std::slice::from_ref(&old)));
    select(&mut fixture.app, &fixture.store, old.id.clone());
    fixture.app.submit_prompt("again").unwrap();
    answer_files(&mut fixture);
    let saves = fixture.store.session_saves(&project.id);

    // The step that re-applies the recorded choices changes the session without saving; the
    // attach it belongs to saves the list once.
    fixture
        .app
        .apply_event(BackendEvent::SessionLoaded {
            request: load_request(&fixture.backend),
            session: old.id.clone(),
            config: vec![option(
                "model",
                ConfigCategory::Model,
                "sonnet",
                &[("sonnet", "Sonnet")],
            )],
        })
        .unwrap();

    assert_eq!(fixture.store.session_saves(&project.id), saves + 1);
    assert_eq!(
        saved(&fixture.store, &project.id, &old.id).model,
        Some(ConfigValueId::new("sonnet"))
    );
    answer_files(&mut fixture);
}

#[test]
fn the_first_prompt_of_a_session_marks_the_instructions_as_sent_and_saves_with_the_turn() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    assert!(!fixture.app.session(&session).unwrap().instructions_injected);
    let saves = fixture.store.session_saves(&project);

    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);

    assert!(fixture.app.session(&session).unwrap().instructions_injected);
    // The count is that of the whole call: the status change, the sending and what follows.
    assert_eq!(fixture.store.session_saves(&project), saves + 4);
    assert!(saved(&fixture.store, &project, &session).instructions_injected);
}

#[test]
fn the_delete_summary_tells_about_live_and_archived_sessions() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let (_, session) = finished_session(&mut fixture, &dir);
    let live = fixture.app.delete_summary(&session).unwrap();
    assert_eq!(live, fixture.app.archive_summary(&session).unwrap());
    fixture.app.archive(session.clone()).unwrap();

    let archived = fixture.app.delete_summary(&session).unwrap();

    assert_eq!(archived, live);
    let unknown = SessionId::new();
    assert!(matches!(
        fixture.app.delete_summary(&unknown),
        Err(AppError::UnknownSession(id)) if id == unknown
    ));
}

#[test]
fn the_delete_summary_tells_when_a_running_session_is_stopped() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);
    let session = fixture.app.current_session().unwrap();

    let summary = fixture.app.delete_summary(&session).unwrap();

    assert!(summary.stops);
    assert_eq!(summary.status, Status::Running);
}

/// A layer that sets only `link_opener` to `value`.
fn opener_layer(value: &str) -> SettingsLayer {
    let mut layer = SettingsLayer::default();
    layer.set(Level::Project, "link_opener", value).unwrap();
    layer
}

#[test]
fn a_session_opens_links_with_the_opener_of_its_scope() {
    let dir = project_dir(&["api", "web"]);
    let api = RepositoryId::try_from("api").unwrap();
    let web = RepositoryId::try_from("web").unwrap();
    let opened = |store: MemoryStore| {
        let (backends, default) = single_claude();
        let files = MemoryFiles::on_disk().with_settings_from(store.clone());
        let app = App::load(
            Box::new(RecordingBackend::new()),
            Box::new(store.clone()),
            Box::new(store.clone()),
            Box::new(MemoryGit::new()),
            Box::new(files.clone()),
            backends,
            default,
            GlobalSettings {
                layer: opener_layer("global-open"),
                ..GlobalSettings::default()
            },
            Box::new(crate::testing::FixedClock::default()),
        )
        .unwrap();
        let mut app = crate::app::test_support::guarded(app, &store);
        let project = crate::testing::open_project(&mut app, &files, dir.path()).unwrap();
        let sessions = [
            app.new_session(project.clone(), Scope::Project).unwrap(),
            app.new_session(project.clone(), Scope::Repository(api.clone()))
                .unwrap(),
            app.new_session(project, Scope::Repository(web.clone()))
                .unwrap(),
        ];
        sessions.map(|session| app.link_opener(&session).unwrap().to_string())
    };

    let defaults = opened(MemoryStore::new());

    assert_eq!(defaults, ["global-open", "global-open", "global-open"]);

    let mut settings = ProjectSettings {
        project: opener_layer("project-open"),
        ..ProjectSettings::default()
    };
    settings.repositories.insert(
        api.clone(),
        RepositorySettings {
            layer: opener_layer("api-open --new"),
            ..RepositorySettings::default()
        },
    );
    let store = MemoryStore::new();
    store.set_default_settings(settings);

    let openers = opened(store);

    assert_eq!(openers, ["project-open", "api-open --new", "project-open"]);
}

#[test]
fn each_project_keeps_the_settings_read_for_it() {
    let (first_dir, second_dir) = (project_dir(&[]), project_dir(&[]));
    let first = discovered(&at(first_dir.path()));
    let second = discovered(&at(second_dir.path()));
    let store = MemoryStore::new();
    store
        .save_projects(&[first.clone(), second.clone()])
        .unwrap();
    for (project, opener) in [(&first, "first-open"), (&second, "second-open")] {
        store.set_settings(
            project.id.clone(),
            ProjectSettings {
                project: opener_layer(opener),
                ..ProjectSettings::default()
            },
        );
    }
    let mut fixture = fixture_with(store);
    let in_first = fixture
        .app
        .new_session(first.id.clone(), Scope::Project)
        .unwrap();
    let in_second = fixture.app.new_session(second.id, Scope::Project).unwrap();

    let opener = |session| fixture.app.link_opener(session).unwrap().to_string();

    assert_eq!(opener(&in_first), "first-open");
    assert_eq!(opener(&in_second), "second-open");
}

#[test]
fn a_link_opener_needs_a_known_session_and_readable_settings() {
    let dir = project_dir(&[]);
    let store = MemoryStore::new();
    store.fail_next_settings_load();
    let mut fixture = fixture_with(store);
    let project = fixture.open(&at(dir.path()));
    let session = fixture.app.new_session(project, Scope::Project).unwrap();

    // The unreadable file is reported on every click, not only the first.
    for _ in 0..2 {
        let error = fixture.app.link_opener(&session).unwrap_err();
        assert!(matches!(error, AppError::Store(_)), "{error:?}");
        assert!(error.to_string().contains("simulated failure"), "{error}");
    }
    let unknown = SessionId::new();
    assert!(matches!(
        fixture.app.link_opener(&unknown),
        Err(AppError::UnknownSession(id)) if id == unknown
    ));
}

#[test]
fn a_session_opens_files_with_the_file_opener_of_its_scope() {
    let dir = project_dir(&["api"]);
    let api = RepositoryId::try_from("api").unwrap();
    let layer = |value: &str| {
        let mut layer = SettingsLayer::default();
        layer.set(Level::Project, "file_opener", value).unwrap();
        layer
    };
    let mut settings = ProjectSettings {
        project: layer("project-open {path}"),
        ..ProjectSettings::default()
    };
    settings.repositories.insert(
        api.clone(),
        RepositorySettings {
            layer: layer("api-open +{line} {path}"),
            ..RepositorySettings::default()
        },
    );
    let store = MemoryStore::new();
    store.set_default_settings(settings);
    let mut fixture = fixture_with(store);
    let project = fixture.open(&at(dir.path()));
    let in_project = fixture
        .app
        .new_session(project.clone(), Scope::Project)
        .unwrap();
    let in_api = fixture
        .app
        .new_session(project, Scope::Repository(api))
        .unwrap();

    let opener = |session| fixture.app.file_opener(session).unwrap().to_string();

    assert_eq!(opener(&in_project), "project-open {path}");
    assert_eq!(opener(&in_api), "api-open +{line} {path}");
    let unknown = SessionId::new();
    assert!(matches!(
        fixture.app.file_opener(&unknown),
        Err(AppError::UnknownSession(id)) if id == unknown
    ));
}

#[test]
fn a_file_opener_needs_readable_settings() {
    let dir = project_dir(&[]);
    let store = MemoryStore::new();
    store.fail_next_settings_load();
    let mut fixture = fixture_with(store);
    let project = fixture.open(&at(dir.path()));
    let session = fixture.app.new_session(project, Scope::Project).unwrap();

    let error = fixture.app.file_opener(&session).unwrap_err();

    assert!(matches!(error, AppError::Store(_)), "{error:?}");
}

#[test]
fn a_project_reads_its_settings_when_loaded_or_first_opened_and_never_again() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let store = store_with(&project, &[]);
    let mut fixture = fixture_with(store.clone());
    assert_eq!(store.settings_loads(), 1);
    let other = project_dir(&[]);

    let opened = fixture.open(&at(other.path()));
    fixture.app.close_project(opened).unwrap();
    fixture.open(&at(other.path()));
    fixture.open(&at(dir.path()));

    assert_eq!(store.settings_loads(), 2);
}

fn reloaded(fixture: &Fixture) -> crate::app::test_support::Guarded {
    app_on(&fixture.store, &RecordingBackend::new())
}

#[test]
fn toggling_a_project_collapses_it_and_is_saved() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));

    fixture.app.toggle_project(project.clone()).unwrap();
    assert_eq!(reloaded(&fixture).tree().projects[0].fold, Fold::Folded);

    fixture.app.toggle_project(project).unwrap();
    assert_eq!(reloaded(&fixture).tree().projects[0].fold, Fold::Open);
}

#[test]
fn toggling_an_unknown_project_fails() {
    let mut fixture = fixture();
    let unknown = ProjectId::new();
    assert!(matches!(
        fixture.app.toggle_project(unknown),
        Err(AppError::UnknownProject(_))
    ));
}

#[test]
fn toggling_children_expands_an_orchestrator_and_is_saved() {
    let dir = project_dir(&["api", "web"]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture
        .app
        .change_session(session.clone(), |session| session.last_activity = 7)
        .unwrap();
    let saves = fixture.store.session_saves(&project);

    fixture.app.toggle_children(session.clone()).unwrap();
    assert!(reloaded(&fixture).tree().projects[0].sessions[0].expanded);
    assert_eq!(fixture.store.session_saves(&project), saves + 1);
    assert_eq!(fixture.app.session(&session).unwrap().last_activity, 7);

    fixture.app.toggle_children(session).unwrap();
    assert!(!reloaded(&fixture).tree().projects[0].sessions[0].expanded);
}

#[test]
fn toggling_the_children_of_an_unknown_session_fails() {
    let mut fixture = fixture();
    assert!(matches!(
        fixture.app.toggle_children(SessionId::new()),
        Err(AppError::UnknownSession(_))
    ));
}

#[test]
fn renaming_fixes_the_title() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());

    fixture
        .app
        .rename_session(session.clone(), "  Short name ")
        .unwrap();
    send(
        &mut fixture,
        &session,
        AgentUpdate::Title("Agent title".into()),
    );

    let renamed = fixture.app.session(&session).unwrap();
    assert_eq!(renamed.title, "Short name");
    assert_eq!(renamed.title_source, crate::TitleSource::Given);
    let stored = fixture.store.load_sessions(project).unwrap();
    assert_eq!(stored[0].title, "Short name");
}

#[test]
fn a_blank_rename_keeps_the_title() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    let before = fixture.app.session(&session).unwrap().title.clone();
    let saves = fixture.store.session_saves(&project);

    fixture.app.rename_session(session.clone(), "   ").unwrap();

    let kept = fixture.app.session(&session).unwrap();
    assert_eq!(kept.title, before);
    assert_eq!(kept.title_source, crate::TitleSource::Derived);
    assert_eq!(fixture.store.session_saves(&project), saves);
}

#[test]
fn renaming_an_unknown_session_fails() {
    let mut fixture = fixture();
    assert!(matches!(
        fixture.app.rename_session(SessionId::new(), "x"),
        Err(AppError::UnknownSession(_))
    ));
    assert!(matches!(
        fixture.app.rename_session(SessionId::new(), " "),
        Err(AppError::UnknownSession(_))
    ));
}

/// A session of a fresh project whose turn ended while `background` background tasks still run.
fn ended_with_background(background: usize) -> (TempDir, Fixture, ProjectId, SessionId) {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);
    send(
        &mut fixture,
        &session,
        AgentUpdate::RunningBackground(background),
    );
    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    (dir, fixture, project, session)
}

#[test]
fn running_background_tasks_show_on_the_session_and_are_not_stored() {
    let (_dir, mut fixture, _project, session) = ended_with_background(2);

    assert_eq!(session_status(&fixture.app, &session), Status::Idle);
    assert_eq!(tree_node(&fixture.app, &session).background, 2);
    assert_eq!(fixture.app.session_view().unwrap().background, 2);
    assert_eq!(fixture.app.delete_summary(&session).unwrap().background, 2);
    let stored = fixture
        .store
        .load_records(fixture.store.project_of(&session).unwrap(), session)
        .unwrap();
    assert!(
        !stored
            .iter()
            .any(|update| matches!(update, TranscriptRecord::RunningBackground(_)))
    );
}

#[test]
fn the_count_follows_the_agent() {
    let (_dir, mut fixture, _project, session) = ended_with_background(2);
    send(&mut fixture, &session, AgentUpdate::RunningBackground(1));
    assert_eq!(tree_node(&fixture.app, &session).background, 1);
    send(&mut fixture, &session, AgentUpdate::RunningBackground(0));
    assert_eq!(tree_node(&fixture.app, &session).background, 0);
}

#[test]
fn a_closed_connection_forgets_the_background_tasks() {
    let (_dir, mut fixture, _project, session) = ended_with_background(1);
    fixture
        .app
        .apply_event(BackendEvent::SessionClosed {
            session: session.clone(),
            error: SessionFailure::AgentExited,
        })
        .unwrap();
    assert_eq!(tree_node(&fixture.app, &session).background, 0);
}

#[test]
fn a_failed_turn_hides_the_background_tasks_until_the_next_turn_ends() {
    let (_dir, mut fixture, _project, session) = ended_with_background(1);
    fixture.app.submit_prompt("again").unwrap();
    send(&mut fixture, &session, AgentUpdate::Failed("boom".into()));
    // The backend reports only changes, so the count it sent last still holds: the subagent
    // may outlive the failed turn. A failed session does not show it.
    assert_eq!(tree_node(&fixture.app, &session).background, 1);
    assert_eq!(tree_node(&fixture.app, &session).status, Status::Failed);
    assert!(!crate::view_model::at_work(Status::Failed, 1));

    fixture.app.submit_prompt("once more").unwrap();
    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    assert_eq!(tree_node(&fixture.app, &session).background, 1);
}

#[test]
fn switching_the_backend_forgets_the_background_tasks() {
    let dir = project_dir(&[]);
    let mut fixture = fixture_on(MemoryStore::new(), backends_a_and_b(), backend_id("a"));
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.submit_prompt("go").unwrap();
    send(&mut fixture, &session, AgentUpdate::RunningBackground(2));
    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );

    fixture
        .app
        .switch_backend(session.clone(), backend_id("b"))
        .unwrap();

    assert_eq!(tree_node(&fixture.app, &session).background, 0);
}

#[test]
fn archiving_a_session_whose_background_tasks_run_stops_them() {
    let (_dir, mut fixture, _project, session) = ended_with_background(1);

    fixture.app.archive(session.clone()).unwrap();

    assert_eq!(
        last_call(&fixture.backend),
        Call::Cancel {
            session: session.clone()
        }
    );
    assert!(archived(&fixture.app, &session).is_some());
}

#[test]
fn a_parent_with_a_child_running_background_tasks_shows_running() {
    let (_dir, mut fixture, project, child) = ended_with_background(1);
    let parent = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    let quiet = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    for session in [&parent, &quiet] {
        select(&mut fixture.app, &fixture.store, session.clone());
        fixture.app.submit_prompt("go").unwrap();
        answer_files(&mut fixture);
        send(
            &mut fixture,
            session,
            AgentUpdate::TurnEnded(StopReason::EndTurn),
        );
    }
    for session in [&child, &quiet] {
        fixture
            .app
            .sessions
            .update(session, |found| {
                found.role = Role::Child {
                    parent: parent.clone(),
                };
            })
            .unwrap();
    }

    assert_eq!(tree_node(&fixture.app, &parent).status, Status::Running);
    assert_eq!(
        fixture.app.delete_summary(&parent).unwrap().status,
        Status::Running
    );
    // The child running background tasks ranks with the running ones, before the newer idle one.
    let below: Vec<SessionId> = tree_node(&fixture.app, &parent)
        .children
        .iter()
        .map(|node| node.id.clone())
        .collect();
    assert_eq!(below, [child, quiet]);
}

#[test]
fn a_summary_shows_only_an_idle_session_as_running_for_a_member_below_at_work() {
    let (_dir, mut fixture, project, child) = ended_with_background(1);
    let parent = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture
        .app
        .sessions
        .update(&child, |found| {
            found.role = Role::Child {
                parent: parent.clone(),
            };
        })
        .unwrap();

    for (own, shown) in [
        (Status::Running, Status::Running),
        (Status::WaitingForYou, Status::WaitingForYou),
        (Status::Failed, Status::Failed),
        (Status::Interrupted, Status::Interrupted),
        (Status::Idle, Status::Running),
    ] {
        fixture
            .app
            .sessions
            .update(&parent, |found| found.status = own)
            .unwrap();

        let summary = fixture.app.archive_summary(&parent).unwrap();

        assert_eq!(summary.status, shown, "{own:?}");
        assert!(summary.stops, "{own:?}");
    }
}

#[test]
fn an_idle_session_with_background_tasks_of_its_own_shows_idle_and_stops_them() {
    let (_dir, fixture, _project, session) = ended_with_background(1);

    let summary = fixture.app.archive_summary(&session).unwrap();

    assert_eq!(summary.status, Status::Idle);
    assert_eq!(summary.children, 0);
    assert_eq!(summary.background, 1);
    assert!(summary.stops);
}

#[test]
fn a_session_takes_prompts_while_its_background_tasks_run() {
    let (_dir, mut fixture, _project, session) = ended_with_background(1);
    fixture.app.submit_prompt("more").unwrap();
    answer_files(&mut fixture);
    assert_eq!(last_call(&fixture.backend), prompt_call(&session, "more"));
}

fn shot() -> SentAttachment {
    SentAttachment::Image {
        name: "s.png".into(),
        copy: "1-s.png".into(),
        preview: None,
    }
}

fn prepared_shot() -> Prepared {
    Prepared {
        content: PromptContent::image("image/png", b"hi"),
        sent: shot(),
    }
}

#[test]
fn a_prepared_prompt_sends_its_content_and_records_its_attachments() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());

    fixture
        .app
        .submit_prepared(&session, "look", vec![prepared_shot()])
        .unwrap();

    answer_files(&mut fixture);

    assert_eq!(
        last_call(&fixture.backend),
        Call::Prompt {
            session: session.clone(),
            content: vec![
                PromptContent::Text("look".into()),
                PromptContent::image("image/png", b"hi"),
            ],
        }
    );
    let updates = fixture
        .store
        .load_records(fixture.store.project_of(&session).unwrap(), session)
        .unwrap();
    assert_eq!(
        updates[updates.len() - 2..],
        [
            TranscriptRecord::UserText("look".into()),
            TranscriptRecord::UserAttachments(vec![shot()]),
        ]
    );
    assert_eq!(status(&fixture.app), Status::Running);
    let entries = entries(&fixture.app);
    assert_eq!(
        entries.last(),
        Some(&Entry::User {
            text: "look".into(),
            attachments: vec![shot()],
        })
    );
}

#[test]
fn a_prepared_prompt_keeps_its_attachments_with_its_text_before_a_skipped_instruction_file() {
    let dir = project_dir(&[]);
    fs::write(dir.path().join("AGENTS.md"), [0xff, 0xfe]).unwrap();
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());

    fixture
        .app
        .submit_prepared(&session, "look", vec![prepared_shot()])
        .unwrap();

    answer_files(&mut fixture);

    let entries = entries(&fixture.app);
    assert_eq!(
        entries.first(),
        Some(&Entry::User {
            text: "look".into(),
            attachments: vec![shot()],
        })
    );
    assert!(
        matches!(entries.get(1), Some(Entry::Notice(notice)) if notice.starts_with("instruction file skipped"))
    );
    assert_eq!(entries.len(), 2);
}

#[test]
fn a_prepared_prompt_goes_to_the_named_session_not_the_current_one() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let first = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    let second = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    assert_eq!(fixture.app.current_session(), Some(second.clone()));

    fixture
        .app
        .submit_prepared(&first, "look", vec![prepared_shot()])
        .unwrap();

    answer_files(&mut fixture);

    assert!(matches!(
        last_call(&fixture.backend),
        Call::Prompt { session, .. } if session == first
    ));
    let first_updates = fixture
        .store
        .load_records(fixture.store.project_of(&first).unwrap(), first)
        .unwrap();
    assert!(first_updates.contains(&TranscriptRecord::UserText("look".into())));
    let second_updates = fixture
        .store
        .load_records(fixture.store.project_of(&second).unwrap(), second)
        .unwrap();
    assert!(!second_updates.contains(&TranscriptRecord::UserText("look".into())));
}

#[test]
fn a_prepared_prompt_for_a_session_in_a_turn_is_refused_and_records_nothing() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);
    let calls = fixture.backend.calls();
    let updates = fixture
        .store
        .load_records(fixture.store.project_of(&session).unwrap(), session.clone())
        .unwrap();

    let refused = fixture
        .app
        .submit_prepared(&session, "more", vec![prepared_shot()]);

    assert!(matches!(refused, Err(AppError::TurnInProgress)));
    assert_eq!(fixture.backend.calls(), calls);
    assert_eq!(
        fixture
            .store
            .load_records(fixture.store.project_of(&session).unwrap(), session)
            .unwrap(),
        updates
    );
}

#[test]
fn a_prepared_prompt_without_attachments_records_only_its_text() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());

    fixture
        .app
        .submit_prepared(&session, "just text", Vec::new())
        .unwrap();

    answer_files(&mut fixture);

    assert_eq!(
        last_call(&fixture.backend),
        prompt_call(&session, "just text")
    );
    let updates = fixture
        .store
        .load_records(fixture.store.project_of(&session).unwrap(), session)
        .unwrap();
    assert_eq!(
        updates.last(),
        Some(&TranscriptRecord::UserText("just text".into()))
    );
    assert!(
        !updates
            .iter()
            .any(|update| matches!(update, TranscriptRecord::UserAttachments(_)))
    );
}

#[test]
fn an_empty_prepared_prompt_is_ignored() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    let calls = fixture.backend.calls();

    fixture
        .app
        .submit_prepared(&session, "  ", Vec::new())
        .unwrap();

    answer_files(&mut fixture);

    assert_eq!(fixture.backend.calls(), calls);
    assert_eq!(status(&fixture.app), Status::Idle);
}

#[test]
fn a_prepared_prompt_with_only_attachments_is_sent() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());

    fixture
        .app
        .submit_prepared(&session, "", vec![prepared_shot()])
        .unwrap();

    answer_files(&mut fixture);

    assert_eq!(status(&fixture.app), Status::Running);
    let updates = fixture
        .store
        .load_records(fixture.store.project_of(&session).unwrap(), session)
        .unwrap();
    assert_eq!(
        updates.last(),
        Some(&TranscriptRecord::UserAttachments(vec![shot()]))
    );
}

#[test]
fn the_view_model_names_the_attachment_folder() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());

    assert_eq!(
        fixture.app.session_view().unwrap().attachment_dir,
        Some(PathBuf::from(format!("/memory/{session}/attachments")))
    );
    assert_eq!(
        fixture.app.attachment_dir(&session).unwrap(),
        PathBuf::from(format!("/memory/{session}/attachments"))
    );
}

#[test]
fn an_unknown_sessions_attachment_folder_is_an_error() {
    let fixture = fixture();
    let unknown = SessionId::new();

    let folder = fixture.app.attachment_dir(&unknown);

    assert!(matches!(folder, Err(AppError::UnknownSession(id)) if id == unknown));
}

/// A fixture with a project whose repository `api` holds a new, current, created session
/// with the workspace `make` returns for the project folder, the folder, and the session's id.
/// A worktree session runs in its worktree.
fn repository_session_with(
    make: impl FnOnce(&MachinePath) -> Workspace,
) -> (Fixture, TempDir, SessionId) {
    let dir = project_dir(&["api"]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let repository = RepositoryId::try_from("api").unwrap();
    let id = created_session(
        &mut fixture,
        &project,
        Scope::Repository(repository),
        Vec::new(),
    );
    let workspace = make(&at(dir.path()));
    fixture
        .app
        .sessions
        .update(&id, |session| {
            if let Workspace::Worktree { path, .. } = &workspace {
                session.cwd.clone_from(path);
            }
            session.workspace = workspace;
        })
        .unwrap();
    (fixture, dir, id)
}

#[test]
fn env_view_of_a_repository_session_has_a_git_card_with_its_saved_setup() {
    let workspace = Workspace::Worktree {
        branch: "feat/x".into(),
        base: "main".into(),
        fetched: true,
        path: at("/elsewhere/api-feat-x"),
    };
    let (fixture, _dir, _) = repository_session_with(|_| workspace.clone());

    let card = fixture.app.env_view().unwrap().git.unwrap();

    assert_eq!(card.repository, "api");
    assert_eq!(card.workspace, workspace);
    assert_eq!(card.expected.as_deref(), Some("feat/x"));
    assert!(!card.expected_seen);
    assert_eq!(card.live, crate::LiveGit::NotChecked);
    assert!(card.outside.is_empty());
}

#[test]
fn env_view_of_a_checked_out_session_expects_the_branch_it_first_saw() {
    let (mut fixture, _dir, id) = repository_session_with(|_| Workspace::CheckedOut);
    assert_eq!(fixture.app.env_view().unwrap().git.unwrap().expected, None);

    fixture
        .app
        .sessions
        .update(&id, |session| session.seen_branch = Some("dev".into()))
        .unwrap();
    let card = fixture.app.env_view().unwrap().git.unwrap();

    assert_eq!(card.expected.as_deref(), Some("dev"));
    assert!(card.expected_seen);
}

#[test]
fn env_view_of_a_project_session_has_no_git_card() {
    let dir = project_dir(&["api"]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    fixture.app.new_session(project, Scope::Project).unwrap();

    assert_eq!(fixture.app.env_view().unwrap().git, None);
}

#[test]
fn a_project_session_in_a_repository_folder_reads_that_repository() {
    let dir = project_dir(&[]);
    fs::create_dir_all(dir.path().join(".git")).unwrap();
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    created_session(&mut fixture, &project, Scope::Project, Vec::new());
    let root = at(dir.path());
    let worktree = WorktreeInfo {
        path: root.clone(),
        head: on("main"),
        prunable: false,
    };
    let info = RepoInfo {
        worktrees: vec![worktree],
        branches: Vec::new(),
        remote_branches: Vec::new(),
    };
    fixture.git.add_repository(root.clone(), info);
    fixture.git.set_changes(&root, 3);

    fixture.app.set_env_open(true);
    answer_git(&mut fixture);

    let card = git_card(&fixture);
    let name = root.file_name().unwrap().to_string_lossy().into_owned();
    assert_eq!(card.repository, name);
    assert_eq!(
        card.live,
        crate::LiveGit::Read {
            head: on("main"),
            uncommitted: 3
        }
    );
    assert_eq!(card.expected.as_deref(), Some("main"));
}

/// The worktree `api-feat-x` in the project folder `root`, on the new branch `feat/x`.
fn feat_x_worktree(root: &MachinePath) -> Workspace {
    Workspace::Worktree {
        branch: "feat/x".into(),
        base: "main".into(),
        fetched: false,
        path: root.join("api-feat-x"),
    }
}

/// What `Inspect` answers for `root/api`: the main checkout with `main` and, when given, the
/// worktree `root/api-feat-x` with `worktree`.
fn api_repo(root: &MachinePath, main: Head, worktree: Option<Head>) -> RepoInfo {
    let mut worktrees = vec![WorktreeInfo {
        path: root.join("api"),
        head: main,
        prunable: false,
    }];
    worktrees.extend(worktree.map(|head| WorktreeInfo {
        path: root.join("api-feat-x"),
        head,
        prunable: false,
    }));
    RepoInfo {
        worktrees,
        branches: Vec::new(),
        remote_branches: Vec::new(),
    }
}

/// Feeds every git answer waiting in the fake to the app.
fn answer_git(fixture: &mut Fixture) {
    for event in fixture.git.answer() {
        fixture.app.apply_git_event(event).unwrap();
    }
}

fn git_card(fixture: &Fixture) -> crate::GitCardView {
    fixture.app.env_view().unwrap().git.unwrap()
}

fn on(name: &str) -> Head {
    Head::Branch(name.into())
}

/// A worktree session on `feat/x` whose worktree has `head`, with Env opened and answered.
fn checked_worktree(head: Head) -> (Fixture, TempDir) {
    let (mut fixture, dir, _) = repository_session_with(feat_x_worktree);
    let root = dir.path();
    fixture.git.add_repository(
        root.join("api"),
        api_repo(&at(root), on("main"), Some(head)),
    );
    fixture.git.set_changes(root.join("api-feat-x"), 2);
    fixture.app.set_env_open(true);
    answer_git(&mut fixture);
    (fixture, dir)
}

#[test]
fn opening_env_checks_the_sessions_branch_and_changes() {
    let (mut fixture, dir, _) = repository_session_with(feat_x_worktree);
    let root = dir.path();
    fixture.git.add_repository(
        root.join("api"),
        api_repo(&at(root), on("main"), Some(on("feat/x"))),
    );
    fixture.git.set_changes(root.join("api-feat-x"), 2);

    fixture.app.set_env_open(true);
    assert_eq!(git_card(&fixture).live, crate::LiveGit::Checking);
    answer_git(&mut fixture);

    let card = git_card(&fixture);
    assert_eq!(
        card.live,
        crate::LiveGit::Read {
            head: on("feat/x"),
            uncommitted: 2
        }
    );
    assert_eq!(card.branch_drift(), None);
}

#[test]
fn a_switched_branch_is_drift() {
    let (fixture, _dir) = checked_worktree(on("main"));
    assert_eq!(git_card(&fixture).branch_drift().as_deref(), Some("main"));
}

#[test]
fn a_detached_head_is_drift() {
    let (fixture, _dir) = checked_worktree(Head::Detached("abc1234def0".into()));
    assert_eq!(
        git_card(&fixture).branch_drift().as_deref(),
        Some("(detached at abc1234)")
    );
}

#[test]
fn a_checked_out_session_remembers_the_first_branch_it_saw() {
    let (mut fixture, dir, id) = repository_session_with(|_| Workspace::CheckedOut);
    let root = dir.path();
    fixture
        .git
        .add_repository(root.join("api"), api_repo(&at(root), on("dev"), None));
    fixture.app.set_env_open(true);
    answer_git(&mut fixture);

    let card = git_card(&fixture);
    assert_eq!(card.expected.as_deref(), Some("dev"));
    assert!(card.expected_seen);
    assert_eq!(card.branch_drift(), None);
    let project = fixture.app.sessions.all()[0].project.clone();
    let saved = fixture.store.load_sessions(project).unwrap();
    let saved = saved.iter().find(|s| s.id == id).unwrap();
    assert_eq!(saved.seen_branch.as_deref(), Some("dev"));

    fixture
        .git
        .add_repository(root.join("api"), api_repo(&at(root), on("main"), None));
    fixture.app.check_env_git();
    answer_git(&mut fixture);
    let card = git_card(&fixture);
    assert_eq!(card.expected.as_deref(), Some("dev"));
    assert_eq!(card.branch_drift().as_deref(), Some("main"));
}

#[test]
fn a_missing_worktree_fails_the_check_with_a_reason() {
    let (mut fixture, dir, _) = repository_session_with(feat_x_worktree);
    let root = dir.path();
    fixture
        .git
        .add_repository(root.join("api"), api_repo(&at(root), on("main"), None));
    fixture.app.set_env_open(true);
    answer_git(&mut fixture);

    let crate::LiveGit::Failed(reason) = git_card(&fixture).live else {
        panic!("the check did not fail");
    };
    assert!(reason.contains("does not list"), "{reason}");
}

#[test]
fn a_prunable_worktree_is_not_where_the_session_works() {
    let (mut fixture, dir, _) = repository_session_with(feat_x_worktree);
    let root = dir.path();
    let mut repo = api_repo(&at(root), on("main"), Some(on("feat/x")));
    repo.worktrees[1].prunable = true;
    fixture.git.add_repository(root.join("api"), repo);
    fixture.app.set_env_open(true);
    answer_git(&mut fixture);

    assert!(matches!(git_card(&fixture).live, crate::LiveGit::Failed(_)));
}

#[test]
fn a_failed_query_is_shown() {
    let (mut fixture, dir, _) = repository_session_with(feat_x_worktree);
    let root = dir.path();
    fixture.git.add_repository(
        root.join("api"),
        api_repo(&at(root), on("main"), Some(on("feat/x"))),
    );
    fixture.git.fail_next(GitOp::Inspect, root.join("api"));
    fixture.app.set_env_open(true);
    answer_git(&mut fixture);

    assert_git_failed(&fixture);
}

#[test]
fn a_failed_changes_query_is_shown() {
    let (mut fixture, dir, _) = repository_session_with(feat_x_worktree);
    let root = dir.path();
    fixture.git.add_repository(
        root.join("api"),
        api_repo(&at(root), on("main"), Some(on("feat/x"))),
    );
    fixture
        .git
        .fail_next(GitOp::Changes, root.join("api-feat-x"));
    fixture.app.set_env_open(true);
    answer_git(&mut fixture);

    assert_git_failed(&fixture);
}

#[test]
fn a_refused_check_shows_why_on_the_card() {
    let (mut fixture, _dir, _) = repository_session_with(feat_x_worktree);
    let before = next_git_id(&mut fixture.app);
    fixture.git.refuse_next_request();

    fixture.app.set_env_open(true);

    let crate::LiveGit::Failed(reason) = git_card(&fixture).live else {
        panic!("the refused check is not shown");
    };
    assert!(reason.contains("memory git refused"), "{reason}");

    // The refused check drew its id: the next one carries the one after it.
    fixture.app.set_env_open(false);
    fixture.app.set_env_open(true);
    assert_eq!(
        only_request(&fixture.git.answer()),
        GitRequestId(before.0 + 2)
    );
}

#[test]
fn a_turn_end_whose_recheck_is_refused_shows_why_on_the_card() {
    let (mut fixture, _dir) = checked_worktree(on("feat/x"));
    let session = fixture.app.current_session().unwrap();
    let before = next_git_id(&mut fixture.app);
    fixture.git.refuse_next_request();

    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );

    assert!(matches!(git_card(&fixture).live, crate::LiveGit::Failed(_)));

    // The refused check drew its id: the next one carries the one after it.
    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    assert_eq!(
        only_request(&fixture.git.answer()),
        GitRequestId(before.0 + 2)
    );
}

#[test]
fn restoring_the_shown_session_checks_it_again() {
    let (mut fixture, dir, id) = repository_session_with(feat_x_worktree);
    let root = dir.path();
    fixture.git.add_repository(
        root.join("api"),
        api_repo(&at(root), on("main"), Some(on("feat/x"))),
    );
    fixture.app.archive(id.clone()).unwrap();
    select(&mut fixture.app, &fixture.store, id.clone());
    fixture.app.set_env_open(true);
    assert_eq!(fixture.git.waiting(), 0);

    fixture.app.restore(id).unwrap();

    assert_eq!(git_card(&fixture).live, crate::LiveGit::Checking);
    answer_git(&mut fixture);
    assert!(matches!(
        git_card(&fixture).live,
        crate::LiveGit::Read { .. }
    ));
}

#[test]
fn restoring_a_session_outside_the_shown_family_does_not_check_the_shown_one() {
    let (mut fixture, dir, shown) = repository_session_with(feat_x_worktree);
    let root = dir.path();
    fixture.git.add_repository(
        root.join("api"),
        api_repo(&at(root), on("main"), Some(on("feat/x"))),
    );
    let project = fixture.app.session(&shown).unwrap().project.clone();
    let other = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.archive(other.clone()).unwrap();
    select(&mut fixture.app, &fixture.store, shown);
    fixture.app.set_env_open(true);
    answer_git(&mut fixture);
    assert_eq!(fixture.git.waiting(), 0);

    fixture.app.restore(other.clone()).unwrap();

    assert_eq!(archived(&fixture.app, &other), None);
    assert_eq!(fixture.git.waiting(), 0);
}

#[test]
fn restoring_with_env_closed_does_not_check() {
    let (mut fixture, _dir, id) = repository_session_with(feat_x_worktree);
    fixture.app.archive(id.clone()).unwrap();
    select(&mut fixture.app, &fixture.store, id.clone());

    fixture.app.restore(id).unwrap();

    assert_eq!(fixture.git.waiting(), 0);
}

#[test]
fn deleting_a_session_forgets_its_reading() {
    let (mut fixture, _dir) = checked_worktree(on("feat/x"));
    let id = fixture.app.current_session().unwrap();
    assert!(matches!(
        git_card(&fixture).live,
        crate::LiveGit::Read { .. }
    ));

    fixture.app.delete(id.clone(), &[]).unwrap();

    assert!(!fixture.app.holds_anything_for(&id));
}

#[test]
fn a_folder_reached_through_a_symlink_is_found_as_git_resolves_it() {
    let (mut fixture, dir, id) = repository_session_with(|root| Workspace::Worktree {
        branch: "feat/x".into(),
        base: "main".into(),
        fetched: false,
        path: root.join("link-feat-x"),
    });
    let root = dir.path();
    fixture.git.add_repository(
        root.join("api"),
        api_repo(&at(root), on("main"), Some(on("feat/x"))),
    );
    fixture
        .git
        .set_toplevel(root.join("link-feat-x"), root.join("api-feat-x"));
    send(
        &mut fixture,
        &id,
        AgentUpdate::ToolCall {
            id: ToolCallId::new("call-0"),
            title: "edit".into(),
            kind: ToolKind::Edit,
            status: crate::backend::ToolStatus::Completed,
            content: Vec::new(),
            locations: vec![root.join("api-feat-x").join("a.rs")],
            raw_input: None,
            call_result: None,
            widget: None,
        },
    );
    assert_eq!(git_card(&fixture).outside.len(), 1);

    fixture.app.set_env_open(true);
    answer_git(&mut fixture);

    let card = git_card(&fixture);
    assert!(
        matches!(card.live, crate::LiveGit::Read { .. }),
        "{:?}",
        card.live
    );
    assert!(card.outside.is_empty());
    // A later reading keeps the resolved folder while it runs.
    fixture.app.check_env_git();
    assert!(git_card(&fixture).outside.is_empty());
    // It is saved, so an archived session, or one after a restart, still knows it.
    let project = fixture.app.sessions.all()[0].project.clone();
    let saved = fixture.store.load_sessions(project).unwrap();
    let saved = saved.iter().find(|s| s.id == id).unwrap();
    assert_eq!(saved.resolved_cwd, Some(at(root.join("api-feat-x"))));
    answer_git(&mut fixture);
    fixture.app.archive(id.clone()).unwrap();
    select(&mut fixture.app, &fixture.store, id);
    assert!(git_card(&fixture).outside.is_empty());
}

#[test]
fn an_answer_without_an_owner_and_a_branch_for_a_session_that_is_gone_are_dropped() {
    let (mut fixture, _dir) = checked_worktree(on("feat/x"));
    let sessions = fixture.app.sessions.all().to_vec();
    let project = sessions[0].project.clone();
    let saves = fixture.store.session_saves(&project);

    let unknown = GitEvent::Answered {
        request: GitRequestId(99),
        answers: Vec::new(),
    };
    fixture.app.apply_git_event(unknown).unwrap();
    fixture.app.remember_branch(&SessionId::new(), "dev".into());

    assert_eq!(fixture.app.sessions.all(), sessions);
    assert_eq!(fixture.store.session_saves(&project), saves);
}

#[test]
fn a_resolved_folder_of_a_session_that_is_gone_is_dropped() {
    let (mut fixture, _dir) = checked_worktree(on("feat/x"));
    let sessions = fixture.app.sessions.all().to_vec();

    fixture.app.keep_folder(&SessionId::new(), at("/elsewhere"));

    assert_eq!(fixture.app.sessions.all(), sessions);
}

#[test]
fn a_folder_git_resolves_to_itself_is_not_saved_again() {
    let (fixture, _dir) = checked_worktree(on("feat/x"));
    let id = fixture.app.current_session().unwrap();
    let session = fixture.app.session(&id).unwrap();
    assert_eq!(session.resolved_cwd, None);
}

#[test]
fn a_failed_toplevel_query_is_shown() {
    let (mut fixture, dir, _) = repository_session_with(feat_x_worktree);
    let root = dir.path();
    fixture.git.add_repository(
        root.join("api"),
        api_repo(&at(root), on("main"), Some(on("feat/x"))),
    );
    fixture
        .git
        .fail_next(GitOp::Toplevel, root.join("api-feat-x"));
    fixture.app.set_env_open(true);
    answer_git(&mut fixture);

    assert_git_failed(&fixture);
}

#[test]
fn an_answer_for_a_session_no_longer_shown_does_not_reach_the_new_one() {
    let (mut fixture, dir, first) = repository_session_with(feat_x_worktree);
    let root = dir.path();
    fixture.git.add_repository(
        root.join("api"),
        api_repo(&at(root), on("main"), Some(on("feat/x"))),
    );
    fixture.app.set_env_open(true);
    let project = fixture.app.sessions.all()[0].project.clone();
    let second = created_session(
        &mut fixture,
        &project,
        Scope::Repository(RepositoryId::try_from("api").unwrap()),
        Vec::new(),
    );
    assert_ne!(first, second);
    answer_git(&mut fixture);

    assert_eq!(fixture.app.current_session(), Some(second));
    assert_eq!(git_card(&fixture).live, crate::LiveGit::NotChecked);
}

#[test]
fn a_later_check_supersedes_an_earlier_one() {
    let (mut fixture, dir, _) = repository_session_with(feat_x_worktree);
    let root = dir.path();
    fixture.git.add_repository(
        root.join("api"),
        api_repo(&at(root), on("main"), Some(on("feat/x"))),
    );
    fixture.app.set_env_open(true);
    fixture.app.check_env_git();
    let mut events = fixture.git.answer();
    let later = events.pop().unwrap();
    let earlier = events.pop().unwrap();

    fixture.app.apply_git_event(earlier).unwrap();
    assert_eq!(git_card(&fixture).live, crate::LiveGit::Checking);
    fixture.app.apply_git_event(later).unwrap();
    assert!(matches!(
        git_card(&fixture).live,
        crate::LiveGit::Read { .. }
    ));
}

#[test]
fn a_turn_end_rechecks_while_env_is_open() {
    let (mut fixture, _dir) = checked_worktree(on("feat/x"));
    let session = fixture.app.current_session().unwrap();
    let inspects = |fixture: &Fixture| {
        fixture
            .git
            .calls()
            .iter()
            .filter(|call| matches!(call, GitCall::Inspect(_)))
            .count()
    };
    let before = inspects(&fixture);

    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    assert_eq!(inspects(&fixture), before + 1);

    answer_git(&mut fixture);
    fixture.app.set_env_open(false);
    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    assert_eq!(inspects(&fixture), before + 1);
}

#[test]
fn a_turn_cut_short_by_a_closed_connection_rechecks_while_env_is_open() {
    let (mut fixture, _dir) = checked_worktree(on("feat/x"));
    let session = fixture.app.current_session().unwrap();
    fixture.app.submit_prompt("go").unwrap();
    assert_eq!(fixture.git.waiting(), 0);

    fixture
        .app
        .apply_event(BackendEvent::SessionClosed {
            session,
            error: SessionFailure::AgentExited,
        })
        .unwrap();

    assert_eq!(fixture.git.waiting(), 1);
    assert_eq!(git_card(&fixture).live, crate::LiveGit::Checking);
}

#[test]
fn a_turn_end_elsewhere_does_not_recheck() {
    let (mut fixture, _dir) = checked_worktree(on("feat/x"));
    let project = fixture.app.sessions.all()[0].project.clone();
    let other = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    let shown = fixture.app.sessions.all()[0].id.clone();
    select(&mut fixture.app, &fixture.store, shown);
    let before = fixture.git.calls().len();

    send(
        &mut fixture,
        &other,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );

    assert_eq!(fixture.git.calls().len(), before);
}

#[test]
fn an_archived_session_is_not_checked() {
    let (mut fixture, _dir, id) = repository_session_with(feat_x_worktree);
    fixture.app.archive(id.clone()).unwrap();
    select(&mut fixture.app, &fixture.store, id);

    fixture.app.set_env_open(true);

    assert_eq!(fixture.git.waiting(), 0);
    assert_eq!(git_card(&fixture).live, crate::LiveGit::NotChecked);
}

#[test]
fn opening_env_with_no_session_selected_checks_nothing() {
    let mut fixture = fixture();

    fixture.app.set_env_open(true);

    assert_eq!(fixture.git.waiting(), 0);
}

#[test]
fn a_session_whose_repository_left_the_project_is_not_checked() {
    let (mut fixture, _dir, _) = repository_session_with(feat_x_worktree);
    let first_project = fixture.app.sessions.projects()[0].id.clone();
    fixture
        .app
        .sessions
        .update_project(&first_project, |project| project.repositories.clear());

    fixture.app.set_env_open(true);

    assert_eq!(fixture.git.waiting(), 0);
}

#[test]
fn a_project_session_is_not_checked() {
    let dir = project_dir(&["api"]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    fixture.app.new_session(project, Scope::Project).unwrap();

    fixture.app.set_env_open(true);

    assert_eq!(fixture.git.waiting(), 0);
}

/// Asserts the card shows the reading failed with git's own error.
fn assert_git_failed(fixture: &Fixture) {
    let crate::LiveGit::Failed(reason) = git_card(fixture).live else {
        panic!("the check did not fail");
    };
    assert!(
        reason.starts_with("git ") && reason.contains("failed"),
        "{reason}"
    );
}

// What the move of the Env tab's Git card must keep: a port that refuses or fails, readings
// that supersede each other, a session deleted while its reading is out, and the card next to
// the delete sheet of the same session. Each observes through `App`'s methods, the fakes, the
// busy repositories and the owners of git requests only.

/// Nothing waits at git, nothing is in flight in the git queue, no git request has an owner and
/// the repository `api` under `root` is not busy.
fn env_left_nothing(fixture: &Fixture, root: &MachinePath) -> bool {
    fixture.git.waiting() == 0
        && fixture.app.git_queue.is_idle()
        && fixture.app.ids.owns_no_git()
        && !fixture.app.git_queue.is_busy(&root.join("api"))
}

#[test]
fn a_refused_reading_shows_failed_returns_nothing_and_leaves_no_owner() {
    let (mut fixture, dir, _) = repository_session_with(feat_x_worktree);
    let root = dir.path();
    fixture.git.refuse_next_request();

    fixture.app.set_env_open(true);

    let crate::LiveGit::Failed(reason) = git_card(&fixture).live else {
        panic!("the refused reading is not shown");
    };
    assert_eq!(reason, "git is unavailable: memory git refused the request");
    assert!(env_left_nothing(&fixture, &at(root)));
    // The answer nobody asked for changes nothing: the card keeps what it shows.
    answer_git(&mut fixture);
    assert!(matches!(git_card(&fixture).live, crate::LiveGit::Failed(_)));
    assert!(env_left_nothing(&fixture, &at(root)));

    // A refusal on the way back in: restoring the shown session returns nothing either.
    let (mut fixture, dir, id) = repository_session_with(feat_x_worktree);
    fixture.app.archive(id.clone()).unwrap();
    select(&mut fixture.app, &fixture.store, id.clone());
    fixture.app.set_env_open(true);
    fixture.git.refuse_next_request();

    fixture.app.restore(id).unwrap();

    assert!(matches!(git_card(&fixture).live, crate::LiveGit::Failed(_)));
    assert!(env_left_nothing(&fixture, &at(dir.path())));
}

#[test]
fn a_failed_reading_is_shown_and_leaves_no_owner() {
    let (mut fixture, dir, _) = repository_session_with(feat_x_worktree);
    let root = dir.path();
    fixture.git.add_repository(
        root.join("api"),
        api_repo(&at(root), on("main"), Some(on("feat/x"))),
    );
    fixture.git.fail_next(GitOp::Inspect, root.join("api"));

    fixture.app.set_env_open(true);
    assert!(!env_left_nothing(&fixture, &at(root)));
    answer_git(&mut fixture);

    assert_git_failed(&fixture);
    assert!(env_left_nothing(&fixture, &at(root)));

    // The next reading starts over and is taken.
    fixture.app.check_env_git();
    answer_git(&mut fixture);
    assert!(matches!(
        git_card(&fixture).live,
        crate::LiveGit::Read { .. }
    ));
    assert!(env_left_nothing(&fixture, &at(root)));
}

#[test]
fn a_superseded_reading_changes_nothing_whichever_answer_comes_first() {
    // A checked-out session: a stale answer that was taken would remember its branch and save.
    let (mut fixture, dir, id) = repository_session_with(|_| Workspace::CheckedOut);
    let root = dir.path();
    fixture
        .git
        .add_repository(root.join("api"), api_repo(&at(root), on("dev"), None));
    let project = fixture.app.sessions.all()[0].project.clone();
    fixture.git.set_changes(root.join("api"), 2);
    fixture.app.set_env_open(true);
    let earlier = fixture.git.answer();
    fixture.git.set_changes(root.join("api"), 7);
    fixture.app.check_env_git();
    let later = fixture.git.answer();
    let read = |uncommitted| crate::LiveGit::Read {
        head: on("dev"),
        uncommitted,
    };

    // The later answer is taken and remembers the branch; the earlier one, stale, would do it
    // again once the memory is wiped, and save the session.
    for event in later {
        fixture.app.apply_git_event(event).unwrap();
    }
    assert_eq!(git_card(&fixture).live, read(7));
    assert_eq!(
        fixture.app.session(&id).unwrap().seen_branch.as_deref(),
        Some("dev")
    );
    let first = fixture.app.sessions.all()[0].id.clone();
    fixture
        .app
        .sessions
        .update(&first, |unseen| unseen.seen_branch = None)
        .unwrap();
    let saves = fixture.store.session_saves(&project);
    for event in earlier {
        fixture.app.apply_git_event(event).unwrap();
    }

    assert_eq!(git_card(&fixture).live, read(7));
    assert_eq!(fixture.store.session_saves(&project), saves);
    assert_eq!(fixture.app.session(&id).unwrap().seen_branch, None);
    assert!(env_left_nothing(&fixture, &at(root)));
}

#[test]
fn a_reading_a_refused_one_superseded_changes_nothing() {
    let (mut fixture, dir, _) = repository_session_with(feat_x_worktree);
    let root = dir.path();
    fixture.git.add_repository(
        root.join("api"),
        api_repo(&at(root), on("main"), Some(on("feat/x"))),
    );
    fixture.app.set_env_open(true);
    let earlier = fixture.git.answer();
    fixture.git.refuse_next_request();
    fixture.app.check_env_git();
    assert!(matches!(git_card(&fixture).live, crate::LiveGit::Failed(_)));

    for event in earlier {
        fixture.app.apply_git_event(event).unwrap();
    }

    assert!(matches!(git_card(&fixture).live, crate::LiveGit::Failed(_)));
    assert!(env_left_nothing(&fixture, &at(root)));
}

#[test]
fn a_reading_for_a_session_deleted_meanwhile_changes_nothing() {
    // A checked-out session: a reading taken would remember its branch and save it.
    let (mut fixture, dir, id) = repository_session_with(|_| Workspace::CheckedOut);
    let root = dir.path();
    fixture
        .git
        .add_repository(root.join("api"), api_repo(&at(root), on("dev"), None));
    let project = fixture.app.sessions.all()[0].project.clone();
    fixture.app.set_env_open(true);
    assert_eq!(fixture.git.waiting(), 1);

    fixture.app.delete(id.clone(), &[]).unwrap();
    let saves = fixture.store.session_saves(&project);
    let events = fixture.git.answer();
    for event in events {
        fixture.app.apply_git_event(event).unwrap();
    }

    assert_eq!(fixture.store.session_saves(&project), saves);
    assert!(fixture.app.sessions.all().is_empty());
    assert!(!fixture.app.holds_anything_for(&id));
    assert_eq!(fixture.app.current_session(), None);
    assert!(env_left_nothing(&fixture, &at(root)));
    // A reading of a deleted session is not made again either.
    fixture.app.check_env_git();
    assert_eq!(fixture.git.waiting(), 0);
}

#[test]
fn the_card_and_the_delete_sheet_of_one_session_do_not_disturb_each_other() {
    let (mut fixture, dir, id) = repository_session_with(feat_x_worktree);
    let root = dir.path();
    let mut info = api_repo(&at(root), on("main"), Some(on("feat/x")));
    info.branches.push(crate::git::LocalBranch {
        name: "feat/x".into(),
        upstream_remote: None,
    });
    fixture.git.add_repository(root.join("api"), info);
    fixture.git.set_changes(root.join("api-feat-x"), 2);
    fixture.app.set_env_open(true);
    answer_git(&mut fixture);
    let read = git_card(&fixture).live;
    assert!(matches!(read, crate::LiveGit::Read { .. }));

    // A sheet read next to the card leaves the card as it is, and the card's answers fill it.
    fixture.app.delete_summary(&id).unwrap();
    assert_eq!(git_card(&fixture).live, read);
    assert!(fixture.app.cleanup(&id)[0].loading);
    fixture.app.check_env_git();
    assert_eq!(git_card(&fixture).live, crate::LiveGit::Checking);
    assert!(fixture.app.cleanup(&id)[0].loading);
    answer_git(&mut fixture);
    answer_files(&mut fixture);
    assert_eq!(git_card(&fixture).live, read);
    let line = &fixture.app.cleanup(&id)[0];
    assert!(!line.loading);
    assert_eq!(line.worktree.as_ref().unwrap().changes, Some(2));
    assert!(env_left_nothing(&fixture, &at(root)));

    // Reading the card again leaves a filled sheet alone.
    fixture.app.check_env_git();
    answer_git(&mut fixture);
    assert!(!fixture.app.cleanup(&id)[0].loading);

    // Deleting takes both away.
    fixture.app.delete(id.clone(), &[]).unwrap();
    assert!(fixture.app.cleanup(&id).is_empty());
    assert!(!git_card_exists(&fixture));
    assert!(!fixture.app.holds_anything_for(&id));
    assert!(env_left_nothing(&fixture, &at(root)));
}

#[test]
fn an_accepted_reading_waits_at_git_and_keeps_no_repository_busy() {
    let (mut fixture, dir, _) = repository_session_with(feat_x_worktree);
    let root = dir.path();

    fixture.app.set_env_open(true);

    assert_eq!(git_card(&fixture).live, crate::LiveGit::Checking);
    assert_eq!(fixture.git.waiting(), 1);
    assert!(!fixture.app.ids.owns_no_git());
    assert!(!fixture.app.git_queue.is_busy(&at(root.join("api"))));
    assert!(!fixture.app.git_queue.is_busy(&at(root.join("api-feat-x"))));
}

#[test]
fn an_event_of_the_wrong_kind_for_a_reading_forgets_it_and_keeps_the_card() {
    let (mut fixture, dir, id) = repository_session_with(feat_x_worktree);
    let root = dir.path();
    fixture.git.add_repository(
        root.join("api"),
        api_repo(&at(root), on("main"), Some(on("feat/x"))),
    );
    fixture.app.set_env_open(true);
    let reading = fixture.git.answer();
    let [GitEvent::Answered { request, .. }] = reading.as_slice() else {
        panic!("expected the reading: {reading:?}");
    };
    let ran = GitEvent::Ran {
        request: *request,
        done: 0,
        result: Ok(()),
    };

    fixture.app.apply_git_event(ran).unwrap();

    assert_eq!(git_card(&fixture).live, crate::LiveGit::Checking);
    assert!(env_left_nothing(&fixture, &at(root)));
    // The reading's own answer, arriving after all, changes nothing either.
    for event in reading {
        fixture.app.apply_git_event(event).unwrap();
    }
    assert_eq!(git_card(&fixture).live, crate::LiveGit::Checking);
    // Deleting the session takes the card away.
    fixture.app.delete(id.clone(), &[]).unwrap();
    assert!(!fixture.app.holds_anything_for(&id));
    assert!(env_left_nothing(&fixture, &at(root)));
}

/// Whether the shown session still has an Env view with a git card.
fn git_card_exists(fixture: &Fixture) -> bool {
    fixture
        .app
        .env_view()
        .is_some_and(|view| view.git.is_some())
}

/// Gives the app's global settings the temporary folders `temp_dirs`, keeping the rest of its
/// settings and every project's.
fn with_temp_dirs(fixture: &mut Fixture, temp_dirs: Vec<MachinePath>) {
    let kept = &fixture.app.settings;
    let global = GlobalSettings {
        layer: kept.global().clone(),
        home: kept.home(&Machine::Local).cloned(),
        temp_dirs,
    };
    let mut settings = settings::Settings::new(
        global,
        kept.backends(&Machine::Local).to_vec(),
        kept.local_default().clone(),
    );
    for project in fixture.app.sessions.projects() {
        if let Some(read) = kept.project(&project.id) {
            settings.set_project(project.id.clone(), read.clone());
        }
    }
    fixture.app.settings = settings;
}

#[test]
fn the_git_card_counts_only_files_outside_the_folder_and_its_usual_places() {
    let (mut fixture, dir, id) = repository_session_with(|_| Workspace::CheckedOut);
    with_temp_dirs(&mut fixture, vec![at(std::env::temp_dir())]);
    let scratch = std::env::temp_dir().join("scratch.txt");
    for (n, path) in [
        dir.path().join("api").join("a.rs"),
        scratch,
        PathBuf::from("/srv/elsewhere/b.rs"),
    ]
    .into_iter()
    .enumerate()
    {
        send(
            &mut fixture,
            &id,
            AgentUpdate::ToolCall {
                id: ToolCallId::new(format!("call-{n}")),
                title: "read".into(),
                kind: ToolKind::Read,
                status: crate::backend::ToolStatus::Completed,
                content: Vec::new(),
                locations: vec![path],
                raw_input: None,
                call_result: None,
                widget: None,
            },
        );
    }

    assert_eq!(git_card(&fixture).outside, [at("/srv/elsewhere/b.rs")]);
}

#[test]
fn a_record_reaches_the_store_and_the_loaded_transcript() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    let record = TranscriptRecord::UserText("seeded".into());

    fixture.app.record(&session, &record).unwrap();

    assert_eq!(
        fixture
            .store
            .load_records(fixture.store.project_of(&session).unwrap(), session.clone())
            .unwrap(),
        [record]
    );
    assert!(matches!(
        fixture.app.loaded(&session).entries().last(),
        Some(Entry::User { text, .. }) if text == "seeded"
    ));
    let ghost = SessionId::new();
    assert!(matches!(
        fixture.app.record(&ghost, &TranscriptRecord::UserText("x".into())),
        Err(AppError::UnknownSession(id)) if id == ghost
    ));
}

#[test]
fn search_indexed_turns_true_with_its_store_event() {
    let mut fixture = fixture();
    assert!(!fixture.app.search_indexed());
    fixture
        .app
        .apply_store_event(StoreEvent::SearchIndexed)
        .unwrap();
    assert!(fixture.app.search_indexed());
}

// The cache of the models and efforts agents report.

#[test]
fn live_config_options_fill_the_cache() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let claude = backend_id("claude");
    assert!(
        fixture
            .app
            .cached_models(&Machine::Local, &claude)
            .is_none()
    );

    let session = created_session(
        &mut fixture,
        &project,
        Scope::Project,
        agent_options("opus"),
    );

    let models = fixture.app.cached_models(&Machine::Local, &claude).unwrap();
    assert_eq!(
        models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        ["sonnet", "opus", "haiku"]
    );
    let efforts = |app: &App, model: &str| {
        app.cached_efforts(&Machine::Local, &claude, &ConfigValueId::new(model))
            .map(|list| list.iter().map(|c| c.id.to_string()).collect::<Vec<_>>())
    };
    assert_eq!(
        efforts(&fixture.app, "opus"),
        Some(vec!["low".into(), "high".into(), "xhigh".into()])
    );
    assert_eq!(efforts(&fixture.app, "sonnet"), None);

    send(
        &mut fixture,
        &session,
        AgentUpdate::ConfigOptions(agent_options("sonnet")),
    );

    assert_eq!(
        efforts(&fixture.app, "sonnet"),
        Some(vec!["low".into(), "high".into()])
    );
    assert!(efforts(&fixture.app, "opus").is_some());

    fixture
        .clock
        .advance(crate::proposal_settings::CACHE_TTL + 1);
    assert!(
        fixture
            .app
            .cached_models(&Machine::Local, &claude)
            .is_none()
    );
    assert_eq!(efforts(&fixture.app, "sonnet"), None);
}

#[test]
fn a_loaded_session_fills_the_cache() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = fixture.app.new_session(project, Scope::Project).unwrap();
    fixture
        .app
        .sessions
        .update(&session, |kept| {
            kept.backend_session = Some(BackendSessionId::new("kept"));
        })
        .unwrap();
    fixture.app.requests.clear();
    fixture
        .app
        .requests
        .sent(RequestId(99), session.clone(), Request::Load);

    fixture
        .app
        .apply_event(BackendEvent::SessionLoaded {
            request: RequestId(99),
            session,
            config: agent_options("opus"),
        })
        .unwrap();

    assert!(
        fixture
            .app
            .cached_models(&Machine::Local, &backend_id("claude"))
            .is_some()
    );
}

#[test]
fn the_sheets_warm_session_fills_the_cache() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    fixture
        .app
        .prepare_session(project, Scope::Project)
        .unwrap();
    let (request, warm, _) = new_session_request(&fixture.backend);

    fixture
        .app
        .apply_event(BackendEvent::SessionCreated {
            request,
            session: warm,
            backend_session: BackendSessionId::new("warm"),
            config: agent_options("opus"),
        })
        .unwrap();

    let models = fixture
        .app
        .cached_models(&Machine::Local, &backend_id("claude"))
        .unwrap();
    assert_eq!(models.len(), 3);
}

#[test]
fn replayed_history_does_not_fill_the_cache() {
    let dir = project_dir(&[]);
    let store = MemoryStore::new();
    let project = crate::testing::discovered(&at(dir.path()));
    let old = stored_session(&project, "old", 1);
    {
        use crate::store::Store as _;
        store.save_projects(std::slice::from_ref(&project)).unwrap();
        store
            .save_sessions(project.id.clone(), std::slice::from_ref(&old))
            .unwrap();
        store
            .append_record(
                project.id.clone(),
                old.id.clone(),
                &TranscriptRecord::ConfigOptions(agent_options("opus")),
            )
            .unwrap();
    }
    let mut fixture = fixture_with(store);

    fixture.app.select_session(old.id.clone()).unwrap();
    assert!(crate::testing::apply_store(&mut fixture.app, &fixture.store).is_empty());

    // The history is loaded: this reads it, and does not wait on the queue.
    let _ = fixture.app.loaded(&old.id);
    assert!(
        fixture
            .app
            .cached_models(&Machine::Local, &backend_id("claude"))
            .is_none()
    );
}

#[test]
fn tool_notes_carry_each_sessions_project_rules() {
    let (first_dir, second_dir, broken_dir) =
        (project_dir(&[]), project_dir(&[]), project_dir(&[]));
    let first = discovered(&at(first_dir.path()));
    let second = discovered(&at(second_dir.path()));
    let broken = discovered(&at(broken_dir.path()));
    let store = MemoryStore::new();
    store
        .save_projects(&[first.clone(), second.clone(), broken.clone()])
        .unwrap();
    store.set_settings(
        first.id.clone(),
        crate::app::test_support::proposal_settings(
            Some(&["claude-work"]),
            Some(&["claude-work/opus"]),
        ),
    );
    store.set_settings(
        broken.id.clone(),
        crate::app::test_support::proposal_settings(Some(&["nope"]), None),
    );
    let mut fixture = fixture_on(
        store,
        crate::app::test_support::work_and_private(),
        backend_id("claude-work"),
    );
    let restricted = fixture
        .app
        .new_session(first.id.clone(), Scope::Project)
        .unwrap();
    let unusable = fixture.app.new_session(broken.id, Scope::Project).unwrap();
    let notes = ToolNotes::default();

    fixture.app.set_tool_notes(notes.clone());

    assert_eq!(
        notes.note(&restricted).as_deref(),
        Some("Backends you may suggest: claude-work. Models you may suggest on claude-work: opus.")
    );
    assert_eq!(notes.note(&unusable), None);
    let later = fixture.app.new_session(second.id, Scope::Project).unwrap();
    assert_eq!(
        notes.note(&later).as_deref(),
        Some("Backends you may suggest: claude-work, copilot-private.")
    );
}

/// The newest setup the backend was handed for `session`.
fn newest_setup(backend: &RecordingBackend, session: &SessionId) -> crate::SessionSetup {
    backend
        .setups()
        .into_iter()
        .rev()
        .find_map(|(id, setup)| (&id == session).then_some(setup))
        .unwrap()
}

/// The system text of a child of the orchestrator `parent` titled `title`.
fn child_instructions(parent: &SessionId, title: Option<&str>) -> String {
    crate::system_text::child_system_text(parent, title)
}

#[test]
fn a_child_is_opened_with_its_orchestrators_block() {
    let crate::app::test_support::Family {
        mut fixture,
        parent,
        ..
    } = crate::app::test_support::family();
    fixture.app.rename_session(parent.clone(), "Plan").unwrap();
    let id = crate::app::test_support::propose_now(
        &mut fixture,
        &parent,
        vec![crate::app::test_support::proposed(
            "api",
            "Add the endpoint",
            "API endpoint",
        )],
    );

    let approval = fixture
        .app
        .approve_proposal(
            parent.clone(),
            id,
            vec![crate::app::test_support::choice(
                "api",
                "Add the endpoint",
                "API endpoint",
                false,
            )],
        )
        .unwrap();

    let Approval::Started(children) = approval else {
        panic!("the approval waits for git");
    };
    let setup = newest_setup(&fixture.backend, &children[0]);
    assert_eq!(setup.role, ToolRole::Child);
    assert_eq!(
        setup.instructions,
        child_instructions(&parent, Some("Plan"))
    );
    answer_files(&mut fixture);
}

#[test]
fn a_plain_session_is_opened_with_its_roles_instructions() {
    let mut fixture = fixture();
    let dir = project_dir(&[]);
    let project = fixture.open(&at(dir.path()));

    let session = fixture.app.new_session(project, Scope::Project).unwrap();

    assert_eq!(
        newest_setup(&fixture.backend, &session),
        crate::SessionSetup {
            role: ToolRole::Plain,
            instructions: crate::system_text(ToolRole::Plain),
        }
    );
}

#[test]
fn a_reloaded_child_gets_its_orchestrators_current_title() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let mut parent = stored_session(&project, "Plan", 1);
    parent.role = Role::Orchestrator;
    parent.backend = backend_id("a");
    let mut child = stored_session(&project, "child", 2);
    child.role = Role::Child {
        parent: parent.id.clone(),
    };
    child.backend = backend_id("a");
    let mut fixture = fixture_a_and_b(&project, &[parent.clone(), child.clone()]);
    fixture
        .app
        .rename_session(parent.id.clone(), "Ship it")
        .unwrap();
    select(&mut fixture.app, &fixture.store, child.id.clone());

    fixture
        .app
        .switch_backend(child.id.clone(), backend_id("b"))
        .unwrap();

    let setup = newest_setup(&fixture.backend, &child.id);
    assert_eq!(
        setup.instructions,
        child_instructions(&parent.id, Some("Ship it"))
    );
}

#[test]
fn a_child_without_its_parent_still_gets_the_block() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let parent = SessionId::new();
    let mut child = stored_session(&project, "child", 2);
    child.role = Role::Child {
        parent: parent.clone(),
    };
    let mut fixture = fixture_with(store_with(&project, std::slice::from_ref(&child)));
    select(&mut fixture.app, &fixture.store, child.id.clone());

    fixture.app.submit_prompt("hi").unwrap();
    answer_files(&mut fixture);

    let setup = newest_setup(&fixture.backend, &child.id);
    assert_eq!(setup.role, ToolRole::Child);
    assert!(
        setup
            .instructions
            .contains(&format!("orchestrator session {parent}")),
        "{}",
        setup.instructions
    );
    assert_eq!(setup.instructions, child_instructions(&parent, None));
}

#[test]
fn a_damaged_history_is_reported_as_a_store_error() {
    let mut fixture = fixture();
    let path = PathBuf::from("/data/s/history.jsonl");

    let error = fixture
        .app
        .apply_store_event(StoreEvent::HistoryDamaged {
            session: SessionId::new(),
            path: path.clone(),
            skipped: 2,
        })
        .unwrap_err();

    assert!(matches!(
        &error,
        AppError::Store(StoreError::Corrupt { path: named, .. }) if *named == path
    ));
    assert_eq!(
        error.to_string(),
        "/data/s/history.jsonl is corrupt: 2 lines could not be read and were skipped; \
         the rest of the history is shown"
    );
}

/// A stored session that took part in an earlier conversation, so its prompts carry no
/// instructions and wait for no context.
fn stored_with_instructions(
    project: &Project,
    model: Option<&str>,
    effort: Option<&str>,
) -> Session {
    let mut old = stored_session(project, "old", 1);
    old.instructions_injected = true;
    old.model = model.map(ConfigValueId::new);
    old.effort = effort.map(ConfigValueId::new);
    old
}

/// The model change that goes out when `old` attaches to an agent that starts on `sonnet`,
/// after the user prompted `old` with `again`.
fn attached_with_a_model_change_on_its_way(old: &Session, project: &Project) -> Fixture {
    let mut fixture = fixture_with(store_with(project, std::slice::from_ref(old)));
    select(&mut fixture.app, &fixture.store, old.id.clone());
    fixture.app.submit_prompt("again").unwrap();
    fixture
        .app
        .apply_event(BackendEvent::SessionLoaded {
            request: load_request(&fixture.backend),
            session: old.id.clone(),
            config: agent_options("sonnet"),
        })
        .unwrap();
    fixture
}

#[test]
fn prompts_that_waited_for_the_history_go_out_oldest_first() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let old = stored_with_instructions(&project, None, None);
    let store = MemoryStore::held();
    store.save_projects(std::slice::from_ref(&project)).unwrap();
    store
        .save_sessions(project.id.clone(), std::slice::from_ref(&old))
        .unwrap();
    let mut fixture = fixture_with(store);
    fixture.app.select_session(old.id.clone()).unwrap();
    fixture.app.submit_prompt("first").unwrap();
    fixture
        .app
        .apply_event(BackendEvent::SessionLoaded {
            request: load_request(&fixture.backend),
            session: old.id.clone(),
            config: Vec::new(),
        })
        .unwrap();
    // The agent's own turn ends while the history is still on its way: the session takes
    // a second prompt, which waits behind the first.
    send(
        &mut fixture,
        &old.id,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    fixture.app.submit_prompt("second").unwrap();
    assert!(prompts(&fixture.backend, &old.id).is_empty());

    fixture.store.release();
    let errors = apply_store(&mut fixture.app, &fixture.store);

    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(prompts(&fixture.backend, &old.id), ["first", "second"]);
}

#[test]
fn a_prompt_waits_on_attach_for_the_model_change_that_goes_out() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let old = stored_with_instructions(&project, Some("opus"), Some("xhigh"));
    let mut fixture = attached_with_a_model_change_on_its_way(&old, &project);

    assert_eq!(
        fixture.backend.calls()[1..],
        [set_call(&old.id, "model", "opus")]
    );
    send(
        &mut fixture,
        &old.id,
        AgentUpdate::ConfigOptions(agent_options("opus")),
    );
    assert_eq!(
        fixture.backend.calls()[2..],
        [
            set_call(&old.id, "effort", "xhigh"),
            prompt_call(&old.id, "again")
        ]
    );
}

#[test]
fn a_model_change_left_on_its_way_by_a_closed_connection_does_not_hold_the_next_attach() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let old = stored_with_instructions(&project, Some("opus"), Some("xhigh"));
    let mut fixture = attached_with_a_model_change_on_its_way(&old, &project);
    fixture
        .app
        .apply_event(BackendEvent::SessionClosed {
            session: old.id.clone(),
            error: SessionFailure::AgentExited,
        })
        .unwrap();
    assert!(prompts(&fixture.backend, &old.id).is_empty());

    fixture.app.submit_prompt("once more").unwrap();
    fixture
        .app
        .apply_event(BackendEvent::SessionLoaded {
            request: load_request(&fixture.backend),
            session: old.id.clone(),
            config: agent_options("opus"),
        })
        .unwrap();

    // The agent already runs the recorded model, so nothing waits for its answer; the prompt
    // the closed connection dropped does not come back with it.
    assert_eq!(prompts(&fixture.backend, &old.id), ["once more"]);
}

#[test]
fn the_effort_the_new_model_reports_is_recorded_when_none_was_recorded() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let old = stored_with_instructions(&project, Some("opus"), None);
    let mut fixture = attached_with_a_model_change_on_its_way(&old, &project);
    assert_eq!(
        fixture.backend.calls()[1..],
        [set_call(&old.id, "model", "opus")]
    );

    send(
        &mut fixture,
        &old.id,
        AgentUpdate::ConfigOptions(agent_options("opus")),
    );

    assert_eq!(
        saved(&fixture.store, &project.id, &old.id).effort,
        Some(ConfigValueId::new("high"))
    );
    assert_eq!(last_call(&fixture.backend), prompt_call(&old.id, "again"));
}

/// A session created with the options of a Sonnet agent, selected and prompted with `go`,
/// whose turn ended.
fn done_with_options() -> (TempDir, Fixture, ProjectId, SessionId) {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(
        &mut fixture,
        &project,
        Scope::Project,
        agent_options("sonnet"),
    );
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);
    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    (dir, fixture, project, session)
}

#[test]
fn a_closed_connection_keeps_the_options_the_session_offers() {
    let (_dir, mut fixture, _project, session) = done_with_options();

    fixture
        .app
        .apply_event(BackendEvent::SessionClosed {
            session: session.clone(),
            error: SessionFailure::AgentExited,
        })
        .unwrap();

    fixture
        .app
        .set_model(session.clone(), ConfigValueId::new("opus"))
        .unwrap();
    assert_eq!(
        last_call(&fixture.backend),
        set_call(&session, "model", "opus")
    );
    assert_eq!(
        fixture.app.session_view().unwrap().model.unwrap().current,
        ConfigValueId::new("opus")
    );
}

#[test]
fn a_failed_create_keeps_the_options_the_session_offers() {
    let (_dir, mut fixture, _project, session) = done_with_options();
    fixture
        .app
        .apply_event(BackendEvent::SessionClosed {
            session: session.clone(),
            error: SessionFailure::AgentExited,
        })
        .unwrap();
    fixture.app.submit_prompt("again").unwrap();
    answer_files(&mut fixture);
    // The stored backend session no longer loads, so a new one is created, which fails too.
    fixture
        .app
        .apply_event(BackendEvent::RequestFailed {
            request: load_request(&fixture.backend),
            session: session.clone(),
            error: SessionFailure::RequestFailed("session not found".into()),
        })
        .unwrap();
    let (request, created, _) = new_session_request(&fixture.backend);
    assert_eq!(created, session);

    fixture
        .app
        .apply_event(BackendEvent::RequestFailed {
            request,
            session: session.clone(),
            error: SessionFailure::RequestFailed("no agent".into()),
        })
        .unwrap();

    assert_eq!(status(&fixture.app), Status::Failed);
    fixture
        .app
        .set_model(session.clone(), ConfigValueId::new("opus"))
        .unwrap();
    assert_eq!(
        last_call(&fixture.backend),
        set_call(&session, "model", "opus")
    );
}

#[test]
fn a_session_the_agent_never_reported_options_for_answers_no_such_config() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let old = stored_session(&project, "old", 1);
    let mut fixture = fixture_with(store_with(&project, std::slice::from_ref(&old)));
    select(&mut fixture.app, &fixture.store, old.id.clone());

    let refused = fixture
        .app
        .set_model(old.id.clone(), ConfigValueId::new("opus"));
    let refused_effort = fixture
        .app
        .set_effort(old.id.clone(), ConfigValueId::new("high"));

    assert!(matches!(
        refused,
        Err(AppError::NoSuchConfig(ConfigCategory::Model))
    ));
    assert!(matches!(
        refused_effort,
        Err(AppError::NoSuchConfig(ConfigCategory::Effort))
    ));
    assert!(fixture.backend.calls().is_empty());
}

#[test]
fn a_change_the_backend_cannot_queue_leaves_the_option_and_what_the_agent_reported() {
    let (_dir, mut fixture, project, session) = resumed_on_sonnet("sonnet", "high");
    fixture.backend.fail_next_call();

    let refused = fixture
        .app
        .set_model(session.clone(), ConfigValueId::new("opus"));

    assert!(matches!(refused, Err(AppError::Backend(_))));
    assert_eq!(
        fixture.app.session_view().unwrap().model.unwrap().current,
        ConfigValueId::new("sonnet")
    );
    assert_eq!(
        saved(&fixture.store, &project, &session).model,
        Some(ConfigValueId::new("sonnet"))
    );
    // A rejection of the refused pick finds no change to undo.
    send(&mut fixture, &session, rejected("model", "opus"));
    assert_eq!(
        fixture.app.session_view().unwrap().model.unwrap().current,
        ConfigValueId::new("sonnet")
    );
}

#[test]
fn deleting_a_session_forgets_what_it_kept_of_its_agent() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = created_session(
        &mut fixture,
        &project,
        Scope::Project,
        agent_options("sonnet"),
    );
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);
    send(&mut fixture, &session, AgentUpdate::RunningBackground(2));
    fixture
        .app
        .set_model(session.clone(), ConfigValueId::new("opus"))
        .unwrap();
    assert!(fixture.app.holds_anything_for(&session));

    fixture.app.delete(session.clone(), &[]).unwrap();

    assert!(!fixture.app.holds_anything_for(&session));
    // Late reports about the deleted session are refused; they must not bring anything back.
    for update in [
        AgentUpdate::RunningBackground(1),
        AgentUpdate::TurnStarted,
        AgentUpdate::ConfigOptions(agent_options("opus")),
    ] {
        let _ = fixture.app.apply_event(BackendEvent::Update {
            session: session.clone(),
            update,
        });
    }
    let _ = fixture.app.apply_event(BackendEvent::SessionClosed {
        session: session.clone(),
        error: SessionFailure::AgentExited,
    });
    assert!(!fixture.app.holds_anything_for(&session));
}

#[test]
fn deleting_a_session_drops_the_prompt_waiting_for_its_agent() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = fixture
        .app
        .new_session(project.clone(), Scope::Project)
        .unwrap();
    fixture.app.submit_prompt("go").unwrap();
    assert!(fixture.app.holds_anything_for(&session));

    fixture.app.delete(session.clone(), &[]).unwrap();

    assert!(!fixture.app.holds_anything_for(&session));
    let (request, _, _) = new_session_request(&fixture.backend);
    // The answer to the create arrives late and is refused; it delivers nothing.
    let _ = fixture.app.apply_event(BackendEvent::SessionCreated {
        request,
        session: session.clone(),
        backend_session: BackendSessionId::new("late"),
        config: agent_options("sonnet"),
    });
    assert!(!fixture.app.holds_anything_for(&session));
    assert!(prompts(&fixture.backend, &session).is_empty());
}

#[test]
fn a_backend_switch_drops_the_prompt_waiting_for_the_old_agent() {
    let dir = project_dir(&[]);
    let mut fixture = fixture_on(MemoryStore::new(), backends_a_and_b(), backend_id("a"));
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    // The prompt waits for the files of its context to be read; the turn ends meanwhile.
    fixture.app.submit_prompt("dropped").unwrap();
    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );

    fixture
        .app
        .switch_backend(session.clone(), backend_id("b"))
        .unwrap();
    fixture.app.submit_prompt("fresh").unwrap();
    let (request, _, _) = new_session_request(&fixture.backend);
    fixture
        .app
        .apply_event(BackendEvent::SessionCreated {
            request,
            session: session.clone(),
            backend_session: BackendSessionId::new("b-new"),
            config: Vec::new(),
        })
        .unwrap();
    answer_files(&mut fixture);

    let sent = prompts(&fixture.backend, &session);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].ends_with("fresh"), "{}", sent[0]);
}

#[test]
fn a_backend_switch_zeroes_the_background_count_of_a_session_with_nothing_waiting() {
    let dir = project_dir(&[]);
    let mut fixture = fixture_on(MemoryStore::new(), backends_a_and_b(), backend_id("a"));
    let project = fixture.open(&at(dir.path()));
    let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
    fixture.app.submit_prompt("go").unwrap();
    answer_files(&mut fixture);
    send(&mut fixture, &session, AgentUpdate::RunningBackground(2));
    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    assert_eq!(tree_node(&fixture.app, &session).background, 2);

    fixture
        .app
        .switch_backend(session.clone(), backend_id("b"))
        .unwrap();

    assert_eq!(tree_node(&fixture.app, &session).background, 0);
}

// The rules `App` still decides inline, pinned through its public methods before they move.
mod inline_rules {
    use super::*;
    use crate::app::reviews::review_instructions;
    use crate::app::test_support::{attached_session, event, last_prompt, repository};
    use crate::orchestrator::project_block;
    use crate::review::ReviewMode;

    #[test]
    fn approving_wakes_the_orchestrator_with_one_line_per_started_child() {
        let Family {
            mut fixture,
            parent,
            ..
        } = family();
        let id = crate::app::test_support::propose_now(
            &mut fixture,
            &parent,
            crate::app::test_support::two_children(),
        );
        let choice = crate::app::test_support::choice;

        let approval = fixture
            .app
            .approve_proposal(
                parent.clone(),
                id,
                vec![
                    choice("api", "Add the endpoint", "API endpoint", false),
                    choice("web", "Add the page", "Web page", true),
                ],
            )
            .unwrap();

        let Approval::Started(children) = approval else {
            panic!("the approval waits for git");
        };
        let line = |child: &SessionId, title: &str, name: &str| {
            format!(
                "- {title} \u{b7} {name} \u{b7} session {child} \u{b7} checked-out \u{b7} in {}",
                fixture.app.session(child).unwrap().cwd.display()
            )
        };
        assert_eq!(
            last_prompt(&fixture.backend, &parent),
            event(&format!(
                "children started:\n{}\n{}\nEach child's final message will reach you as a prompt marked \"child result\", and a child that waits at a gate or with a question as a prompt marked \"child waits\". Use send_to_child(session_id, prompt) for follow-ups.",
                line(&children[0], "API endpoint", "api"),
                line(&children[1], "Web page", "web"),
            ))
        );
        answer_files(&mut fixture);
    }

    /// Sends `text` as the next prompt of `session` and lets its turn end.
    fn submit_and_end(fixture: &mut Fixture, session: &SessionId, text: &str) {
        fixture.app.submit_prompt(text).unwrap();
        answer_files(fixture);
        send(
            fixture,
            session,
            AgentUpdate::TurnEnded(StopReason::EndTurn),
        );
    }

    #[test]
    fn a_new_session_carries_every_default_of_its_record() {
        let dir = project_dir(&["api"]);
        let mut fixture = fixture();
        fixture.clock.set(777);
        let project = fixture.open(&at(dir.path()));

        let id = fixture
            .app
            .new_session(project.clone(), Scope::Project)
            .unwrap();

        let expected = Session {
            id: id.clone(),
            project: project.clone(),
            scope: Scope::Project,
            cwd: at(dir.path()),
            title: "untitled".into(),
            backend_session: None,
            backend: fixture.app.default_backend().clone(),
            model: None,
            effort: None,
            status: Status::Idle,
            role: crate::session::Role::Plain,
            auto_allow: false,
            instructions_injected: false,
            created_at: 777,
            archived: None,
            workspace: crate::session::Workspace::CheckedOut,
            child_defaults: None,
            first_prompt: String::new(),
            skill: None,
            title_source: crate::session::TitleSource::Derived,
            last_activity: 0,
            children: Fold::Folded,
            workflow: None,
            question: None,
            wait_reported: None,
            seen_branch: None,
            review: ReviewMode::None,
            review_state: None,
            resolved_cwd: None,
            history: Some(crate::HistoryMarks::default()),
            reported: Vec::new(),
            pending_settings: None,
            review_note: false,
            unread: false,
            shown_waiting: Vec::new(),
        };
        assert_eq!(fixture.app.session(&id).unwrap(), &expected);
        assert_eq!(saved(&fixture.store, &project, &id), expected);
    }

    #[test]
    fn a_new_whole_project_session_is_an_orchestrator_only_with_two_repositories() {
        let one = project_dir(&["api"]);
        let two = project_dir(&["api", "web"]);
        let mut fixture = fixture();
        let single = fixture.open(&at(one.path()));
        let double = fixture.open(&at(two.path()));

        let alone = fixture.app.new_session(single, Scope::Project).unwrap();
        let orchestrator = fixture
            .app
            .new_session(double.clone(), Scope::Project)
            .unwrap();
        let in_repository = fixture
            .app
            .new_session(double, Scope::Repository(repository("api")))
            .unwrap();

        let role = |id: &SessionId| fixture.app.session(id).unwrap().role.clone();
        assert_eq!(role(&alone), crate::session::Role::Plain);
        assert_eq!(role(&orchestrator), crate::session::Role::Orchestrator);
        assert_eq!(role(&in_repository), crate::session::Role::Plain);
    }

    #[test]
    fn a_session_that_cannot_take_a_prompt_names_the_first_reason() {
        let dir = project_dir(&[]);
        let mut fixture = fixture();
        let project = fixture.open(&at(dir.path()));
        let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
        fixture.app.submit_prompt("go").unwrap();
        answer_files(&mut fixture);
        fixture.app.archive(session.clone()).unwrap();

        // Archived and still in the turn it was archived in.
        let refused = fixture.app.submit_prepared(&session, "more", Vec::new());

        assert!(matches!(refused, Err(AppError::Archived(id)) if id == session));

        // Archived, on a backend that is no longer configured, and not attached.
        let dir = project_dir(&[]);
        let project = discovered(&at(dir.path()));
        let mut old = stored_session(&project, "old", 1);
        old.backend = backend_id("gone");
        old.archived = Some(Archived { at: 10 });
        let mut fixture = fixture_on(
            store_with(&project, std::slice::from_ref(&old)),
            backends_a_and_b(),
            backend_id("a"),
        );
        select(&mut fixture.app, &fixture.store, old.id.clone());

        let refused = fixture.app.submit_prompt("hi");

        assert!(matches!(refused, Err(AppError::Archived(id)) if id == old.id));
        assert!(fixture.backend.calls().is_empty());
    }

    #[test]
    fn switching_names_an_unknown_backend_before_a_turn_or_a_change_of_nothing() {
        let dir = project_dir(&[]);
        let project = discovered(&at(dir.path()));
        let mut gone = stored_session(&project, "gone", 1);
        gone.backend = backend_id("gone");
        let mut fixture = fixture_on(
            store_with(&project, std::slice::from_ref(&gone)),
            backends_a_and_b(),
            backend_id("a"),
        );
        let running = fixture.open(&at(dir.path()));
        let session = created_session(&mut fixture, &running, Scope::Project, Vec::new());
        fixture.app.submit_prompt("go").unwrap();
        answer_files(&mut fixture);

        // In a turn, to a backend that is not configured.
        let in_a_turn = fixture.app.switch_backend(session, backend_id("nowhere"));
        // To the backend it already runs on, which is not configured either.
        let to_itself = fixture
            .app
            .switch_backend(gone.id.clone(), backend_id("gone"));

        assert!(matches!(
            in_a_turn,
            Err(AppError::UnknownBackend(id)) if id == backend_id("nowhere")
        ));
        assert!(matches!(
            to_itself,
            Err(AppError::UnknownBackend(id)) if id == backend_id("gone")
        ));
    }

    /// The first prompt of `session`, its backend session attached, as the backend got it.
    fn first_text(fixture: &mut Fixture, session: &SessionId, text: &str) -> String {
        fixture
            .app
            .change_session(session.clone(), |fresh| fresh.instructions_injected = false)
            .unwrap();
        fixture
            .app
            .deliver(session, Generated::FromOrchestrator(text.into()))
            .unwrap();
        answer_files(fixture);
        crate::app::test_support::last_prompt(&fixture.backend, session)
    }

    #[test]
    fn a_childs_first_prompt_is_its_note_its_review_instructions_and_the_text() {
        for mode in [ReviewMode::None, ReviewMode::EachUnit, ReviewMode::AtEnd] {
            let Family {
                mut fixture,
                child,
                project,
                ..
            } = family();
            fixture
                .app
                .change_session(child.clone(), |reviewed| reviewed.review = mode)
                .unwrap();
            let opened = fixture.app.project(&project).unwrap().clone();
            let chain = disk_chain(
                &opened,
                opened.repositories.iter().find(|r| r.id.as_str() == "api"),
            );
            let instructions = review_instructions(mode)
                .map(|instructions| format!("{instructions}\n\n"))
                .unwrap_or_default();
            let expected = format!(
                "<partitur-note>Your session is titled \"API endpoint\". If your work drifts from that title, propose a new one with propose_title.</partitur-note>\n\n{instructions}Add the endpoint"
            );

            let sent = first_text(&mut fixture, &child, "Add the endpoint");

            assert_eq!(sent, inject(&chain, &expected), "{mode:?}");
            assert!(!sent.contains("partitur-orchestrator"), "{sent}");
            assert!(!sent.contains("You are a child session"), "{sent}");
        }
    }

    #[test]
    fn a_plain_and_an_orchestrator_first_prompt_are_composed_from_their_parts() {
        for mode in [ReviewMode::None, ReviewMode::EachUnit, ReviewMode::AtEnd] {
            let Family {
                mut fixture,
                parent,
                project,
                ..
            } = family();
            let plain =
                attached_session(&mut fixture, &project, Scope::Repository(repository("web")));
            for session in [&parent, &plain] {
                fixture
                    .app
                    .change_session(session.clone(), |reviewed| reviewed.review = mode)
                    .unwrap();
            }
            let opened = fixture.app.project(&project).unwrap().clone();
            let instructions = review_instructions(mode)
                .map(|instructions| format!("{instructions}\n\n"))
                .unwrap_or_default();
            let web = opened.repositories.iter().find(|r| r.id.as_str() == "web");

            let sent_plain = first_text(&mut fixture, &plain, "Fix it");
            let sent_orchestrator = first_text(&mut fixture, &parent, "Plan it");

            assert_eq!(
                sent_plain,
                inject(&disk_chain(&opened, web), &format!("{instructions}Fix it")),
                "{mode:?}"
            );
            let context = crate::app::test_support::disk_context(
                &opened,
                fixture.app.session(&parent).unwrap(),
            );
            assert_eq!(
                sent_orchestrator,
                inject(
                    &context.chain,
                    &format!("{}\n\nPlan it", project_block(&opened, &context))
                ),
                "{mode:?}"
            );
            assert!(
                !sent_orchestrator.contains("You are the orchestrator"),
                "{sent_orchestrator}"
            );
        }
    }

    #[test]
    fn a_session_that_got_its_instructions_gets_the_note_of_a_new_review_mode_alone() {
        for mode in [ReviewMode::None, ReviewMode::EachUnit, ReviewMode::AtEnd] {
            let dir = project_dir(&[]);
            let mut fixture = fixture();
            let project = fixture.open(&at(dir.path()));
            let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
            submit_and_end(&mut fixture, &session, "one");
            fixture
                .app
                .change_session(session.clone(), |reviewed| {
                    reviewed.review = mode;
                    reviewed.review_note = true;
                })
                .unwrap();
            let note = match mode {
                ReviewMode::None => {
                    "<partitur-review>Reviews are off for this session now: do not call request_review.</partitur-review>"
                }
                ReviewMode::EachUnit => {
                    "<partitur-review>Commit each finished, coherent piece of work, then call request_review with a summary and end your turn. Never call it with uncommitted changes. After the user asks for changes, fix them, commit and call request_review again.</partitur-review>"
                }
                ReviewMode::AtEnd => {
                    "<partitur-review>When all the work is done and committed, call request_review once with a summary and end your turn. Never call it with uncommitted changes. After the user asks for changes, fix them, commit and call request_review again.</partitur-review>"
                }
            };

            fixture.app.submit_prompt("two").unwrap();
            answer_files(&mut fixture);
            send(
                &mut fixture,
                &session,
                AgentUpdate::TurnEnded(StopReason::EndTurn),
            );
            fixture.app.submit_prompt("three").unwrap();
            answer_files(&mut fixture);

            let sent = prompts(&fixture.backend, &session);
            assert_eq!(sent[1], format!("{note}\n\ntwo"), "{mode:?}");
            assert_eq!(sent[2], "three", "{mode:?}");
        }
    }

    #[test]
    fn a_prompt_with_only_attachments_sends_nothing_but_them_once_instructions_are_given() {
        let dir = project_dir(&[]);
        let mut fixture = fixture();
        let project = fixture.open(&at(dir.path()));
        let session = created_session(&mut fixture, &project, Scope::Project, Vec::new());
        submit_and_end(&mut fixture, &session, "one");

        fixture
            .app
            .submit_prepared(&session, "", vec![prepared_shot()])
            .unwrap();
        answer_files(&mut fixture);

        assert_eq!(
            last_call(&fixture.backend),
            Call::Prompt {
                session,
                content: vec![PromptContent::image("image/png", b"hi")],
            }
        );
    }

    #[test]
    fn the_git_card_ignores_the_attachment_folder_and_counts_both_spellings_of_the_folder() {
        let (mut fixture, _dir, id) = repository_session_with(|_| Workspace::CheckedOut);
        let cwd = fixture.app.session(&id).unwrap().cwd.clone();
        fixture
            .app
            .sessions
            .update(&id, |session| {
                session.resolved_cwd = Some(at("/real/api"));
            })
            .unwrap();
        let kept = &fixture.app.settings;
        let global = GlobalSettings {
            layer: kept.global().clone(),
            home: Some(at("/home/u")),
            temp_dirs: kept.temp_dirs(&Machine::Local).to_vec(),
        };
        let mut settings = settings::Settings::new(
            global,
            kept.backends(&Machine::Local).to_vec(),
            kept.local_default().clone(),
        );
        for project in fixture.app.sessions.projects() {
            if let Some(read) = kept.project(&project.id) {
                settings.set_project(project.id.clone(), read.clone());
            }
        }
        fixture.app.settings = settings;
        let attachments = fixture.app.attachment_dir(&id).unwrap();
        for (n, path) in [
            cwd.join("a.rs"),
            at("/real/api/b.rs"),
            at(attachments.join("shot.png")),
            at("/home/u/.cache/c"),
            at("/home/u/visible/d"),
            at("/srv/elsewhere/e"),
        ]
        .into_iter()
        .enumerate()
        {
            send(
                &mut fixture,
                &id,
                AgentUpdate::ToolCall {
                    id: ToolCallId::new(format!("call-{n}")),
                    title: "read".into(),
                    kind: ToolKind::Read,
                    status: crate::backend::ToolStatus::Completed,
                    content: Vec::new(),
                    locations: vec![path.as_path().to_path_buf()],
                    raw_input: None,
                    call_result: None,
                    widget: None,
                },
            );
        }

        assert_eq!(
            git_card(&fixture).outside,
            [at("/home/u/visible/d"), at("/srv/elsewhere/e")]
        );
    }
}

// Rules the router decides with the components it routes to, pinned through `App`: what a
// failed load starts on, what stopping a queued prompt leaves, and the order of the checks of
// an archived orchestrator's proposal.
mod route_rules {
    use super::*;
    use crate::app::test_support::{deferred, finish};

    #[test]
    fn a_failed_load_starts_afresh_on_the_same_backend_with_the_same_model_and_effort() {
        let dir = project_dir(&[]);
        let project = discovered(&at(dir.path()));
        let mut old = stored_session(&project, "old", 1);
        old.backend = backend_id("b");
        old.model = Some(ConfigValueId::new("opus"));
        old.effort = Some(ConfigValueId::new("high"));
        old.instructions_injected = true;
        let mut fixture = fixture_on(
            store_with(&project, std::slice::from_ref(&old)),
            backends_a_and_b(),
            backend_id("a"),
        );
        select(&mut fixture.app, &fixture.store, old.id.clone());
        fixture.app.submit_prompt("again").unwrap();
        answer_files(&mut fixture);

        fixture
            .app
            .apply_event(BackendEvent::RequestFailed {
                request: load_request(&fixture.backend),
                session: old.id.clone(),
                error: SessionFailure::RequestFailed("gone".into()),
            })
            .unwrap();

        // Only the backend session and the instructions start afresh; unlike a switch of the
        // backend, the model and effort stay, and so does the backend.
        let fallen = saved(&fixture.store, &project.id, &old.id);
        assert_eq!(fallen.backend_session, None);
        assert!(!fallen.instructions_injected);
        assert_eq!(fallen.backend, backend_id("b"));
        assert_eq!(fallen.model, Some(ConfigValueId::new("opus")));
        assert_eq!(fallen.effort, Some(ConfigValueId::new("high")));
        let (request, _, _) = new_session_request(&fixture.backend);
        fixture
            .app
            .apply_event(BackendEvent::SessionCreated {
                request,
                session: old.id.clone(),
                backend_session: BackendSessionId::new("fresh"),
                config: Vec::new(),
            })
            .unwrap();
        answer_files(&mut fixture);
    }

    #[test]
    fn stopping_a_queued_prompt_leaves_the_prompts_deferred_for_the_session_waiting() {
        let Family {
            mut fixture,
            parent,
            child,
            ..
        } = family();
        fixture
            .app
            .apply_event(BackendEvent::SessionClosed {
                session: parent.clone(),
                error: SessionFailure::RequestFailed("agent crashed".into()),
            })
            .unwrap();
        select(&mut fixture.app, &fixture.store, parent.clone());
        fixture.app.submit_prompt("Plan it").unwrap();
        answer_files(&mut fixture);
        finish(&mut fixture, &child, "api done");
        assert_eq!(deferred(&fixture.app, &parent), 1);
        let calls = fixture.backend.calls().len();

        fixture.app.cancel().unwrap();

        assert_eq!(deferred(&fixture.app, &parent), 1);
        assert_eq!(status(&fixture.app), Status::Idle);
        assert_eq!(fixture.backend.calls().len(), calls);
    }

    #[test]
    fn an_archived_orchestrator_is_refused_before_its_proposal_is_looked_up() {
        let Family {
            mut fixture,
            parent,
            ..
        } = family();
        fixture.app.archive(parent.clone()).unwrap();

        let rejected = fixture
            .app
            .reject_proposal(parent.clone(), ProposalId::new(), None);

        assert!(matches!(rejected, Err(AppError::Archived(id)) if id == parent));
    }
}

/// An open project with one attached session of its own.
fn reporting_session(fixture: &mut Fixture) -> SessionId {
    let project =
        crate::testing::open_project(&mut fixture.app, &fixture.files, at("/work/shop")).unwrap();
    attached_session(fixture, &project, Scope::Project)
}

fn reported(session: &SessionId, tool: PartiturTool) -> BackendEvent {
    BackendEvent::ToolReported {
        session: session.clone(),
        tool,
    }
}

fn brainstorming() -> PartiturTool {
    PartiturTool::Workflow(superpowers(SuperpowersV7Event::StartBrainstorming))
}

#[test]
fn a_reported_tool_is_taken_in_like_a_call() {
    let mut fixture = in_memory();
    let session = reporting_session(&mut fixture);
    assert_eq!(fixture.app.session(&session).unwrap().workflow, None);

    fixture
        .app
        .apply_event(reported(&session, brainstorming()))
        .unwrap();
    assert!(fixture.app.session(&session).unwrap().workflow.is_some());

    let question = Question {
        text: "Which way?".into(),
        options: ["Inline", "Subagent"]
            .map(|label| QuestionOption {
                label: label.into(),
                description: None,
            })
            .into(),
    };
    fixture
        .app
        .apply_event(reported(&session, PartiturTool::AskUser(question)))
        .unwrap();
    assert!(fixture.app.session(&session).unwrap().question.is_some());
}

#[test]
fn a_reported_tool_that_is_refused_changes_nothing() {
    let mut fixture = in_memory();
    let session = reporting_session(&mut fixture);
    fixture
        .app
        .apply_event(BackendEvent::SessionClosed {
            session: session.clone(),
            error: SessionFailure::AgentExited,
        })
        .unwrap();

    fixture
        .app
        .apply_event(reported(&session, brainstorming()))
        .unwrap();

    assert_eq!(fixture.app.session(&session).unwrap().workflow, None);
}

#[test]
fn a_report_for_an_unknown_session_is_an_error() {
    let mut fixture = fixture();
    let ghost = SessionId::new();

    let result = fixture.app.apply_event(reported(&ghost, brainstorming()));

    assert!(matches!(result, Err(AppError::UnknownSession(id)) if id == ghost));
    assert!(fixture.app.live_sessions().is_empty());
    assert!(!fixture.store.has_records(&ghost));
}
