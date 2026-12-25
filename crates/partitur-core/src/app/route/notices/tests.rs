#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use crate::app::test_support::{
    Family, Fixture, ask_merge_or_pr, attached_session, build_plan_gate, call_propose, call_report,
    end_with, ended_with_question, family_on, finish, fixture, fixture_global, fixture_with,
    new_session_request, orchestrate, project_dir, proposed, read_request, repository, select,
    send, settle_store, store_with, stored_session, superpowers, turn_at_build_plan, two_children,
};
use crate::backend::{AgentUpdate, BackendEvent, SessionFailure, StopReason};
use crate::ids::{PermissionId, PermissionOptionId, ProjectId, ProposalId, RequestId, SessionId};
use crate::notifications::FocusRule;
use crate::notifier::{Notice, NoticeKey, NotifierEvent};
use crate::notify_event::NotifyEvent;
use crate::record::TranscriptRecord;
use crate::session::{Role, Scope, Status};
use crate::settings::{GlobalSettings, Level, ProjectSettings, RepositorySettings, SettingsLayer};
use crate::store::Store as _;
use crate::testing::at;
use crate::testing::{MemoryStore, NotifierCall, RecordingNotifier, discovered, single_claude};
use crate::tool_call::{PeerTool, ToolCall};

use crate::app::NotifierOutcome;

/// Hands the app a recording notifier and reports the window as unfocused.
fn watched(fixture: &mut Fixture) -> RecordingNotifier {
    let notifier = RecordingNotifier::new();
    fixture.app.set_notifier(Box::new(notifier.clone()));
    fixture.app.set_window_focused(false);
    notifier
}

/// The notices shown so far, oldest first.
fn shown(notifier: &RecordingNotifier) -> Vec<Notice> {
    notifier
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            NotifierCall::Show(notice) => Some(notice),
            NotifierCall::Withdraw(_) => None,
        })
        .collect()
}

/// A store whose projects all switch on just the events `names`.
fn notify_store(names: &[&str]) -> MemoryStore {
    let mut layer = SettingsLayer::default();
    let names: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
    layer.set_list(Level::Project, "notify", &names).unwrap();
    let store = MemoryStore::new();
    store.set_default_settings(ProjectSettings {
        project: layer,
        ..ProjectSettings::default()
    });
    store
}

fn name_of(fixture: &Fixture, project: &ProjectId) -> String {
    fixture.app.project(project).unwrap().name.clone()
}

fn notice(session: &SessionId, summary: &str, body: String) -> Notice {
    Notice {
        key: NoticeKey::Session(session.clone()),
        summary: summary.into(),
        body,
    }
}

fn key(session: &SessionId) -> NoticeKey {
    NoticeKey::Session(session.clone())
}

/// An open project without repositories and an attached project session in it.
fn plain(fixture: &mut Fixture) -> (tempfile::TempDir, ProjectId, SessionId) {
    let dir = project_dir(&[]);
    let project = fixture.open(&at(dir.path()));
    let session = attached_session(fixture, &project, Scope::Project);
    (dir, project, session)
}

/// Selects `session` and starts a turn of it.
fn run(fixture: &mut Fixture, session: &SessionId) {
    fixture.app.select_session(session.clone()).unwrap();
    fixture.app.submit_prompt("Fix the build").unwrap();
}

fn answer(fixture: &mut Fixture, session: &SessionId) {
    fixture
        .app
        .answer_permission(
            session.clone(),
            PermissionId(1),
            Some(PermissionOptionId::new("allow")),
        )
        .unwrap();
}

/// Lets `session` propose a session, which waits for the user's decision.
fn propose(fixture: &mut Fixture, session: &SessionId) {
    let reply = crate::testing::RecordingReply::new();
    fixture
        .app
        .call_tool(ToolCall {
            session: session.clone(),
            tool: PeerTool::ProposeSession {
                suggested: crate::Suggested::default(),
                repository: None,
                title: "Docs".into(),
                prompt: "Write the docs".into(),
                base: None,
            }
            .into(),
            reply: reply.clone(),
        })
        .unwrap();
    assert_eq!(reply.answers().len(), 1);
}

/// Creates a project session in `project`, whose creation is still pending.
fn created(fixture: &mut Fixture, project: &ProjectId) -> (SessionId, RequestId) {
    let session = fixture
        .app
        .new_session(project.clone(), Scope::Project)
        .unwrap();
    let (request, _, _) = new_session_request(&fixture.backend);
    (session, request)
}

/// Lets the creation `request` of `session` fail.
fn fail(fixture: &mut Fixture, session: &SessionId, request: RequestId) {
    fixture
        .app
        .apply_event(BackendEvent::RequestFailed {
            request,
            session: session.clone(),
            error: SessionFailure::AgentExited,
        })
        .unwrap();
}

#[test]
fn the_first_sync_records_without_posting() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let mut done = stored_session(&project, "done", 1);
    done.status = Status::Idle;
    let mut failed = stored_session(&project, "failed", 2);
    failed.status = Status::Failed;
    let mut fixture = fixture_with(store_with(&project, &[done, failed]));
    let notifier = watched(&mut fixture);

    fixture.app.sync_notifications();

    assert!(notifier.calls().is_empty());
    assert!(!fixture.app.take_attention_request());
}

#[test]
fn a_session_marked_interrupted_at_start_notifies() {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let mut running = stored_session(&project, "running", 1);
    running.status = Status::Running;
    let done = stored_session(&project, "done", 2);
    let mut fixture = fixture_with(store_with(&project, &[running.clone(), done]));
    let notifier = watched(&mut fixture);

    fixture.app.sync_notifications();

    let name = name_of(&fixture, &project.id);
    assert_eq!(
        notifier.calls(),
        [NotifierCall::Show(notice(
            &running.id,
            "running",
            format!("{name} — was interrupted")
        ))]
    );
    assert!(fixture.app.take_attention_request());
    fixture.app.sync_notifications();
    assert_eq!(notifier.calls().len(), 1);
}

#[test]
fn a_permission_request_notifies_with_its_title() {
    let mut fixture = fixture();
    let (_dir, project, session) = plain(&mut fixture);
    let notifier = watched(&mut fixture);
    fixture.app.sync_notifications();
    run(&mut fixture, &session);

    send(&mut fixture, &session, read_request());
    fixture.app.sync_notifications();

    let name = name_of(&fixture, &project);
    assert_eq!(
        notifier.calls(),
        [NotifierCall::Show(notice(
            &session,
            "untitled",
            format!("{name} — asks permission: Read main.rs")
        ))]
    );
}

