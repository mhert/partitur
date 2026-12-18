#![allow(clippy::disallowed_methods)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use tempfile::TempDir;

use crate::Role;
use crate::app::{App, AppError};
use crate::peers::status_word;
use crate::project::Repository;

use crate::backend::SessionFailure;
use crate::backend::{
    AgentUpdate, BackendEvent, ChildOutcome, OrchestratorTool, PromptContent, ProposedChild,
    StopReason, ToolKind, TurnOrigin,
};
use crate::drawing::{Drawing, DrawingKind, MAX_DRAWING_BYTES};
use crate::ids::{
    BackendSessionId, PermissionId, PermissionOptionId, ProjectId, RepositoryId, SessionId,
};
use crate::orchestrator::PROPOSAL_RECORDED;
use crate::record::TranscriptRecord;
use crate::session::{Scope, Status, TitleSource, Workspace};
use crate::store::Store as _;
use crate::testing::{Call, MemoryStore, RecordingBackend, RecordingReply};
use crate::tool_call::{PartiturTool, SessionTool, ToolCall, ToolRole};
use crate::transcript::Entry;
use crate::workflow::{RECORDED, bmad_v6_12};

use crate::app::test_support::{
    CHECKPOINT, Family, Fixture, answer_files, api_proposal, ask_merge_or_pr, at_task_four,
    attached_child, attached_session, call_decide, call_propose, call_propose_title, call_report,
    call_send_to_child, call_session_tool, call_tool, checkpoint_wait, deferred, end_with,
    ended_at_checkpoint, ended_with_question, family, family_on, finish, fixture_with, last_prompt,
    orchestrate, project_dir, prompts, proposal_id, proposal_settings, proposal_text, proposed,
    queued_waits, reach_checkpoint, read_request, repository, result_text, send, status,
    superpowers, turn_at_build_plan, two_children, unattached_child,
};
use crate::app::test_support::{select, settle_store};

#[test]
fn a_proposal_is_recorded_and_answered_at_once() {
    let Family {
        mut fixture,
        parent,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, parent.clone());
    fixture.app.submit_prompt("Plan it").unwrap();
    let children = vec![
        proposed("api", "Add the endpoint", "API endpoint"),
        proposed("web", "Add the page", "Web page"),
    ];

    let answer = call_propose(&mut fixture, &parent, children.clone());

    assert_eq!(answer, Ok(PROPOSAL_RECORDED.to_owned()));
    assert_eq!(
        answer,
        Ok("proposal recorded, awaiting approval".to_owned())
    );
    let id = proposal_id(&fixture.app, &parent);
    assert_eq!(
        fixture.app.loaded(&parent).entries().last(),
        Some(&Entry::Proposal {
            id: id.clone(),
            children: children.clone(),
            decision: None,
        })
    );
    assert_eq!(
        fixture
            .store
            .load_records(fixture.store.project_of(&parent).unwrap(), parent.clone())
            .unwrap()
            .last(),
        Some(&TranscriptRecord::ChildrenProposed {
            id: id.clone(),
            children: children.clone(),
        })
    );
    assert_eq!(
        fixture.app.undecided.children(&parent, &id),
        children.as_slice()
    );
    assert_eq!(status(&fixture.app, &parent), Status::Running);
}

#[test]
fn a_proposal_for_an_unknown_repository_is_refused_and_names_the_repositories() {
    let Family {
        mut fixture,
        parent,
        ..
    } = family();

    let answer = call_propose(
        &mut fixture,
        &parent,
        vec![
            proposed("api", "Add the endpoint", "API endpoint"),
            proposed("apu", "Add the page", "Web page"),
        ],
    );

    assert_eq!(
        answer,
        Err("unknown repository \"apu\"; the repositories are: api, web".to_owned())
    );
    assert!(fixture.app.loaded(&parent).entries().is_empty());
    assert!(fixture.app.no_proposals());
}

#[test]
fn a_root_only_orchestrator_proposes_children_in_the_root() {
    let dir = project_dir(&["."]);
    let mut fixture = fixture_with(MemoryStore::new());
    let project = fixture.open(dir.path());
    let root = fixture.app.sessions.projects()[0].repositories[0].clone();
    assert!(root.is_root);
    let parent = attached_session(&mut fixture, &project, Scope::Project);
    fixture
        .app
        .change_session(parent.clone(), |session| session.role = Role::Orchestrator)
        .unwrap();

    let answer = call_propose(
        &mut fixture,
        &parent,
        vec![
            proposed(&root.name, "Plan the PRD", "PRD"),
            proposed(&root.name, "Draft story 1", "Story 1"),
        ],
    );

    assert_eq!(answer, Ok(PROPOSAL_RECORDED.to_owned()));
    select(&mut fixture.app, &fixture.store, parent);
    let view = fixture.app.session_view().unwrap();
    let names: Vec<&str> = view
        .repositories
        .iter()
        .map(|repository| repository.name.as_str())
        .collect();
    assert_eq!(names, [root.name.as_str()]);
}

#[test]
fn a_proposal_for_the_root_beside_nested_repositories_is_refused() {
    let Family {
        dir,
        mut fixture,
        parent,
        ..
    } = family();
    // Discovery stops at a root repository, so the root is added by hand, as a project
    // whose root and children are all repositories.
    let path = partitur_process::canonical(dir.path()).unwrap();
    let name = path.file_name().unwrap().to_str().unwrap().to_owned();
    let first_project = fixture.app.sessions.projects()[0].id.clone();
    fixture
        .app
        .sessions
        .update_project(&first_project, |project| {
            project.repositories.insert(
                0,
                Repository {
                    id: RepositoryId::try_from(name.as_str()).unwrap(),
                    path,
                    name: name.clone(),
                    instruction_files: Vec::new(),
                    is_root: true,
                },
            );
        });

    let answer = call_propose(
        &mut fixture,
        &parent,
        vec![proposed(&name, "Fix it", "Root")],
    );

    assert_eq!(
        answer,
        Err(format!(
            "unknown repository \"{name}\"; the repositories are: api, web"
        ))
    );
}

#[test]
fn an_empty_proposal_and_a_blank_prompt_are_refused() {
    let Family {
        mut fixture,
        parent,
        ..
    } = family();

    let empty = call_propose(&mut fixture, &parent, Vec::new());
    let blank = call_propose(
        &mut fixture,
        &parent,
        vec![
            proposed("api", "Add the endpoint", "API endpoint"),
            proposed("web", " \n ", "Web page"),
        ],
    );

    assert_eq!(
        empty,
        Err("propose_children needs at least one child".to_owned())
    );
    assert_eq!(blank, Err("child 2 has an empty prompt".to_owned()));
    assert!(fixture.app.loaded(&parent).entries().is_empty());
    assert!(fixture.app.no_proposals());
}

#[test]
fn propose_children_refuses_a_disallowed_child() {
    let store = MemoryStore::new();
    store.set_default_settings(proposal_settings(Some(&["claude"]), None));
    let Family {
        mut fixture,
        parent,
        ..
    } = family_on(store);
    let mut second = proposed("web", "Add the page", "Web page");
    second.suggested.backend = Some("copilot".into());

    let answer = call_propose(
        &mut fixture,
        &parent,
        vec![proposed("api", "Add the endpoint", "API endpoint"), second],
    );

    assert_eq!(
        answer,
        Err("backend \"copilot\" is not allowed in this project; allowed: claude".to_owned())
    );
    assert!(fixture.app.loaded(&parent).entries().is_empty());
    assert!(fixture.app.no_proposals());
}

#[test]
fn a_blank_title_is_derived_from_the_prompt() {
    let Family {
        mut fixture,
        parent,
        ..
    } = family();

    let answer = call_propose(
        &mut fixture,
        &parent,
        vec![proposed("api", "\nAdd the endpoint\nwith tests", "  ")],
    );

    assert_eq!(answer, Ok(PROPOSAL_RECORDED.to_owned()));
    assert_eq!(
        fixture.app.loaded(&parent).entries(),
        [Entry::Proposal {
            id: proposal_id(&fixture.app, &parent),
            children: vec![ProposedChild {
                title_source: TitleSource::Derived,
                ..proposed("api", "\nAdd the endpoint\nwith tests", "Add the endpoint")
            }],
            decision: None,
        }]
    );
}

#[test]
fn a_proposal_records_where_each_title_comes_from() {
    let Family {
        mut fixture,
        parent,
        ..
    } = family();
    let answer = call_propose(
        &mut fixture,
        &parent,
        vec![
            proposed("api", "Add the endpoint", "Endpoint"),
            proposed("web", "Add the page", " "),
        ],
    );
    assert_eq!(answer, Ok(PROPOSAL_RECORDED.to_owned()));
    let proposal = proposal_id(&fixture.app, &parent);

    let recorded = fixture
        .app
        .loaded(&parent)
        .pending_proposal(&proposal)
        .unwrap()
        .to_vec();

    assert_eq!(recorded[0].title_source, TitleSource::Given);
    assert_eq!(recorded[1].title_source, TitleSource::Derived);
    assert_eq!(recorded[1].title, "Add the page");
}

#[test]
fn tool_calls_from_non_orchestrators_and_unknown_sessions_are_refused() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    let children = vec![proposed("api", "Add the endpoint", "API endpoint")];

    let repository_session = call_propose(&mut fixture, &child, children.clone());
    let unknown = call_propose(&mut fixture, &SessionId::new(), children.clone());
    fixture
        .app
        .apply_event(BackendEvent::SessionClosed {
            session: parent.clone(),
            error: SessionFailure::RequestFailed("agent crashed".into()),
        })
        .unwrap();
    let detached = call_send_to_child(&mut fixture, &parent, &child, "Also add tests");

    assert_eq!(
        repository_session,
        Err("this session is not an orchestrator".to_owned())
    );
    assert_eq!(unknown, Err("unknown session".to_owned()));
    assert_eq!(detached, Err("unknown session".to_owned()));
    assert!(fixture.app.loaded(&child).entries().is_empty());
    assert!(fixture.app.no_proposals());
    assert!(prompts(&fixture.backend, &child).is_empty());
}

#[test]
fn a_plain_session_cannot_report_a_run() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    let start_run = || bmad_v6_12::Event::StartRun {
        topic: "Invoices".into(),
        path: bmad_v6_12::RunPath::Epic,
    };

    assert_eq!(
        call_report(&mut fixture, &child, start_run()),
        Err("this session is not an orchestrator".to_owned())
    );
    assert!(fixture.app.loaded(&child).entries().is_empty());
    // The workflow tools stay open to it.
    assert_eq!(
        call_report(
            &mut fixture,
            &child,
            bmad_v6_12::Event::FinishWorkflow { outcome: None }
        ),
        Ok(RECORDED.to_owned())
    );
    assert_eq!(
        call_report(&mut fixture, &parent, start_run()),
        Ok(RECORDED.to_owned())
    );
}

#[test]
fn send_to_a_bmad_child_at_a_gate_names_the_gate_word() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    turn_at_build_plan(&mut fixture, &child, "The plan is written");
    let sent = prompts(&fixture.backend, &child).len();

    let refusal = call_send_to_child(&mut fixture, &parent, &child, "Go on");

    assert_eq!(
        refusal,
        Err(format!(
            r#"child {child} waits at its build plan; send decision "approve" or "changes""#
        ))
    );
    assert_eq!(prompts(&fixture.backend, &child).len(), sent);
    assert_eq!(deferred(&fixture.app, &child), 0);
    assert_eq!(status(&fixture.app, &child), Status::WaitingForYou);
}

/// A request of `kind` about the files `locations`.
fn request_at(kind: ToolKind, locations: &[PathBuf]) -> AgentUpdate {
    let AgentUpdate::PermissionRequested {
        id,
        tool_call_id,
        title,
        options,
        name,
        ..
    } = read_request()
    else {
        unreachable!("read_request is a permission request")
    };
    AgentUpdate::PermissionRequested {
        id,
        tool_call_id,
        title,
        kind,
        options,
        name,
        locations: locations.to_vec(),
        partitur_tool: false,
        command: None,
    }
}

/// Who works in the worktree `web` of [`Disk`], besides the child in `api`.
#[derive(Clone, Copy)]
enum WebWorktree {
    /// Nobody.
    Nobody,
    /// A session that is nobody's child.
    Stranger,
    /// A child of another orchestrator.
    OtherOrchestratorsChild,
}

/// Real folders under one temp dir: the worktree `api` of the orchestrator's child, the
/// worktree `web` of someone else, `outside`, and a link `api/link` leading to `outside`.
struct Disk {
    root: TempDir,
}

impl Disk {
    fn path(&self, relative: &str) -> PathBuf {
        self.root.path().join(relative)
    }
}

fn disk() -> Disk {
    let root = TempDir::new().unwrap();
    for folder in ["api/src", "web", "outside"] {
        fs::create_dir_all(root.path().join(folder)).unwrap();
    }
    for file in ["api/src/main.rs", "web/a.rs", "outside/secret"] {
        fs::write(root.path().join(file), "x").unwrap();
    }
    // Windows symlinks need developer mode: only the Unix-only link test reads `api/link`.
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.path().join("outside"), root.path().join("api/link")).unwrap();
    Disk { root }
}

fn in_worktree(fixture: &mut Fixture, session: &SessionId, path: PathBuf) {
    fixture
        .app
        .change_session(session.clone(), |worktree| {
            worktree.workspace = Workspace::Worktree {
                branch: "feat/x".into(),
                base: "main".into(),
                fetched: false,
                path,
            };
        })
        .unwrap();
}

/// An orchestrator mid-turn whose child works in the worktree `api` of a [`Disk`], after
/// `request` was sent to it: its status and the last call to the backend.
fn ask_with_worktree_child(
    web: WebWorktree,
    request: impl FnOnce(&Disk) -> AgentUpdate,
) -> (Status, Call) {
    let disk = disk();
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();
    in_worktree(&mut fixture, &child, disk.path("api"));
    match web {
        WebWorktree::Nobody => {}
        WebWorktree::Stranger => {
            let stranger =
                attached_session(&mut fixture, &project, Scope::Repository(repository("web")));
            in_worktree(&mut fixture, &stranger, disk.path("web"));
        }
        WebWorktree::OtherOrchestratorsChild => {
            let other = attached_session(&mut fixture, &project, Scope::Project);
            let theirs = attached_child(&mut fixture, &project, &other, "web", "Theirs");
            in_worktree(&mut fixture, &theirs, disk.path("web"));
        }
    }
    select(&mut fixture.app, &fixture.store, parent.clone());
    fixture.app.submit_prompt("Plan it").unwrap();
    answer_files(&mut fixture);
    send(&mut fixture, &parent, request(&disk));
    // A read or an edit naming paths is decided once its paths are resolved.
    answer_files(&mut fixture);
    (
        status(&fixture.app, &parent),
        fixture.backend.calls().last().cloned().unwrap(),
    )
}

fn asks(outcome: &(Status, Call)) -> bool {
    outcome.0 == Status::WaitingForYou && !matches!(outcome.1, Call::RespondPermission { .. })
}

#[test]
fn an_orchestrator_reads_in_a_childs_worktree_without_asking() {
    let (status, call) = ask_with_worktree_child(WebWorktree::Nobody, |disk| {
        request_at(
            ToolKind::Read,
            &[
                disk.path("api/src/main.rs"),
                disk.path("api/src"),
                disk.path("api/src/../src/main.rs"),
            ],
        )
    });

    assert_eq!(status, Status::Running);
    assert!(
        matches!(
            call,
            Call::RespondPermission {
                option: Some(ref option),
                ..
            } if option == &PermissionOptionId::new("allow")
        ),
        "{call:?}"
    );
}

#[test]
fn a_read_outside_the_childrens_worktrees_still_asks() {
    type Locations = fn(&Disk) -> Vec<PathBuf>;
    let cases: [Locations; 7] = [
        |disk| vec![disk.path("api/src/main.rs"), disk.path("outside/secret")],
        |disk| vec![disk.path("outside/secret")],
        // The folder holding the worktree is not inside it.
        |disk| vec![disk.path("api/..")],
        |disk| vec![disk.path("api/../outside/secret")],
        // A sibling that merely starts with the worktree's name.
        |disk| {
            fs::create_dir_all(disk.path("api-x")).unwrap();
            fs::write(disk.path("api-x/a.rs"), "x").unwrap();
            vec![disk.path("api-x/a.rs")]
        },
        // A file that does not exist cannot be resolved.
        |disk| vec![disk.path("api/src/missing.rs")],
        |_| vec![PathBuf::from("api/src/main.rs")],
    ];
    for (index, locations) in cases.into_iter().enumerate() {
        let outcome = ask_with_worktree_child(WebWorktree::Nobody, |disk| {
            request_at(ToolKind::Read, &locations(disk))
        });

        assert!(asks(&outcome), "case {index}: {outcome:?}");
    }
}

