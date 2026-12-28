#![allow(clippy::disallowed_methods)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::Path;

use tempfile::TempDir;

use crate::app::test_support::{
    Fixture, answer_files, attached_session, backend_id, choice, connect_host_offering, decision,
    effort, fixture_global, fixture_on, from_card, host_config, lose_host, model, on_host,
    project_dir, prompts, proposal_settings, proposed, read_request, remote_app, remote_app_with,
    remote_project, repository, saved, select, send, status, store_with, stored_session,
    two_children, waiting_on_the_card,
};
use crate::app::tests::load_request;
use crate::app::{App, AppError, Approval, ChildChoice, Cleanup, Prepared};
use crate::backend::{
    AgentUpdate, BackendError, BackendEvent, PermissionKind, PermissionOption, PromptContent,
    SentAttachment, SessionFailure, StopReason, ToolKind, ToolStatus,
};
use crate::config_file::{
    AppliedConfig, ConfigEvent, ConfigSnapshot, ConfigValues, Fingerprint, HostConfig,
};
use crate::file_opener::FileOpener;
use crate::files::FilesQuery;
use crate::git::{Head, WorktreeInfo};
use crate::host::{HostEvent, HostFacts, HostState, HostView, NotConnected};
use crate::host_links::HostTarget;
use crate::ids::{
    BackendId, BackendInfo, BackendSessionId, ConfigValueId, HostLinkId, PermissionId,
    PermissionOptionId, ProjectId, RepositoryId, RequestId, SessionId, ToolCallId,
};
use crate::machine_path::{Machine, MachinePath};
use crate::project::Project;
use crate::record::TranscriptRecord;
use crate::session::{
    BranchChoice, BranchMode, ReportedWorkspace, Scope, Session, Status, Workspace,
};
use crate::settings::{GlobalSettings, Level, ProjectSettings, RepositorySettings, SettingsLayer};
use crate::store::Store as _;
use crate::testing::{
    Call, ConfigCall, GitCall, HostCall, RecordingHostLinks, ScriptedConfigFile, at, at_host,
    connect_host, host, repo_info, settle, single_claude,
};
use crate::tool_notes::ToolNotes;

/// The machine `host`.
fn the_host() -> Machine {
    on_host("/w").machine().clone()
}

/// The ids of `backends`.
fn ids(backends: &[BackendInfo]) -> Vec<&str> {
    backends.iter().map(|info| info.id.as_str()).collect()
}

/// Opens a project with the repositories `api` and `web` on this computer beside the remote one.
fn local_project(fixture: &mut Fixture) -> (TempDir, ProjectId) {
    let dir = project_dir(&["api", "web"]);
    let project = fixture.open(&at(dir.path()));
    (dir, project)
}

/// The backend of the last session the app asked for.
fn last_backend(fixture: &Fixture) -> BackendId {
    fixture
        .backend
        .calls()
        .into_iter()
        .rev()
        .find_map(|call| match call {
            Call::NewSession { backend, .. } => Some(backend),
            _ => None,
        })
        .unwrap()
}

/// Checks that `result` says `host` is not connected.
fn assert_not_connected<T: std::fmt::Debug>(result: Result<T, AppError>) {
    let error = result.unwrap_err();
    assert!(matches!(error, AppError::NotConnected(_)), "{error:?}");
    assert_eq!(error.to_string(), "host is not connected");
}

/// Everything the store holds of `project`.
fn stored(fixture: &Fixture, project: &ProjectId) -> String {
    let sessions = fixture.store.load_sessions(project.clone()).unwrap();
    let records: Vec<_> = sessions
        .iter()
        .map(|session| {
            fixture
                .store
                .load_records(project.clone(), session.id.clone())
                .unwrap()
        })
        .collect();
    format!("{sessions:?} {records:?}")
}

/// The children of [`two_children`] as the card of `session` starts them, working in the
/// repositories as they are.
fn as_they_are(fixture: &Fixture, session: &SessionId) -> Vec<ChildChoice> {
    let children = ["api", "web"]
        .into_iter()
        .map(|name| ChildChoice {
            branch: BranchChoice {
                mode: BranchMode::CheckedOut,
                ..BranchChoice::default()
            },
            ..choice(name, "Do it", "Child", false)
        })
        .collect();
    from_card(&fixture.app, session, children)
}

#[test]
fn a_remote_project_offers_its_hosts_backends() {
    let (mut fixture, remote) = remote_app();
    let (_dir, local) = local_project(&mut fixture);

    assert_eq!(ids(fixture.app.backends_of(&remote)), ["remote"]);
    assert_eq!(ids(fixture.app.backends_of(&local)), ["claude"]);
    assert_eq!(ids(fixture.app.backends()), ["claude"]);
    assert_eq!(fixture.app.default_backend(), &backend_id("claude"));

    lose_host(&mut fixture.app);

    assert!(fixture.app.backends_of(&remote).is_empty());
    assert_eq!(ids(fixture.app.backends_of(&local)), ["claude"]);
}

#[test]
fn a_new_session_of_a_remote_project_starts_on_the_hosts_default() {
    let (mut fixture, remote) = remote_app();
    let (_dir, local) = local_project(&mut fixture);

    fixture.app.new_session(remote, Scope::Project).unwrap();
    assert_eq!(last_backend(&fixture), backend_id("remote"));

    fixture.app.new_session(local, Scope::Project).unwrap();
    assert_eq!(last_backend(&fixture), backend_id("claude"));
}

#[test]
fn a_prompt_to_a_host_that_is_not_connected_says_so() {
    let (mut fixture, remote) = remote_app();
    let session = attached_session(&mut fixture, &remote, Scope::Project);
    let proposal = waiting_on_the_card(&mut fixture, &session, two_children());
    let children = as_they_are(&fixture, &session);
    let calls = fixture.backend.calls();
    let before = stored(&fixture, &remote);

    lose_host(&mut fixture.app);

    assert_not_connected(fixture.app.submit_prompt("Go on"));
    assert_not_connected(fixture.app.new_session(remote.clone(), Scope::Project));
    assert_not_connected(fixture.app.approve_proposal(
        session.clone(),
        proposal.clone(),
        children.clone(),
    ));
    assert_eq!(fixture.backend.calls(), calls);
    assert_eq!(stored(&fixture, &remote), before);
    assert_eq!(decision(&fixture.app, &session, &proposal), None);

    // The proposal waits until the host is back.
    connect_host_offering(&mut fixture.app, &["remote"]);
    let approved = fixture
        .app
        .approve_proposal(session, proposal, children)
        .unwrap();
    assert!(matches!(approved, Approval::Started(started) if started.len() == 2));
    assert_eq!(last_backend(&fixture), backend_id("remote"));
    answer_files(&mut fixture);
}