#[test]
fn answering_withdraws() {
    for (store, last) in [
        (notify_store(&["permission"]), None),
        (MemoryStore::new(), Some("is running")),
    ] {
        let mut fixture = fixture_with(store);
        let (_dir, project, session) = plain(&mut fixture);
        let notifier = watched(&mut fixture);
        fixture.app.sync_notifications();
        run(&mut fixture, &session);
        send(&mut fixture, &session, read_request());
        fixture.app.sync_notifications();

        answer(&mut fixture, &session);
        fixture.app.sync_notifications();

        let name = name_of(&fixture, &project);
        let expected = match last {
            None => NotifierCall::Withdraw(key(&session)),
            Some(what) => {
                NotifierCall::Show(notice(&session, "untitled", format!("{name} — {what}")))
            }
        };
        assert_eq!(notifier.calls().len(), 2);
        assert_eq!(notifier.calls().last(), Some(&expected));
    }
}

#[test]
fn only_the_state_after_an_update_counts() {
    let mut fixture = fixture();
    let (_dir, project, session) = plain(&mut fixture);
    let notifier = watched(&mut fixture);
    fixture.app.sync_notifications();

    run(&mut fixture, &session);
    send(&mut fixture, &session, read_request());
    answer(&mut fixture, &session);
    fixture.app.sync_notifications();

    let name = name_of(&fixture, &project);
    assert_eq!(
        notifier.calls(),
        [NotifierCall::Show(notice(
            &session,
            "untitled",
            format!("{name} — is running")
        ))]
    );
}

#[test]
fn a_disabled_event_does_not_notify_but_a_lower_enabled_one_does() {
    let mut fixture = fixture_with(notify_store(&["running"]));
    let dir = project_dir(&["api"]);
    let project = fixture.open(&at(dir.path()));
    let session = attached_session(&mut fixture, &project, Scope::Repository(repository("api")));
    let notifier = watched(&mut fixture);
    fixture.app.sync_notifications();

    // The session proposes a session in its turn, so its proposal holds while it runs.
    run(&mut fixture, &session);
    propose(&mut fixture, &session);
    assert!(fixture.app.awaits_decision(&session));
    assert_eq!(
        fixture.app.session(&session).unwrap().status,
        Status::Running
    );
    fixture.app.sync_notifications();

    let name = name_of(&fixture, &project);
    let running = notice(&session, "untitled", format!("{name} · api — is running"));
    assert_eq!(notifier.calls(), [NotifierCall::Show(running.clone())]);

    // The turn ends with the proposal undecided: no status event, and the proposal is off.
    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    fixture.app.sync_notifications();

    assert_eq!(
        notifier.calls(),
        [
            NotifierCall::Show(running),
            NotifierCall::Withdraw(key(&session))
        ]
    );
}

#[test]
fn a_question_asked_during_a_turn_notifies_once_the_turn_ends() {
    let mut fixture = fixture();
    let (_dir, project, session) = plain(&mut fixture);
    let notifier = watched(&mut fixture);
    fixture.app.sync_notifications();
    run(&mut fixture, &session);
    fixture.app.sync_notifications();

    ask_merge_or_pr(&mut fixture, &session);
    fixture.app.sync_notifications();

    let name = name_of(&fixture, &project);
    let running = notice(&session, "untitled", format!("{name} — is running"));
    assert_eq!(notifier.calls(), [NotifierCall::Show(running.clone())]);

    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    fixture.app.sync_notifications();

    assert_eq!(
        notifier.calls(),
        [
            NotifierCall::Show(running),
            NotifierCall::Show(notice(
                &session,
                "untitled",
                format!("{name} — has a question")
            ))
        ]
    );
}

#[test]
fn a_gate_reached_during_a_turn_notifies_once_the_turn_ends() {
    let mut fixture = fixture();
    let (_dir, project, session) = plain(&mut fixture);
    let notifier = watched(&mut fixture);
    fixture.app.sync_notifications();
    run(&mut fixture, &session);
    fixture.app.sync_notifications();

    call_report(&mut fixture, &session, build_plan_gate()).unwrap();
    assert!(fixture.app.gate_open(&session).is_some());
    fixture.app.sync_notifications();

    let name = name_of(&fixture, &project);
    let running = notice(&session, "untitled", format!("{name} — is running"));
    assert_eq!(notifier.calls(), [NotifierCall::Show(running.clone())]);

    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    fixture.app.sync_notifications();

    assert_eq!(
        notifier.calls(),
        [
            NotifierCall::Show(running),
            NotifierCall::Show(notice(
                &session,
                "untitled",
                format!("{name} — waits at a gate")
            ))
        ]
    );
}

#[test]
fn a_child_uses_the_child_forms() {
    for (names, notifies) in [(["failed"], false), (["child_failed"], true)] {
        let Family {
            dir: _dir,
            mut fixture,
            project,
            parent: _,
            child,
        } = family_on(notify_store(&names));
        let notifier = watched(&mut fixture);
        fixture.app.sync_notifications();
        crate::app::test_support::orchestrate(&mut fixture, &child);
        fixture.app.sync_notifications();

        fixture
            .app
            .apply_event(BackendEvent::SessionClosed {
                session: child.clone(),
                error: SessionFailure::AgentExited,
            })
            .unwrap();
        assert_eq!(fixture.app.session(&child).unwrap().status, Status::Failed);
        fixture.app.sync_notifications();

        let name = name_of(&fixture, &project);
        let expected = if notifies {
            vec![NotifierCall::Show(notice(
                &child,
                "API endpoint",
                format!("{name} · api — failed"),
            ))]
        } else {
            Vec::new()
        };
        assert_eq!(notifier.calls(), expected, "{names:?}");
    }
}

#[test]
fn a_delegated_child_does_not_notify_for_its_wait() {
    let Family {
        dir: _dir,
        mut fixture,
        child,
        ..
    } = family_on(MemoryStore::new());
    let notifier = watched(&mut fixture);
    fixture.app.sync_notifications();

    turn_at_build_plan(&mut fixture, &child, "The plan is written");
    assert!(fixture.app.waits_for_orchestrator(&child));
    fixture.app.sync_notifications();

    let bodies: Vec<String> = shown(&notifier).into_iter().map(|n| n.body).collect();
    assert!(
        bodies.iter().all(|body| !body.contains("waits at a gate")),
        "{bodies:?}"
    );
    assert!(shown(&notifier).iter().all(|n| n.key != key(&child)));
}