// Windows symlinks need developer mode, which a runner or user may not have.
#[cfg(unix)]
#[test]
fn a_link_leading_out_of_a_worktree_does_not_count_as_inside() {
    for relative in ["api/link/secret", "api/link/../secret", "api/link"] {
        let outcome = ask_with_worktree_child(WebWorktree::Nobody, |disk| {
            request_at(ToolKind::Read, &[disk.path(relative)])
        });

        assert!(asks(&outcome), "{relative}: {outcome:?}");
    }
}

#[test]
fn a_search_in_a_childs_worktree_still_asks() {
    let outcome = ask_with_worktree_child(WebWorktree::Nobody, |disk| {
        request_at(ToolKind::Search, &[disk.path("api/src")])
    });

    assert!(asks(&outcome), "{outcome:?}");
}

#[test]
fn another_sessions_worktree_does_not_count() {
    for web in [WebWorktree::Stranger, WebWorktree::OtherOrchestratorsChild] {
        let outcome = ask_with_worktree_child(web, |disk| {
            request_at(ToolKind::Read, &[disk.path("web/a.rs")])
        });

        assert!(asks(&outcome), "{outcome:?}");
    }
}

#[test]
fn a_read_in_a_checked_out_childs_folder_still_asks() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    let cwd = fixture.app.session(&child).unwrap().cwd.clone();
    select(&mut fixture.app, &fixture.store, parent.clone());
    fixture.app.submit_prompt("Plan it").unwrap();
    answer_files(&mut fixture);

    send(
        &mut fixture,
        &parent,
        request_at(ToolKind::Read, &[cwd.join("main.rs")]),
    );
    answer_files(&mut fixture);

    assert_eq!(status(&fixture.app, &parent), Status::WaitingForYou);
}

#[test]
fn an_edit_in_a_childs_worktree_is_still_denied() {
    for kind in [ToolKind::Edit, ToolKind::Delete, ToolKind::Move] {
        let (_, call) = ask_with_worktree_child(WebWorktree::Nobody, |disk| {
            request_at(kind, &[disk.path("api/src/main.rs")])
        });

        // The request offers nothing to reject with, so the denial cancels it.
        assert!(
            matches!(call, Call::RespondPermission { option: None, .. }),
            "{kind:?}: {call:?}"
        );
    }
}

#[test]
fn an_execute_naming_a_childs_worktree_is_asked() {
    let outcome = ask_with_worktree_child(WebWorktree::Nobody, |disk| {
        request_at(ToolKind::Execute, &[disk.path("api/src/main.rs")])
    });

    assert!(asks(&outcome), "{outcome:?}");
}

/// An orchestrator mid-turn, with auto-allow set to `auto_allow`, after it asked to edit the
/// file `relative` of its working folder: its status and the last call to the backend.
fn ask_to_edit(auto_allow: bool, relative: &str) -> (Status, Call) {
    let Family {
        mut fixture,
        parent,
        dir: _dir,
        ..
    } = family();
    let cwd = fixture.app.session(&parent).unwrap().cwd.clone();
    fixture
        .app
        .set_auto_allow(parent.clone(), auto_allow)
        .unwrap();
    select(&mut fixture.app, &fixture.store, parent.clone());
    fixture.app.submit_prompt("Plan it").unwrap();
    answer_files(&mut fixture);
    send(
        &mut fixture,
        &parent,
        request_at(ToolKind::Edit, &[cwd.join(relative)]),
    );
    answer_files(&mut fixture);
    (
        status(&fixture.app, &parent),
        fixture.backend.calls().last().cloned().unwrap(),
    )
}

#[test]
fn an_orchestrators_edit_in_a_workflow_folder_is_asked() {
    for relative in [
        "docs/superpowers/plans/2026-11-15-x.md",
        ".superpowers/notes.md",
        "_bmad-output/planning-artifacts/prd.md",
    ] {
        let outcome = ask_to_edit(false, relative);

        assert!(asks(&outcome), "{relative}: {outcome:?}");
    }
}

#[test]
fn an_orchestrators_edit_in_a_workflow_folder_is_granted_with_auto_allow() {
    let (status, call) = ask_to_edit(true, "docs/superpowers/specs/x-design.md");

    assert_eq!(status, Status::Running);
    assert!(
        matches!(
            call,
            Call::RespondPermission {
                option: Some(ref option),
                ..
            } if option == &PermissionOptionId::new("allow")
        ),
        "{call:?}"
    );
}

#[test]
fn an_orchestrators_edit_in_the_folder_bmads_configuration_names_is_asked() {
    let Family {
        mut fixture,
        parent,
        dir: _dir,
        ..
    } = family();
    let cwd = fixture.app.session(&parent).unwrap().cwd.clone();
    fs::create_dir_all(cwd.join("_bmad")).unwrap();
    fs::write(
        cwd.join("_bmad/config.toml"),
        "[core]\noutput_folder = \"out\"\n",
    )
    .unwrap();
    // The orchestrator's files, its BMAD configuration among them, were read when it
    // attached; the read is answered now.
    answer_files(&mut fixture);
    select(&mut fixture.app, &fixture.store, parent.clone());
    fixture.app.submit_prompt("Plan it").unwrap();
    answer_files(&mut fixture);
    assert_eq!(prompts(&fixture.backend, &parent), ["Plan it"]);

    send(
        &mut fixture,
        &parent,
        request_at(ToolKind::Edit, &[cwd.join("out/prd.md")]),
    );
    answer_files(&mut fixture);

    let outcome = (
        status(&fixture.app, &parent),
        fixture.backend.calls().last().cloned().unwrap(),
    );
    assert!(asks(&outcome), "{outcome:?}");
}

#[test]
fn an_orchestrators_edit_outside_the_workflow_folders_is_still_denied() {
    for auto_allow in [false, true] {
        let (_, call) = ask_to_edit(auto_allow, "api/src/main.rs");

        // The request offers nothing to reject with, so the denial cancels it.
        assert!(
            matches!(call, Call::RespondPermission { option: None, .. }),
            "{call:?}"
        );
    }
}

#[test]
fn a_read_without_locations_still_asks() {
    let outcome = ask_with_worktree_child(WebWorktree::Nobody, |_| request_at(ToolKind::Read, &[]));

    assert!(asks(&outcome), "{outcome:?}");
}

#[test]
fn send_to_child_prompts_an_idle_child_now() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();

    let answer = call_send_to_child(&mut fixture, &parent, &child, "Also add tests");

    assert_eq!(answer, Ok(format!("prompt sent to child {child}")));
    assert_eq!(prompts(&fixture.backend, &child), ["Also add tests"]);
    assert_eq!(
        fixture.app.loaded(&child).entries().last(),
        Some(&Entry::OrchestratorPrompt("Also add tests".into()))
    );
    assert_eq!(status(&fixture.app, &child), Status::Running);
    // The orchestrator's own transcript tells which child it prompted with what.
    assert_eq!(
        fixture.app.loaded(&parent).entries(),
        [Entry::ChildPrompted {
            child,
            prompt: "Also add tests".into(),
            decision: None,
        }]
    );
}

#[test]
fn a_prompt_sent_to_a_child_is_still_in_the_orchestrators_transcript_after_a_restart() {
    let Family {
        dir: _dir,
        mut fixture,
        parent,
        child,
        ..
    } = family();
    call_send_to_child(&mut fixture, &parent, &child, "Also add tests").unwrap();
    let mut restarted = fixture_with(fixture.store.clone());
    drop(fixture);

    select(&mut restarted.app, &restarted.store, parent);

    assert_eq!(
        restarted.app.session_view().unwrap().entries,
        [Entry::ChildPrompted {
            child,
            prompt: "Also add tests".into(),
            decision: None,
        }]
    );
}

#[test]
fn send_to_child_queues_for_a_busy_child_until_its_turn_ends() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    send(&mut fixture, &child, AgentUpdate::AgentText("added".into()));

    let answer = call_send_to_child(&mut fixture, &parent, &child, "Also add tests");

    assert_eq!(
        answer,
        Ok(format!(
            "prompt queued for child {child}; it goes out when the child is free"
        ))
    );
    assert_eq!(prompts(&fixture.backend, &child), ["Add the endpoint"]);
    // A queued prompt is recorded when the orchestrator sends it, not when it goes out.
    assert_eq!(
        fixture.app.loaded(&parent).entries(),
        [Entry::ChildPrompted {
            child: child.clone(),
            prompt: "Also add tests".into(),
            decision: None,
        }]
    );

    send(
        &mut fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );

    assert_eq!(
        prompts(&fixture.backend, &parent),
        [result_text(
            &child,
            TurnOrigin::Orchestrator,
            &ChildOutcome::Ended(StopReason::EndTurn),
            "added"
        )]
    );
    assert_eq!(
        prompts(&fixture.backend, &child),
        ["Add the endpoint", "Also add tests"]
    );
    assert_eq!(
        fixture.app.loaded(&child).entries().last(),
        Some(&Entry::OrchestratorPrompt("Also add tests".into()))
    );
    assert_eq!(status(&fixture.app, &child), Status::Running);
}

#[test]
fn send_to_child_refuses_a_blank_prompt() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    let unknown = SessionId::new();

    let blank = call_send_to_child(&mut fixture, &parent, &child, " \n ");
    let blank_to_unknown = call_send_to_child(&mut fixture, &parent, &unknown, "");

    assert_eq!(blank, Err("send_to_child needs a prompt".to_owned()));
    assert_eq!(
        blank_to_unknown,
        Err("send_to_child needs a prompt".to_owned())
    );
    assert!(prompts(&fixture.backend, &child).is_empty());
    assert!(fixture.app.loaded(&child).entries().is_empty());
    assert!(fixture.app.loaded(&parent).entries().is_empty());
    assert_eq!(status(&fixture.app, &child), Status::Idle);
    assert_eq!(deferred(&fixture.app, &child), 0);
}

#[test]
fn send_to_child_refuses_strangers() {
    let Family {
        mut fixture,
        project,
        parent,
        ..
    } = family();
    let stranger = attached_session(&mut fixture, &project, Scope::Repository(repository("web")));
    let unknown = SessionId::new();

    let to_unknown = call_send_to_child(&mut fixture, &parent, &unknown, "Also add tests");
    let to_stranger = call_send_to_child(&mut fixture, &parent, &stranger, "Also add tests");

    assert_eq!(to_unknown, Err(format!("unknown child {unknown}")));
    assert_eq!(
        to_stranger,
        Err(format!("{stranger} is not a child of this session"))
    );
    assert!(prompts(&fixture.backend, &stranger).is_empty());
    assert_eq!(status(&fixture.app, &stranger), Status::Idle);
    assert!(fixture.app.loaded(&parent).entries().is_empty());
}

fn call_list_children(fixture: &mut Fixture, session: &SessionId) -> Result<String, String> {
    call_tool(fixture, session, OrchestratorTool::ListChildren)
}

#[test]
fn list_children_lists_direct_children_with_status() {
    let Family {
        mut fixture,
        project,
        parent,
        child: running,
        ..
    } = family();
    let finished = attached_child(&mut fixture, &project, &parent, "web", "Web page");
    let grandchild = attached_child(&mut fixture, &project, &running, "web", "Nested");
    fixture
        .app
        .change_session(running.clone(), |child| child.status = Status::Running)
        .unwrap();
    fixture
        .app
        .change_session(finished.clone(), |child| child.status = Status::Idle)
        .unwrap();

    let answer = call_list_children(&mut fixture, &parent);

    assert_eq!(
        answer,
        Ok(format!(
            "children:\n- API endpoint · api · session {running} · running\n- Web page · web · session {finished} · idle"
        ))
    );
    assert!(!answer.as_ref().unwrap().contains("set by you"));
    assert!(!answer.unwrap().contains(&grandchild.to_string()));
}

#[test]
fn list_children_names_every_status() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();
    let mut expected = vec!["children:".to_owned()];
    for (status, word) in [
        (Status::Idle, "idle"),
        (Status::Running, "running"),
        (Status::WaitingForYou, "waiting for you"),
        (Status::Interrupted, "interrupted"),
        (Status::Failed, "failed"),
    ] {
        let listed = attached_child(&mut fixture, &project, &parent, "web", "Web page");
        fixture
            .app
            .change_session(listed.clone(), |session| session.status = status)
            .unwrap();
        expected.push(format!("- Web page · web · session {listed} · {word}"));
    }
    expected.insert(1, format!("- API endpoint · api · session {child} · idle"));

    assert_eq!(
        call_list_children(&mut fixture, &parent),
        Ok(expected.join("\n"))
    );
}

#[test]
fn list_children_without_children_says_so() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    fixture
        .app
        .change_session(child, |orphan| orphan.role = Role::Plain)
        .unwrap();

    assert_eq!(
        call_list_children(&mut fixture, &parent),
        Ok("no children yet".to_owned())
    );
}

#[test]
fn list_children_is_refused_for_non_orchestrators() {
    let Family {
        mut fixture, child, ..
    } = family();

    assert_eq!(
        call_list_children(&mut fixture, &child),
        Err("this session is not an orchestrator".to_owned())
    );
}

fn call_cancel_child(
    fixture: &mut Fixture,
    session: &SessionId,
    child: &SessionId,
) -> Result<String, String> {
    call_tool(
        fixture,
        session,
        OrchestratorTool::CancelChild {
            child: child.clone(),
        },
    )
}

#[test]
fn cancel_child_stops_a_running_child() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    let before = fixture.backend.calls().len();

    let answer = call_cancel_child(&mut fixture, &parent, &child);

    assert_eq!(
        answer,
        Ok(format!(
            "cancel requested for child {child}; its result follows as a child result"
        ))
    );
    assert_eq!(
        calls_since(&fixture.backend, before),
        [Call::Cancel {
            session: child.clone()
        }]
    );

    send(
        &mut fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::Cancelled),
    );

    assert_eq!(
        prompts(&fixture.backend, &parent),
        [result_text(
            &child,
            TurnOrigin::Orchestrator,
            &ChildOutcome::Ended(StopReason::Cancelled),
            "(no final message)"
        )]
    );
}

#[test]
fn cancel_child_drops_a_queued_prompt() {
    let Family {
        mut fixture,
        project,
        parent,
        ..
    } = family();
    let (child, _) = unattached_child(&mut fixture, &project, &parent);
    orchestrate(&mut fixture, &child);
    let before = fixture.backend.calls().len();

    let answer = call_cancel_child(&mut fixture, &parent, &child);

    assert_eq!(
        answer,
        Ok(format!(
            "cancel requested for child {child}; its result follows as a child result"
        ))
    );
    assert_eq!(status(&fixture.app, &child), Status::Idle);
    assert_eq!(
        calls_since(&fixture.backend, before),
        [Call::Prompt {
            session: parent.clone(),
            content: vec![PromptContent::Text(result_text(
                &child,
                TurnOrigin::Orchestrator,
                &ChildOutcome::Ended(StopReason::Cancelled),
                "(no final message)"
            ))],
        }]
    );
}

#[test]
fn cancel_child_drops_a_waiting_prompt_whatever_the_status_shows() {
    let Family {
        mut fixture,
        project,
        parent,
        ..
    } = family();
    let (child, _) = unattached_child(&mut fixture, &project, &parent);
    orchestrate(&mut fixture, &child);
    // The prompt has not gone out, though the child no longer shows a turn.
    fixture
        .app
        .sessions
        .update(&child, |idle| idle.status = Status::Idle)
        .unwrap();

    let answer = call_cancel_child(&mut fixture, &parent, &child);

    assert_eq!(
        answer,
        Ok(format!(
            "cancel requested for child {child}; its result follows as a child result"
        ))
    );
    assert!(fixture.app.nothing_queued());
}

#[test]
fn cancel_child_leaves_an_idle_child_alone() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    let before = fixture.backend.calls().len();

    let answer = call_cancel_child(&mut fixture, &parent, &child);

    assert_eq!(answer, Ok(format!("child {child} is not running (idle)")));
    assert!(calls_since(&fixture.backend, before).is_empty());
    assert_eq!(status(&fixture.app, &child), Status::Idle);
}

/// The family's child, cancelled while a prompt the orchestrator sent waited for its turn to
/// end: it is idle and that prompt is still held.
fn cancelled_with_a_held_prompt() -> Family {
    let mut family = family();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    orchestrate(&mut family.fixture, &child);
    call_send_to_child(&mut family.fixture, &parent, &child, "Use the skill").unwrap();
    select(
        &mut family.fixture.app,
        &family.fixture.store,
        child.clone(),
    );
    family.fixture.app.cancel().unwrap();
    send(
        &mut family.fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::Cancelled),
    );
    assert_eq!(status(&family.fixture.app, &child), Status::Idle);
    assert_eq!(deferred(&family.fixture.app, &child), 1);
    family
}