#[test]
fn what_is_heard_of_a_connection_that_is_gone_changes_nothing() {
    let (mut fixture, _) = remote_app();
    let host = host("host");
    let link = fixture.app.host_states.link(&host).unwrap();
    lose_host(&mut fixture.app);
    let before = fixture.app.hosts();

    let reason = "told a second time".to_owned();
    fixture
        .app
        .apply_host_event(HostEvent::Lost { host, link, reason });

    assert_eq!(fixture.app.hosts(), before);
}

#[test]
fn the_view_of_a_session_tells_that_its_host_is_away() {
    let (mut fixture, remote) = remote_app();
    let session = attached_session(&mut fixture, &remote, Scope::Project);
    fixture.app.select_session(session).unwrap();
    let away = |app: &App| app.session_view().unwrap().away;
    assert_eq!(away(&fixture.app), None);

    lose_host(&mut fixture.app);

    assert_eq!(away(&fixture.app), fixture.app.host_of(&remote));
    assert!(away(&fixture.app).is_some());
    fixture.app.connect_host(&host("host"));
    assert_eq!(away(&fixture.app).unwrap().state, HostState::Connecting);
    connect_host_offering(&mut fixture.app, &["remote"]);
    assert_eq!(away(&fixture.app), None);
}

/// An app with a session on `host` that made the worktree `/wt/feat-x`, whose host is connected.
fn remote_worktree() -> (Fixture, SessionId) {
    let project = remote_project();
    let scope = Scope::Repository(RepositoryId::try_from("api").unwrap());
    let session = Session {
        scope,
        workspace: Workspace::Worktree {
            branch: "feat/x".into(),
            base: "main".into(),
            fetched: false,
            path: on_host("/wt/feat-x"),
        },
        ..stored_session(&project, "login", 1)
    };
    let id = session.id.clone();
    let (backends, default) = single_claude();
    let mut fixture = fixture_on(store_with(&project, &[session]), backends, default);
    connect_host_offering(&mut fixture.app, &["remote"]);
    (fixture, id)
}

fn all_of(session: &SessionId) -> [Cleanup; 1] {
    [Cleanup {
        session: session.clone(),
        remove_worktree: true,
        delete_branch: true,
    }]
}

#[test]
fn a_session_of_an_absent_host_is_deleted_without_its_worktree() {
    let (mut fixture, session) = remote_worktree();
    lose_host(&mut fixture.app);
    let (git, agents) = (fixture.git.calls(), fixture.backend.calls());

    let summary = fixture.app.delete_summary(&session).unwrap();

    let [line] = summary.cleanup.as_slice() else {
        panic!("not one line: {:?}", summary.cleanup);
    };
    let gone = NotConnected(host("host"));
    assert_eq!(line.unavailable, Some(gone));
    assert!(!line.loading);
    assert_eq!((&line.worktree, &line.branch), (&None, &None));

    fixture
        .app
        .delete(session.clone(), &all_of(&session))
        .unwrap();

    assert!(fixture.app.tree().projects[0].sessions.is_empty());
    assert_eq!(fixture.git.calls(), git);
    assert_eq!(fixture.backend.calls(), agents);
}

#[test]
fn a_host_lost_while_the_delete_sheet_shows_removes_nothing() {
    let (mut fixture, session) = remote_worktree();
    let mut info = repo_info(on_host("/w/api"), "main", &["main", "feat/x"], &[]);
    info.worktrees.push(WorktreeInfo {
        path: on_host("/wt/feat-x"),
        head: Head::Branch("feat/x".into()),
        prunable: false,
    });
    fixture.git.add_repository(on_host("/w/api"), info);
    fixture.app.delete_summary(&session).unwrap();
    settle(&mut fixture.app, &fixture.git);
    answer_files(&mut fixture);
    let read = fixture.app.cleanup(&session);
    assert_eq!(read[0].unavailable, None);
    assert!(read[0].worktree.is_some());

    lose_host(&mut fixture.app);

    let shown = fixture.app.cleanup(&session);
    assert!(shown[0].unavailable.is_some());
    assert_eq!(shown[0].worktree, read[0].worktree);
    let git = fixture.git.calls();
    fixture
        .app
        .delete(session.clone(), &all_of(&session))
        .unwrap();
    assert_eq!(fixture.git.calls(), git);
}

#[test]
fn each_machine_has_its_own_home() {
    let (mut fixture, _) = remote_app();
    let the_host = Machine::Host(host("host"));
    let mac = Machine::Host(crate::testing::host("mac"));
    assert_eq!(fixture.app.home_on(&the_host), Some(&on_host("/home/host")));
    assert_eq!(fixture.app.home_on(&mac), None);
    let here = fixture.app.home_on(&Machine::Local);
    assert!(here.is_none_or(|home| *home.machine() == Machine::Local));

    lose_host(&mut fixture.app);

    assert_eq!(fixture.app.home_on(&the_host), None);
}