#[test]
fn a_delegated_child_does_not_notify_for_its_wait_while_its_turn_runs() {
    let Family {
        dir: _dir,
        mut fixture,
        child,
        ..
    } = family_on(MemoryStore::new());
    let notifier = watched(&mut fixture);
    fixture.app.sync_notifications();
    orchestrate(&mut fixture, &child);
    fixture.app.sync_notifications();

    // The UI syncs after the tool call, while the turn still runs, and after the turn's end.
    call_report(&mut fixture, &child, build_plan_gate()).unwrap();
    fixture.app.sync_notifications();
    end_with(&mut fixture, &child, "The plan is written");
    assert!(fixture.app.waits_for_orchestrator(&child));
    fixture.app.sync_notifications();

    let bodies: Vec<String> = shown(&notifier).into_iter().map(|n| n.body).collect();
    assert!(
        bodies.iter().all(|body| !body.contains("waits at a gate")),
        "{bodies:?}"
    );
}

/// A child of a family whose project switches on just the child's question and gate events,
/// in a running turn with a question and a gate open, then held at `WaitingForYou` by a
/// permission request of the turn; the notifier has seen the first sync.
fn child_held_by_a_permission() -> (Family, RecordingNotifier) {
    let mut family = family_on(notify_store(&["child_question", "child_gate"]));
    let notifier = watched(&mut family.fixture);
    family.fixture.app.sync_notifications();
    orchestrate(&mut family.fixture, &family.child);
    ask_merge_or_pr(&mut family.fixture, &family.child);
    call_report(&mut family.fixture, &family.child, build_plan_gate()).unwrap();
    family.fixture.app.sync_notifications();
    send(&mut family.fixture, &family.child, read_request());
    assert_eq!(
        family.fixture.app.session(&family.child).unwrap().status,
        Status::WaitingForYou
    );
    (family, notifier)
}

#[test]
fn a_delegated_child_with_a_permission_request_does_not_notify_for_its_question_while_its_turn_runs()
 {
    let (mut family, notifier) = child_held_by_a_permission();

    family.fixture.app.sync_notifications();

    assert_eq!(bodies(&notifier), Vec::<String>::new());
}

#[test]
fn a_childs_question_notifies_once_the_turn_ends_while_its_permission_request_still_waits() {
    let (mut family, notifier) = child_held_by_a_permission();
    family.fixture.app.sync_notifications();

    end_with(&mut family.fixture, &family.child, "Waiting");
    assert_eq!(
        family.fixture.app.session(&family.child).unwrap().status,
        Status::WaitingForYou
    );
    assert!(!family.fixture.app.waits_for_orchestrator(&family.child));
    family.fixture.app.sync_notifications();

    let place = name_of(&family.fixture, &family.project);
    assert_eq!(
        bodies(&notifier),
        [format!("{place} · api — has a question")]
    );
}

#[test]
fn a_childs_permission_opens_the_orchestrator() {
    let Family {
        dir: _dir,
        mut fixture,
        project,
        parent,
        child,
    } = family_on(MemoryStore::new());
    let other = attached_session(&mut fixture, &project, Scope::Repository(repository("web")));
    let notifier = watched(&mut fixture);
    fixture.app.sync_notifications();
    crate::app::test_support::orchestrate(&mut fixture, &child);
    fixture.app.sync_notifications();
    let before = notifier.calls().len();

    send(&mut fixture, &child, read_request());
    fixture.app.sync_notifications();

    let name = name_of(&fixture, &project);
    let calls = notifier.calls();
    assert_eq!(calls.len(), before + 1);
    assert_eq!(
        calls.last(),
        Some(&NotifierCall::Show(notice(
            &child,
            "API endpoint",
            format!("{name} · api — asks permission: Read main.rs")
        )))
    );
    assert_eq!(fixture.app.session_to_open(&child), parent);
    assert_eq!(fixture.app.session_to_open(&parent), parent);
    assert_eq!(fixture.app.session_to_open(&other), other);

    fixture.app.notices_opened(&other);
    assert_eq!(notifier.calls().len(), before + 1);
    fixture.app.notices_opened(&parent);
    assert_eq!(
        notifier.calls().last(),
        Some(&NotifierCall::Withdraw(key(&child)))
    );

    answer(&mut fixture, &child);
    fixture.app.sync_notifications();
    assert_eq!(fixture.app.session_to_open(&child), child);
}

#[test]
fn opening_withdraws_and_counts_as_seen() {
    let mut fixture = fixture();
    let (_dir, project, session) = plain(&mut fixture);
    let notifier = watched(&mut fixture);
    fixture.app.sync_notifications();
    run(&mut fixture, &session);
    send(&mut fixture, &session, read_request());
    fixture.app.sync_notifications();
    // The answer changes the reason to running before the session is opened.
    answer(&mut fixture, &session);

    fixture.app.select_session(session.clone()).unwrap();
    fixture.app.sync_notifications();

    let name = name_of(&fixture, &project);
    assert_eq!(
        notifier.calls(),
        [
            NotifierCall::Show(notice(
                &session,
                "untitled",
                format!("{name} — asks permission: Read main.rs")
            )),
            NotifierCall::Withdraw(key(&session))
        ]
    );
}

#[test]
fn nothing_posts_while_focused() {
    let mut fixture = fixture();
    let dir = project_dir(&[]);
    let project = fixture.open(&at(dir.path()));
    let notifier = RecordingNotifier::new();
    fixture.app.set_notifier(Box::new(notifier.clone()));
    fixture.app.set_window_focused(true);
    let (session, request) = created(&mut fixture, &project);
    fixture.app.sync_notifications();

    fail(&mut fixture, &session, request);
    fixture.app.sync_notifications();

    assert!(notifier.calls().is_empty());
    assert!(!fixture.app.take_attention_request());
}

#[test]
fn a_proposal_reloaded_with_a_history_does_not_notify() {
    let dir = project_dir(&["api"]);
    let project = discovered(&at(dir.path()));
    let planner = stored_session(&project, "planner", 1);
    let store = store_with(&project, std::slice::from_ref(&planner));
    store
        .append_record(
            project.id.clone(),
            planner.id.clone(),
            &TranscriptRecord::ChildrenProposed {
                id: ProposalId::new(),
                children: vec![proposed("api", "Add the endpoint", "API endpoint")],
            },
        )
        .unwrap();
    let mut fixture = fixture_with(store.clone());
    let notifier = watched(&mut fixture);
    fixture.app.sync_notifications();

    select(&mut fixture.app, &store, planner.id.clone());
    assert!(fixture.app.awaits_decision(&planner.id));
    fixture.app.sync_notifications();

    assert!(shown(&notifier).is_empty());
}