#[test]
fn send_to_child_after_a_cancel_sends_the_held_prompts_first() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = cancelled_with_a_held_prompt();

    let answer = call_send_to_child(&mut fixture, &parent, &child, "Start over");

    assert_eq!(
        answer,
        Ok(format!(
            "child {child} held 1 earlier prompt since its turn was cancelled; it goes out now \
             and this one follows it"
        ))
    );
    assert_eq!(
        prompts(&fixture.backend, &child),
        ["Add the endpoint", "Use the skill"]
    );
    assert_eq!(status(&fixture.app, &child), Status::Running);

    send(
        &mut fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );

    assert_eq!(
        prompts(&fixture.backend, &child),
        ["Add the endpoint", "Use the skill", "Start over"]
    );
}

#[test]
fn cancel_child_drops_the_prompts_held_for_an_idle_child() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = cancelled_with_a_held_prompt();
    let before = fixture.backend.calls().len();

    let answer = call_cancel_child(&mut fixture, &parent, &child);

    assert_eq!(
        answer,
        Ok(format!(
            "child {child} is not running (idle); dropped 1 prompt you sent that had not gone out"
        ))
    );
    assert_eq!(deferred(&fixture.app, &child), 0);
    assert!(calls_since(&fixture.backend, before).is_empty());

    // Nothing held, the next prompt goes out at once.
    let next = call_send_to_child(&mut fixture, &parent, &child, "Start over");

    assert_eq!(next, Ok(format!("prompt sent to child {child}")));
}

#[test]
fn cancel_child_drops_the_prompts_queued_for_a_running_child() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    call_send_to_child(&mut fixture, &parent, &child, "Use the skill").unwrap();
    call_send_to_child(&mut fixture, &parent, &child, "And this").unwrap();

    let answer = call_cancel_child(&mut fixture, &parent, &child);

    assert_eq!(
        answer,
        Ok(format!(
            "cancel requested for child {child}; its result follows as a child result; dropped \
             2 prompts you sent that had not gone out"
        ))
    );
    assert_eq!(deferred(&fixture.app, &child), 0);
}

#[test]
fn cancel_child_keeps_what_a_child_holds_for_its_own_children() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();
    let grandchild = attached_child(&mut fixture, &project, &child, "web", "Nested");
    orchestrate(&mut fixture, &child);
    orchestrate(&mut fixture, &grandchild);
    // The grandchild's result waits for the child, whose turn runs.
    send(
        &mut fixture,
        &grandchild,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    assert_eq!(deferred(&fixture.app, &child), 1);

    let answer = call_cancel_child(&mut fixture, &parent, &child);

    assert_eq!(
        answer,
        Ok(format!(
            "cancel requested for child {child}; its result follows as a child result"
        ))
    );
    assert_eq!(deferred(&fixture.app, &child), 1);
}

#[test]
fn cancel_child_refuses_strangers() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();
    let stranger = attached_session(&mut fixture, &project, Scope::Repository(repository("web")));
    let grandchild = attached_child(&mut fixture, &project, &child, "web", "Nested");
    let unknown = SessionId::new();
    orchestrate(&mut fixture, &stranger);
    orchestrate(&mut fixture, &grandchild);
    let before = fixture.backend.calls().len();

    let to_unknown = call_cancel_child(&mut fixture, &parent, &unknown);
    let to_stranger = call_cancel_child(&mut fixture, &parent, &stranger);
    let to_grandchild = call_cancel_child(&mut fixture, &parent, &grandchild);

    assert_eq!(to_unknown, Err(format!("unknown child {unknown}")));
    assert_eq!(
        to_stranger,
        Err(format!("{stranger} is not a child of this session"))
    );
    assert_eq!(
        to_grandchild,
        Err(format!("{grandchild} is not a child of this session"))
    );
    assert!(calls_since(&fixture.backend, before).is_empty());
    assert_eq!(status(&fixture.app, &stranger), Status::Running);
    assert_eq!(status(&fixture.app, &grandchild), Status::Running);
}

fn call_get_child_result(
    fixture: &mut Fixture,
    session: &SessionId,
    child: &SessionId,
) -> Result<String, String> {
    call_tool(
        fixture,
        session,
        OrchestratorTool::GetChildResult {
            child: child.clone(),
        },
    )
}

#[test]
fn get_child_result_returns_the_last_final_message() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    finish(&mut fixture, &child, "All done");
    fixture.app.unload(&child);

    let answer = call_get_child_result(&mut fixture, &parent, &child);

    assert_eq!(answer, Ok(format!("child {child} · idle\n\nAll done")));
}

#[test]
fn get_child_result_while_working_says_so() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();
    let (queued, _) = unattached_child(&mut fixture, &project, &parent);
    orchestrate(&mut fixture, &child);
    answer_files(&mut fixture);
    orchestrate(&mut fixture, &queued);
    answer_files(&mut fixture);

    assert_eq!(
        call_get_child_result(&mut fixture, &parent, &child),
        Ok(format!(
            "child {child} is still working (running); its result follows as a child result"
        ))
    );
    assert_eq!(
        call_get_child_result(&mut fixture, &parent, &queued),
        Ok(format!(
            "child {queued} is still working (running); its result follows as a child result"
        ))
    );
}

#[test]
fn get_child_result_before_any_answer_says_none_yet() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();

    let answer = call_get_child_result(&mut fixture, &parent, &child);

    assert_eq!(
        answer,
        Ok(format!("child {child} has no result yet (idle)"))
    );
}

#[test]
fn get_child_result_of_a_failed_child_says_it_failed() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    send(&mut fixture, &child, AgentUpdate::Failed("boom".into()));

    let answer = call_get_child_result(&mut fixture, &parent, &child);

    assert_eq!(
        answer,
        Ok(format!("child {child} failed without a final message"))
    );
}

#[test]
fn get_child_result_after_a_cancelled_turn_returns_its_final_message() {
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
        AgentUpdate::AgentText("Half way".into()),
    );
    send(
        &mut fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::Cancelled),
    );
    let status = status_word(status(&fixture.app, &child));

    let answer = call_get_child_result(&mut fixture, &parent, &child);

    assert_eq!(answer, Ok(format!("child {child} · {status}\n\nHalf way")));
}

#[test]
fn get_child_result_refuses_strangers() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();
    let stranger = attached_session(&mut fixture, &project, Scope::Repository(repository("web")));
    let grandchild = attached_child(&mut fixture, &project, &child, "web", "Nested");
    let unknown = SessionId::new();

    assert_eq!(
        call_get_child_result(&mut fixture, &parent, &unknown),
        Err(format!("unknown child {unknown}"))
    );
    assert_eq!(
        call_get_child_result(&mut fixture, &parent, &stranger),
        Err(format!("{stranger} is not a child of this session"))
    );
    assert_eq!(
        call_get_child_result(&mut fixture, &parent, &grandchild),
        Err(format!("{grandchild} is not a child of this session"))
    );
}

/// The calls `backend` recorded from the call at position `from` on.
fn calls_since(backend: &RecordingBackend, from: usize) -> Vec<Call> {
    backend.calls().into_iter().skip(from).collect()
}

#[test]
fn stopping_the_children_stops_every_child_in_a_turn_and_nothing_else() {
    let Family {
        dir: _dir,
        mut fixture,
        project,
        parent,
        child: running,
    } = family();
    let waiting = attached_child(&mut fixture, &project, &parent, "web", "Web page");
    let finished = attached_child(&mut fixture, &project, &parent, "web", "Docs");
    let idle = attached_child(&mut fixture, &project, &parent, "api", "Later");
    let below = attached_child(&mut fixture, &project, &running, "api", "Below");
    let stranger = attached_session(&mut fixture, &project, Scope::Repository(repository("web")));
    for session in [&running, &waiting, &finished, &below, &stranger] {
        orchestrate(&mut fixture, session);
    }
    send(&mut fixture, &waiting, read_request());
    // The finished child's result starts a turn of the orchestrator itself.
    send(
        &mut fixture,
        &finished,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    assert_eq!(status(&fixture.app, &parent), Status::Running);
    assert_eq!(status(&fixture.app, &waiting), Status::WaitingForYou);
    let before = fixture.backend.calls().len();

    fixture.app.stop_children(&parent).unwrap();

    assert_eq!(
        calls_since(&fixture.backend, before),
        [
            Call::Cancel {
                session: running.clone()
            },
            Call::RespondPermission {
                session: waiting.clone(),
                permission: PermissionId(1),
                option: None,
            },
            Call::Cancel {
                session: waiting.clone()
            },
        ]
    );
    // A cancelled turn stays running until the backend reports its end.
    assert_eq!(status(&fixture.app, &running), Status::Running);
    assert_eq!(status(&fixture.app, &waiting), Status::Running);
    assert_eq!(status(&fixture.app, &finished), Status::Idle);
    assert_eq!(status(&fixture.app, &idle), Status::Idle);
    assert_eq!(status(&fixture.app, &below), Status::Running);
    assert_eq!(status(&fixture.app, &stranger), Status::Running);
    assert_eq!(status(&fixture.app, &parent), Status::Running);
}

#[test]
fn stopping_the_children_drops_a_prompt_that_has_not_gone_out() {
    let Family {
        dir: _dir,
        mut fixture,
        project,
        parent,
        ..
    } = family();
    let (child, _) = unattached_child(&mut fixture, &project, &parent);
    orchestrate(&mut fixture, &child);
    assert_eq!(status(&fixture.app, &child), Status::Running);
    let before = fixture.backend.calls().len();

    fixture.app.stop_children(&parent).unwrap();

    assert_eq!(status(&fixture.app, &child), Status::Idle);
    // Nothing reached the child's agent, so there is no turn to cancel; the orchestrator
    // learns that the child was stopped.
    assert_eq!(
        calls_since(&fixture.backend, before),
        [Call::Prompt {
            session: parent.clone(),
            content: vec![PromptContent::Text(result_text(
                &child,
                TurnOrigin::Orchestrator,
                &ChildOutcome::Ended(StopReason::Cancelled),
                "(no final message)"
            ))],
        }]
    );
}

#[test]
fn stopping_the_children_of_an_unknown_session_fails_and_changes_nothing() {
    let Family {
        dir: _dir,
        mut fixture,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    let before = fixture.backend.calls().len();
    let unknown = SessionId::new();

    let result = fixture.app.stop_children(&unknown);

    assert!(matches!(result, Err(AppError::UnknownSession(id)) if id == unknown));
    assert!(calls_since(&fixture.backend, before).is_empty());
    assert_eq!(status(&fixture.app, &child), Status::Running);
}

#[test]
fn stopping_the_children_stops_at_the_first_child_the_backend_refuses() {
    let Family {
        dir: _dir,
        mut fixture,
        project,
        parent,
        child: first,
    } = family();
    let second = attached_child(&mut fixture, &project, &parent, "web", "Web page");
    orchestrate(&mut fixture, &first);
    orchestrate(&mut fixture, &second);
    fixture.backend.fail_next_call();
    let before = fixture.backend.calls().len();

    let result = fixture.app.stop_children(&parent);

    assert!(matches!(result, Err(AppError::Backend(_))));
    // The refused cancel is the last command: the second child keeps running.
    assert_eq!(
        calls_since(&fixture.backend, before),
        [Call::Cancel { session: first }]
    );
    assert_eq!(status(&fixture.app, &second), Status::Running);
}

#[test]
fn loading_a_child_opens_it_on_the_child_role() {
    let Family {
        dir: _dir,
        fixture,
        child,
        ..
    } = family();
    let mut restarted = fixture_with(fixture.store.clone());
    drop(fixture);

    select(&mut restarted.app, &restarted.store, child.clone());
    restarted.app.submit_prompt("Go on").unwrap();

    assert!(matches!(
        restarted.backend.calls().last(),
        Some(Call::LoadSession {
            session,
            role: ToolRole::Child,
            ..
        }) if session == &child
    ));
}

#[test]
fn a_tool_call_that_fails_inside_is_answered_with_the_error() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    fixture.backend.fail_next_call();
    let reply = RecordingReply::new();

    let result = fixture.app.call_tool(ToolCall {
        session: parent.clone(),
        tool: OrchestratorTool::SendToChild {
            child: child.clone(),
            prompt: "Also add tests".into(),
            decision: None,
        }
        .into(),
        reply: reply.clone(),
    });

    assert!(matches!(result, Err(AppError::Backend(_))), "{result:?}");
    let error = result.unwrap_err();
    let calls = fixture.backend.calls();
    assert!(matches!(
        calls.last(),
        Some(Call::Prompt { session, .. }) if *session == child
    ));
    assert_eq!(reply.answers(), [Err(error.to_string())]);
}

#[test]
fn a_call_nobody_waits_for_changes_nothing() {
    let Family {
        mut fixture,
        parent,
        ..
    } = family();
    let calls_before = fixture.backend.calls();
    let entries_before = fixture.app.loaded(&parent).entries().len();
    let reply = RecordingReply::new();
    reply.give_up();

    fixture
        .app
        .call_tool(ToolCall {
            session: parent.clone(),
            tool: OrchestratorTool::ProposeChildren(vec![proposed("api", "Add it", "API")]).into(),
            reply: reply.clone(),
        })
        .unwrap();

    assert!(reply.answers().is_empty());
    assert_eq!(fixture.app.loaded(&parent).entries().len(), entries_before);
    assert_eq!(fixture.backend.calls(), calls_before);
}

#[test]
fn a_tool_call_from_a_deleted_orchestrator_is_answered_with_the_deletion() {
    let Family {
        mut fixture,
        parent,
        ..
    } = family();
    fixture.app.delete(parent.clone(), &[]).unwrap();

    let answer = call_propose(&mut fixture, &parent, two_children());

    assert_eq!(answer, Err("the session was deleted".into()));
    assert!(!fixture.app.awaits_decision(&parent));
}

fn call_rename(
    fixture: &mut Fixture,
    session: &SessionId,
    target: Option<&SessionId>,
    title: &str,
) -> Result<String, String> {
    call_session_tool(
        fixture,
        session,
        SessionTool::Rename {
            title: title.into(),
            session: target.cloned(),
        },
    )
}

/// A session of the family's project that is neither an orchestrator nor a child.
fn standalone(fixture: &mut Fixture, project: &ProjectId) -> SessionId {
    let session = attached_session(fixture, project, Scope::Repository(repository("web")));
    assert_eq!(
        fixture.app.session(&session).unwrap().tool_role(),
        ToolRole::Plain
    );
    session
}

fn title_of(app: &App, session: &SessionId) -> (String, TitleSource) {
    let session = app.session(session).unwrap();
    (session.title.clone(), session.title_source)
}

#[test]
fn a_standalone_session_renames_itself() {
    let Family {
        mut fixture,
        project,
        ..
    } = family();
    let session = standalone(&mut fixture, &project);
    let old = fixture.app.session(&session).unwrap().title.clone();

    let answer = call_rename(&mut fixture, &session, None, "Auth flow");

    assert_eq!(answer, Ok(format!("renamed \"{old}\" to \"Auth flow\"")));
    assert_eq!(
        title_of(&fixture.app, &session),
        ("Auth flow".to_owned(), TitleSource::Chosen)
    );
    let stored = fixture.store.load_sessions(project).unwrap();
    let stored = stored.iter().find(|stored| stored.id == session).unwrap();
    assert_eq!(stored.title, "Auth flow");
    assert_eq!(stored.title_source, TitleSource::Chosen);
}

#[test]
fn an_orchestrator_renames_itself() {
    let Family {
        mut fixture,
        parent,
        ..
    } = family();

    let answer = call_rename(&mut fixture, &parent, None, "Login across the stack");

    assert!(answer.is_ok(), "answer {answer:?}");
    assert_eq!(
        title_of(&fixture.app, &parent),
        ("Login across the stack".to_owned(), TitleSource::Chosen)
    );
}

#[test]
fn an_orchestrator_renames_its_child() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();

    let answer = call_rename(&mut fixture, &parent, Some(&child), "Auth endpoint");

    assert_eq!(
        answer,
        Ok("renamed \"API endpoint\" to \"Auth endpoint\"".to_owned())
    );
    assert_eq!(
        title_of(&fixture.app, &child),
        ("Auth endpoint".to_owned(), TitleSource::Chosen)
    );
    assert_ne!(fixture.app.session(&parent).unwrap().title, "Auth endpoint");
}

#[test]
fn rename_replaces_a_title_the_user_typed() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    fixture.app.rename_session(child.clone(), "Mine").unwrap();
    assert_eq!(title_of(&fixture.app, &child).1, TitleSource::Given);

    let answer = call_rename(&mut fixture, &parent, Some(&child), "Theirs");

    assert!(answer.is_ok(), "answer {answer:?}");
    assert_eq!(
        title_of(&fixture.app, &child),
        ("Theirs".to_owned(), TitleSource::Chosen)
    );
}

