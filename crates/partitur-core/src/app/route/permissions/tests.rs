#![allow(clippy::disallowed_methods)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use crate::machine_path::MachinePath;
use crate::rejection::{PermissionAnswer, Rejection};
use crate::testing::at;
use std::fs;

use crate::app::generated::Generated;
use crate::app::test_support::{
    Family, Fixture, answer_files, family, orchestrate, prompts, read_request, select, send, status,
};
use crate::backend::{AgentUpdate, PermissionKind, PermissionOption, StopReason, ToolKind};
use crate::files::{FilesError, FilesEvent, FilesQuery};
use crate::ids::{PermissionId, PermissionOptionId, SessionId};
use crate::orchestrator::denial_notice;
use crate::session::{Status, Workspace};
use crate::testing::Call;
use crate::transcript::Entry;

/// A request of `kind` about the files `locations`.
fn request_at(kind: ToolKind, locations: &[MachinePath]) -> AgentUpdate {
    let AgentUpdate::PermissionRequested {
        id,
        tool_call_id,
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
        title: "Change it".into(),
        kind,
        options,
        name,
        locations: locations
            .iter()
            .map(|location| location.as_path().to_path_buf())
            .collect(),
        partitur_tool: false,
        command: None,
    }
}

/// An orchestrator mid-turn whose child works in the worktree `api-wt` of the project
/// folder, which holds `api-wt/src/main.rs`.
fn mid_turn() -> (Family, MachinePath) {
    let mut family = family();
    let worktree = family.dir.path().join("api-wt");
    fs::create_dir_all(worktree.join("src")).unwrap();
    fs::write(worktree.join("src/main.rs"), "x").unwrap();
    let child = family.child.clone();
    family
        .fixture
        .app
        .change_session(child, |session| {
            session.workspace = Workspace::Worktree {
                branch: "feat/x".into(),
                base: "main".into(),
                fetched: false,
                path: at(worktree.clone()),
            };
        })
        .unwrap();
    let fixture = &mut family.fixture;
    select(&mut fixture.app, &fixture.store, family.parent.clone());
    fixture.app.submit_prompt("Plan it").unwrap();
    answer_files(fixture);
    (family, at(worktree))
}

fn cwd(fixture: &Fixture, session: &SessionId) -> MachinePath {
    fixture.app.session(session).unwrap().cwd.clone()
}

fn responses(fixture: &Fixture) -> Vec<Call> {
    fixture
        .backend
        .calls()
        .into_iter()
        .filter(|call| matches!(call, Call::RespondPermission { .. }))
        .collect()
}

fn allowed(session: &SessionId) -> Call {
    Call::RespondPermission {
        session: session.clone(),
        permission: PermissionId(1),
        answer: PermissionAnswer::Chosen(PermissionOptionId::new("allow")),
    }
}

fn cancelled(session: &SessionId) -> Call {
    Call::RespondPermission {
        session: session.clone(),
        permission: PermissionId(1),
        answer: PermissionAnswer::Cancelled,
    }
}

/// The denial by a rule of `session`'s first request, which offers nothing to reject with.
fn denied(session: &SessionId) -> Call {
    Call::RespondPermission {
        session: session.clone(),
        permission: PermissionId(1),
        answer: PermissionAnswer::Rejected {
            option: None,
            rejection: Rejection::by_rule(),
        },
    }
}

fn last_entry(fixture: &Fixture, session: &SessionId) -> Option<Entry> {
    fixture
        .app
        .transcript(session)
        .and_then(|transcript| transcript.entries().last().cloned())
}

#[test]
fn orchestrator_edit_outside_is_denied_after_resolution() {
    let (mut family, _) = mid_turn();
    let parent = family.parent.clone();
    let fixture = &mut family.fixture;
    let main = cwd(fixture, &parent).join("api/src/main.rs");

    send(
        fixture,
        &parent,
        request_at(ToolKind::Edit, std::slice::from_ref(&main)),
    );

    // The paths and BMAD's configuration are asked about in one request.
    assert_eq!(fixture.files.waiting(), 1);
    assert!(matches!(
        &fixture.files.queries()[..],
        [.., FilesQuery::Resolve(paths), FilesQuery::Read(config)]
            if paths.contains(&main) && config.as_path().ends_with("_bmad/config.toml")
    ));
    assert!(responses(fixture).is_empty());
    assert_eq!(status(&fixture.app, &parent), Status::Running);

    answer_files(fixture);

    assert_eq!(responses(fixture), [denied(&parent)]);
    assert_eq!(
        last_entry(fixture, &parent),
        Some(Entry::Notice(denial_notice("edit", "Change it")))
    );
}