#[test]
fn a_prompt_that_waited_for_the_history_notifies() {
    let Family {
        dir: _dir,
        mut fixture,
        project,
        parent,
        child,
    } = family_on(notify_store(&["running"]));
    let notifier = watched(&mut fixture);
    fixture.app.sync_notifications();
    fixture.app.unload(&parent);
    finish(&mut fixture, &child, "All done");
    fixture.app.sync_notifications();
    assert!(fixture.app.loading(&parent));
    assert!(shown(&notifier).is_empty());

    // The child's result goes out in the same update that brings the history back.
    settle_store(&mut fixture);
    assert_eq!(
        fixture.app.session(&parent).unwrap().status,
        Status::Running
    );
    fixture.app.sync_notifications();

    let name = name_of(&fixture, &project);
    let summary = fixture.app.session(&parent).unwrap().title.clone();
    assert_eq!(
        shown(&notifier),
        [notice(&parent, &summary, format!("{name} — is running"))]
    );
}

/// A permission request numbered `id` titled `title`.
fn request(id: u64, title: &str) -> AgentUpdate {
    match read_request() {
        AgentUpdate::PermissionRequested {
            tool_call_id,
            kind,
            options,
            name,
            locations,
            partitur_tool,
            ..
        } => AgentUpdate::PermissionRequested {
            id: PermissionId(id),
            tool_call_id,
            title: title.into(),
            kind,
            options,
            name,
            locations,
            partitur_tool,
            command: None,
        },
        other => other,
    }
}

#[test]
fn a_second_permission_request_under_the_same_reason_replaces_the_title() {
    let mut fixture = fixture();
    let (_dir, project, session) = plain(&mut fixture);
    let notifier = watched(&mut fixture);
    fixture.app.sync_notifications();
    run(&mut fixture, &session);
    send(&mut fixture, &session, read_request());
    fixture.app.sync_notifications();

    answer(&mut fixture, &session);
    send(&mut fixture, &session, request(2, "Edit lib.rs"));
    fixture.app.sync_notifications();

    let name = name_of(&fixture, &project);
    assert_eq!(
        shown(&notifier),
        [
            notice(
                &session,
                "untitled",
                format!("{name} — asks permission: Read main.rs")
            ),
            notice(
                &session,
                "untitled",
                format!("{name} — asks permission: Edit lib.rs")
            ),
        ]
    );
}

#[test]
fn a_renamed_sessions_notice_is_replaced_but_a_seen_one_stays_away() {
    let mut fixture = fixture();
    let dir = project_dir(&[]);
    let project = fixture.open(&at(dir.path()));
    let notifier = watched(&mut fixture);
    let (session, request) = created(&mut fixture, &project);
    fixture.app.sync_notifications();
    fail(&mut fixture, &session, request);
    fixture.app.sync_notifications();

    fixture
        .app
        .rename_session(session.clone(), "Renamed")
        .unwrap();
    fixture.app.sync_notifications();

    let name = name_of(&fixture, &project);
    let failed = |summary: &str| notice(&session, summary, format!("{name} — failed"));
    assert_eq!(shown(&notifier), [failed("untitled"), failed("Renamed")]);

    // Once opened, a rename shows nothing again.
    fixture.app.select_session(session.clone()).unwrap();
    fixture
        .app
        .rename_session(session.clone(), "Again")
        .unwrap();
    fixture.app.sync_notifications();
    assert_eq!(shown(&notifier), [failed("untitled"), failed("Renamed")]);
    assert_eq!(
        notifier.calls().last(),
        Some(&NotifierCall::Withdraw(key(&session)))
    );
}

#[test]
fn an_archived_session_withdraws_its_notice() {
    let mut fixture = fixture();
    let dir = project_dir(&[]);
    let project = fixture.open(&at(dir.path()));
    let notifier = watched(&mut fixture);
    let (session, request) = created(&mut fixture, &project);
    fixture.app.sync_notifications();
    fail(&mut fixture, &session, request);
    fixture.app.sync_notifications();
    assert_eq!(shown(&notifier).len(), 1);

    fixture.app.archive(session.clone()).unwrap();
    fixture.app.sync_notifications();

    assert_eq!(
        notifier.calls().last(),
        Some(&NotifierCall::Withdraw(key(&session)))
    );
    let calls = notifier.calls().len();
    fixture.app.sync_notifications();
    assert_eq!(notifier.calls().len(), calls);
}

#[test]
fn a_closed_projects_sessions_withdraw_their_notices() {
    let mut fixture = fixture();
    let dir = project_dir(&[]);
    let project = fixture.open(&at(dir.path()));
    let notifier = watched(&mut fixture);
    let (session, request) = created(&mut fixture, &project);
    fixture.app.sync_notifications();
    fail(&mut fixture, &session, request);
    fixture.app.sync_notifications();

    fixture.app.close_project(project).unwrap();
    fixture.app.sync_notifications();

    assert_eq!(
        notifier.calls().last(),
        Some(&NotifierCall::Withdraw(key(&session)))
    );
}

#[test]
fn broken_project_settings_use_the_default() {
    let store = MemoryStore::new();
    store.fail_next_settings_load();
    let mut fixture = fixture_with(store);
    let dir = project_dir(&[]);
    let project = fixture.open(&at(dir.path()));
    let notifier = watched(&mut fixture);
    let (session, request) = created(&mut fixture, &project);
    fixture.app.sync_notifications();

    fail(&mut fixture, &session, request);
    fixture.app.sync_notifications();

    let name = name_of(&fixture, &project);
    assert_eq!(
        notifier.calls(),
        [NotifierCall::Show(notice(
            &session,
            "untitled",
            format!("{name} — failed")
        ))]
    );
}