#[test]
fn rename_trims_the_title() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();

    let answer = call_rename(&mut fixture, &parent, Some(&child), "  Auth  ");

    assert_eq!(
        answer,
        Ok("renamed \"API endpoint\" to \"Auth\"".to_owned())
    );
    assert_eq!(title_of(&fixture.app, &child).0, "Auth");
}

#[test]
fn a_blank_rename_changes_nothing() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    let before = title_of(&fixture.app, &child);

    let answer = call_rename(&mut fixture, &parent, Some(&child), "   ");

    assert_eq!(answer, Err("rename_session needs a title".to_owned()));
    assert_eq!(title_of(&fixture.app, &child), before);
}

#[test]
fn an_orchestrator_cannot_rename_a_foreign_session() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();
    let nested = attached_child(&mut fixture, &project, &child, "web", "Nested");
    let unknown = SessionId::new();

    let foreign = call_rename(&mut fixture, &parent, Some(&nested), "Mine now");
    let missing = call_rename(&mut fixture, &parent, Some(&unknown), "Mine now");

    assert_eq!(
        foreign,
        Err(format!("{nested} is not a child of this session"))
    );
    assert_eq!(missing, Err(format!("unknown child {unknown}")));
    assert_eq!(title_of(&fixture.app, &nested).0, "Nested");
}

#[test]
fn a_standalone_session_cannot_name_another() {
    let Family {
        mut fixture,
        project,
        child,
        ..
    } = family();
    let session = standalone(&mut fixture, &project);

    let answer = call_rename(&mut fixture, &session, Some(&child), "Mine now");

    assert_eq!(
        answer,
        Err("this session is not an orchestrator".to_owned())
    );
    assert_eq!(title_of(&fixture.app, &child).0, "API endpoint");
}

#[test]
fn a_child_cannot_rename_itself() {
    let Family {
        mut fixture, child, ..
    } = family();

    let answer = call_rename(&mut fixture, &child, None, "Mine now");

    assert_eq!(
        answer,
        Err("a child cannot rename itself; propose a title with propose_title".to_owned())
    );
    assert_eq!(title_of(&fixture.app, &child).0, "API endpoint");
}

#[test]
fn rename_of_a_running_child_keeps_its_status() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    fixture
        .app
        .change_session(child.clone(), |running| running.status = Status::Running)
        .unwrap();
    let calls = fixture.backend.calls().len();

    let answer = call_rename(&mut fixture, &parent, Some(&child), "Auth endpoint");

    assert!(answer.is_ok(), "answer {answer:?}");
    assert_eq!(status(&fixture.app, &child), Status::Running);
    assert_eq!(fixture.backend.calls().len(), calls);
}

#[test]
fn an_agent_title_does_not_replace_a_chosen_title() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    call_rename(&mut fixture, &parent, Some(&child), "Auth endpoint").unwrap();

    send(&mut fixture, &child, AgentUpdate::Title("Other".into()));

    assert_eq!(title_of(&fixture.app, &child).0, "Auth endpoint");
}

#[test]
fn list_children_marks_titles_the_user_set() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();
    let chosen = attached_child(&mut fixture, &project, &parent, "web", "Web page");
    fixture.app.rename_session(child.clone(), "Mine").unwrap();
    call_rename(&mut fixture, &parent, Some(&chosen), "Their page").unwrap();

    let answer = call_list_children(&mut fixture, &parent).unwrap();

    assert_eq!(
        answer,
        format!(
            "children:\n- Mine · api · session {child} · idle · set by you\n- Their page · web · session {chosen} · idle"
        )
    );
}

#[test]
fn a_child_proposal_prompts_its_idle_orchestrator() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();

    let answer = call_propose_title(&mut fixture, &child, "Auth endpoint");

    assert_eq!(answer, Ok("sent to the orchestrator".to_owned()));
    assert_eq!(title_of(&fixture.app, &child).0, "API endpoint");
    assert_eq!(
        last_prompt(&fixture.backend, &parent),
        proposal_text(&child, "Auth endpoint", false)
    );
    assert_eq!(
        fixture.app.loaded(&parent).entries().last(),
        Some(&Entry::TitleProposal(api_proposal(
            &child,
            "Auth endpoint",
            false
        )))
    );
    assert_eq!(
        fixture
            .store
            .load_records(fixture.store.project_of(&parent).unwrap(), parent.clone())
            .unwrap()
            .last(),
        Some(&TranscriptRecord::TitleProposed(api_proposal(
            &child,
            "Auth endpoint",
            false
        )))
    );
    assert_eq!(status(&fixture.app, &parent), Status::Running);
}

#[test]
fn a_proposal_trims_the_title() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();

    call_propose_title(&mut fixture, &child, "  Auth  ").unwrap();

    assert_eq!(
        last_prompt(&fixture.backend, &parent),
        proposal_text(&child, "Auth", false)
    );
}

#[test]
fn a_blank_proposal_sends_nothing() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();

    let answer = call_propose_title(&mut fixture, &child, "  ");

    assert_eq!(answer, Err("propose_title needs a title".to_owned()));
    assert!(prompts(&fixture.backend, &parent).is_empty());
}

#[test]
fn a_proposal_marks_a_title_the_user_set() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    fixture
        .app
        .rename_session(child.clone(), "API endpoint")
        .unwrap();

    call_propose_title(&mut fixture, &child, "Auth endpoint").unwrap();

    assert_eq!(
        last_prompt(&fixture.backend, &parent),
        proposal_text(&child, "Auth endpoint", true)
    );
}

#[test]
fn a_standalone_session_cannot_propose_a_title() {
    let Family {
        mut fixture,
        project,
        ..
    } = family();
    let session = standalone(&mut fixture, &project);

    let answer = call_propose_title(&mut fixture, &session, "Auth");

    assert_eq!(answer, Err("this session is not a child".to_owned()));
}

#[test]
fn an_orchestrator_cannot_propose_a_title() {
    let Family {
        mut fixture,
        parent,
        ..
    } = family();

    let answer = call_propose_title(&mut fixture, &parent, "Auth");

    assert_eq!(answer, Err("this session is not a child".to_owned()));
    assert!(prompts(&fixture.backend, &parent).is_empty());
}

#[test]
fn a_child_outside_a_repository_proposes_nothing() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    fixture
        .app
        .change_session(child.clone(), |moved| moved.scope = Scope::Project)
        .unwrap();

    let answer = call_propose_title(&mut fixture, &child, "Auth");

    assert_eq!(
        answer,
        Err("this session works in no repository".to_owned())
    );
    assert!(prompts(&fixture.backend, &parent).is_empty());
}

#[test]
fn a_blank_rename_is_refused_before_its_target_is_looked_at() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();
    let nested = attached_child(&mut fixture, &project, &child, "web", "Nested");
    let unknown = SessionId::new();

    let foreign = call_rename(&mut fixture, &parent, Some(&nested), "  ");
    let missing = call_rename(&mut fixture, &parent, Some(&unknown), "\n");

    assert_eq!(foreign, Err("rename_session needs a title".to_owned()));
    assert_eq!(missing, Err("rename_session needs a title".to_owned()));
    assert_eq!(title_of(&fixture.app, &nested).0, "Nested");
}

#[test]
fn a_blank_proposal_is_refused_before_the_childs_repository_is_looked_at() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    fixture
        .app
        .change_session(child.clone(), |moved| moved.scope = Scope::Project)
        .unwrap();

    let answer = call_propose_title(&mut fixture, &child, " \t ");

    assert_eq!(answer, Err("propose_title needs a title".to_owned()));
    assert!(prompts(&fixture.backend, &parent).is_empty());
}

#[test]
fn a_proposal_from_a_child_whose_title_an_orchestrator_chose_is_not_marked_as_the_users() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    call_rename(&mut fixture, &parent, Some(&child), "Chosen name").unwrap();
    assert_eq!(title_of(&fixture.app, &child).1, TitleSource::Chosen);

    call_propose_title(&mut fixture, &child, "Auth endpoint").unwrap();

    let expected = crate::orchestrator::title_proposal_prompt(&crate::backend::TitleProposal {
        title: "Chosen name".into(),
        ..api_proposal(&child, "Auth endpoint", false)
    });
    assert_eq!(last_prompt(&fixture.backend, &parent), expected);
}

#[test]
fn rename_collapses_a_multi_line_title_to_one_line() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();

    call_rename(&mut fixture, &parent, Some(&child), "Auth\n   flow\tfix").unwrap();

    assert_eq!(title_of(&fixture.app, &child).0, "Auth flow fix");
}

#[test]
fn rename_caps_a_long_title() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();

    call_rename(&mut fixture, &parent, Some(&child), &"a".repeat(100)).unwrap();

    assert_eq!(
        title_of(&fixture.app, &child).0,
        format!("{}…", "a".repeat(60))
    );
}

#[test]
fn a_proposal_collapses_and_caps_the_title() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();

    call_propose_title(
        &mut fixture,
        &child,
        &format!("Auth\nflow {}", "b".repeat(80)),
    )
    .unwrap();

    let expected = format!("Auth flow {}…", "b".repeat(50));
    assert_eq!(
        last_prompt(&fixture.backend, &parent),
        proposal_text(&child, &expected, false)
    );
}

#[test]
fn a_plain_session_is_not_told_its_title() {
    let Family {
        mut fixture,
        project,
        ..
    } = family();
    let session = fixture
        .app
        .new_session(project, Scope::Repository(repository("web")))
        .unwrap();
    let request = fixture
        .backend
        .calls()
        .last()
        .unwrap()
        .as_new_session()
        .unwrap()
        .0;
    fixture
        .app
        .apply_event(BackendEvent::SessionCreated {
            request,
            session: session.clone(),
            backend_session: BackendSessionId::new("b-plain"),
            config: Vec::new(),
        })
        .unwrap();
    answer_files(&mut fixture);
    select(&mut fixture.app, &fixture.store, session.clone());

    fixture.app.submit_prompt("Hello").unwrap();
    answer_files(&mut fixture);

    assert_eq!(prompts(&fixture.backend, &session), ["Hello"]);
}

#[test]
fn an_orchestrator_naming_itself_renames_itself() {
    let Family {
        mut fixture,
        parent,
        ..
    } = family();

    let answer = call_rename(&mut fixture, &parent, Some(&parent.clone()), "Login");

    assert!(answer.is_ok(), "answer {answer:?}");
    assert_eq!(
        title_of(&fixture.app, &parent),
        ("Login".to_owned(), TitleSource::Chosen)
    );
}

#[test]
fn list_children_and_get_child_result_name_the_state() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();
    let plain = attached_child(&mut fixture, &project, &parent, "web", "Web page");
    fixture
        .app
        .change_session(child.clone(), |given| {
            given.title_source = TitleSource::Given;
        })
        .unwrap();
    orchestrate(&mut fixture, &child);
    at_task_four(&mut fixture, &child);
    reach_checkpoint(&mut fixture, &child);
    end_with(&mut fixture, &child, "Task 4 is done.");

    assert_eq!(
        call_list_children(&mut fixture, &parent),
        Ok(format!(
            "children:\n- API endpoint · api · session {child} · waiting for you · {CHECKPOINT} · waits at its checkpoint · set by you\n- Web page · web · session {plain} · idle"
        ))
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
            "child {child} · waiting for you\n{CHECKPOINT} · waits at its checkpoint\n\nTask 4 is done."
        ))
    );
}

/// How each gate of `child` was closed, and by whom, oldest first.
fn gate_closings(
    fixture: &Fixture,
    child: &SessionId,
) -> Vec<(crate::workflow::GateCloser, crate::workflow::Decider)> {
    fixture
        .store
        .load_records(fixture.store.project_of(child).unwrap(), child.clone())
        .unwrap()
        .into_iter()
        .filter_map(|update| match update {
            TranscriptRecord::Workflow {
                event: crate::workflow::WorkflowEvent::GateClosed { by, decider, .. },
                ..
            } => Some((by, decider)),
            _ => None,
        })
        .collect()
}

/// How each question of `child` was closed, and by whom, oldest first.
fn question_closings(
    fixture: &Fixture,
    child: &SessionId,
) -> Vec<(crate::question::QuestionOutcome, crate::workflow::Decider)> {
    fixture
        .store
        .load_records(fixture.store.project_of(child).unwrap(), child.clone())
        .unwrap()
        .into_iter()
        .filter_map(|update| match update {
            TranscriptRecord::QuestionClosed {
                outcome, decider, ..
            } => Some((outcome, decider)),
            _ => None,
        })
        .collect()
}

/// The note the child's transcript shows for the last gate it closed, at 14:02.
fn last_gate_note(fixture: &Fixture, child: &SessionId) -> Option<String> {
    fixture
        .app
        .loaded(child)
        .entries()
        .iter()
        .rev()
        .find_map(|entry| match entry {
            Entry::Workflow {
                event: event @ crate::workflow::WorkflowEvent::GateClosed { .. },
                ..
            } => crate::workflow::step_note(event, "14:02"),
            _ => None,
        })
}

/// Asserts that `answer` refuses the call with `refusal`, and that `child` was not prompted
/// again and the orchestrator recorded no prompt for it.
fn assert_refused(
    fixture: &Fixture,
    parent: &SessionId,
    child: &SessionId,
    answer: &Result<String, String>,
    refusal: &str,
) {
    assert_eq!(answer, &Err(refusal.to_owned()));
    assert_eq!(prompts(&fixture.backend, child).len(), 1);
    assert!(
        !fixture
            .app
            .loaded(parent)
            .entries()
            .iter()
            .any(|entry| matches!(entry, Entry::ChildPrompted { .. }))
    );
}

/// An orchestrator's decision closes the child's gate but leaves its open review open: only
/// the user's prompt closes a review.
#[test]
fn an_orchestrators_approval_leaves_the_childs_open_review_open() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    ended_at_checkpoint(&mut fixture, &child);
    let review = crate::ids::ReviewId::new();
    let open = crate::review::OpenReview {
        id: review.clone(),
        from: "base".into(),
        to: "h1".into(),
        summary: "Adds the endpoint".into(),
        requested_at: 0,
        rewritten: false,
    };
    fixture
        .app
        .change_session(child.clone(), |reviewed| {
            let mut state = crate::review::ReviewState::started("base".into());
            state.open(open);
            reviewed.review_state = Some(state);
        })
        .unwrap();

    let answer = call_decide(
        &mut fixture,
        &parent,
        &child,
        "",
        Some(crate::GateDecision::Approve),
    );

    assert_eq!(answer, Ok(format!("prompt sent to child {child}")));
    assert_eq!(fixture.app.gate_open(&child), None);
    let state = fixture.app.session(&child).unwrap().review_state.clone();
    assert_eq!(
        state.and_then(|state| state.open).map(|open| open.id),
        Some(review)
    );
}

#[test]
fn approve_passes_a_childs_checkpoint() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    ended_at_checkpoint(&mut fixture, &child);

    let answer = call_decide(
        &mut fixture,
        &parent,
        &child,
        "",
        Some(crate::GateDecision::Approve),
    );

    assert_eq!(answer, Ok(format!("prompt sent to child {child}")));
    assert_eq!(last_prompt(&fixture.backend, &child), "Continue.");
    assert_eq!(
        fixture.app.loaded(&child).entries().last(),
        Some(&Entry::OrchestratorPrompt("Continue.".into()))
    );
    assert_eq!(
        gate_closings(&fixture, &child),
        [(
            crate::workflow::GateCloser::Approve,
            crate::workflow::Decider::Orchestrator
        )]
    );
    assert_eq!(fixture.app.gate_open(&child), None);
    assert_eq!(
        last_gate_note(&fixture, &child).as_deref(),
        Some("Checkpoint passed by orchestrator at 14:02")
    );
    assert_eq!(status(&fixture.app, &child), Status::Running);
    assert_eq!(
        fixture.app.loaded(&parent).entries().last(),
        Some(&Entry::ChildPrompted {
            child: child.clone(),
            prompt: String::new(),
            decision: Some(crate::GateDecision::Approve),
        })
    );

    // The decided turn counts as the orchestrator's.
    end_with(&mut fixture, &child, "Task 5 is done.");
    send(
        &mut fixture,
        &parent,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    let reported = last_prompt(&fixture.backend, &parent);
    assert!(reported.starts_with("child result · "), "{reported}");
    assert!(
        !reported.contains("(turn started by the user)"),
        "{reported}"
    );
}