#[test]
fn a_host_lost_while_git_works_for_a_split_starts_none_of_its_children() {
    let (mut fixture, remote) = remote_app();
    let session = attached_session(&mut fixture, &remote, Scope::Project);
    for name in ["api", "web"] {
        let path = on_host("/w").join(name);
        let info = repo_info(&path, "main", &["main"], &[]);
        fixture.git.add_repository(path, info);
    }
    let proposal = waiting_on_the_card(&mut fixture, &session, two_children());
    let children: Vec<ChildChoice> = as_they_are(&fixture, &session)
        .into_iter()
        .map(|child| ChildChoice {
            branch: BranchChoice {
                mode: BranchMode::NewBranch,
                branch: "feat/x".into(),
                ..BranchChoice::default()
            },
            ..child
        })
        .collect();
    fixture
        .app
        .check_split(&session, &proposal, &children)
        .unwrap();
    assert!(crate::testing::settle(&mut fixture.app, &fixture.git).is_empty());
    let pending = fixture
        .app
        .approve_proposal(session.clone(), proposal.clone(), children)
        .unwrap();
    assert_eq!(pending, Approval::Pending);
    let sessions = fixture.store.load_sessions(remote.clone()).unwrap().len();

    lose_host(&mut fixture.app);
    let errors = crate::testing::settle(&mut fixture.app, &fixture.git);

    let texts: Vec<String> = errors.iter().map(ToString::to_string).collect();
    assert_eq!(texts, ["host is not connected"]);
    assert_eq!(fixture.store.load_sessions(remote).unwrap().len(), sessions);
    assert_eq!(decision(&fixture.app, &session, &proposal), None);
}

#[test]
fn nothing_is_moved_to_a_backend_of_a_host_that_is_not_connected() {
    let (mut fixture, remote) = remote_app();
    connect_host_offering(&mut fixture.app, &["remote", "other"]);
    let session = attached_session(&mut fixture, &remote, Scope::Project);
    let calls = fixture.backend.calls().len();

    lose_host(&mut fixture.app);
    assert_not_connected(
        fixture
            .app
            .switch_backend(session.clone(), backend_id("other")),
    );
    assert_eq!(fixture.backend.calls().len(), calls);

    connect_host_offering(&mut fixture.app, &["remote", "other"]);
    let local_only = fixture
        .app
        .switch_backend(session.clone(), backend_id("claude"));
    assert!(matches!(local_only, Err(AppError::UnknownBackend(_))));
    fixture
        .app
        .switch_backend(session, backend_id("other"))
        .unwrap();
    assert_eq!(last_backend(&fixture), backend_id("other"));
}

#[test]
fn the_new_session_sheet_of_a_remote_project_offers_its_host() {
    let (mut fixture, remote) = remote_app();
    connect_host_offering(&mut fixture.app, &["remote", "other"]);

    fixture
        .app
        .prepare_session(remote.clone(), Scope::Project)
        .unwrap();

    let draft = fixture.app.draft().unwrap();
    assert_eq!(draft.backend, backend_id("remote"));
    assert_eq!(ids(&draft.backends), ["remote", "other"]);
    assert!(matches!(
        fixture.app.draft_backend(backend_id("claude")),
        Err(AppError::UnknownBackend(_))
    ));
    fixture.app.draft_backend(backend_id("other")).unwrap();
    assert_eq!(last_backend(&fixture), backend_id("other"));

    let calls = fixture.backend.calls().len();
    lose_host(&mut fixture.app);

    assert_not_connected(fixture.app.draft_backend(backend_id("remote")));
    assert_not_connected(fixture.app.create_from_draft());
    assert_not_connected(fixture.app.prepare_session(remote, Scope::Project));
    assert_eq!(fixture.backend.calls().len(), calls);
    assert!(fixture.app.draft().is_some());
}

#[test]
fn the_same_backend_name_on_two_machines_keeps_its_own_models() {
    let (mut fixture, remote) = remote_app();
    connect_host_offering(&mut fixture.app, &["claude"]);
    let (_dir, local) = local_project(&mut fixture);
    let here = attached_session(&mut fixture, &local, Scope::Project);
    let there = attached_session(&mut fixture, &remote, Scope::Project);
    let claude = backend_id("claude");
    let options = |name: &str| vec![model(name, &[name]), effort("low", &["low"])];

    send(
        &mut fixture,
        &there,
        AgentUpdate::ConfigOptions(options("opus")),
    );

    let app = &fixture.app;
    assert!(app.cached_models(&Machine::Local, &claude).is_none());
    assert_eq!(
        app.cached_models(&the_host(), &claude).unwrap()[0].id,
        ConfigValueId::new("opus")
    );
    let offered = |session: &SessionId| {
        app.proposal_options(session, &claude, None)
            .unwrap()
            .models
            .map(|models| models[0].id.clone())
    };
    assert_eq!(offered(&here), None);
    assert_eq!(offered(&there), Some(ConfigValueId::new("opus")));

    send(
        &mut fixture,
        &here,
        AgentUpdate::ConfigOptions(options("haiku")),
    );

    assert_eq!(
        fixture.app.cached_models(&the_host(), &claude).unwrap()[0].id,
        ConfigValueId::new("opus")
    );
    let efforts = |machine: &Machine, model: &str| {
        fixture
            .app
            .cached_efforts(machine, &claude, &ConfigValueId::new(model))
            .is_some()
    };
    assert!(efforts(&the_host(), "opus") && !efforts(&the_host(), "haiku"));
    assert!(efforts(&Machine::Local, "haiku") && !efforts(&Machine::Local, "opus"));
}

#[test]
fn a_worktree_pattern_uses_the_hosts_home() {
    let (mut fixture, remote) = remote_app_with(GlobalSettings {
        home: Some(at("/home/me")),
        ..GlobalSettings::default()
    });
    let mut project = SettingsLayer::default();
    project
        .set(Level::Project, "worktree_path", "~/wt/{branch}")
        .unwrap();
    fixture.app.project_settings_changed(
        remote.clone(),
        Ok(ProjectSettings {
            project,
            ..ProjectSettings::default()
        }),
    );

    fixture
        .app
        .prepare_session(remote, Scope::Repository(repository("api")))
        .unwrap();
    fixture.app.draft_mode(BranchMode::Worktree).unwrap();
    fixture.app.draft_branch("x".into()).unwrap();

    assert_eq!(
        fixture.app.draft().unwrap().branch.worktree,
        Some(on_host("/home/host/wt/x"))
    );
}

/// The files the Git card of `session` counts outside its folder once a command of it wrote to
/// `written`.
fn outside(fixture: &mut Fixture, session: &SessionId, written: &[&str]) -> Vec<MachinePath> {
    select(&mut fixture.app, &fixture.store, session.clone());
    for (n, path) in written.iter().enumerate() {
        send(
            fixture,
            session,
            AgentUpdate::ToolCall {
                id: ToolCallId::new(format!("call-{n}")),
                title: "write".into(),
                kind: ToolKind::Execute,
                status: ToolStatus::Completed,
                content: Vec::new(),
                locations: vec![(*path).into()],
                raw_input: None,
                call_result: None,
                widget: None,
            },
        );
    }
    fixture.app.env_view().unwrap().git.unwrap().outside
}