#[test]
fn every_reason_reads_as_its_text() {
    let mut fixture = fixture();
    let dir = project_dir(&["api"]);
    let project = fixture.open(&at(dir.path()));
    let api = || Scope::Repository(repository("api"));
    let gate = attached_session(&mut fixture, &project, api());
    let question = attached_session(&mut fixture, &project, api());
    let proposer = attached_session(&mut fixture, &project, api());
    let finished = attached_session(&mut fixture, &project, api());
    let notifier = watched(&mut fixture);
    // The turn runs when the first sync records the session, so the idle event its end
    // raises is not what it stood at already.
    run(&mut fixture, &finished);
    fixture.app.sync_notifications();

    // A question or a gate notifies once the turn it came in has ended.
    run(&mut fixture, &gate);
    call_report(
        &mut fixture,
        &gate,
        superpowers(crate::SuperpowersV7Event::RequestDesignApproval {
            path: "design.md".into(),
        }),
    )
    .unwrap();
    end_with(&mut fixture, &gate, "Please approve");
    run(&mut fixture, &question);
    ask_merge_or_pr(&mut fixture, &question);
    end_with(&mut fixture, &question, "Merge or PR?");
    propose(&mut fixture, &proposer);
    send(
        &mut fixture,
        &finished,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    let idle = attached_session(&mut fixture, &project, api());
    fixture.app.sync_notifications();

    let name = name_of(&fixture, &project);
    let mut bodies: Vec<(SessionId, String)> = shown(&notifier)
        .into_iter()
        .filter_map(|notice| match notice.key {
            NoticeKey::Session(id) => Some((id, notice.body)),
            NoticeKey::Update => None,
        })
        .collect();
    bodies.sort_by_key(|(id, _)| id.to_string());
    let mut expected: Vec<(SessionId, String)> = [
        (gate, "waits at a gate"),
        (question, "has a question"),
        (proposer, "proposes a session"),
        (finished, "is idle"),
        (idle, "is idle"),
    ]
    .into_iter()
    .map(|(id, what)| (id, format!("{name} · api — {what}")))
    .collect();
    expected.sort_by_key(|(id, _)| id.to_string());
    assert_eq!(bodies, expected);
}

#[test]
fn an_orchestrators_proposal_reads_as_a_split() {
    let Family {
        dir: _dir,
        mut fixture,
        project,
        parent,
        ..
    } = family_on(notify_store(&["proposal"]));
    let notifier = watched(&mut fixture);
    fixture.app.sync_notifications();

    call_propose(&mut fixture, &parent, two_children()).unwrap();
    fixture.app.sync_notifications();

    let name = name_of(&fixture, &project);
    let summary = fixture.app.session(&parent).unwrap().title.clone();
    assert_eq!(
        notifier.calls(),
        [NotifierCall::Show(notice(
            &parent,
            &summary,
            format!("{name} — proposes a split")
        ))]
    );
    assert!(fixture.app.session(&parent).unwrap().role == Role::Orchestrator);
}

#[test]
fn failures_report_once() {
    let mut fixture = fixture();
    let clicked = key(&SessionId::new());

    assert_eq!(
        fixture
            .app
            .apply_notifier_event(NotifierEvent::Failed("a".into())),
        NotifierOutcome::Report("a".into())
    );
    assert_eq!(
        fixture
            .app
            .apply_notifier_event(NotifierEvent::Failed("b".into())),
        NotifierOutcome::Nothing
    );
    assert_eq!(
        fixture.app.apply_notifier_event(NotifierEvent::Clicked {
            key: clicked.clone(),
            token: None,
        }),
        NotifierOutcome::Clicked {
            key: clicked,
            token: None,
        }
    );
}

#[test]
fn a_click_hands_its_activation_token_on_unchanged() {
    let mut fixture = fixture();
    let clicked = key(&SessionId::new());

    assert_eq!(
        fixture.app.apply_notifier_event(NotifierEvent::Clicked {
            key: clicked.clone(),
            token: Some("plasma-token-1".into()),
        }),
        NotifierOutcome::Clicked {
            key: clicked,
            token: Some("plasma-token-1".into()),
        }
    );
}

#[test]
fn post_notice_reaches_the_hub() {
    let mut fixture = fixture();
    let notifier = RecordingNotifier::new();
    fixture.app.set_notifier(Box::new(notifier.clone()));
    fixture.app.set_window_focused(true);
    let posted = notice(&SessionId::new(), "Update", "Partitur 1.2 is out".into());

    fixture.app.post_notice(posted.clone(), FocusRule::Always);
    fixture.app.withdraw_notice(&posted.key);

    assert_eq!(
        notifier.calls(),
        [
            NotifierCall::Show(posted.clone()),
            NotifierCall::Withdraw(posted.key)
        ]
    );
}

#[test]
fn set_notifier_sends_later_notices_to_the_new_one() {
    let mut fixture = fixture();
    let old = RecordingNotifier::new();
    fixture.app.set_notifier(Box::new(old.clone()));
    let new = RecordingNotifier::new();
    fixture.app.set_notifier(Box::new(new.clone()));
    fixture.app.set_window_focused(false);
    let posted = notice(&SessionId::new(), "Update", "Partitur 1.2 is out".into());

    fixture.app.post_notice(posted.clone(), FocusRule::WhenAway);

    assert!(old.calls().is_empty());
    assert_eq!(new.calls(), [NotifierCall::Show(posted)]);
}

/// A layer whose `notify` setting lists just the events `names`, set at `level`.
fn notify_layer(level: Level, names: &[&str]) -> SettingsLayer {
    let mut layer = SettingsLayer::default();
    let names: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
    layer.set_list(level, "notify", &names).unwrap();
    layer
}

/// `store`, whose projects all switch on just the events `names`.
fn with_notify(store: MemoryStore, names: &[&str]) -> MemoryStore {
    store.set_default_settings(ProjectSettings {
        project: notify_layer(Level::Project, names),
        ..ProjectSettings::default()
    });
    store
}

/// The bodies of the notices shown so far, oldest first.
fn bodies(notifier: &RecordingNotifier) -> Vec<String> {
    shown(notifier)
        .into_iter()
        .map(|notice| notice.body)
        .collect()
}

/// Lets `session` ask the user "Merge or PR?" and reach a gate, so both are open.
fn ask_and_reach_gate(fixture: &mut Fixture, session: &SessionId) {
    ask_merge_or_pr(fixture, session);
    call_report(fixture, session, build_plan_gate()).unwrap();
}

/// The scope of the sessions of the project with an `api` repository.
fn api() -> Scope {
    Scope::Repository(repository("api"))
}

/// Creates a session in `api` of `project`, whose creation is still pending.
fn created_in(fixture: &mut Fixture, project: &ProjectId) -> (SessionId, RequestId) {
    let session = fixture.app.new_session(project.clone(), api()).unwrap();
    let (request, _, _) = new_session_request(&fixture.backend);
    (session, request)
}

#[test]
fn a_session_notifies_for_exactly_the_event_its_setting_names() {
    type Case = (
        &'static str,
        &'static str,
        fn(&mut Fixture, &ProjectId) -> SessionId,
    );
    let cases: [Case; 7] = [
        (
            "permission",
            "asks permission: Read main.rs",
            |fixture, project| {
                let session = attached_session(fixture, project, api());
                run(fixture, &session);
                send(fixture, &session, read_request());
                session
            },
        ),
        ("question", "has a question", |fixture, project| {
            let session = attached_session(fixture, project, api());
            run(fixture, &session);
            ask_merge_or_pr(fixture, &session);
            end_with(fixture, &session, "Merge or PR?");
            session
        }),
        ("gate", "waits at a gate", |fixture, project| {
            let session = attached_session(fixture, project, api());
            run(fixture, &session);
            call_report(fixture, &session, build_plan_gate()).unwrap();
            end_with(fixture, &session, "Please approve");
            session
        }),
        ("proposal", "proposes a session", |fixture, project| {
            let session = attached_session(fixture, project, api());
            propose(fixture, &session);
            session
        }),
        ("running", "is running", |fixture, project| {
            let session = attached_session(fixture, project, api());
            run(fixture, &session);
            session
        }),
        ("idle", "is idle", |fixture, project| {
            attached_session(fixture, project, api())
        }),
        ("failed", "failed", |fixture, project| {
            let (session, request) = created_in(fixture, project);
            fail(fixture, &session, request);
            session
        }),
    ];
    for (name, what, act) in cases {
        let mut fixture = fixture_with(notify_store(&[name]));
        let dir = project_dir(&["api"]);
        let project = fixture.open(&at(dir.path()));
        let notifier = watched(&mut fixture);
        fixture.app.sync_notifications();

        let session = act(&mut fixture, &project);
        fixture.app.sync_notifications();

        let place = name_of(&fixture, &project);
        let title = fixture.app.session(&session).unwrap().title.clone();
        assert_eq!(
            notifier.calls(),
            [NotifierCall::Show(notice(
                &session,
                &title,
                format!("{place} · api — {what}")
            ))],
            "{name}"
        );
    }
}

#[test]
fn a_child_notifies_for_exactly_the_child_form_its_setting_names() {
    type Case = (
        &'static str,
        &'static str,
        fn(&mut Fixture, &ProjectId, &SessionId, &SessionId) -> SessionId,
    );
    let cases: [Case; 6] = [
        (
            "child_permission",
            "asks permission: Read main.rs",
            |fixture, _, _, child| {
                orchestrate(fixture, child);
                send(fixture, child, read_request());
                child.clone()
            },
        ),
        // A permission request that waits keeps the wait with the user, so the question
        // counts although the child has an orchestrator, once the turn ended and the request
        // outlasted it.
        (
            "child_question",
            "has a question",
            |fixture, _, _, child| {
                orchestrate(fixture, child);
                ask_merge_or_pr(fixture, child);
                send(fixture, child, read_request());
                end_with(fixture, child, "Waiting");
                assert!(!fixture.app.waits_for_orchestrator(child));
                child.clone()
            },
        ),
        ("child_gate", "waits at a gate", |fixture, _, _, child| {
            orchestrate(fixture, child);
            call_report(fixture, child, build_plan_gate()).unwrap();
            send(fixture, child, read_request());
            end_with(fixture, child, "The plan is written");
            assert!(!fixture.app.waits_for_orchestrator(child));
            child.clone()
        }),
        ("child_running", "is running", |fixture, _, _, child| {
            orchestrate(fixture, child);
            child.clone()
        }),
        ("child_idle", "is idle", |fixture, project, parent, _| {
            crate::app::test_support::attached_child(
                fixture,
                project,
                parent,
                "api",
                "API endpoint",
            )
        }),
        ("child_failed", "failed", |fixture, _, _, child| {
            orchestrate(fixture, child);
            fixture
                .app
                .apply_event(BackendEvent::SessionClosed {
                    session: child.clone(),
                    error: SessionFailure::AgentExited,
                })
                .unwrap();
            child.clone()
        }),
    ];
    for (name, what, act) in cases {
        let Family {
            dir: _dir,
            mut fixture,
            project,
            parent,
            child,
        } = family_on(notify_store(&[name]));
        let notifier = watched(&mut fixture);
        fixture.app.sync_notifications();

        let session = act(&mut fixture, &project, &parent, &child);
        fixture.app.sync_notifications();

        let place = name_of(&fixture, &project);
        let title = fixture.app.session(&session).unwrap().title.clone();
        assert_eq!(
            notifier.calls(),
            [NotifierCall::Show(notice(
                &session,
                &title,
                format!("{place} · api — {what}")
            ))],
            "{name}"
        );
    }
}

#[test]
fn a_plain_session_does_not_notify_for_the_child_forms() {
    // The child form of an event is not the session's own: a plain session ignores
    // `child_failed` and `child_idle`.
    let mut fixture = fixture_with(notify_store(&["child_failed", "child_idle"]));
    let dir = project_dir(&[]);
    let project = fixture.open(&at(dir.path()));
    let notifier = watched(&mut fixture);
    fixture.app.sync_notifications();

    let (session, request) = created(&mut fixture, &project);
    fail(&mut fixture, &session, request);
    fixture.app.sync_notifications();

    assert!(notifier.calls().is_empty());
}

#[test]
fn a_session_left_in_a_turn_notifies_for_interrupted_and_a_child_for_its_child_form() {
    for (name, interrupted) in [("interrupted", "solo"), ("child_interrupted", "child")] {
        let dir = project_dir(&["api"]);
        let project = discovered(&at(dir.path()));
        let mut solo = stored_session(&project, "solo", 1);
        solo.status = Status::Running;
        let mut parent = stored_session(&project, "parent", 2);
        parent.role = Role::Orchestrator;
        let mut child = stored_session(&project, "child", 3);
        child.scope = Scope::Repository(repository("api"));
        child.role = Role::Child {
            parent: parent.id.clone(),
        };
        child.status = Status::Running;
        let store = with_notify(
            store_with(&project, &[solo.clone(), parent, child.clone()]),
            &[name],
        );
        let mut fixture = fixture_with(store);
        let notifier = watched(&mut fixture);

        fixture.app.sync_notifications();

        let place = name_of(&fixture, &project.id);
        let expected = if interrupted == "solo" {
            notice(&solo.id, "solo", format!("{place} — was interrupted"))
        } else {
            notice(
                &child.id,
                "child",
                format!("{place} · api — was interrupted"),
            )
        };
        assert_eq!(notifier.calls(), [NotifierCall::Show(expected)], "{name}");
    }
}

#[test]
fn the_first_open_reason_in_the_order_of_the_events_wins() {
    let lists: [(&[&str], &str); 4] = [
        (
            &["permission", "question", "gate", "proposal"],
            "asks permission: Read main.rs",
        ),
        (&["question", "gate", "proposal"], "has a question"),
        (&["gate", "proposal"], "waits at a gate"),
        (&["proposal"], "proposes a session"),
    ];
    for (names, what) in lists {
        let mut fixture = fixture_with(notify_store(names));
        let dir = project_dir(&["api"]);
        let project = fixture.open(&at(dir.path()));
        let session = attached_session(&mut fixture, &project, api());
        let notifier = watched(&mut fixture);
        fixture.app.sync_notifications();
        // A question, a gate and a proposal are open, the turn has ended, and a permission
        // request waits.
        run(&mut fixture, &session);
        ask_and_reach_gate(&mut fixture, &session);
        propose(&mut fixture, &session);
        end_with(&mut fixture, &session, "Waiting");
        send(&mut fixture, &session, read_request());
        assert_eq!(
            fixture.app.session(&session).unwrap().status,
            Status::WaitingForYou
        );

        fixture.app.sync_notifications();

        let place = name_of(&fixture, &project);
        assert_eq!(
            bodies(&notifier),
            [format!("{place} · api — {what}")],
            "{names:?}"
        );
    }
}

#[test]
fn a_session_that_waits_with_nothing_open_for_an_enabled_event_notifies_for_nothing() {
    // Only a permission request holds the session, and its event is off; the question, gate
    // and proposal events are on but nothing of them is open, and waiting maps to no event.
    let mut fixture = fixture_with(notify_store(&["question", "gate", "proposal", "idle"]));
    let (_dir, _project, session) = plain(&mut fixture);
    let notifier = watched(&mut fixture);
    // The turn runs when the first sync records the session, so its idle event is not what
    // it stood at already.
    run(&mut fixture, &session);
    fixture.app.sync_notifications();
    send(&mut fixture, &session, read_request());
    assert_eq!(
        fixture.app.session(&session).unwrap().status,
        Status::WaitingForYou
    );

    fixture.app.sync_notifications();

    assert!(notifier.calls().is_empty());
}

#[test]
fn a_turn_that_ends_leaves_the_session_idle_and_raises_the_idle_notice_once() {
    let mut fixture = fixture_with(notify_store(&["idle"]));
    let (_dir, project, session) = plain(&mut fixture);
    let notifier = watched(&mut fixture);
    run(&mut fixture, &session);
    // The app syncs after every update, so it saw the turn run before it ended.
    fixture.app.sync_notifications();

    end_with(&mut fixture, &session, "Done");
    fixture.app.sync_notifications();
    fixture.app.sync_notifications();

    assert_eq!(fixture.app.session(&session).unwrap().status, Status::Idle);
    let place = name_of(&fixture, &project);
    assert_eq!(bodies(&notifier), [format!("{place} — is idle")]);
}

#[test]
fn a_turn_that_ends_raises_no_notice_while_the_idle_event_is_off() {
    let others: Vec<&str> = NotifyEvent::ALL
        .into_iter()
        .filter(|event| *event != NotifyEvent::Idle)
        .map(NotifyEvent::name)
        .collect();
    let mut fixture = fixture_with(notify_store(&others));
    let (_dir, _project, session) = plain(&mut fixture);
    let notifier = watched(&mut fixture);
    run(&mut fixture, &session);
    fixture.app.sync_notifications();
    let before = shown(&notifier).len();

    end_with(&mut fixture, &session, "Done");
    fixture.app.sync_notifications();

    assert_eq!(fixture.app.session(&session).unwrap().status, Status::Idle);
    assert_eq!(shown(&notifier).len(), before);
}

#[test]
fn a_question_alone_counts_only_while_the_session_waits() {
    // The question is open during the turn: nothing of it notifies until the turn ends.
    let mut fixture = fixture_with(notify_store(&["question", "gate"]));
    let (_dir, project, session) = plain(&mut fixture);
    let notifier = watched(&mut fixture);
    fixture.app.sync_notifications();
    run(&mut fixture, &session);
    ask_and_reach_gate(&mut fixture, &session);
    fixture.app.sync_notifications();
    assert!(notifier.calls().is_empty());

    end_with(&mut fixture, &session, "Waiting");
    fixture.app.sync_notifications();

    let place = name_of(&fixture, &project);
    assert_eq!(bodies(&notifier), [format!("{place} — has a question")]);
}

#[test]
fn a_delegated_childs_question_does_not_notify() {
    let Family {
        dir: _dir,
        mut fixture,
        child,
        ..
    } = family_on(MemoryStore::new());
    let notifier = watched(&mut fixture);
    fixture.app.sync_notifications();

    ended_with_question(&mut fixture, &child);
    assert!(fixture.app.waits_for_orchestrator(&child));
    fixture.app.sync_notifications();

    assert!(shown(&notifier).iter().all(|n| n.key != key(&child)));
}

#[test]
fn only_a_childs_permission_notice_opens_its_orchestrator() {
    for (name, setup) in [
        ("child_question", 0),
        ("child_gate", 1),
        ("child_failed", 2),
        ("child_running", 3),
    ] {
        let Family {
            dir: _dir,
            mut fixture,
            child,
            ..
        } = family_on(notify_store(&[name]));
        let notifier = watched(&mut fixture);
        fixture.app.sync_notifications();
        orchestrate(&mut fixture, &child);
        match setup {
            // The permission request outlasts the turn, so the wait stays the user's.
            0 => {
                ask_merge_or_pr(&mut fixture, &child);
                send(&mut fixture, &child, read_request());
                end_with(&mut fixture, &child, "Waiting");
            }
            1 => {
                call_report(&mut fixture, &child, build_plan_gate()).unwrap();
                send(&mut fixture, &child, read_request());
                end_with(&mut fixture, &child, "The plan is written");
            }
            2 => fixture
                .app
                .apply_event(BackendEvent::SessionClosed {
                    session: child.clone(),
                    error: SessionFailure::AgentExited,
                })
                .unwrap(),
            _ => {}
        }
        fixture.app.sync_notifications();
        assert_eq!(notifier.calls().len(), 1, "{name}");

        assert_eq!(fixture.app.session_to_open(&child), child, "{name}");
    }
}

#[test]
fn an_unknown_session_opens_itself() {
    let fixture = fixture();
    let unknown = SessionId::new();

    assert_eq!(fixture.app.session_to_open(&unknown), unknown);
}

#[test]
fn sessions_reach_the_hub_in_the_order_of_the_sessions() {
    let mut fixture = fixture();
    let dir = project_dir(&[]);
    let project = fixture.open(&at(dir.path()));
    let notifier = watched(&mut fixture);
    let (first, first_request) = created(&mut fixture, &project);
    let (second, second_request) = created(&mut fixture, &project);
    let (third, third_request) = created(&mut fixture, &project);
    fixture.app.sync_notifications();

    // They fail in another order than they are listed in.
    fail(&mut fixture, &third, third_request);
    fail(&mut fixture, &first, first_request);
    fail(&mut fixture, &second, second_request);
    fixture.app.sync_notifications();

    let listed = fixture.app.live_sessions();
    let posted: Vec<NoticeKey> = shown(&notifier).into_iter().map(|n| n.key).collect();
    assert_eq!(posted, listed.iter().map(key).collect::<Vec<_>>());
    assert_eq!(posted.len(), 3);
    assert!([&first, &second, &third].iter().all(|s| listed.contains(s)));
}

#[test]
fn a_session_names_its_own_project_among_several() {
    let mut fixture = fixture();
    let first_dir = project_dir(&[]);
    let second_dir = project_dir(&[]);
    let first = fixture.open(&at(first_dir.path()));
    let second = fixture.open(&at(second_dir.path()));
    assert_ne!(name_of(&fixture, &first), name_of(&fixture, &second));
    let notifier = watched(&mut fixture);
    let (session, request) = created(&mut fixture, &second);
    fixture.app.sync_notifications();

    fail(&mut fixture, &session, request);
    fixture.app.sync_notifications();

    let place = name_of(&fixture, &second);
    assert_eq!(bodies(&notifier), [format!("{place} — failed")]);
}

#[test]
fn a_repository_layer_beats_the_project_layer_for_its_sessions_only() {
    let store = MemoryStore::new();
    let mut settings = ProjectSettings {
        project: notify_layer(Level::Project, &["idle"]),
        ..ProjectSettings::default()
    };
    settings.repositories.insert(
        repository("api"),
        RepositorySettings {
            layer: notify_layer(Level::Repository, &["failed"]),
            ..RepositorySettings::default()
        },
    );
    store.set_default_settings(settings);
    let mut fixture = fixture_with(store);
    let dir = project_dir(&["api", "web"]);
    let project = fixture.open(&at(dir.path()));
    let notifier = watched(&mut fixture);
    fixture.app.sync_notifications();
    let mut failed = Vec::new();
    for scope in [
        Scope::Repository(repository("api")),
        Scope::Repository(repository("web")),
        Scope::Project,
    ] {
        let session = fixture.app.new_session(project.clone(), scope).unwrap();
        let (request, _, _) = new_session_request(&fixture.backend);
        failed.push((session, request));
    }
    for (session, request) in &failed {
        fail(&mut fixture, session, *request);
    }
    fixture.app.sync_notifications();

    // Only the sessions of `api` switch on `failed`; the others have the project's `idle`.
    let place = name_of(&fixture, &project);
    assert_eq!(bodies(&notifier), [format!("{place} · api — failed")]);
    assert_eq!(shown(&notifier)[0].key, key(&failed[0].0));
}

#[test]
fn the_global_layer_applies_when_the_project_sets_nothing() {
    let (backends, default) = single_claude();
    let global = GlobalSettings {
        layer: notify_layer(Level::Global, &["running"]),
        ..GlobalSettings::default()
    };
    let mut fixture = fixture_global(MemoryStore::new(), backends, default, global);
    let dir = project_dir(&[]);
    let project = fixture.open(&at(dir.path()));
    let notifier = watched(&mut fixture);
    let (session, request) = created(&mut fixture, &project);
    fixture.app.sync_notifications();

    fail(&mut fixture, &session, request);
    fixture.app.sync_notifications();

    assert!(notifier.calls().is_empty());
}

#[test]
fn a_restored_session_notifies_again_although_it_was_opened_while_archived() {
    let mut fixture = fixture();
    let dir = project_dir(&[]);
    let project = fixture.open(&at(dir.path()));
    let notifier = watched(&mut fixture);
    let (session, request) = created(&mut fixture, &project);
    fixture.app.sync_notifications();
    fail(&mut fixture, &session, request);
    fixture.app.sync_notifications();
    fixture.app.archive(session.clone()).unwrap();
    fixture.app.sync_notifications();
    assert_eq!(shown(&notifier).len(), 1);

    // An archived session does not stand at anything, so opening it records nothing.
    fixture.app.notices_opened(&session);
    fixture.app.restore(session.clone()).unwrap();
    fixture.app.sync_notifications();

    assert_eq!(shown(&notifier).len(), 2);
}

#[test]
fn a_reopened_project_notifies_again_although_a_session_was_opened_while_it_was_closed() {
    let mut fixture = fixture();
    let dir = project_dir(&[]);
    let project = fixture.open(&at(dir.path()));
    let notifier = watched(&mut fixture);
    let (session, request) = created(&mut fixture, &project);
    fixture.app.sync_notifications();
    fail(&mut fixture, &session, request);
    fixture.app.sync_notifications();
    fixture.app.close_project(project.clone()).unwrap();
    fixture.app.sync_notifications();
    assert_eq!(shown(&notifier).len(), 1);

    fixture.app.notices_opened(&session);
    fixture.open(&at(dir.path()));
    fixture.app.sync_notifications();

    assert_eq!(shown(&notifier).len(), 2);
}

#[test]
fn a_stored_childs_undecided_proposal_notifies_for_the_proposal_event() {
    let dir = project_dir(&["api"]);
    let project = discovered(&at(dir.path()));
    let mut parent = stored_session(&project, "parent", 1);
    parent.role = Role::Orchestrator;
    let mut child = stored_session(&project, "child", 2);
    child.scope = Scope::Repository(repository("api"));
    child.role = Role::Child {
        parent: parent.id.clone(),
    };
    child.status = Status::Running;
    let store = with_notify(
        store_with(&project, &[parent, child.clone()]),
        &["proposal"],
    );
    store
        .append_record(
            project.id.clone(),
            child.id.clone(),
            &TranscriptRecord::ChildrenProposed {
                id: ProposalId::new(),
                children: vec![proposed("api", "Add the endpoint", "API endpoint")],
            },
        )
        .unwrap();
    let mut fixture = fixture_with(store.clone());
    let notifier = watched(&mut fixture);

    // The child was left in a turn, so the first sync notifies; its history is loaded first.
    select(&mut fixture.app, &store, child.id.clone());
    assert!(fixture.app.awaits_decision(&child.id));
    fixture.app.sync_notifications();

    let place = name_of(&fixture, &project.id);
    assert_eq!(
        notifier.calls(),
        [NotifierCall::Show(notice(
            &child.id,
            "child",
            format!("{place} · api — proposes a session")
        ))]
    );
}

#[test]
fn notices_held_before_the_focus_is_known_are_shown_in_the_order_they_came() {
    let mut fixture = fixture();
    let notifier = RecordingNotifier::new();
    fixture.app.set_notifier(Box::new(notifier.clone()));
    let first = notice(&SessionId::new(), "First", "one".into());
    let second = notice(&SessionId::new(), "Second", "two".into());
    fixture.app.post_notice(first.clone(), FocusRule::WhenAway);
    fixture.app.post_notice(second.clone(), FocusRule::WhenAway);
    assert!(notifier.calls().is_empty());

    fixture.app.set_window_focused(false);

    assert_eq!(
        notifier.calls(),
        [NotifierCall::Show(first), NotifierCall::Show(second)]
    );
}