#[test]
fn approve_with_prompt_appends_it() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    ended_at_checkpoint(&mut fixture, &child);

    let answer = call_decide(
        &mut fixture,
        &parent,
        &child,
        "Run the web tests first.",
        Some(crate::GateDecision::Approve),
    );

    assert_eq!(answer, Ok(format!("prompt sent to child {child}")));
    assert_eq!(
        last_prompt(&fixture.backend, &child),
        "Continue.\n\nRun the web tests first."
    );
    assert_eq!(
        fixture.app.loaded(&parent).entries().last(),
        Some(&Entry::ChildPrompted {
            child: child.clone(),
            prompt: "Run the web tests first.".into(),
            decision: Some(crate::GateDecision::Approve),
        })
    );
}

#[test]
fn approve_with_a_blank_prompt_sends_the_approval_alone() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    ended_at_checkpoint(&mut fixture, &child);

    call_decide(
        &mut fixture,
        &parent,
        &child,
        " \n ",
        Some(crate::GateDecision::Approve),
    )
    .unwrap();

    assert_eq!(last_prompt(&fixture.backend, &child), "Continue.");
}

#[test]
fn approve_marks_a_bmad_document_approved() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    turn_at_build_plan(&mut fixture, &child, "The plan is written");

    call_decide(
        &mut fixture,
        &parent,
        &child,
        "",
        Some(crate::GateDecision::Approve),
    )
    .unwrap();

    assert_eq!(
        last_prompt(&fixture.backend, &child),
        "Plan approved. Build it."
    );
    let status = fixture
        .app
        .session(&child)
        .unwrap()
        .workflow
        .clone()
        .unwrap();
    assert_eq!(status.gate, None);
    let crate::workflow::ModuleState::BmadV6_12(state) = &status.state else {
        panic!("not a BMAD state: {:?}", status.state);
    };
    let run = state.workflow.as_ref().unwrap();
    let plan = run
        .documents
        .iter()
        .find(|doc| doc.label == "build plan")
        .unwrap();
    assert!(plan.approved_at.is_some(), "{plan:?}");
    assert_eq!(
        last_gate_note(&fixture, &child).as_deref(),
        Some("Build plan approved by orchestrator at 14:02")
    );
}

#[test]
fn changes_need_a_prompt_and_carry_the_prefix() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    ended_at_checkpoint(&mut fixture, &child);

    let blank = call_decide(
        &mut fixture,
        &parent,
        &child,
        " ",
        Some(crate::GateDecision::Changes),
    );
    assert_refused(
        &fixture,
        &parent,
        &child,
        &blank,
        "send_to_child needs a prompt",
    );
    assert!(fixture.app.gate_open(&child).is_some());

    let answer = call_decide(
        &mut fixture,
        &parent,
        &child,
        "fix x",
        Some(crate::GateDecision::Changes),
    );

    assert_eq!(answer, Ok(format!("prompt sent to child {child}")));
    assert_eq!(
        last_prompt(&fixture.backend, &child),
        "Before continuing: fix x"
    );
    assert_eq!(
        gate_closings(&fixture, &child),
        [(
            crate::workflow::GateCloser::Prompt,
            crate::workflow::Decider::Orchestrator
        )]
    );
    assert_eq!(
        fixture.app.loaded(&parent).entries().last(),
        Some(&Entry::ChildPrompted {
            child: child.clone(),
            prompt: "fix x".into(),
            decision: Some(crate::GateDecision::Changes),
        })
    );
}

#[test]
fn changes_to_a_bmad_plan_carry_its_prefix() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    turn_at_build_plan(&mut fixture, &child, "The plan is written");

    call_decide(
        &mut fixture,
        &parent,
        &child,
        "split step 2",
        Some(crate::GateDecision::Changes),
    )
    .unwrap();

    assert_eq!(
        last_prompt(&fixture.backend, &child),
        "Changes to the plan: split step 2"
    );
    assert_eq!(
        last_gate_note(&fixture, &child).as_deref(),
        Some("Changes to the build plan requested by orchestrator at 14:02")
    );
}

#[test]
fn gate_without_decision_is_refused() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    ended_at_checkpoint(&mut fixture, &child);

    let answer = call_decide(&mut fixture, &parent, &child, "Go on", None);

    assert_refused(
        &fixture,
        &parent,
        &child,
        &answer,
        &format!(r#"child {child} waits at its checkpoint; send decision "approve" or "changes""#),
    );
    assert!(fixture.app.gate_open(&child).is_some());
    assert_eq!(deferred(&fixture.app, &child), 0);
    assert_eq!(status(&fixture.app, &child), Status::WaitingForYou);
}

#[test]
fn an_orchestrators_answer_leaves_the_proposals_of_the_child_it_answers_undecided() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    ended_with_question(&mut fixture, &child);
    // A child proposes nothing today; a proposal it holds stays the user's to decide.
    // The state is forged: only `record_proposal` writes it, the tools refuse both proposal tools
    // to a child and a role never changes, so no public method reaches it.
    fixture
        .app
        .record_proposal(&child, vec![proposed("web", "Add the page", "Web page")])
        .unwrap();
    let held = fixture.app.undecided.proposals_of(&child);
    assert_eq!(held.len(), 1);

    call_decide(&mut fixture, &parent, &child, "PR", None).unwrap();

    assert_eq!(status(&fixture.app, &child), Status::Running);
    assert_eq!(fixture.app.undecided.proposals_of(&child), held);
    assert_eq!(
        crate::app::test_support::decision(&fixture.app, &child, &held[0]),
        None
    );

    // The user's own answer in the child does supersede it.
    send(
        &mut fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    fixture
        .app
        .submit_prepared(&child, "More", Vec::new())
        .unwrap();
    answer_files(&mut fixture);

    assert!(fixture.app.undecided.proposals_of(&child).is_empty());
}

#[test]
fn question_is_answered_by_a_plain_prompt() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    ended_with_question(&mut fixture, &child);

    let answer = call_decide(&mut fixture, &parent, &child, "PR", None);

    assert_eq!(answer, Ok(format!("prompt sent to child {child}")));
    assert_eq!(last_prompt(&fixture.backend, &child), "PR");
    assert_eq!(
        question_closings(&fixture, &child),
        [(
            crate::question::QuestionOutcome::Answered("PR".into()),
            crate::workflow::Decider::Orchestrator
        )]
    );
    assert!(!fixture.app.question_open(&child));
    assert_eq!(status(&fixture.app, &child), Status::Running);
    assert_eq!(
        fixture.app.loaded(&parent).entries().last(),
        Some(&Entry::ChildPrompted {
            child: child.clone(),
            prompt: "PR".into(),
            decision: None,
        })
    );
}

#[test]
fn answer_closes_gate_and_question() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    at_task_four(&mut fixture, &child);
    reach_checkpoint(&mut fixture, &child);
    ask_merge_or_pr(&mut fixture, &child);
    end_with(&mut fixture, &child, "Task 4 is done.");

    let answer = call_decide(&mut fixture, &parent, &child, "PR", None);

    assert_eq!(answer, Ok(format!("prompt sent to child {child}")));
    assert_eq!(last_prompt(&fixture.backend, &child), "PR");
    assert_eq!(
        gate_closings(&fixture, &child),
        [(
            crate::workflow::GateCloser::Prompt,
            crate::workflow::Decider::Orchestrator
        )]
    );
    assert_eq!(
        question_closings(&fixture, &child),
        [(
            crate::question::QuestionOutcome::Answered("PR".into()),
            crate::workflow::Decider::Orchestrator
        )]
    );
}

#[test]
fn question_with_decision_is_refused() {
    for decision in [crate::GateDecision::Approve, crate::GateDecision::Changes] {
        let Family {
            mut fixture,
            parent,
            child,
            ..
        } = family();
        orchestrate(&mut fixture, &child);
        at_task_four(&mut fixture, &child);
        reach_checkpoint(&mut fixture, &child);
        ask_merge_or_pr(&mut fixture, &child);
        end_with(&mut fixture, &child, "Task 4 is done.");

        let answer = call_decide(&mut fixture, &parent, &child, "PR", Some(decision));

        assert_refused(
            &fixture,
            &parent,
            &child,
            &answer,
            &format!("child {child} asks a question; answer it with a prompt and no decision"),
        );
        assert!(fixture.app.question_open(&child));
        assert!(fixture.app.gate_open(&child).is_some());
    }
}

#[test]
fn decision_without_gate_is_refused() {
    for decision in [crate::GateDecision::Approve, crate::GateDecision::Changes] {
        let Family {
            mut fixture,
            parent,
            child,
            ..
        } = family();
        finish(&mut fixture, &child, "added");

        let answer = call_decide(&mut fixture, &parent, &child, "Go on", Some(decision));

        assert_refused(
            &fixture,
            &parent,
            &child,
            &answer,
            &format!("child {child} has no open gate"),
        );
        assert_eq!(deferred(&fixture.app, &child), 0);
    }
}

#[test]
fn orchestrator_decision_after_user_decided_is_refused() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    ended_at_checkpoint(&mut fixture, &child);
    fixture.app.approve_gate(child.clone()).unwrap();
    end_with(&mut fixture, &child, "Task 5 is done.");
    let sent = prompts(&fixture.backend, &child).len();

    let answer = call_decide(
        &mut fixture,
        &parent,
        &child,
        "",
        Some(crate::GateDecision::Approve),
    );

    assert_eq!(answer, Err(format!("child {child} has no open gate")));
    assert_eq!(prompts(&fixture.backend, &child).len(), sent);
    assert_eq!(
        gate_closings(&fixture, &child),
        [(
            crate::workflow::GateCloser::Approve,
            crate::workflow::Decider::User
        )]
    );
}

#[test]
fn decision_while_child_in_turn_is_refused() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    at_task_four(&mut fixture, &child);
    reach_checkpoint(&mut fixture, &child);

    let decided = call_decide(
        &mut fixture,
        &parent,
        &child,
        "",
        Some(crate::GateDecision::Approve),
    );
    let plain = call_decide(&mut fixture, &parent, &child, "Go on", None);

    let refusal = format!("child {child} is still in its turn");
    assert_refused(&fixture, &parent, &child, &decided, &refusal);
    assert_refused(&fixture, &parent, &child, &plain, &refusal);
    assert_eq!(deferred(&fixture.app, &child), 0);
    assert!(fixture.app.gate_open(&child).is_some());
}

#[test]
fn a_question_of_a_child_in_its_turn_is_not_answered() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    ask_merge_or_pr(&mut fixture, &child);

    let answer = call_decide(&mut fixture, &parent, &child, "PR", None);

    assert_refused(
        &fixture,
        &parent,
        &child,
        &answer,
        &format!("child {child} is still in its turn"),
    );
    assert!(fixture.app.question_open(&child));
}

#[test]
fn a_decision_for_an_archived_child_is_refused() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    ended_at_checkpoint(&mut fixture, &child);
    fixture
        .app
        .change_session(child.clone(), |archived| {
            archived.archived = Some(crate::Archived { at: 1 });
        })
        .unwrap();

    let answer = call_decide(
        &mut fixture,
        &parent,
        &child,
        "",
        Some(crate::GateDecision::Approve),
    );

    assert_refused(
        &fixture,
        &parent,
        &child,
        &answer,
        &format!("session {child} is archived; restore it first"),
    );
    assert!(fixture.app.gate_open(&child).is_some());
}

/// Lets the orchestrator `parent`, woken by a `child waits`, ask the user "Merge or PR?" and
/// end its turn, so the next `child waits` is queued; returns once it waits for the answer.
fn parent_asks_after_child_waits(fixture: &mut Fixture, parent: &SessionId) {
    ask_merge_or_pr(fixture, parent);
    end_with(fixture, parent, "Which one?");
    assert!(fixture.app.question_open(parent));
}

#[test]
fn a_decision_on_a_newer_gate_than_the_one_reported_is_refused() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    ended_at_checkpoint(&mut fixture, &child);
    assert_eq!(
        last_prompt(&fixture.backend, &parent),
        checkpoint_wait(&child)
    );
    parent_asks_after_child_waits(&mut fixture, &parent);
    // The user passes the checkpoint in the child, which stops at the next one later on.
    fixture.app.approve_gate(child.clone()).unwrap();
    call_report(
        &mut fixture,
        &child,
        superpowers(crate::SuperpowersV7Event::StartTask { n: 5, note: None }),
    )
    .unwrap();
    call_report(
        &mut fixture,
        &child,
        superpowers(crate::SuperpowersV7Event::ReachCheckpoint { after_task: 5 }),
    )
    .unwrap();
    fixture
        .app
        .change_session(child.clone(), |later| {
            if let Some(gate) = later
                .workflow
                .as_mut()
                .and_then(|status| status.gate.as_mut())
            {
                gate.since += 60;
            }
        })
        .unwrap();
    end_with(&mut fixture, &child, "Task 5 is done.");
    assert_eq!(queued_waits(&fixture.app, &parent), [&child]);
    fixture.app.answer_question(parent.clone(), "PR").unwrap();
    let sent = prompts(&fixture.backend, &child).len();

    for decision in [
        Some(crate::GateDecision::Approve),
        Some(crate::GateDecision::Changes),
    ] {
        let answer = call_decide(&mut fixture, &parent, &child, "Go on", decision);

        assert_eq!(
            answer,
            Err(format!(
                "child {child} now waits at its checkpoint; that wait reaches you as a child waits prompt"
            ))
        );
    }
    assert_eq!(prompts(&fixture.backend, &child).len(), sent);
    assert!(fixture.app.gate_open(&child).is_some());
    assert_eq!(queued_waits(&fixture.app, &parent), [&child]);
    assert_eq!(
        gate_closings(&fixture, &child),
        [(
            crate::workflow::GateCloser::Approve,
            crate::workflow::Decider::User
        )]
    );
}

#[test]
fn an_answer_to_a_newer_question_than_the_one_reported_is_refused() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    ended_with_question(&mut fixture, &child);
    parent_asks_after_child_waits(&mut fixture, &parent);
    // The user answers in the child, which asks again.
    fixture.app.answer_question(child.clone(), "PR").unwrap();
    ask_merge_or_pr(&mut fixture, &child);
    end_with(&mut fixture, &child, "Which branch?");
    assert_eq!(queued_waits(&fixture.app, &parent), [&child]);
    fixture.app.answer_question(parent.clone(), "PR").unwrap();
    let sent = prompts(&fixture.backend, &child).len();

    let answer = call_decide(&mut fixture, &parent, &child, "main", None);

    assert_eq!(
        answer,
        Err(format!(
            "child {child} now asks another question; it reaches you as a child waits prompt"
        ))
    );
    assert_eq!(prompts(&fixture.backend, &child).len(), sent);
    assert!(fixture.app.question_open(&child));
    assert_eq!(queued_waits(&fixture.app, &parent), [&child]);
}

fn drawing(kind: DrawingKind, markup: &str) -> Drawing {
    Drawing {
        kind,
        markup: markup.into(),
    }
}

fn show(fixture: &mut Fixture, session: &SessionId, drawing: Drawing) -> Result<String, String> {
    let reply = RecordingReply::new();
    fixture
        .app
        .call_tool(ToolCall {
            session: session.clone(),
            tool: PartiturTool::Show(drawing),
            reply: reply.clone(),
        })
        .unwrap();
    let mut answers = reply.answers();
    assert_eq!(answers.len(), 1);
    answers.pop().unwrap()
}

#[test]
fn a_drawing_from_the_current_session_is_shown() {
    let Family {
        mut fixture,
        parent,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, parent.clone());

    let answer = show(&mut fixture, &parent, drawing(DrawingKind::Svg, "<svg/>"));

    assert_eq!(answer, Ok("shown to the user".to_owned()));
    assert_eq!(
        fixture.app.take_drawing(),
        Some(drawing(DrawingKind::Svg, "<svg/>"))
    );
    assert_eq!(fixture.app.take_drawing(), None);
}

#[test]
fn a_newer_drawing_replaces_one_nobody_took() {
    let Family {
        mut fixture,
        parent,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, parent.clone());

    show(&mut fixture, &parent, drawing(DrawingKind::Svg, "<svg/>")).unwrap();
    show(
        &mut fixture,
        &parent,
        drawing(DrawingKind::Html, "<p>hi</p>"),
    )
    .unwrap();

    assert_eq!(
        fixture.app.take_drawing(),
        Some(drawing(DrawingKind::Html, "<p>hi</p>"))
    );
}

#[test]
fn a_drawing_from_another_session_is_kept_not_shown() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, parent.clone());

    let answer = show(&mut fixture, &child, drawing(DrawingKind::Svg, "<svg/>"));

    assert_eq!(
        answer,
        Ok("kept in the session; the user sees it when they open the session".to_owned())
    );
    assert_eq!(fixture.app.take_drawing(), None);
}

#[test]
fn a_drawing_with_no_session_selected_is_kept() {
    let Family {
        mut fixture,
        parent,
        ..
    } = family();

    let answer = show(&mut fixture, &parent, drawing(DrawingKind::Html, "<p/>"));

    assert!(answer.unwrap().starts_with("kept in the session"));
    assert_eq!(fixture.app.take_drawing(), None);
}