#[test]
fn the_hosts_temp_folder_is_inside_for_its_sessions() {
    let drive = if cfg!(windows) { "C:" } else { "" };
    let (here_temp, host_temp) = (format!("{drive}/tmp/a"), format!("{drive}/scratch/a"));
    let (here_agent, host_agent) = (
        format!("{drive}/home/me/.claude/a"),
        format!("{drive}/home/host/.claude/a"),
    );
    let written = [&*here_temp, &*host_temp, &*here_agent, &*host_agent];
    let (mut fixture, remote) = remote_app_with(GlobalSettings {
        home: Some(at(format!("{drive}/home/me"))),
        temp_dirs: vec![at(format!("{drive}/tmp"))],
        ..GlobalSettings::default()
    });
    let (_dir, local) = local_project(&mut fixture);
    let api = Scope::Repository(repository("api"));
    let here = attached_session(&mut fixture, &local, api.clone());
    let there = attached_session(&mut fixture, &remote, api);

    assert_eq!(
        outside(&mut fixture, &here, &written),
        [at(&host_temp), at(&host_agent)]
    );
    assert_eq!(
        outside(&mut fixture, &there, &written),
        [at_host("host", &here_temp), at_host("host", &here_agent)]
    );
}

#[test]
fn a_remote_sessions_views_name_its_hosts_backends() {
    let (mut fixture, remote) = remote_app();
    let session = attached_session(&mut fixture, &remote, Scope::Project);
    select(&mut fixture.app, &fixture.store, session);

    let view = fixture.app.session_view().unwrap();
    assert_eq!(ids(&view.backends), ["remote"]);
    let env = fixture.app.env_view().unwrap();
    assert_eq!(env.command.as_deref(), Some("host-remote"));
}

#[test]
fn the_rules_of_a_remote_project_are_about_its_hosts_backends() {
    let (mut fixture, remote) = remote_app();
    let session = attached_session(&mut fixture, &remote, Scope::Project);
    let notes = ToolNotes::default();
    fixture.app.set_tool_notes(notes.clone());
    fixture.app.project_settings_changed(
        remote,
        Ok(proposal_settings(Some(&["remote"]), Some(&["remote/opus"]))),
    );
    let note =
        "Backends you may suggest: remote. Models you may suggest on remote: opus.".to_owned();
    assert_eq!(notes.note(&session), Some(note.clone()));
    let start = fixture
        .app
        .proposal_start(&session, &proposed("api", "Do it", "Child"))
        .unwrap();
    assert_eq!(start.backend, backend_id("remote"));

    lose_host(&mut fixture.app);
    assert_eq!(notes.note(&session), None);
    let start = fixture
        .app
        .proposal_start(&session, &proposed("api", "Do it", "Child"))
        .unwrap();
    assert_eq!(start.backend, backend_id("remote"));

    connect_host_offering(&mut fixture.app, &["remote"]);
    assert_eq!(notes.note(&session), Some(note));
}

#[test]
fn a_card_whose_host_is_not_connected_says_so() {
    let (mut fixture, remote) = remote_app();
    let session = attached_session(&mut fixture, &remote, Scope::Project);
    fixture
        .app
        .project_settings_changed(remote, Ok(proposal_settings(Some(&["remote"]), None)));
    let proposal = waiting_on_the_card(&mut fixture, &session, two_children());
    let children = as_they_are(&fixture, &session);

    lose_host(&mut fixture.app);

    assert_not_connected(fixture.app.check_split(&session, &proposal, &children));
}

/// The sessions of the probes the app started, those the last session was made for left out.
fn probes_in(fixture: &Fixture, folder: &MachinePath) -> Vec<(SessionId, BackendId)> {
    fixture
        .backend
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            Call::NewSession {
                session,
                backend,
                cwd,
                ..
            } if cwd == *folder => Some((session, backend)),
            _ => None,
        })
        .collect()
}

#[test]
fn a_lost_host_takes_its_probes_with_it() {
    let (mut fixture, remote) = remote_app();
    let session = attached_session(&mut fixture, &remote, Scope::Project);
    let proposal = waiting_on_the_card(&mut fixture, &session, two_children());
    let children = as_they_are(&fixture, &session);
    fixture
        .app
        .check_split(&session, &proposal, &children)
        .unwrap();
    let api = on_host("/w/api");
    let started = probes_in(&fixture, &api);
    let [(probe, backend)] = started.as_slice() else {
        panic!("one probe: {started:?}");
    };
    assert_eq!(*backend, backend_id("remote"));
    assert!(fixture.app.is_probe(probe));
    let calls = fixture.backend.calls().len();

    lose_host(&mut fixture.app);

    assert!(!fixture.app.is_probe(probe));
    assert!(fixture.app.sessions.is_deleted(probe));
    assert_eq!(fixture.backend.calls().len(), calls);

    // The card still wants the models, so the host that is back is asked again.
    connect_host_offering(&mut fixture.app, &["remote"]);
    assert_eq!(probes_in(&fixture, &api).len(), 2);
}

#[test]
fn a_command_of_a_remote_orchestrator_is_checked_on_its_host() {
    let mut layer = SettingsLayer::default();
    layer
        .set(Level::Global, "command_check_model", "remote/haiku")
        .unwrap();
    let (mut fixture, remote) = remote_app_with(GlobalSettings {
        layer,
        ..GlobalSettings::default()
    });
    let session = attached_session(&mut fixture, &remote, Scope::Project);
    select(&mut fixture.app, &fixture.store, session.clone());
    fixture.app.submit_prompt("Plan it").unwrap();
    crate::app::test_support::answer_files(&mut fixture);
    let calls = fixture.backend.calls().len();

    send(
        &mut fixture,
        &session,
        AgentUpdate::PermissionRequested {
            id: PermissionId(1),
            tool_call_id: ToolCallId::new("call-1"),
            title: "Run make".into(),
            kind: ToolKind::Execute,
            options: vec![PermissionOption {
                id: PermissionOptionId::new("allow"),
                name: "Allow".into(),
                kind: PermissionKind::AllowOnce,
            }],
            name: None,
            locations: Vec::new(),
            partitur_tool: false,
            command: Some("make".into()),
        },
    );
    crate::app::test_support::answer_files(&mut fixture);

    assert_eq!(fixture.backend.calls().len(), calls + 1);
    assert_eq!(last_backend(&fixture), backend_id("remote"));
    // Nothing answers the checker here: the end of the turn settles the request.
    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::Cancelled),
    );
}