#[test]
fn a_request_of_a_session_that_is_no_orchestrator_has_its_paths_left_unchecked() {
    let (mut family, worktree) = mid_turn();
    let child = family.child.clone();
    let fixture = &mut family.fixture;
    crate::app::test_support::orchestrate(fixture, &child);
    let asked = fixture.files.queries().len();

    send(
        fixture,
        &child,
        request_at(ToolKind::Read, &[worktree.join("src/main.rs")]),
    );

    assert_eq!(fixture.files.queries().len(), asked);
    assert_eq!(fixture.files.waiting(), 0);
    assert!(fixture.app.standing().waits(&child).permission);
    assert_eq!(status(&fixture.app, &child), Status::WaitingForYou);
    assert!(fixture.app.permissions.resolving_of(&child).is_empty());
}

#[test]
fn permission_waits_for_resolution() {
    let (mut family, worktree) = mid_turn();
    let parent = family.parent.clone();
    let fixture = &mut family.fixture;
    send(
        fixture,
        &parent,
        request_at(ToolKind::Read, &[worktree.join("src/main.rs")]),
    );

    // Nothing grants the request while its paths are being resolved.
    fixture
        .app
        .answer_permission(
            parent.clone(),
            PermissionId(1),
            Some(PermissionOptionId::new("allow")),
        )
        .unwrap();
    fixture.app.set_auto_allow(parent.clone(), true).unwrap();
    assert!(responses(fixture).is_empty());
    assert!(fixture.app.standing().waits(&parent).permission);
    let resolving = |fixture: &Fixture| fixture.app.session_view().unwrap().resolving_permissions;
    assert_eq!(resolving(fixture), [PermissionId(1)]);

    answer_files(fixture);
    assert!(resolving(fixture).is_empty());

    assert_eq!(responses(fixture), [allowed(&parent)]);
    assert_eq!(status(&fixture.app, &parent), Status::Running);
}

#[test]
fn an_edit_in_a_workflow_folder_counts_bmads_configuration_as_it_is_at_the_request() {
    let (mut family, _) = mid_turn();
    let parent = family.parent.clone();
    let fixture = &mut family.fixture;
    let cwd = cwd(fixture, &parent);
    // Written after the orchestrator's files were read for its first prompt.
    fs::create_dir_all(cwd.join("_bmad").as_path()).unwrap();
    fs::write(
        cwd.join("_bmad/config.toml").as_path(),
        "[core]\noutput_folder = \"out\"\n",
    )
    .unwrap();

    send(
        fixture,
        &parent,
        request_at(ToolKind::Edit, &[cwd.join("out/prd.md")]),
    );
    answer_files(fixture);

    assert!(responses(fixture).is_empty());
    assert_eq!(status(&fixture.app, &parent), Status::WaitingForYou);
}

#[test]
fn a_failed_resolution_denies_an_edit_and_asks_for_a_read() {
    let (mut family, worktree) = mid_turn();
    let parent = family.parent.clone();
    let fixture = &mut family.fixture;
    let cwd = cwd(fixture, &parent);
    let unavailable = |fixture: &mut Fixture| {
        for event in fixture.files.answer() {
            let FilesEvent::Answered { request, answers } = event;
            let answers = answers
                .iter()
                .map(|_| Err(FilesError::Unavailable("gone".into())))
                .collect();
            fixture
                .app
                .apply_files_event(FilesEvent::Answered { request, answers })
                .unwrap();
        }
    };

    send(
        fixture,
        &parent,
        request_at(ToolKind::Edit, &[cwd.join("docs/superpowers/x.md")]),
    );
    unavailable(fixture);
    assert_eq!(responses(fixture), [denied(&parent)]);

    let AgentUpdate::PermissionRequested { options, .. } = read_request() else {
        unreachable!("read_request is a permission request")
    };
    send(
        fixture,
        &parent,
        AgentUpdate::PermissionRequested {
            id: PermissionId(2),
            tool_call_id: crate::ids::ToolCallId::new("t-2"),
            title: "Read main.rs".into(),
            kind: ToolKind::Read,
            options,
            name: None,
            locations: vec![worktree.join("src/main.rs").as_path().to_path_buf()],
            partitur_tool: false,
            command: None,
        },
    );
    unavailable(fixture);
    assert_eq!(responses(fixture).len(), 1);
    assert_eq!(status(&fixture.app, &parent), Status::WaitingForYou);
}