#[test]
fn an_empty_drawing_is_refused() {
    let Family {
        mut fixture,
        parent,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, parent.clone());

    for markup in ["", "  ", " \n\t "] {
        let answer = show(&mut fixture, &parent, drawing(DrawingKind::Svg, markup));

        assert_eq!(answer, Err("the drawing is empty".to_owned()));
        assert_eq!(fixture.app.take_drawing(), None);
    }
}

#[test]
fn a_drawing_over_two_megabytes_is_refused() {
    let Family {
        mut fixture,
        parent,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, parent.clone());

    let over = show(
        &mut fixture,
        &parent,
        drawing(DrawingKind::Svg, &"a".repeat(MAX_DRAWING_BYTES + 1)),
    );
    let none = fixture.app.take_drawing();
    let exact = show(
        &mut fixture,
        &parent,
        drawing(DrawingKind::Svg, &"a".repeat(MAX_DRAWING_BYTES)),
    );

    assert_eq!(over, Err("the drawing is larger than 2 MB".to_owned()));
    assert_eq!(none, None);
    assert_eq!(exact, Ok("shown to the user".to_owned()));
    assert!(fixture.app.take_drawing().is_some());
}

#[test]
fn a_bad_drawing_from_an_unselected_session_is_refused_not_kept() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, parent.clone());

    let blank = show(&mut fixture, &child, drawing(DrawingKind::Svg, "  "));
    let oversized = show(
        &mut fixture,
        &child,
        drawing(DrawingKind::Html, &"a".repeat(MAX_DRAWING_BYTES + 1)),
    );

    assert_eq!(blank, Err("the drawing is empty".to_owned()));
    assert_eq!(oversized, Err("the drawing is larger than 2 MB".to_owned()));
    assert_eq!(fixture.app.take_drawing(), None);
}

#[test]
fn a_drawing_from_an_unknown_session_is_refused() {
    let Family {
        mut fixture,
        parent,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, parent);

    let answer = show(
        &mut fixture,
        &SessionId::new(),
        drawing(DrawingKind::Svg, "<svg/>"),
    );

    assert_eq!(answer, Err("unknown session".to_owned()));
    assert_eq!(fixture.app.take_drawing(), None);
}

/// A call of `name` whose arguments every role may send, so that only the role decides.
fn any_role_call(name: crate::tools::ToolName) -> PartiturTool {
    use crate::tools::ToolName;
    let id = SessionId::new().to_string();
    let arguments = match name {
        ToolName::ProposeChildren => {
            serde_json::json!({"children": [{"repository": "api", "prompt": "Go", "title": "API"}]})
        }
        ToolName::SendToChild => serde_json::json!({"session_id": id, "prompt": "Go"}),
        ToolName::ConfigureChildren => {
            serde_json::json!({"children": [{"session_id": id, "effort": "high"}]})
        }
        ToolName::CancelChild | ToolName::GetChildResult | ToolName::ReadSession => {
            serde_json::json!({"session_id": id})
        }
        ToolName::ProposeSession => serde_json::json!({"title": "T", "prompt": "Go"}),
        ToolName::RenameSession | ToolName::ProposeTitle => serde_json::json!({"title": "T"}),
        ToolName::RequestReview => serde_json::json!({"summary": "S"}),
        ToolName::ReportWorkspace => serde_json::json!({"branch": "b"}),
        ToolName::ShowSvg => serde_json::json!({"svg": "<svg/>"}),
        ToolName::ShowHtml => serde_json::json!({"html": "<p/>"}),
        ToolName::AskUser => {
            serde_json::json!({"question": "Q", "options": [{"label": "a"}, {"label": "b"}]})
        }
        ToolName::ListChildren | ToolName::ListSessions => serde_json::json!({}),
    };
    crate::tools::parse(name, arguments, ToolRole::Plain).unwrap()
}

#[test]
fn every_refused_pair_answers_its_text() {
    use crate::tools::{Access, ToolName};
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();
    let plain = attached_session(&mut fixture, &project, Scope::Repository(repository("web")));
    let sessions = [
        (ToolRole::Plain, plain),
        (ToolRole::Orchestrator, parent),
        (ToolRole::Child, child),
    ];
    let mut refused = 0;
    for name in ToolName::ALL {
        for (role, session) in &sessions {
            let Access::Refused(text) = name.access(*role) else {
                continue;
            };
            refused += 1;
            let calls = fixture.backend.calls().len();
            let entries = fixture.app.loaded(session).entries().len();
            let reply = RecordingReply::new();
            fixture
                .app
                .call_tool(ToolCall {
                    session: session.clone(),
                    tool: any_role_call(name),
                    reply: reply.clone(),
                })
                .unwrap();
            assert_eq!(
                reply.answers(),
                [Err(text.to_owned())],
                "{} {role:?}",
                name.as_str()
            );
            assert_eq!(fixture.backend.calls().len(), calls, "{}", name.as_str());
            assert_eq!(
                fixture.app.loaded(session).entries().len(),
                entries,
                "{} {role:?}",
                name.as_str()
            );
        }
    }
    assert_eq!(refused, 19);
    assert!(fixture.app.no_proposals());
}

fn call_configure(
    fixture: &mut Fixture,
    session: &SessionId,
    children: Vec<(&SessionId, crate::Suggested)>,
) -> Result<String, String> {
    let children = children
        .into_iter()
        .map(|(child, suggested)| crate::ProposedSettings {
            child: child.clone(),
            suggested,
        })
        .collect();
    call_tool(
        fixture,
        session,
        OrchestratorTool::ConfigureChildren(children),
    )
}

fn effort(name: &str) -> crate::Suggested {
    crate::Suggested {
        effort: Some(name.into()),
        ..crate::Suggested::default()
    }
}

#[test]
fn configure_children_records_a_proposal() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, parent.clone());
    fixture.app.submit_prompt("Tune them").unwrap();

    let answer = call_configure(&mut fixture, &parent, vec![(&child, effort("high"))]);

    assert_eq!(answer, Ok(PROPOSAL_RECORDED.to_owned()));
    assert!(matches!(
        fixture.app.loaded(&parent).entries().last(),
        Some(Entry::Settings { children, decision: None, .. })
            if children.len() == 1 && children[0].child == child
    ));
    assert!(fixture.app.awaits_decision(&parent));
    send(
        &mut fixture,
        &parent,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    assert_eq!(status(&fixture.app, &parent), Status::WaitingForYou);
}

#[test]
fn configure_children_refuses_a_session_that_is_not_its_child() {
    let Family {
        mut fixture,
        project,
        parent,
        ..
    } = family();
    let stranger = attached_session(&mut fixture, &project, Scope::Repository(repository("web")));

    let answer = call_configure(&mut fixture, &parent, vec![(&stranger, effort("high"))]);

    assert_eq!(
        answer,
        Err(format!("{stranger} is not a child of this session"))
    );
    assert!(fixture.app.loaded(&parent).entries().is_empty());
    assert!(fixture.app.no_proposals());
}

#[test]
fn configure_children_refuses_an_unknown_child() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    let unknown = SessionId::new();

    let answer = call_configure(
        &mut fixture,
        &parent,
        vec![(&child, effort("high")), (&unknown, effort("high"))],
    );

    assert_eq!(answer, Err(format!("unknown child {unknown}")));
    assert!(fixture.app.loaded(&parent).entries().is_empty());
    assert!(fixture.app.no_proposals());
}

#[test]
fn configure_children_refuses_an_archived_child() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    fixture
        .app
        .change_session(child.clone(), |archived| {
            archived.archived = Some(crate::Archived { at: 1 });
        })
        .unwrap();

    let answer = call_configure(&mut fixture, &parent, vec![(&child, effort("high"))]);

    assert_eq!(answer, Err(format!("child {child} is archived")));
    assert!(fixture.app.loaded(&parent).entries().is_empty());
    assert!(fixture.app.no_proposals());
}

#[test]
fn configure_children_refuses_a_child_named_twice() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();

    let answer = call_configure(
        &mut fixture,
        &parent,
        vec![(&child, effort("high")), (&child, effort("low"))],
    );

    assert_eq!(answer, Err(format!("{child} is named twice")));
    assert!(fixture.app.loaded(&parent).entries().is_empty());
    assert!(fixture.app.no_proposals());
}

#[test]
fn configure_children_refuses_a_disallowed_backend() {
    let store = MemoryStore::new();
    store.set_default_settings(proposal_settings(Some(&["claude"]), None));
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family_on(store);
    let suggested = crate::Suggested {
        backend: Some("copilot".into()),
        ..crate::Suggested::default()
    };

    let answer = call_configure(&mut fixture, &parent, vec![(&child, suggested)]);

    assert_eq!(
        answer,
        Err("backend \"copilot\" is not allowed in this project; allowed: claude".to_owned())
    );
    assert!(fixture.app.loaded(&parent).entries().is_empty());
    assert!(fixture.app.no_proposals());
}

#[test]
fn configure_children_checks_a_model_against_the_childs_pending_backend() {
    let store = MemoryStore::new();
    store.set_default_settings(proposal_settings(None, Some(&["copilot-private/gpt-5"])));
    let (backends, default) = (
        crate::app::test_support::work_and_private(),
        crate::app::test_support::backend_id("claude-work"),
    );
    let mut fixture = crate::app::test_support::fixture_on(store, backends, default);
    let dir = project_dir(&["api", "web"]);
    let project = fixture.open(dir.path());
    let parent = attached_session(&mut fixture, &project, Scope::Project);
    let child = attached_child(&mut fixture, &project, &parent, "api", "API endpoint");
    let model = || crate::Suggested {
        model: Some("gpt-9".into()),
        ..crate::Suggested::default()
    };

    let on_its_own_backend = call_configure(&mut fixture, &parent, vec![(&child, model())]);
    fixture
        .app
        .change_session(child.clone(), |session| {
            session.pending_settings = Some(crate::ChildSettings {
                backend: crate::app::test_support::backend_id("copilot-private"),
                model: None,
                effort: None,
                review: crate::ReviewMode::None,
            });
        })
        .unwrap();
    let on_its_pending_backend = call_configure(&mut fixture, &parent, vec![(&child, model())]);

    assert_eq!(on_its_own_backend, Ok(PROPOSAL_RECORDED.to_owned()));
    assert_eq!(
        on_its_pending_backend,
        Err(
            "model \"gpt-9\" is not allowed for copilot-private in this project; allowed: gpt-5"
                .to_owned()
        )
    );
}

// Pins for the move of the tool calls: who may call, what a call waits for, and the checks
// of each tool in the order they are made.

/// Lets `session` call `tool` and returns its reply, answered or not.
fn call_raw(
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

fn get_result_of(child: &SessionId) -> OrchestratorTool {
    OrchestratorTool::GetChildResult {
        child: child.clone(),
    }
}

/// A plain session of `project` with a child of its own.
fn plain_with_child(fixture: &mut Fixture, project: &ProjectId) -> (SessionId, SessionId) {
    let plain = standalone(fixture, project);
    let child = attached_child(fixture, project, &plain, "api", "Mine");
    (plain, child)
}

const NOT_ORCHESTRATOR: &str = "this session is not an orchestrator";

#[test]
fn a_refused_call_waits_for_no_transcript() {
    let Family {
        mut fixture,
        project,
        ..
    } = family();
    let (plain, child) = plain_with_child(&mut fixture, &project);
    fixture
        .app
        .change_session(child.clone(), |asking| {
            asking.question = Some(crate::ids::QuestionId::new());
        })
        .unwrap();
    fixture.app.unload(&child);
    let loads = fixture.store.update_loads();

    let result = call_raw(&mut fixture, &plain, get_result_of(&child));
    let list = call_raw(&mut fixture, &plain, OrchestratorTool::ListChildren);

    assert_eq!(result.answers(), [Err(NOT_ORCHESTRATOR.to_owned())]);
    assert_eq!(list.answers(), [Err(NOT_ORCHESTRATOR.to_owned())]);
    assert_eq!(fixture.store.update_loads(), loads);
    assert!(!fixture.app.loading(&child));
    assert!(fixture.app.transcript(&child).is_none());
}

#[test]
fn a_call_is_refused_again_when_its_wait_for_a_transcript_ends() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    fixture.app.unload(&child);
    let waiting = call_raw(&mut fixture, &parent, get_result_of(&child));
    assert!(waiting.answers().is_empty());
    fixture
        .app
        .apply_event(BackendEvent::SessionClosed {
            session: parent.clone(),
            error: SessionFailure::RequestFailed("agent crashed".into()),
        })
        .unwrap();

    settle_store(&mut fixture);

    assert_eq!(waiting.answers(), [Err("unknown session".to_owned())]);
}

#[test]
fn a_call_waiting_for_a_transcript_is_answered_when_its_caller_is_deleted() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    fixture.app.unload(&child);
    let waiting = call_raw(&mut fixture, &parent, get_result_of(&child));
    assert!(waiting.answers().is_empty());
    fixture.app.delete(parent, &[]).unwrap();

    settle_store(&mut fixture);

    assert_eq!(
        waiting.answers(),
        [Err("the session was deleted".to_owned())]
    );
}

#[test]
fn a_call_nobody_waits_for_does_not_load_a_transcript() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    fixture.app.unload(&child);
    let loads = fixture.store.update_loads();
    let reply = RecordingReply::new();
    reply.give_up();

    fixture
        .app
        .call_tool(ToolCall {
            session: parent,
            tool: get_result_of(&child).into(),
            reply: reply.clone(),
        })
        .unwrap();

    assert!(reply.answers().is_empty());
    assert_eq!(fixture.store.update_loads(), loads);
    assert!(!fixture.app.loading(&child));
}

#[test]
fn a_call_nobody_waits_for_any_more_changes_nothing_when_its_transcript_arrives() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    fixture.app.unload(&parent);
    let reply = RecordingReply::new();
    fixture
        .app
        .call_tool(ToolCall {
            session: child.clone(),
            tool: SessionTool::ProposeTitle {
                title: "Auth endpoint".into(),
            }
            .into(),
            reply: reply.clone(),
        })
        .unwrap();
    assert!(reply.answers().is_empty());
    reply.give_up();
    let before = fixture.backend.calls().len();

    settle_store(&mut fixture);

    assert!(reply.answers().is_empty());
    assert_eq!(fixture.backend.calls().len(), before);
    assert!(prompts(&fixture.backend, &parent).is_empty());
    assert_eq!(deferred(&fixture.app, &parent), 0);
    assert!(fixture.app.loaded(&parent).entries().is_empty());
}

#[test]
fn a_stranger_the_caller_cannot_read_is_refused_without_a_load() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();
    let stranger = attached_session(&mut fixture, &project, Scope::Repository(repository("web")));
    let grandchild = attached_child(&mut fixture, &project, &child, "web", "Nested");
    fixture.app.unload(&stranger);
    fixture.app.unload(&grandchild);
    let loads = fixture.store.update_loads();

    let to_stranger = call_raw(&mut fixture, &parent, get_result_of(&stranger));
    let to_grandchild = call_raw(&mut fixture, &parent, get_result_of(&grandchild));

    assert_eq!(
        to_stranger.answers(),
        [Err(format!("{stranger} is not a child of this session"))]
    );
    assert_eq!(
        to_grandchild.answers(),
        [Err(format!("{grandchild} is not a child of this session"))]
    );
    assert_eq!(fixture.store.update_loads(), loads);
}

#[test]
fn list_children_waits_only_for_the_first_unloaded_child_with_a_question() {
    let Family {
        mut fixture,
        project,
        parent,
        child: asking,
        ..
    } = family();
    let quiet = attached_child(&mut fixture, &project, &parent, "web", "Quiet");
    let also_asking = attached_child(&mut fixture, &project, &parent, "web", "Also asking");
    let other = standalone(&mut fixture, &project);
    let others_child = attached_child(&mut fixture, &project, &other, "api", "Not mine");
    fixture
        .app
        .change_session(others_child.clone(), |asking| {
            asking.question = Some(crate::ids::QuestionId::new());
        })
        .unwrap();
    ended_with_question(&mut fixture, &asking);
    ended_with_question(&mut fixture, &also_asking);
    // Neither a quiet child nor another session's child with a question is waited for.
    fixture.app.unload(&quiet);
    fixture.app.unload(&others_child);
    let loads = fixture.store.update_loads();

    let at_once = call_raw(&mut fixture, &parent, OrchestratorTool::ListChildren);

    assert_eq!(at_once.answers().len(), 1, "{:?}", at_once.answers());
    assert_eq!(fixture.store.update_loads(), loads);
    assert!(!fixture.app.loading(&quiet));
    assert!(!fixture.app.loading(&others_child));

    // The first with a question that is not loaded is, though an earlier one is.
    fixture.app.unload(&also_asking);
    let waiting = call_raw(&mut fixture, &parent, OrchestratorTool::ListChildren);

    assert!(waiting.answers().is_empty());
    assert_eq!(fixture.store.update_loads(), loads + 1);
    settle_store(&mut fixture);
    assert_eq!(
        waiting.answers(),
        [Ok(format!(
            "children:\n- API endpoint · api · session {asking} · waiting for you · asks: Merge or PR?\n- Quiet · web · session {quiet} · idle\n- Also asking · web · session {also_asking} · waiting for you · asks: Merge or PR?"
        ))]
    );
}