#[test]
fn a_backend_of_this_computer_is_named_by_no_remote_project() {
    let (mut fixture, remote) = remote_app();
    connect_host_offering(&mut fixture.app, &["claude"]);
    let (_dir, local) = local_project(&mut fixture);
    for project in [&remote, &local] {
        fixture.app.project_settings_changed(
            project.clone(),
            Ok(proposal_settings(Some(&["claude"]), None)),
        );
    }
    let name = fixture.app.project(&local).unwrap().name.clone();

    assert_eq!(fixture.app.projects_naming(&backend_id("claude")), [name]);
}

/// A session of `project` as the store gives it back: its folder as a bare path, which reads as
/// this computer's, in the worktree `workspace` names.
fn read_back(project: &Project, title: &str, workspace: Workspace) -> Session {
    Session {
        cwd: bare(&project.root),
        workspace,
        ..stored_session(project, title, 1)
    }
}

/// `path` without its machine, as it is stored.
fn bare(path: &MachinePath) -> MachinePath {
    at(path.as_path())
}

#[test]
fn a_remote_projects_sessions_load_on_its_host() {
    let project = remote_project();
    let tree = on_host("/trees/x");
    let branch = || "feat/x".to_owned();
    let mut made = read_back(
        &project,
        "made",
        Workspace::Worktree {
            branch: branch(),
            base: "main".into(),
            fetched: false,
            path: bare(&tree),
        },
    );
    made.resolved_cwd = Some(bare(&project.root.join("real")));
    made.add_reported(ReportedWorkspace {
        repository: repository("api"),
        branch: branch(),
        worktree: Some(bare(&tree)),
        at: 1,
    });
    let on_existing = read_back(
        &project,
        "on existing",
        Workspace::WorktreeOnExisting {
            branch: branch(),
            path: bare(&tree),
        },
    );
    let found = read_back(
        &project,
        "found",
        Workspace::ExistingWorktree {
            branch: branch(),
            path: bare(&tree),
        },
    );
    let sessions = [made, on_existing, found];
    let (backends, default) = single_claude();

    let fixture = fixture_on(store_with(&project, &sessions), backends, default);

    for stored in &sessions {
        let loaded = fixture.app.session(&stored.id).unwrap();
        assert_eq!(loaded.cwd, project.root, "{}", stored.title);
        assert_eq!(loaded.workspace.worktree(), Some(&tree), "{}", stored.title);
    }
    let made = fixture.app.session(&sessions[0].id).unwrap();
    assert_eq!(made.resolved_cwd, Some(project.root.join("real")));
    assert_eq!(made.reported[0].worktree, Some(tree));
}

#[test]
fn a_project_of_an_unknown_host_loads() {
    let project = remote_project();
    let session = read_back(&project, "remote", Workspace::CheckedOut);
    let store = store_with(&project, std::slice::from_ref(&session));
    store
        .append_record(
            project.id.clone(),
            session.id.clone(),
            &TranscriptRecord::UserText("Hello".into()),
        )
        .unwrap();
    let (backends, default) = single_claude();
    let mut fixture = fixture_on(store, backends, default);

    select(&mut fixture.app, &fixture.store, session.id.clone());

    assert!(fixture.app.transcript(&session.id).is_some());
    assert_not_connected(fixture.app.submit_prompt("Go on"));
    assert!(fixture.backend.calls().is_empty());
}

/// An app with a session of a project on `host`, which is connected, whose agent conversation
/// `backend-remote` is being loaded for the prompt `Go on`; the session and the load's request.
fn loading_on_host() -> (Fixture, Session, RequestId) {
    let project = remote_project();
    let stored = Session {
        backend: backend_id("remote"),
        instructions_injected: true,
        ..read_back(&project, "remote", Workspace::CheckedOut)
    };
    let (backends, default) = single_claude();
    let store = store_with(&project, std::slice::from_ref(&stored));
    let mut fixture = fixture_on(store, backends, default);
    connect_host_offering(&mut fixture.app, &["remote"]);
    select(&mut fixture.app, &fixture.store, stored.id.clone());
    fixture.app.submit_prompt("Go on").unwrap();
    let request = load_request(&fixture.backend);
    (fixture, stored, request)
}

/// The failure of the load `request` of `session` because of `why`.
fn load_failed(session: &Session, request: RequestId, why: &str) -> BackendEvent {
    BackendEvent::RequestFailed {
        request,
        session: session.id.clone(),
        error: SessionFailure::RequestFailed(why.into()),
    }
}

#[test]
fn a_load_that_a_lost_host_cut_off_is_done_again_once_it_is_back() {
    for loss_known in [true, false] {
        let (mut fixture, session, request) = loading_on_host();
        let failure = load_failed(&session, request, "the connection to host was lost");

        if loss_known {
            lose_host(&mut fixture.app);
            fixture.app.apply_event(failure).unwrap();
        } else {
            let refusal = BackendError::NotConnected(NotConnected(host("host")));
            fixture.backend.fail_next_call_with(refusal);
            fixture.app.apply_event(failure).unwrap();
            lose_host(&mut fixture.app);
        }

        let after = saved(&fixture.store, &session.project, &session.id);
        assert_eq!(after.status, Status::Failed, "loss known: {loss_known}");
        assert_eq!(after.backend_session, session.backend_session);
        assert!(after.instructions_injected);
        let notice = TranscriptRecord::Notice("the connection to host was lost".into());
        let records = fixture
            .store
            .load_records(session.project.clone(), session.id.clone())
            .unwrap();
        assert_eq!(records.last(), Some(&notice), "loss known: {loss_known}");

        connect_host_offering(&mut fixture.app, &["remote"]);
        fixture.app.submit_prompt("Again").unwrap();

        let again = load_request(&fixture.backend);
        assert_ne!(again, request);
        assert!(
            matches!(
                fixture.backend.calls().pop().unwrap(),
                Call::LoadSession { backend_session, .. }
                    if Some(&backend_session) == session.backend_session.as_ref()
            ),
            "loss known: {loss_known}"
        );
        fixture
            .app
            .apply_event(BackendEvent::SessionLoaded {
                request: again,
                session: session.id.clone(),
                config: Vec::new(),
            })
            .unwrap();
        // The prompt whose load was cut off is gone, as it is when a session cannot be created.
        assert_eq!(prompts(&fixture.backend, &session.id), ["Again"]);
    }
}