#[test]
fn a_request_cancelled_while_resolving_takes_no_decision() {
    let (mut family, worktree) = mid_turn();
    let parent = family.parent.clone();
    let fixture = &mut family.fixture;
    send(
        fixture,
        &parent,
        request_at(ToolKind::Read, &[worktree.join("src/main.rs")]),
    );

    fixture
        .app
        .answer_permission(parent.clone(), PermissionId(1), None)
        .unwrap();
    answer_files(fixture);

    assert_eq!(responses(fixture), [cancelled(&parent)]);
    assert!(!fixture.app.standing().waits(&parent).permission);
}

#[test]
fn a_rejection_while_resolving_is_sent() {
    let (mut family, worktree) = mid_turn();
    let parent = family.parent.clone();
    let fixture = &mut family.fixture;
    let AgentUpdate::PermissionRequested {
        id,
        tool_call_id,
        mut options,
        ..
    } = request_at(ToolKind::Read, &[])
    else {
        unreachable!("request_at is a permission request")
    };
    options.push(PermissionOption {
        id: PermissionOptionId::new("reject"),
        name: "Reject".into(),
        kind: PermissionKind::RejectOnce,
    });
    send(
        fixture,
        &parent,
        AgentUpdate::PermissionRequested {
            id,
            tool_call_id,
            title: "Read main.rs".into(),
            kind: ToolKind::Read,
            options,
            name: None,
            locations: vec![worktree.join("src/main.rs").as_path().to_path_buf()],
            partitur_tool: false,
            command: None,
        },
    );

    fixture
        .app
        .answer_permission(
            parent.clone(),
            PermissionId(1),
            Some(PermissionOptionId::new("reject")),
        )
        .unwrap();
    answer_files(fixture);

    assert_eq!(
        responses(fixture),
        [Call::RespondPermission {
            session: parent.clone(),
            permission: PermissionId(1),
            answer: PermissionAnswer::Chosen(PermissionOptionId::new("reject")),
        }]
    );
}