#[test]
fn list_children_waits_for_the_first_of_several_unloaded_children_with_a_question() {
    let Family {
        mut fixture,
        project,
        parent,
        child: first,
        ..
    } = family();
    let second = attached_child(&mut fixture, &project, &parent, "web", "Web page");
    ended_with_question(&mut fixture, &first);
    ended_with_question(&mut fixture, &second);
    fixture.app.unload(&first);
    fixture.app.unload(&second);
    let loads = fixture.store.update_loads();

    let waiting = call_raw(&mut fixture, &parent, OrchestratorTool::ListChildren);

    assert!(waiting.answers().is_empty());
    assert_eq!(fixture.store.update_loads(), loads + 1);
    assert!(fixture.app.loading(&first));
    assert!(!fixture.app.loading(&second));
    settle_store(&mut fixture);
    assert_eq!(waiting.answers().len(), 1);
}

#[test]
fn get_child_result_of_a_child_with_a_question_names_its_options() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    ended_with_question(&mut fixture, &child);
    fixture.app.unload(&child);
    let loads = fixture.store.update_loads();

    let waiting = call_raw(&mut fixture, &parent, get_result_of(&child));

    assert!(waiting.answers().is_empty());
    assert_eq!(fixture.store.update_loads(), loads + 1);
    settle_store(&mut fixture);
    assert_eq!(
        waiting.answers(),
        [Ok(format!(
            "child {child} · waiting for you\nasks: Merge or PR?\noptions: Merge · PR\n\nTests pass."
        ))]
    );
}

#[test]
fn a_child_proposing_a_title_waits_for_its_parents_transcript_only_when_the_parent_exists() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();
    let missing = SessionId::new();
    let orphan = attached_child(&mut fixture, &project, &missing, "api", "Orphan");
    fixture.app.unload(&parent);
    let loads = fixture.store.update_loads();

    let result = fixture.app.call_tool(ToolCall {
        session: orphan,
        tool: SessionTool::ProposeTitle {
            title: "Better".into(),
        }
        .into(),
        reply: RecordingReply::new(),
    });
    let reply = RecordingReply::new();
    let waiting = fixture.app.call_tool(ToolCall {
        session: child,
        tool: SessionTool::ProposeTitle {
            title: "Better".into(),
        }
        .into(),
        reply: reply.clone(),
    });

    assert!(matches!(result, Err(AppError::UnknownSession(id)) if id == missing));
    assert!(waiting.is_ok());
    assert!(reply.answers().is_empty());
    assert_eq!(fixture.store.update_loads(), loads + 1);
    settle_store(&mut fixture);
    assert_eq!(reply.answers(), [Ok("sent to the orchestrator".to_owned())]);
}

#[test]
fn a_failed_call_of_a_child_without_a_parent_is_answered_before_it_fails() {
    let Family {
        mut fixture,
        project,
        ..
    } = family();
    let missing = SessionId::new();
    let orphan = attached_child(&mut fixture, &project, &missing, "api", "Orphan");
    let reply = RecordingReply::new();

    let result = fixture.app.call_tool(ToolCall {
        session: orphan,
        tool: SessionTool::ProposeTitle {
            title: "Better".into(),
        }
        .into(),
        reply: reply.clone(),
    });

    let error = result.unwrap_err();
    assert!(matches!(&error, AppError::UnknownSession(id) if *id == missing));
    assert_eq!(reply.answers(), [Err(error.to_string())]);
}

#[test]
fn a_child_cannot_rename_another_session_and_is_told_why() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();
    let nested = attached_child(&mut fixture, &project, &child, "web", "Nested");

    let other = call_rename(&mut fixture, &child, Some(&parent), "Mine now");
    let own = call_rename(&mut fixture, &child, Some(&nested), "Mine now");

    let refusal = "a child cannot rename itself; propose a title with propose_title";
    assert_eq!(other, Err(refusal.to_owned()));
    assert_eq!(own, Err(refusal.to_owned()));
    assert_eq!(title_of(&fixture.app, &nested).0, "Nested");
}

#[test]
fn only_an_orchestrator_reports_a_run_or_names_another_session() {
    let Family {
        mut fixture,
        project,
        ..
    } = family();
    let plain = standalone(&mut fixture, &project);
    let start_run = || bmad_v6_12::Event::StartRun {
        topic: "Invoices".into(),
        path: bmad_v6_12::RunPath::Epic,
    };

    let run = call_report(&mut fixture, &plain, start_run());
    let itself = call_rename(&mut fixture, &plain, Some(&plain), "Mine");
    let unnamed = call_rename(&mut fixture, &plain, None, "Mine");

    assert_eq!(run, Err(NOT_ORCHESTRATOR.to_owned()));
    assert_eq!(itself, Err(NOT_ORCHESTRATOR.to_owned()));
    assert!(unnamed.is_ok(), "{unnamed:?}");
    assert!(fixture.app.loaded(&plain).entries().is_empty());
}

#[test]
fn a_deleted_session_is_told_so_whatever_its_role_may_call() {
    let Family {
        mut fixture,
        project,
        ..
    } = family();
    let plain = standalone(&mut fixture, &project);
    fixture.app.delete(plain.clone(), &[]).unwrap();

    let refused_to_its_role = call_tool(&mut fixture, &plain, OrchestratorTool::ListChildren);
    let allowed_to_its_role = call_rename(&mut fixture, &plain, None, "Mine");

    assert_eq!(
        refused_to_its_role,
        Err("the session was deleted".to_owned())
    );
    assert_eq!(
        allowed_to_its_role,
        Err("the session was deleted".to_owned())
    );
}

#[test]
fn a_blank_drawing_is_refused_before_an_oversized_one() {
    let Family {
        mut fixture,
        parent,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, parent.clone());

    let blank_and_huge = show(
        &mut fixture,
        &parent,
        drawing(DrawingKind::Svg, &" ".repeat(MAX_DRAWING_BYTES + 1)),
    );

    assert_eq!(blank_and_huge, Err("the drawing is empty".to_owned()));
    assert_eq!(fixture.app.take_drawing(), None);
}

#[test]
fn a_refused_or_kept_drawing_leaves_the_queued_one() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, parent.clone());
    show(&mut fixture, &parent, drawing(DrawingKind::Svg, "<svg/>")).unwrap();

    let blank = show(&mut fixture, &parent, drawing(DrawingKind::Html, " "));
    let huge = show(
        &mut fixture,
        &parent,
        drawing(DrawingKind::Html, &"a".repeat(MAX_DRAWING_BYTES + 1)),
    );
    let kept = show(&mut fixture, &child, drawing(DrawingKind::Html, "<p/>"));

    assert!(blank.is_err() && huge.is_err() && kept.is_ok());
    assert_eq!(
        fixture.app.take_drawing(),
        Some(drawing(DrawingKind::Svg, "<svg/>"))
    );
}

/// An open two-repository project whose settings allow only the backend `claude`.
fn restricted_family() -> Family {
    let store = MemoryStore::new();
    store.set_default_settings(proposal_settings(Some(&["claude"]), None));
    family_on(store)
}

fn suggesting_backend(name: &str) -> crate::Suggested {
    crate::Suggested {
        backend: Some(name.into()),
        ..crate::Suggested::default()
    }
}

#[test]
fn propose_children_checks_the_children_before_the_projects_rules() {
    let Family {
        mut fixture,
        parent,
        ..
    } = restricted_family();
    let mut disallowed = proposed("api", "Add the endpoint", "API endpoint");
    disallowed.suggested = suggesting_backend("copilot");
    let mut another = proposed("web", "Add the page", "Web page");
    another.suggested = suggesting_backend("gemini");
    let mut elsewhere = proposed("db", "Add the table", "Table");
    elsewhere.suggested = suggesting_backend("gemini");

    let blank = call_propose(
        &mut fixture,
        &parent,
        vec![disallowed.clone(), proposed("web", " ", "Web page")],
    );
    let unknown = call_propose(&mut fixture, &parent, vec![disallowed.clone(), elsewhere]);
    let first = call_propose(&mut fixture, &parent, vec![disallowed, another]);

    assert_eq!(blank, Err("child 2 has an empty prompt".to_owned()));
    assert_eq!(
        unknown,
        Err("unknown repository \"db\"; the repositories are: api, web".to_owned())
    );
    assert_eq!(
        first,
        Err("backend \"copilot\" is not allowed in this project; allowed: claude".to_owned())
    );
    assert!(fixture.app.loaded(&parent).entries().is_empty());
    assert!(fixture.app.no_proposals());
}

#[test]
fn configure_children_checks_every_session_before_any_suggestion() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = restricted_family();
    let web = attached_child(&mut fixture, &project, &parent, "web", "Web page");
    let stranger = attached_session(&mut fixture, &project, Scope::Repository(repository("web")));
    let disallowed = || suggesting_backend("copilot");

    let not_a_child = call_configure(
        &mut fixture,
        &parent,
        vec![(&child, disallowed()), (&stranger, effort("high"))],
    );
    let twice = call_configure(
        &mut fixture,
        &parent,
        vec![
            (&child, disallowed()),
            (&web, effort("high")),
            (&child, effort("low")),
        ],
    );
    let first = call_configure(
        &mut fixture,
        &parent,
        vec![(&web, suggesting_backend("gemini")), (&child, disallowed())],
    );

    assert_eq!(
        not_a_child,
        Err(format!("{stranger} is not a child of this session"))
    );
    assert_eq!(twice, Err(format!("{child} is named twice")));
    assert_eq!(
        first,
        Err("backend \"gemini\" is not allowed in this project; allowed: claude".to_owned())
    );
    assert!(fixture.app.loaded(&parent).entries().is_empty());
    assert!(fixture.app.no_proposals());
}

#[test]
fn configure_children_refuses_the_first_session_in_the_list_that_fails_a_check() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();
    let archived = attached_child(&mut fixture, &project, &parent, "web", "Web page");
    let stranger = attached_session(&mut fixture, &project, Scope::Repository(repository("web")));
    for session in [&archived, &stranger] {
        fixture
            .app
            .change_session(session.clone(), |gone| {
                gone.archived = Some(crate::Archived { at: 1 });
            })
            .unwrap();
    }

    let archived_first = call_configure(
        &mut fixture,
        &parent,
        vec![
            (&child, effort("high")),
            (&archived, effort("high")),
            (&stranger, effort("high")),
        ],
    );
    let stranger_first = call_configure(
        &mut fixture,
        &parent,
        vec![(&stranger, effort("high")), (&archived, effort("high"))],
    );
    let archived_twice = call_configure(
        &mut fixture,
        &parent,
        vec![(&archived, effort("high")), (&archived, effort("low"))],
    );

    assert_eq!(archived_first, Err(format!("child {archived} is archived")));
    assert_eq!(
        stranger_first,
        Err(format!("{stranger} is not a child of this session"))
    );
    assert_eq!(archived_twice, Err(format!("child {archived} is archived")));
    assert!(fixture.app.no_proposals());
}

#[test]
fn configure_children_names_the_first_suggestion_the_rules_refuse() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = restricted_family();
    let web = attached_child(&mut fixture, &project, &parent, "web", "Web page");

    let answer = call_configure(
        &mut fixture,
        &parent,
        vec![
            (&web, suggesting_backend("gemini")),
            (&child, suggesting_backend("copilot")),
        ],
    );

    assert_eq!(
        answer,
        Err("backend \"gemini\" is not allowed in this project; allowed: claude".to_owned())
    );
}

#[test]
fn configure_children_checks_a_model_against_the_backend_it_suggests() {
    let store = MemoryStore::new();
    store.set_default_settings(proposal_settings(None, Some(&["copilot-private/gpt-5"])));
    let (backends, default) = (
        crate::app::test_support::work_and_private(),
        crate::app::test_support::backend_id("claude-work"),
    );
    let mut fixture = crate::app::test_support::fixture_on(store, backends, default);
    let dir = project_dir(&["api", "web"]);
    let project = fixture.open(dir.path());
    let parent = attached_session(&mut fixture, &project, Scope::Project);
    let child = attached_child(&mut fixture, &project, &parent, "api", "API endpoint");
    let on = |backend: Option<&str>, model: &str| crate::Suggested {
        backend: backend.map(Into::into),
        model: Some(model.into()),
        ..crate::Suggested::default()
    };

    let own = call_configure(&mut fixture, &parent, vec![(&child, on(None, "gpt-9"))]);
    let named = call_configure(
        &mut fixture,
        &parent,
        vec![(&child, on(Some("copilot-private"), "gpt-9"))],
    );
    let allowed = call_configure(
        &mut fixture,
        &parent,
        vec![(&child, on(Some("copilot-private"), "gpt-5"))],
    );

    assert_eq!(own, Ok(PROPOSAL_RECORDED.to_owned()));
    assert_eq!(
        named,
        Err(
            "model \"gpt-9\" is not allowed for copilot-private in this project; allowed: gpt-5"
                .to_owned()
        )
    );
    assert_eq!(allowed, Ok(PROPOSAL_RECORDED.to_owned()));
}

#[test]
fn configure_children_records_nothing_when_a_later_session_is_refused() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();
    let stranger = attached_session(&mut fixture, &project, Scope::Repository(repository("web")));
    select(&mut fixture.app, &fixture.store, parent.clone());

    let refused = call_configure(
        &mut fixture,
        &parent,
        vec![(&child, effort("high")), (&stranger, effort("high"))],
    );

    assert_eq!(
        refused,
        Err(format!("{stranger} is not a child of this session"))
    );
    assert!(fixture.app.loaded(&parent).entries().is_empty());
    assert!(fixture.app.no_proposals());
}

#[test]
fn configure_children_refuses_an_empty_list() {
    let Family {
        mut fixture,
        parent,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, parent.clone());
    fixture.app.submit_prompt("Tune them").unwrap();
    let entries = fixture.app.loaded(&parent).entries().len();

    let answer = call_configure(&mut fixture, &parent, Vec::new());

    assert_eq!(
        answer,
        Err("configure_children needs at least one child".to_owned())
    );
    assert_eq!(fixture.app.loaded(&parent).entries().len(), entries);
    assert!(fixture.app.no_proposals());
    send(
        &mut fixture,
        &parent,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    assert_eq!(status(&fixture.app, &parent), Status::Idle);
}

/// Lets `child` end its turn with a gate at its checkpoint and "Merge or PR?" both open.
fn ended_with_gate_and_question(fixture: &mut Fixture, child: &SessionId) {
    orchestrate(fixture, child);
    at_task_four(fixture, child);
    reach_checkpoint(fixture, child);
    ask_merge_or_pr(fixture, child);
    end_with(fixture, child, "Task 4 is done.");
}

/// Makes the wait its orchestrator was last told about another than the one `child` has now.
fn make_wait_stale(fixture: &mut Fixture, child: &SessionId) {
    fixture
        .app
        .change_session(child.clone(), |waiting| {
            waiting.wait_reported = Some(crate::session::WaitMark::Gate { since: u64::MAX });
        })
        .unwrap();
}

fn archive(fixture: &mut Fixture, child: &SessionId) {
    fixture
        .app
        .change_session(child.clone(), |archived| {
            archived.archived = Some(crate::Archived { at: 1 });
        })
        .unwrap();
}

#[test]
fn a_blank_approval_is_still_refused_for_a_session_that_is_not_a_child() {
    let Family {
        mut fixture,
        project,
        parent,
        ..
    } = family();
    let stranger = attached_session(&mut fixture, &project, Scope::Repository(repository("web")));
    let unknown = SessionId::new();

    let to_unknown = call_decide(
        &mut fixture,
        &parent,
        &unknown,
        "",
        Some(crate::GateDecision::Approve),
    );
    let to_stranger = call_decide(
        &mut fixture,
        &parent,
        &stranger,
        " ",
        Some(crate::GateDecision::Approve),
    );

    assert_eq!(to_unknown, Err(format!("unknown child {unknown}")));
    assert_eq!(
        to_stranger,
        Err(format!("{stranger} is not a child of this session"))
    );
    assert!(prompts(&fixture.backend, &stranger).is_empty());
    assert!(fixture.app.loaded(&parent).entries().is_empty());
}

#[test]
fn a_stale_wait_names_the_question_before_the_gate_and_before_the_decision() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    ended_with_gate_and_question(&mut fixture, &child);
    make_wait_stale(&mut fixture, &child);

    for decision in [
        None,
        Some(crate::GateDecision::Approve),
        Some(crate::GateDecision::Changes),
    ] {
        let answer = call_decide(&mut fixture, &parent, &child, "PR", decision);

        assert_refused(
            &fixture,
            &parent,
            &child,
            &answer,
            &format!(
                "child {child} now asks another question; it reaches you as a child waits prompt"
            ),
        );
    }
    assert!(fixture.app.question_open(&child));
    assert!(fixture.app.gate_open(&child).is_some());
}