#[test]
fn a_load_that_a_connected_host_refuses_falls_back_to_a_new_session() {
    let (mut fixture, session, request) = loading_on_host();

    let failure = load_failed(&session, request, "host is not connected");
    fixture.app.apply_event(failure).unwrap();

    let fresh = fixture.backend.calls().pop().unwrap();
    let (request, created, _) = fresh.as_new_session().unwrap();
    assert_eq!(created, &session.id);
    let after = saved(&fixture.store, &session.project, &session.id);
    assert_eq!(after.status, Status::Running);
    assert_eq!(after.backend_session, None);
    fixture
        .app
        .apply_event(BackendEvent::SessionCreated {
            request,
            session: session.id.clone(),
            backend_session: BackendSessionId::new("fresh"),
            config: Vec::new(),
        })
        .unwrap();
    answer_files(&mut fixture);
    assert_eq!(prompts(&fixture.backend, &session.id).len(), 1);
}

/// An app with `project` in its store and the port it is given with `hosts`.
fn app_with_hosts(project: &Project, hosts: Vec<HostConfig>) -> (Fixture, RecordingHostLinks) {
    let (backends, default) = single_claude();
    let mut fixture = fixture_on(store_with(project, &[]), backends, default);
    let links = RecordingHostLinks::new();
    fixture.app.set_hosts(Box::new(links.clone()), hosts);
    (fixture, links)
}

/// The call that connects `to` under the number `link`.
fn connects(link: u64, to: &HostConfig) -> HostCall {
    HostCall::Connect(
        HostLinkId(link),
        HostTarget {
            host: to.host.clone(),
            address: to.address.clone(),
        },
    )
}

/// What a host offers whose one backend is `remote`.
fn offers_remote() -> HostFacts {
    HostFacts {
        home: None,
        temp_dirs: Vec::new(),
        backends: vec![BackendInfo {
            id: backend_id("remote"),
            name: "remote".into(),
            command: "host-remote".into(),
        }],
        default: backend_id("remote"),
        config_error: None,
    }
}

/// The host `host` in `state`.
fn host_in(state: HostState) -> HostView {
    HostView {
        host: host("host"),
        state,
    }
}

fn not_connected(reason: Option<&str>) -> HostState {
    HostState::NotConnected {
        reason: reason.map(Into::into),
    }
}

const CONNECTED: HostState = HostState::Connected { config_error: None };

#[test]
fn an_open_project_connects_its_host_at_the_start() {
    let project = remote_project();

    let (mut fixture, links) = app_with_hosts(&project, vec![host_config()]);

    assert_eq!(links.calls(), [connects(1, &host_config())]);
    let connecting = host_in(HostState::Connecting);
    assert_eq!(fixture.app.hosts(), std::slice::from_ref(&connecting));
    assert_eq!(fixture.app.host_of(&project.id), Some(connecting.clone()));
    assert_eq!(fixture.app.tree().projects[0].host, Some(connecting));
    assert!(fixture.app.backends_of(&project.id).is_empty());

    connect_host(&mut fixture.app, &links, &host("host"), offers_remote());

    // It was asked for already.
    assert_eq!(links.calls().len(), 1);
    assert_eq!(fixture.app.host_of(&project.id), Some(host_in(CONNECTED)));
    assert_eq!(ids(fixture.app.backends_of(&project.id)), ["remote"]);
    let (_dir, local) = local_project(&mut fixture);
    assert_eq!(fixture.app.host_of(&local), None);
}

#[test]
fn a_host_without_an_open_project_is_left_alone() {
    let project = Project {
        closed: true,
        ..remote_project()
    };

    let (mut fixture, links) = app_with_hosts(&project, vec![host_config()]);

    assert!(links.calls().is_empty());
    assert_eq!(fixture.app.hosts(), [host_in(not_connected(None))]);

    fixture.app.connect_host(&host("host"));
    fixture.app.connect_host(&host("host"));

    assert_eq!(links.calls(), [connects(1, &host_config())]);
}

#[test]
fn the_reason_of_a_loss_is_kept() {
    let project = remote_project();
    let (mut fixture, links) = app_with_hosts(&project, vec![host_config()]);
    connect_host(&mut fixture.app, &links, &host("host"), offers_remote());
    let lost = |link| HostEvent::Lost {
        host: host("host"),
        link,
        reason: "the connection to host was lost".into(),
    };

    // Of another connection than the one there is.
    fixture.app.apply_host_event(lost(HostLinkId(7)));
    assert_eq!(ids(fixture.app.backends_of(&project.id)), ["remote"]);

    fixture.app.apply_host_event(lost(HostLinkId(1)));

    let reason = Some("the connection to host was lost");
    let expected = host_in(not_connected(reason));
    assert_eq!(fixture.app.host_of(&project.id), Some(expected));
    assert!(fixture.app.backends_of(&project.id).is_empty());
    // Nothing connects by itself.
    assert_eq!(links.calls().len(), 1);
}