#[test]
fn a_request_still_resolving_at_the_turn_end_is_decided_afterwards() {
    let (mut family, worktree) = mid_turn();
    let parent = family.parent.clone();
    let fixture = &mut family.fixture;
    send(
        fixture,
        &parent,
        request_at(ToolKind::Read, &[worktree.join("src/main.rs")]),
    );

    send(
        fixture,
        &parent,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    assert!(responses(fixture).is_empty());
    assert_eq!(status(&fixture.app, &parent), Status::WaitingForYou);
    answer_files(fixture);

    assert_eq!(responses(fixture), [allowed(&parent)]);
    assert!(!fixture.app.standing().waits(&parent).permission);
    assert_eq!(status(&fixture.app, &parent), Status::Idle);
}

#[test]
fn a_late_request_still_resolving_when_a_turn_starts_belongs_to_that_turn() {
    let (mut family, worktree) = mid_turn();
    let parent = family.parent.clone();
    let fixture = &mut family.fixture;
    send(
        fixture,
        &parent,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    send(
        fixture,
        &parent,
        request_at(ToolKind::Read, &[worktree.join("src/main.rs")]),
    );
    assert_eq!(status(&fixture.app, &parent), Status::Idle);
    assert!(
        fixture
            .app
            .deliver(&parent, Generated::Wake("Go on".into()))
            .unwrap()
    );

    answer_files(fixture);

    assert_eq!(responses(fixture), [allowed(&parent)]);
    assert_eq!(status(&fixture.app, &parent), Status::Running);
    assert_eq!(prompts(&fixture.backend, &parent).len(), 2);
}

#[test]
fn a_resolution_for_a_deleted_session_is_dropped() {
    let (mut family, worktree) = mid_turn();
    let parent = family.parent.clone();
    let fixture = &mut family.fixture;
    send(
        fixture,
        &parent,
        request_at(ToolKind::Read, &[worktree.join("src/main.rs")]),
    );

    fixture.app.delete(parent.clone(), &[]).unwrap();
    assert!(!fixture.app.permissions.holds(&parent));
    answer_files(fixture);

    assert!(responses(fixture).is_empty());
    assert!(!fixture.app.permissions.holds(&parent));
}

#[test]
fn deleting_another_session_keeps_a_request_resolving() {
    let (mut family, worktree) = mid_turn();
    let (parent, project) = (family.parent.clone(), family.project.clone());
    let fixture = &mut family.fixture;
    let other = crate::app::test_support::attached_session(
        fixture,
        &project,
        crate::session::Scope::Repository(crate::app::test_support::repository("web")),
    );
    send(
        fixture,
        &parent,
        request_at(ToolKind::Read, &[worktree.join("src/main.rs")]),
    );

    fixture.app.delete(other, &[]).unwrap();
    answer_files(fixture);

    assert_eq!(responses(fixture), [allowed(&parent)]);
}

#[test]
fn auto_allow_turned_on_while_resolving_is_read_when_the_answer_comes() {
    let (mut family, _) = mid_turn();
    let parent = family.parent.clone();
    let fixture = &mut family.fixture;
    let cwd = cwd(fixture, &parent);
    send(
        fixture,
        &parent,
        request_at(
            ToolKind::Edit,
            &[cwd.join("docs/superpowers/specs/x-design.md")],
        ),
    );

    fixture.app.set_auto_allow(parent.clone(), true).unwrap();
    assert!(responses(fixture).is_empty());
    answer_files(fixture);

    assert_eq!(responses(fixture), [allowed(&parent)]);
    assert_eq!(status(&fixture.app, &parent), Status::Running);
}

#[test]
fn a_read_in_the_orchestrators_own_worktree_is_asked_and_one_in_its_childs_is_not() {
    let (mut family, worktree) = mid_turn();
    let parent = family.parent.clone();
    let own = family.dir.path().join("parent-wt");
    fs::create_dir_all(own.join("src")).unwrap();
    fs::write(own.join("src/main.rs"), "x").unwrap();
    let fixture = &mut family.fixture;
    fixture
        .app
        .change_session(parent.clone(), |made| {
            made.workspace = Workspace::Worktree {
                branch: "feat/own".into(),
                base: "main".into(),
                fetched: false,
                path: at(own.clone()),
            };
        })
        .unwrap();

    send(
        fixture,
        &parent,
        request_at(ToolKind::Read, &[at(own.join("src/main.rs"))]),
    );
    answer_files(fixture);

    assert!(responses(fixture).is_empty());
    assert!(fixture.app.standing().waits(&parent).permission);
    fixture
        .app
        .answer_permission(parent.clone(), PermissionId(1), None)
        .unwrap();

    send(
        fixture,
        &parent,
        request_at(ToolKind::Read, &[worktree.join("src/main.rs")]),
    );
    answer_files(fixture);

    assert_eq!(responses(fixture).last(), Some(&allowed(&parent)));
}

#[test]
fn a_read_in_a_worktree_without_an_allowing_option_is_asked() {
    let (mut family, worktree) = mid_turn();
    let parent = family.parent.clone();
    let fixture = &mut family.fixture;
    let AgentUpdate::PermissionRequested {
        id,
        tool_call_id,
        title,
        kind,
        locations,
        partitur_tool,
        name,
        ..
    } = request_at(ToolKind::Read, &[worktree.join("src/main.rs")])
    else {
        unreachable!("request_at is a permission request")
    };
    send(
        fixture,
        &parent,
        AgentUpdate::PermissionRequested {
            id,
            tool_call_id,
            title,
            kind,
            options: vec![PermissionOption {
                id: PermissionOptionId::new("reject"),
                name: "Reject".into(),
                kind: PermissionKind::RejectOnce,
            }],
            name,
            locations,
            partitur_tool,
            command: None,
        },
    );

    answer_files(fixture);

    assert!(responses(fixture).is_empty());
    assert!(fixture.app.standing().waits(&parent).permission);
    assert_eq!(status(&fixture.app, &parent), Status::WaitingForYou);
}

#[test]
fn the_resolution_of_a_request_answered_meanwhile_does_not_decide_one_asked_under_its_id() {
    let (mut family, worktree) = mid_turn();
    let parent = family.parent.clone();
    let fixture = &mut family.fixture;
    send(
        fixture,
        &parent,
        request_at(ToolKind::Read, &[worktree.join("src/main.rs")]),
    );
    fixture
        .app
        .answer_permission(parent.clone(), PermissionId(1), None)
        .unwrap();
    assert_eq!(responses(fixture), [cancelled(&parent)]);

    // The agent asks again under the same id, a request nothing needs resolved.
    send(fixture, &parent, read_request());
    answer_files(fixture);

    assert_eq!(responses(fixture), [cancelled(&parent)]);
    assert!(fixture.app.standing().waits(&parent).permission);
    assert!(
        fixture
            .app
            .session_view()
            .unwrap()
            .resolving_permissions
            .is_empty()
    );
    fixture
        .app
        .answer_permission(
            parent.clone(),
            PermissionId(1),
            Some(PermissionOptionId::new("allow")),
        )
        .unwrap();
    assert_eq!(responses(fixture), [cancelled(&parent), allowed(&parent)]);
}

#[test]
fn the_resolution_of_a_request_lapsed_meanwhile_does_not_decide_one_asked_under_its_id() {
    let (mut family, worktree) = mid_turn();
    let parent = family.parent.clone();
    let fixture = &mut family.fixture;
    send(
        fixture,
        &parent,
        request_at(ToolKind::Read, &[worktree.join("src/main.rs")]),
    );
    send(fixture, &parent, AgentUpdate::Failed("crashed".into()));
    assert_eq!(status(&fixture.app, &parent), Status::Failed);
    assert!(!fixture.app.standing().waits(&parent).permission);

    // The agent asks again under the same id, a request nothing needs resolved.
    send(fixture, &parent, read_request());
    answer_files(fixture);

    assert!(responses(fixture).is_empty());
    assert!(fixture.app.standing().waits(&parent).permission);
    assert_eq!(status(&fixture.app, &parent), Status::WaitingForYou);
}

#[test]
fn a_session_deleted_while_its_request_is_resolving_holds_nothing() {
    let (mut family, worktree) = mid_turn();
    let parent = family.parent.clone();
    let fixture = &mut family.fixture;
    send(
        fixture,
        &parent,
        request_at(ToolKind::Read, &[worktree.join("src/main.rs")]),
    );

    fixture.app.delete(parent.clone(), &[]).unwrap();
    assert!(!fixture.app.holds_anything_for(&parent));
    answer_files(fixture);

    assert!(!fixture.app.holds_anything_for(&parent));
}

/// An execute request that runs `command`.
fn command_request(command: &str) -> AgentUpdate {
    let AgentUpdate::PermissionRequested {
        id,
        tool_call_id,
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
        title: format!("Run {command}"),
        kind: ToolKind::Execute,
        options,
        name,
        locations: Vec::new(),
        partitur_tool: false,
        command: Some(command.into()),
    }
}

#[test]
fn an_orchestrators_allowlisted_command_is_asked() {
    let (mut family, _) = mid_turn();
    let parent = family.parent.clone();
    let fixture = &mut family.fixture;

    send(fixture, &parent, command_request("gh issue view 12"));

    assert!(responses(fixture).is_empty());
    assert_eq!(status(&fixture.app, &parent), Status::WaitingForYou);
}

#[test]
fn an_orchestrators_allowlisted_command_is_allowed_with_auto_allow() {
    let (mut family, _) = mid_turn();
    let parent = family.parent.clone();
    let fixture = &mut family.fixture;
    fixture.app.set_auto_allow(parent.clone(), true).unwrap();

    send(fixture, &parent, command_request("ls -la"));

    assert_eq!(responses(fixture), [allowed(&parent)]);
    assert_eq!(status(&fixture.app, &parent), Status::Running);
}

#[test]
fn an_orchestrators_unknown_command_is_asked_even_with_auto_allow() {
    let (mut family, _) = mid_turn();
    let parent = family.parent.clone();
    let fixture = &mut family.fixture;
    fixture.app.set_auto_allow(parent.clone(), true).unwrap();

    send(fixture, &parent, command_request("cargo test"));

    assert!(responses(fixture).is_empty());
    assert_eq!(status(&fixture.app, &parent), Status::WaitingForYou);
}

#[test]
fn a_childs_command_is_unchanged() {
    let (mut family, _) = mid_turn();
    let child = family.child.clone();
    let fixture = &mut family.fixture;
    fixture.app.set_auto_allow(child.clone(), true).unwrap();
    orchestrate(fixture, &child);

    send(fixture, &child, command_request("cargo test"));

    assert_eq!(responses(fixture), [allowed(&child)]);
}

#[test]
fn turning_auto_allow_on_leaves_an_unpassed_command_waiting() {
    for request in [command_request("cargo test"), {
        let mut request = command_request("cargo test");
        if let AgentUpdate::PermissionRequested { command, .. } = &mut request {
            *command = None;
        }
        request
    }] {
        let (mut family, _) = mid_turn();
        let parent = family.parent.clone();
        let fixture = &mut family.fixture;
        send(fixture, &parent, request);
        assert_eq!(status(&fixture.app, &parent), Status::WaitingForYou);

        fixture.app.set_auto_allow(parent.clone(), true).unwrap();

        assert!(responses(fixture).is_empty());
        assert_eq!(status(&fixture.app, &parent), Status::WaitingForYou);
    }
}

#[test]
fn turning_auto_allow_on_grants_an_allowlisted_command_that_was_asked() {
    let (mut family, _) = mid_turn();
    let parent = family.parent.clone();
    let fixture = &mut family.fixture;
    send(fixture, &parent, command_request("ls"));
    assert!(responses(fixture).is_empty());

    fixture.app.set_auto_allow(parent.clone(), true).unwrap();

    assert_eq!(responses(fixture), [allowed(&parent)]);
}

/// `request` offering to allow always as `always`, to allow once as `allow` when `once`, and
/// to reject once as `reject`.
fn with_lasting_grant(mut request: AgentUpdate, once: bool) -> AgentUpdate {
    if let AgentUpdate::PermissionRequested { options, .. } = &mut request {
        let option = |id: &str, kind| PermissionOption {
            id: PermissionOptionId::new(id),
            name: id.into(),
            kind,
        };
        *options = vec![option("always", PermissionKind::AllowAlways)];
        if once {
            options.push(option("allow", PermissionKind::AllowOnce));
        }
        options.push(option("reject", PermissionKind::RejectOnce));
    }
    request
}

/// The ids of the options the permission card last in `session`'s transcript offers.
fn card_options(fixture: &Fixture, session: &SessionId) -> Vec<String> {
    let Some(Entry::Permission { options, .. }) = last_entry(fixture, session) else {
        panic!("the last entry is no permission card");
    };
    options
        .into_iter()
        .map(|option| option.id.as_str().to_owned())
        .collect()
}

#[test]
fn an_orchestrators_command_card_offers_no_lasting_grant() {
    let (mut family, _) = mid_turn();
    let parent = family.parent.clone();
    let fixture = &mut family.fixture;

    send(
        fixture,
        &parent,
        with_lasting_grant(command_request("cargo test"), true),
    );

    assert_eq!(card_options(fixture, &parent), ["allow", "reject"]);
    assert_eq!(status(&fixture.app, &parent), Status::WaitingForYou);
}

#[test]
fn auto_allow_grants_an_orchestrators_command_only_once() {
    let (mut family, _) = mid_turn();
    let parent = family.parent.clone();
    let fixture = &mut family.fixture;
    fixture.app.set_auto_allow(parent.clone(), true).unwrap();

    send(
        fixture,
        &parent,
        with_lasting_grant(command_request("ls"), false),
    );

    assert!(responses(fixture).is_empty());
    assert_eq!(card_options(fixture, &parent), ["reject"]);
    assert_eq!(status(&fixture.app, &parent), Status::WaitingForYou);
}

#[test]
fn an_orchestrators_execute_without_a_command_offers_no_lasting_grant() {
    let (mut family, _) = mid_turn();
    let parent = family.parent.clone();
    let fixture = &mut family.fixture;
    let mut request = with_lasting_grant(command_request("cargo test"), true);
    if let AgentUpdate::PermissionRequested { command, .. } = &mut request {
        *command = None;
    }

    send(fixture, &parent, request);

    assert_eq!(card_options(fixture, &parent), ["allow", "reject"]);
}

#[test]
fn an_orchestrators_partitur_tool_and_a_childs_command_keep_their_lasting_grant() {
    let (mut family, _) = mid_turn();
    let parent = family.parent.clone();
    let child = family.child.clone();
    let fixture = &mut family.fixture;
    let mut own = with_lasting_grant(command_request("cargo test"), false);
    if let AgentUpdate::PermissionRequested { partitur_tool, .. } = &mut own {
        *partitur_tool = true;
    }

    send(fixture, &parent, own);
    orchestrate(fixture, &child);
    send(
        fixture,
        &child,
        with_lasting_grant(command_request("cargo test"), true),
    );

    assert_eq!(
        responses(fixture),
        [Call::RespondPermission {
            session: parent.clone(),
            permission: PermissionId(1),
            answer: PermissionAnswer::Chosen(PermissionOptionId::new("always")),
        }]
    );
    assert_eq!(card_options(fixture, &child), ["always", "allow", "reject"]);
}