#[test]
fn a_stale_wait_is_refused_before_a_gate_without_decision_is() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    ended_at_checkpoint(&mut fixture, &child);
    make_wait_stale(&mut fixture, &child);

    let answer = call_decide(&mut fixture, &parent, &child, "Go on", None);

    assert_refused(
        &fixture,
        &parent,
        &child,
        &answer,
        &format!(
            "child {child} now waits at its checkpoint; that wait reaches you as a child waits prompt"
        ),
    );
}

#[test]
fn a_stale_wait_of_a_child_with_neither_gate_nor_question_changes_nothing_for_the_call() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    finish(&mut fixture, &child, "added");
    make_wait_stale(&mut fixture, &child);

    let decided = call_decide(
        &mut fixture,
        &parent,
        &child,
        "Go on",
        Some(crate::GateDecision::Approve),
    );
    let changes = call_decide(
        &mut fixture,
        &parent,
        &child,
        "Go on",
        Some(crate::GateDecision::Changes),
    );
    assert_refused(
        &fixture,
        &parent,
        &child,
        &decided,
        &format!("child {child} has no open gate"),
    );
    assert_refused(
        &fixture,
        &parent,
        &child,
        &changes,
        &format!("child {child} has no open gate"),
    );

    let plain = call_send_to_child(&mut fixture, &parent, &child, "Also add tests");

    assert_eq!(plain, Ok(format!("prompt sent to child {child}")));
    assert_eq!(last_prompt(&fixture.backend, &child), "Also add tests");
}

#[test]
fn a_decision_for_a_question_is_refused_when_the_child_has_no_gate() {
    for decision in [crate::GateDecision::Approve, crate::GateDecision::Changes] {
        let Family {
            mut fixture,
            parent,
            child,
            ..
        } = family();
        ended_with_question(&mut fixture, &child);

        let answer = call_decide(&mut fixture, &parent, &child, "PR", Some(decision));

        assert_refused(
            &fixture,
            &parent,
            &child,
            &answer,
            &format!("child {child} asks a question; answer it with a prompt and no decision"),
        );
        assert!(fixture.app.question_open(&child));
    }
}

#[test]
fn a_child_in_its_turn_is_refused_before_anything_else_about_its_wait() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    ask_merge_or_pr(&mut fixture, &child);
    make_wait_stale(&mut fixture, &child);
    let refusal = format!("child {child} is still in its turn");

    for decision in [
        None,
        Some(crate::GateDecision::Approve),
        Some(crate::GateDecision::Changes),
    ] {
        let answer = call_decide(&mut fixture, &parent, &child, "PR", decision);

        assert_refused(&fixture, &parent, &child, &answer, &refusal);
    }
    assert!(fixture.app.question_open(&child));
}

#[test]
fn an_archived_child_is_refused_only_after_the_checks_of_its_wait() {
    let approve = Some(crate::GateDecision::Approve);
    let archived_text =
        |child: &SessionId| format!("session {child} is archived; restore it first");

    // A gate without a decision is named before the archive is.
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    ended_at_checkpoint(&mut fixture, &child);
    archive(&mut fixture, &child);
    let answer = call_decide(&mut fixture, &parent, &child, "Go on", None);
    assert_refused(
        &fixture,
        &parent,
        &child,
        &answer,
        &format!(r#"child {child} waits at its checkpoint; send decision "approve" or "changes""#),
    );

    // A decision without a gate is.
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    finish(&mut fixture, &child, "added");
    archive(&mut fixture, &child);
    let answer = call_decide(&mut fixture, &parent, &child, "Go on", approve);
    assert_refused(
        &fixture,
        &parent,
        &child,
        &answer,
        &format!("child {child} has no open gate"),
    );

    // A decision for a question is.
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    ended_with_question(&mut fixture, &child);
    archive(&mut fixture, &child);
    let answer = call_decide(&mut fixture, &parent, &child, "PR", approve);
    assert_refused(
        &fixture,
        &parent,
        &child,
        &answer,
        &format!("child {child} asks a question; answer it with a prompt and no decision"),
    );

    // An answer to the question is refused for the archive, and the question stays open.
    let answer = call_decide(&mut fixture, &parent, &child, "PR", None);
    assert_refused(&fixture, &parent, &child, &answer, &archived_text(&child));
    assert!(fixture.app.question_open(&child));
}

#[test]
fn a_prompt_to_an_archived_child_with_nothing_to_decide_is_queued() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    archive(&mut fixture, &child);

    let answer = call_send_to_child(&mut fixture, &parent, &child, "Also add tests");

    assert_eq!(
        answer,
        Ok(format!(
            "prompt queued for child {child}; it goes out when the child is free"
        ))
    );
    assert!(prompts(&fixture.backend, &child).is_empty());
    assert_eq!(deferred(&fixture.app, &child), 1);
    assert!(matches!(
        fixture.app.loaded(&parent).entries(),
        [Entry::ChildPrompted { .. }]
    ));
}

#[test]
fn a_child_whose_backend_is_gone_takes_no_decision() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    ended_at_checkpoint(&mut fixture, &child);
    fixture
        .app
        .apply_event(BackendEvent::SessionClosed {
            session: child.clone(),
            error: SessionFailure::RequestFailed("agent crashed".into()),
        })
        .unwrap();
    fixture
        .app
        .change_session(child.clone(), |orphaned| {
            orphaned.backend = crate::app::test_support::backend_id("gone");
        })
        .unwrap();

    let answer = call_decide(
        &mut fixture,
        &parent,
        &child,
        "",
        Some(crate::GateDecision::Approve),
    );

    assert_refused(
        &fixture,
        &parent,
        &child,
        &answer,
        "backend gone is no longer configured; pick another backend for this session",
    );
    assert!(fixture.app.gate_open(&child).is_some());
}

/// The commands the store queue got from `send_to_child` with `prompt` and `decision`, for a
/// child that `reach` leaves waiting.
fn commands_of_send_to_child(
    reach: fn(&mut Fixture, &SessionId),
    prompt: &str,
    decision: Option<crate::GateDecision>,
) -> Vec<String> {
    let (
        Family {
            mut fixture,
            parent,
            child,
            ..
        },
        log,
    ) = crate::app::test_support::logging_family();
    reach(&mut fixture, &child);
    log.take();
    call_decide(&mut fixture, &parent, &child, prompt, decision).unwrap();
    log.take()
}

#[test]
fn send_to_child_appends_what_it_records_in_the_order_it_acts() {
    let plain = commands_of_send_to_child(|_, _| {}, "Also add tests", None);
    let approved = commands_of_send_to_child(
        ended_at_checkpoint,
        "Run it",
        Some(crate::GateDecision::Approve),
    );
    let changed = commands_of_send_to_child(
        ended_at_checkpoint,
        "fix x",
        Some(crate::GateDecision::Changes),
    );
    let answered = commands_of_send_to_child(ended_with_question, "PR", None);
    let both = commands_of_send_to_child(ended_with_gate_and_question, "PR", None);

    assert_eq!(
        plain,
        [
            "append OrchestratorPrompt",
            "save sessions",
            "save sessions",
            "save sessions",
            "append ChildPrompted",
            "save sessions"
        ]
    );
    assert_eq!(
        approved,
        [
            "append Workflow",
            "save sessions",
            "append OrchestratorPrompt",
            "save sessions",
            "append ChildPrompted"
        ]
    );
    assert_eq!(approved, changed);
    assert_eq!(
        answered,
        [
            "append OrchestratorPrompt",
            "save sessions",
            "append QuestionClosed",
            "save sessions",
            "append ChildPrompted"
        ]
    );
    assert_eq!(
        both,
        [
            "append Workflow",
            "save sessions",
            "append OrchestratorPrompt",
            "save sessions",
            "append QuestionClosed",
            "save sessions",
            "append ChildPrompted"
        ]
    );
}

#[test]
fn a_decision_the_backend_cannot_take_closes_nothing_and_records_no_prompt() {
    let (
        Family {
            mut fixture,
            parent,
            child,
            ..
        },
        log,
    ) = crate::app::test_support::logging_family();
    ended_with_gate_and_question(&mut fixture, &child);
    log.take();
    fixture.backend.fail_next_call();
    let reply = RecordingReply::new();

    let result = fixture.app.call_tool(ToolCall {
        session: parent.clone(),
        tool: OrchestratorTool::SendToChild {
            child: child.clone(),
            prompt: "PR".into(),
            decision: None,
        }
        .into(),
        reply: reply.clone(),
    });

    let error = result.unwrap_err();
    assert!(matches!(error, AppError::Backend(_)), "{error:?}");
    assert_eq!(reply.answers(), [Err(error.to_string())]);
    assert!(fixture.app.question_open(&child));
    assert!(fixture.app.gate_open(&child).is_some());
    assert!(
        !fixture
            .app
            .loaded(&parent)
            .entries()
            .iter()
            .any(|entry| matches!(entry, Entry::ChildPrompted { .. }))
    );
    assert!(log.take().is_empty());
}

#[test]
fn cancel_child_names_the_status_of_a_child_that_is_not_running() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    let before = fixture.backend.calls().len();

    for (status, word) in [
        (Status::Idle, "idle"),
        (Status::Failed, "failed"),
        (Status::Interrupted, "interrupted"),
        (Status::WaitingForYou, "waiting for you"),
    ] {
        fixture
            .app
            .change_session(child.clone(), |changed| changed.status = status)
            .unwrap();

        assert_eq!(
            call_cancel_child(&mut fixture, &parent, &child),
            Ok(format!("child {child} is not running ({word})"))
        );
    }
    assert!(calls_since(&fixture.backend, before).is_empty());
}

#[test]
fn get_child_result_of_a_child_with_a_prompt_that_has_not_gone_out_says_it_works() {
    let Family {
        mut fixture,
        project,
        parent,
        ..
    } = family();
    let (child, _) = unattached_child(&mut fixture, &project, &parent);
    orchestrate(&mut fixture, &child);
    answer_files(&mut fixture);
    fixture
        .app
        .sessions
        .update(&child, |idle| idle.status = Status::Idle)
        .unwrap();

    let answer = call_get_child_result(&mut fixture, &parent, &child);

    assert_eq!(
        answer,
        Ok(format!(
            "child {child} is still working (idle); its result follows as a child result"
        ))
    );
}

#[test]
fn get_child_result_of_a_working_child_says_so_though_it_already_answered() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    send(
        &mut fixture,
        &child,
        AgentUpdate::AgentText("Half way".into()),
    );
    let (queued, _) = unattached_child(&mut fixture, &project, &parent);
    orchestrate(&mut fixture, &queued);
    answer_files(&mut fixture);
    fixture
        .app
        .apply_update(&queued, &TranscriptRecord::AgentText("Earlier".into()))
        .unwrap();
    fixture
        .app
        .sessions
        .update(&queued, |idle| idle.status = Status::Idle)
        .unwrap();
    assert_eq!(fixture.app.final_message_of(&queued), "Earlier");

    assert_eq!(
        call_get_child_result(&mut fixture, &parent, &child),
        Ok(format!(
            "child {child} is still working (running); its result follows as a child result"
        ))
    );
    assert_eq!(
        call_get_child_result(&mut fixture, &parent, &queued),
        Ok(format!(
            "child {queued} is still working (idle); its result follows as a child result"
        ))
    );
}

#[test]
fn get_child_result_names_the_status_of_a_child_without_a_result() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();

    for (status, word) in [
        (Status::Interrupted, "interrupted"),
        (Status::Idle, "idle"),
        (Status::WaitingForYou, "waiting for you"),
    ] {
        fixture
            .app
            .change_session(child.clone(), |changed| changed.status = status)
            .unwrap();

        assert_eq!(
            call_get_child_result(&mut fixture, &parent, &child),
            Ok(format!("child {child} has no result yet ({word})"))
        );
    }
}

#[test]
fn get_child_result_of_a_failed_child_with_a_final_message_returns_it() {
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
        AgentUpdate::AgentText("Half way".into()),
    );
    send(&mut fixture, &child, AgentUpdate::Failed("boom".into()));

    let answer = call_get_child_result(&mut fixture, &parent, &child);

    assert_eq!(answer, Ok(format!("child {child} · failed\n\nHalf way")));
}

#[test]
fn list_children_leaves_out_a_child_that_works_in_no_repository() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();
    let later = attached_child(&mut fixture, &project, &parent, "web", "Alpha");
    fixture
        .app
        .change_session(child.clone(), |projectwide| {
            projectwide.scope = Scope::Project;
        })
        .unwrap();

    let answer = call_list_children(&mut fixture, &parent);

    assert_eq!(
        answer,
        Ok(format!("children:\n- Alpha · web · session {later} · idle"))
    );
    fixture
        .app
        .change_session(later, |projectwide| projectwide.scope = Scope::Project)
        .unwrap();
    assert_eq!(
        call_list_children(&mut fixture, &parent),
        Ok("no children yet".to_owned())
    );
}

#[test]
fn list_children_lists_in_the_order_of_the_session_list() {
    let Family {
        mut fixture,
        project,
        parent,
        child,
        ..
    } = family();
    let zed = attached_child(&mut fixture, &project, &parent, "web", "Zed");
    let alpha = attached_child(&mut fixture, &project, &parent, "web", "Alpha");

    let answer = call_list_children(&mut fixture, &parent);

    assert_eq!(
        answer,
        Ok(format!(
            "children:\n- API endpoint · api · session {child} · idle\n- Zed · web · session {zed} · idle\n- Alpha · web · session {alpha} · idle"
        ))
    );
}

#[test]
fn list_children_puts_the_state_before_the_mark_of_the_title_and_that_of_the_review() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    ended_at_checkpoint(&mut fixture, &child);
    fixture
        .app
        .change_session(child.clone(), |reviewed| {
            reviewed.title_source = TitleSource::Given;
            let mut state = crate::review::ReviewState::started("base".to_owned());
            state.open = Some(crate::review::OpenReview {
                id: crate::ids::ReviewId::new(),
                from: "base".into(),
                to: "h1".into(),
                summary: "Adds the endpoint".into(),
                requested_at: 1,
                rewritten: false,
            });
            reviewed.review_state = Some(state);
        })
        .unwrap();

    let answer = call_list_children(&mut fixture, &parent);

    assert_eq!(
        answer,
        Ok(format!(
            "children:\n- API endpoint · api · session {child} · waiting for you · {CHECKPOINT} · waits at its checkpoint · set by you · waits for user review"
        ))
    );
}

#[test]
fn a_cancel_the_backend_refuses_is_answered_before_it_fails() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    orchestrate(&mut fixture, &child);
    fixture.backend.fail_next_call();
    let reply = RecordingReply::new();

    let result = fixture.app.call_tool(ToolCall {
        session: parent,
        tool: OrchestratorTool::CancelChild {
            child: child.clone(),
        }
        .into(),
        reply: reply.clone(),
    });

    let error = result.unwrap_err();
    assert!(matches!(error, AppError::Backend(_)), "{error:?}");
    assert_eq!(reply.answers(), [Err(error.to_string())]);
}

#[test]
fn the_prompt_is_sent_and_recorded_as_it_was_given() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    let padded = "  Also add tests \n";

    let answer = call_send_to_child(&mut fixture, &parent, &child, padded);

    assert_eq!(answer, Ok(format!("prompt sent to child {child}")));
    assert_eq!(prompts(&fixture.backend, &child), [padded]);
    assert_eq!(
        fixture.app.loaded(&parent).entries(),
        [Entry::ChildPrompted {
            child: child.clone(),
            prompt: padded.into(),
            decision: None,
        }]
    );
}

#[test]
fn an_approval_appends_the_prompt_as_it_was_given() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    ended_at_checkpoint(&mut fixture, &child);
    let padded = "  Run the web tests first. \n";

    call_decide(
        &mut fixture,
        &parent,
        &child,
        padded,
        Some(crate::GateDecision::Approve),
    )
    .unwrap();

    assert_eq!(
        last_prompt(&fixture.backend, &child),
        format!("Continue.\n\n{padded}")
    );
    assert_eq!(
        fixture.app.loaded(&parent).entries().last(),
        Some(&Entry::ChildPrompted {
            child: child.clone(),
            prompt: padded.into(),
            decision: Some(crate::GateDecision::Approve),
        })
    );
}