#[test]
fn a_connected_host_gets_the_current_session_read_again() {
    for env_open in [false, true] {
        let project = Project {
            instruction_files: vec!["AGENTS.md".into()],
            ..remote_project()
        };
        let (mut fixture, _) = app_with_hosts(&project, vec![host_config()]);
        connect_host_offering(&mut fixture.app, &["remote"]);
        let session = fixture
            .app
            .new_session(project.id, Scope::Repository(repository("api")))
            .unwrap();
        fixture.app.set_env_open(env_open);
        lose_host(&mut fixture.app);
        let (reads, asked) = (fixture.files.queries().len(), fixture.git.calls().len());

        connect_host_offering(&mut fixture.app, &["remote"]);

        let queries = &fixture.files.queries()[reads..];
        let instructions = FilesQuery::Read(on_host("/w").join("AGENTS.md"));
        assert!(queries.contains(&instructions), "{queries:?}");
        let git = &fixture.git.calls()[asked..];
        let card = GitCall::Inspect(on_host("/w/api"));
        assert_eq!(git.contains(&card), env_open, "{git:?}");
        assert_eq!(fixture.app.current_session(), Some(session));
        // Nothing of a session on this computer is read when the host is back.
        let (_dir, local) = local_project(&mut fixture);
        fixture.app.new_session(local, Scope::Project).unwrap();
        lose_host(&mut fixture.app);
        let (reads, asked) = (fixture.files.queries().len(), fixture.git.calls().len());
        connect_host_offering(&mut fixture.app, &["remote"]);
        assert_eq!(fixture.files.queries().len(), reads);
        assert_eq!(fixture.git.calls().len(), asked);
    }
}

/// Has the app read a `config.toml` that names `hosts`.
fn read_configuration(app: &mut crate::app::App, hosts: Vec<HostConfig>) {
    let port = ScriptedConfigFile::new();
    app.set_config_file(Box::new(port.clone()));
    app.open_settings();
    let Some(ConfigCall::Read(request)) = port.calls().pop() else {
        panic!("the file is not read");
    };
    let applied = AppliedConfig {
        global: SettingsLayer::default(),
        backends: app.backends().to_vec(),
        default: app.default_backend().clone(),
        update_check: true,
        hosts,
    };
    let values = ConfigValues {
        worktree_path: None,
        link_opener: None,
        file_opener: None,
        command_check_model: None,
        notify: None,
        update_check: true,
        default: None,
        backends: Vec::new(),
        unresolved: std::collections::BTreeSet::new(),
        hosts: Vec::new(),
    };
    app.apply_config_event(ConfigEvent::Read {
        request,
        outcome: Ok(ConfigSnapshot {
            path: "/config.toml".into(),
            fingerprint: Fingerprint(1),
            values,
            applied: Ok(applied),
        }),
    });
}

#[test]
fn applying_the_configuration_drops_a_host_that_is_gone_and_keeps_the_others_connected() {
    let project = remote_project();
    let server = HostConfig {
        host: host("server"),
        ..host_config()
    };
    let (mut fixture, links) = app_with_hosts(&project, vec![host_config(), server.clone()]);
    for name in ["host", "server"] {
        connect_host(&mut fixture.app, &links, &host(name), offers_remote());
    }
    let calls = links.calls().len();

    read_configuration(&mut fixture.app, vec![host_config()]);

    // It stays paired, for when it is named again.
    let gone = HostCall::Disconnect(host("server"));
    assert_eq!(links.calls()[calls..], [gone]);
    assert_eq!(fixture.app.hosts(), [host_in(CONNECTED)]);
    assert_eq!(ids(fixture.app.backends_of(&project.id)), ["remote"]);

    read_configuration(&mut fixture.app, vec![host_config(), server]);

    let state = not_connected(None);
    let back = HostView {
        host: host("server"),
        state,
    };
    assert_eq!(fixture.app.hosts(), [host_in(CONNECTED), back]);
    assert_eq!(links.calls().len(), calls + 1);
}

#[test]
fn projects_of_a_host_that_is_gone_from_the_file_stay() {
    let project = remote_project();
    let (mut fixture, links) = app_with_hosts(&project, vec![host_config()]);
    connect_host(&mut fixture.app, &links, &host("host"), offers_remote());

    read_configuration(&mut fixture.app, Vec::new());

    assert!(fixture.app.hosts().is_empty());
    let tree = fixture.app.tree();
    assert_eq!(tree.projects.len(), 1);
    let expected = host_in(HostState::NotSetUp);
    assert_eq!(tree.projects[0].host, Some(expected));
    assert!(fixture.app.backends_of(&project.id).is_empty());
    assert_not_connected(fixture.app.new_session(project.id.clone(), Scope::Project));

    // It connects by itself once it is named again.
    read_configuration(&mut fixture.app, vec![host_config()]);
    assert_eq!(links.calls().last(), Some(&connects(2, &host_config())));
}

/// A settings layer that opens files with `command`, or says nothing about it.
fn opens_with(command: Option<&str>) -> SettingsLayer {
    let mut layer = SettingsLayer::default();
    if let Some(command) = command {
        layer.set(Level::Project, "file_opener", command).unwrap();
    }
    layer
}

/// What opens the files of a session in `api` on `host`, where the repository, the project and the
/// entry of `host` name these commands and this computer's settings name one of their own.
fn opener_on_host(
    in_api: Option<&str>,
    in_project: Option<&str>,
    of_host: Option<&str>,
) -> Result<String, AppError> {
    let project = remote_project();
    let mut settings = ProjectSettings {
        project: opens_with(in_project),
        ..ProjectSettings::default()
    };
    settings.repositories.insert(
        repository("api"),
        RepositorySettings {
            layer: opens_with(in_api),
            ..RepositorySettings::default()
        },
    );
    let store = store_with(&project, &[]);
    store.set_default_settings(settings);
    let (backends, default) = single_claude();
    let global = GlobalSettings {
        layer: opens_with(Some("client-open {path}")),
        ..GlobalSettings::default()
    };
    let mut fixture = fixture_global(store, backends, default, global);
    let config = HostConfig {
        file_opener: of_host.map(|command| FileOpener::parse(command).unwrap()),
        ..host_config()
    };
    let links = RecordingHostLinks::new();
    fixture.app.set_hosts(Box::new(links), vec![config]);
    connect_host_offering(&mut fixture.app, &["remote"]);
    let scope = Scope::Repository(repository("api"));
    let session = fixture.app.new_session(project.id, scope).unwrap();
    fixture
        .app
        .file_opener(&session)
        .map(|opener| opener.to_string())
}

#[test]
fn a_hosts_files_open_with_the_command_nearest_to_the_session() {
    let (api, project, the_host) = (
        Some("api-open {path}"),
        Some("project-open {path}"),
        Some("host-open {path}"),
    );

    assert_eq!(
        opener_on_host(api, project, the_host).unwrap(),
        "api-open {path}"
    );
    assert_eq!(
        opener_on_host(None, project, the_host).unwrap(),
        "project-open {path}"
    );
    assert_eq!(
        opener_on_host(None, None, the_host).unwrap(),
        "host-open {path}"
    );
}

#[test]
fn this_computers_own_opener_is_never_used_for_a_hosts_files() {
    let error = opener_on_host(None, None, None).unwrap_err();

    assert!(
        matches!(&error, AppError::NoFileOpener(on) if *on == host("host")),
        "{error:?}"
    );
    assert_eq!(
        error.to_string(),
        "set a file opener for host in the settings, under Hosts, to open its files"
    );
}

#[test]
fn a_session_shortens_paths_by_the_home_of_its_machine() {
    let (mut fixture, remote) = remote_app();
    let (_dir, local) = local_project(&mut fixture);
    let there = fixture.app.new_session(remote, Scope::Project).unwrap();
    let here = fixture.app.new_session(local, Scope::Project).unwrap();

    assert_eq!(
        fixture.app.session_home(&there),
        Some(&on_host("/home/host"))
    );
    assert_eq!(
        fixture.app.session_home(&here),
        fixture.app.home_on(&Machine::Local)
    );
}

#[test]
fn a_session_being_prepared_shortens_paths_by_the_home_of_its_machine() {
    let (mut fixture, remote) = remote_app();
    assert_eq!(fixture.app.draft_home(), None);

    fixture.app.prepare_session(remote, Scope::Project).unwrap();
    assert_eq!(fixture.app.draft_home(), Some(&on_host("/home/host")));
}

#[test]
fn only_a_picture_can_be_attached_to_a_session_on_a_host() {
    let (mut fixture, remote) = remote_app();
    let (_dir, local) = local_project(&mut fixture);
    let there = fixture.app.new_session(remote, Scope::Project).unwrap();
    let here = fixture.app.new_session(local, Scope::Project).unwrap();
    let notes = Path::new("/home/me/notes.txt");

    let error = fixture.app.check_attachment(&there, notes).unwrap_err();

    assert_eq!(
        error.to_string(),
        "notes.txt is on this computer; copy it to host and name its path"
    );
    let picture = Path::new("/home/me/shot.png");
    fixture.app.check_attachment(&there, picture).unwrap();
    fixture.app.check_attachment(&here, notes).unwrap();
    let unknown = SessionId::new();
    assert!(matches!(
        fixture.app.check_attachment(&unknown, notes),
        Err(AppError::UnknownSession(id)) if id == unknown
    ));
}

/// `bytes` read and copied as the picture `x.png`.
fn sent_as_picture(bytes: &[u8]) -> Prepared {
    Prepared {
        content: PromptContent::image("image/png", bytes),
        sent: SentAttachment::Image {
            name: "x.png".into(),
            copy: "1.png".into(),
            preview: None,
        },
    }
}

#[test]
fn a_prompt_to_a_host_carries_pictures_alone() {
    let (mut fixture, remote) = remote_app();
    let (_dir, local) = local_project(&mut fixture);
    let there = attached_session(&mut fixture, &remote, Scope::Project);
    let here = attached_session(&mut fixture, &local, Scope::Project);
    let picture = sent_as_picture(b"\x89PNG\r\n\x1a\n and what it shows");
    let no_picture = sent_as_picture(b"a text by the name of x.png");
    let notes = Prepared {
        content: PromptContent::FileLink {
            path: "/home/me/notes.txt".into(),
        },
        sent: SentAttachment::File {
            name: "notes.txt".into(),
            path: "/home/me/notes.txt".into(),
        },
    };
    let calls = fixture.backend.calls();

    for (refused, name) in [(&no_picture, "x.png"), (&notes, "notes.txt")] {
        let list = vec![picture.clone(), refused.clone()];
        let error = fixture.app.submit_prepared(&there, "look", list);
        assert_eq!(
            error.unwrap_err().to_string(),
            format!("{name} is on this computer; copy it to host and name its path")
        );
    }
    assert_eq!(fixture.backend.calls(), calls);

    fixture
        .app
        .submit_prepared(&there, "look", vec![picture])
        .unwrap();
    fixture
        .app
        .submit_prepared(&here, "look", vec![no_picture, notes])
        .unwrap();
    answer_files(&mut fixture);
    assert_eq!(prompts(&fixture.backend, &there).len(), 1);
    assert_eq!(prompts(&fixture.backend, &here).len(), 1);
}

#[test]
fn the_sessions_that_run_on_a_connected_host_are_counted() {
    let (mut fixture, remote) = remote_app();
    let (_dir, local) = local_project(&mut fixture);
    let the_host = host("host");
    let running = |app: &App| app.running_on_hosts();
    let prompted = |fixture: &mut Fixture, project: &ProjectId| {
        let session = attached_session(fixture, project, Scope::Project);
        let app = &mut fixture.app;
        app.submit_prepared(&session, "Go on", Vec::new()).unwrap();
        answer_files(fixture);
        session
    };
    let _idle = attached_session(&mut fixture, &remote, Scope::Project);
    let _here = prompted(&mut fixture, &local);
    assert_eq!(running(&fixture.app), []);

    let _in_a_turn = prompted(&mut fixture, &remote);
    assert_eq!(running(&fixture.app), [(the_host.clone(), 1)]);

    let asking = prompted(&mut fixture, &remote);
    send(&mut fixture, &asking, read_request());
    assert_eq!(status(&fixture.app, &asking), Status::WaitingForYou);
    assert_eq!(running(&fixture.app), [(the_host.clone(), 2)]);

    let working = attached_session(&mut fixture, &remote, Scope::Project);
    fixture.app.set_background(&working, 1);
    assert_eq!(running(&fixture.app), [(the_host, 3)]);

    lose_host(&mut fixture.app);
    assert_eq!(running(&fixture.app), []);
}
