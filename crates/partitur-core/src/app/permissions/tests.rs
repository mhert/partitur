#![allow(clippy::unwrap_used)]

use super::*;
use crate::app::test_support::{project_at, stored_session};
use crate::backend::{PermissionKind, ToolKind};
use crate::command_check::{AllowedCommands, CheckModel};
use crate::files::FilesQuery;
use crate::ids::RepositoryId;
use crate::ids::ToolCallId;
use crate::record::TranscriptRecord;
use crate::session::{Role, Scope};
use crate::testing::at;
use crate::view_model::ChildPermission;

/// An option `id` of `kind`.
fn option(id: &str, kind: PermissionKind) -> PermissionOption {
    PermissionOption {
        id: PermissionOptionId::new(id),
        name: id.into(),
        kind,
    }
}

/// An allowing and a rejecting option.
fn options() -> Vec<PermissionOption> {
    vec![
        option("allow", PermissionKind::AllowOnce),
        option("reject", PermissionKind::RejectOnce),
    ]
}

/// A read of `/work/a.rs`.
fn call() -> PermissionCall {
    PermissionCall {
        title: "Read a.rs".into(),
        kind: ToolKind::Read,
        partitur_tool: false,
        locations: vec![PathBuf::from("/work/a.rs")],
        command: None,
    }
}

/// The check of [`call`], from an orchestrator working in `/work`.
fn check() -> PathCheck {
    PathCheck::new(
        ToolKind::Read,
        &[PathBuf::from("/work/a.rs")],
        &at("/work"),
        &[],
    )
}

/// `permissions` with the request `permission` of `session` resolving; its files id.
fn resolving(
    permissions: &mut Permissions,
    session: &SessionId,
    permission: PermissionId,
    ids: &mut Ids,
) -> FilesRequestId {
    permissions
        .resolve(session, permission, call(), options(), check(), ids)
        .request
}

/// The ids of the asked requests, in arrival order.
fn asked_ids(permissions: &Permissions) -> Vec<(SessionId, PermissionId)> {
    permissions
        .asked_of_all()
        .map(|asked| (asked.session.clone(), asked.permission))
        .collect()
}

#[test]
fn held_asked_and_resolving_requests_all_wait() {
    let mut permissions = Permissions::default();
    let mut ids = Ids::new();
    let (held, asked, resolved) = (SessionId::new(), SessionId::new(), SessionId::new());

    permissions.held(&held, PermissionId(1), options());
    permissions.asked(&asked, PermissionId(2), options(), "Edit".into());
    resolving(&mut permissions, &resolved, PermissionId(3), &mut ids);

    assert!(permissions.any_of(&held));
    assert!(permissions.any_of(&asked));
    assert!(permissions.any_of(&resolved));
    assert!(!permissions.any_of(&SessionId::new()));
    assert_eq!(permissions.of(&held), [(PermissionId(1), options())]);
    assert_eq!(permissions.of(&asked), [(PermissionId(2), options())]);
    assert_eq!(permissions.of(&resolved), [(PermissionId(3), options())]);
    assert_eq!(permissions.resolving_of(&resolved), [PermissionId(3)]);
    assert!(permissions.resolving_of(&held).is_empty());
}

#[test]
fn asked_requests_keep_arrival_order_across_sessions() {
    let mut permissions = Permissions::default();
    let (first, second) = (SessionId::new(), SessionId::new());

    permissions.asked(&first, PermissionId(5), options(), "five".into());
    permissions.asked(&second, PermissionId(1), options(), "one".into());
    permissions.asked(&first, PermissionId(2), options(), "two".into());
    permissions.held(&second, PermissionId(9), options());

    assert_eq!(
        asked_ids(&permissions),
        [
            (first.clone(), PermissionId(5)),
            (second.clone(), PermissionId(1)),
            (first.clone(), PermissionId(2)),
        ]
    );
    let titles: Vec<&str> = permissions
        .asked_of_all()
        .map(|asked| asked.title)
        .collect();
    assert_eq!(titles, ["five", "one", "two"]);
    assert!(
        permissions
            .asked_of_all()
            .all(|asked| asked.options == options().as_slice())
    );
    assert_eq!(permissions.asked_title(&first), Some("five"));
    assert_eq!(permissions.asked_title(&second), Some("one"));
    assert_eq!(permissions.asked_title(&SessionId::new()), None);
}

#[test]
fn a_request_that_does_not_wait_may_not_be_answered() {
    let mut permissions = Permissions::default();
    let session = SessionId::new();
    permissions.held(&session, PermissionId(1), options());

    let allow = PermissionOptionId::new("allow");
    assert!(!permissions.may_answer(&session, PermissionId(2), None));
    assert!(!permissions.may_answer(&session, PermissionId(2), Some(&allow)));
    assert!(!permissions.may_answer(&SessionId::new(), PermissionId(1), None));
}

#[test]
fn a_waiting_request_may_be_answered_with_any_option() {
    let mut permissions = Permissions::default();
    let session = SessionId::new();
    permissions.asked(&session, PermissionId(1), options(), "Edit".into());

    let (allow, reject) = (
        PermissionOptionId::new("allow"),
        PermissionOptionId::new("reject"),
    );
    assert!(permissions.may_answer(&session, PermissionId(1), Some(&allow)));
    assert!(permissions.may_answer(&session, PermissionId(1), Some(&reject)));
    assert!(permissions.may_answer(&session, PermissionId(1), None));
}

#[test]
fn a_request_being_resolved_may_only_be_rejected_or_cancelled() {
    let mut permissions = Permissions::default();
    let mut ids = Ids::new();
    let session = SessionId::new();
    resolving(&mut permissions, &session, PermissionId(1), &mut ids);

    let (allow, reject) = (
        PermissionOptionId::new("allow"),
        PermissionOptionId::new("reject"),
    );
    assert!(!permissions.may_answer(&session, PermissionId(1), Some(&allow)));
    assert!(permissions.may_answer(&session, PermissionId(1), Some(&reject)));
    assert!(permissions.may_answer(&session, PermissionId(1), None));
}

#[test]
fn resolving_draws_one_files_id_and_asks_the_checks_queries() {
    let mut permissions = Permissions::default();
    let mut ids = Ids::new();

    let ask = permissions.resolve(
        &SessionId::new(),
        PermissionId(1),
        call(),
        options(),
        check(),
        &mut ids,
    );

    assert_eq!(
        ask,
        FilesAsk {
            request: FilesRequestId(1),
            queries: check().queries(),
        }
    );
    assert!(matches!(ask.queries.first(), Some(FilesQuery::Resolve(_))));
    assert_eq!(ids.files_owner(ask.request), Some(FilesOwner::Paths));
    assert_eq!(ids.files(FilesOwner::Paths), FilesRequestId(2));
}

#[test]
fn a_resolved_request_is_given_once() {
    let mut permissions = Permissions::default();
    let mut ids = Ids::new();
    let session = SessionId::new();
    let request = resolving(&mut permissions, &session, PermissionId(1), &mut ids);

    let resolved = permissions.resolved(request).unwrap();

    assert_eq!(resolved.session, session);
    assert_eq!(resolved.permission, PermissionId(1));
    assert_eq!(resolved.call.title, "Read a.rs");
    assert_eq!(resolved.options, options());
    assert_eq!(resolved.check, check());
    assert!(!permissions.any_of(&session));
    assert!(permissions.resolving_of(&session).is_empty());
    assert!(permissions.resolved(request).is_none());
}

#[test]
fn a_files_answer_no_request_waits_for_resolves_nothing() {
    let mut permissions = Permissions::default();
    let mut ids = Ids::new();
    let session = SessionId::new();
    let request = resolving(&mut permissions, &session, PermissionId(1), &mut ids);

    assert!(
        permissions
            .resolved(FilesRequestId(request.0 + 1))
            .is_none()
    );
    assert_eq!(permissions.resolving_of(&session), [PermissionId(1)]);
}

#[test]
fn an_answered_request_is_not_resolved_any_more() {
    let mut permissions = Permissions::default();
    let mut ids = Ids::new();
    let session = SessionId::new();
    let request = resolving(&mut permissions, &session, PermissionId(1), &mut ids);

    permissions.answered(&session, PermissionId(1));

    assert!(permissions.resolved(request).is_none());
}

#[test]
fn answering_takes_a_request_off_all_three() {
    let mut permissions = Permissions::default();
    let mut ids = Ids::new();
    let session = SessionId::new();
    permissions.held(&session, PermissionId(1), options());
    permissions.asked(&session, PermissionId(2), options(), "Edit".into());
    resolving(&mut permissions, &session, PermissionId(3), &mut ids);

    for permission in [PermissionId(1), PermissionId(2), PermissionId(3)] {
        permissions.answered(&session, permission);
    }

    assert!(!permissions.any_of(&session));
    assert!(permissions.of(&session).is_empty());
    assert!(permissions.resolving_of(&session).is_empty());
    assert_eq!(permissions.asked_of_all().count(), 0);
    assert_eq!(permissions.asked_title(&session), None);
    assert!(!permissions.holds(&session));
}

#[test]
fn the_first_status_outside_a_turn_is_kept() {
    let mut permissions = Permissions::default();
    let session = SessionId::new();

    permissions.outside_turn(&session, Status::Idle);
    permissions.outside_turn(&session, Status::Failed);

    assert!(permissions.outlasted(&session));
    assert_eq!(permissions.returned(&session), Some(Status::Idle));
}

#[test]
fn outlasting_a_turn_replaces_the_remembered_status() {
    let mut permissions = Permissions::default();
    let session = SessionId::new();

    permissions.outside_turn(&session, Status::Failed);
    permissions.outlast(&session, Status::Idle);

    assert_eq!(permissions.returned(&session), Some(Status::Idle));
}

#[test]
fn the_remembered_status_is_returned_once() {
    let mut permissions = Permissions::default();
    let (session, other) = (SessionId::new(), SessionId::new());
    permissions.outlast(&session, Status::Failed);

    assert!(!permissions.outlasted(&other));
    assert_eq!(permissions.returned(&other), None);
    assert_eq!(permissions.returned(&session), Some(Status::Failed));
    assert_eq!(permissions.returned(&session), None);
    assert!(!permissions.outlasted(&session));
}

#[test]
fn a_started_turn_forgets_the_remembered_status() {
    let mut permissions = Permissions::default();
    let session = SessionId::new();
    permissions.outlast(&session, Status::Idle);

    permissions.turn_started(&session);

    assert!(!permissions.outlasted(&session));
    assert_eq!(permissions.returned(&session), None);
}

#[test]
fn the_requests_of_a_session_are_ordered_by_id_and_its_own() {
    let mut permissions = Permissions::default();
    let mut ids = Ids::new();
    let (session, other) = (SessionId::new(), SessionId::new());
    permissions.asked(&session, PermissionId(7), options(), "seven".into());
    permissions.held(&session, PermissionId(2), Vec::new());
    resolving(&mut permissions, &session, PermissionId(9), &mut ids);
    resolving(&mut permissions, &session, PermissionId(4), &mut ids);
    permissions.held(&other, PermissionId(3), options());
    resolving(&mut permissions, &other, PermissionId(1), &mut ids);

    assert_eq!(
        permissions.of(&session),
        [
            (PermissionId(2), Vec::new()),
            (PermissionId(4), options()),
            (PermissionId(7), options()),
            (PermissionId(9), options()),
        ]
    );
    assert_eq!(
        permissions.resolving_of(&session),
        [PermissionId(4), PermissionId(9)]
    );
    assert_eq!(
        permissions.of(&other),
        [(PermissionId(1), options()), (PermissionId(3), options())]
    );
    assert_eq!(permissions.resolving_of(&other), [PermissionId(1)]);
}

#[test]
fn forgetting_a_session_leaves_nothing_of_it_and_all_of_another() {
    let mut permissions = Permissions::default();
    let mut ids = Ids::new();
    let (session, other) = (SessionId::new(), SessionId::new());
    for id in [&session, &other] {
        permissions.held(id, PermissionId(1), options());
        permissions.asked(id, PermissionId(2), options(), "Edit".into());
        resolving(&mut permissions, id, PermissionId(3), &mut ids);
        permissions.outlast(id, Status::Idle);
    }

    permissions.forget(&session);

    assert!(!permissions.holds(&session));
    assert!(!permissions.any_of(&session));
    assert!(!permissions.outlasted(&session));
    assert!(permissions.holds(&other));
    assert_eq!(permissions.of(&other).len(), 3);
    assert_eq!(permissions.resolving_of(&other), [PermissionId(3)]);
    assert_eq!(asked_ids(&permissions), [(other.clone(), PermissionId(2))]);
    assert!(permissions.outlasted(&other));
}

#[test]
fn a_remembered_status_alone_is_held() {
    let mut permissions = Permissions::default();
    let session = SessionId::new();

    permissions.outside_turn(&session, Status::Idle);

    assert!(permissions.holds(&session));
    assert!(!permissions.any_of(&session));
}

/// A call of `kind` titled `title`, from Partitur's own tool server when `partitur_tool`.
fn call_of(kind: ToolKind, title: &str, partitur_tool: bool) -> PermissionCall {
    PermissionCall {
        title: title.into(),
        kind,
        partitur_tool,
        locations: vec![PathBuf::from("/work/a.rs")],
        command: None,
    }
}

/// A decision that found a read in the children's worktrees, an edit in the free folders,
/// both or neither.
fn decision(reads_in_worktrees: bool, writes_in_free_folders: bool) -> PathDecision {
    PathDecision {
        reads_in_worktrees,
        writes_in_free_folders,
    }
}

/// The allowing option of [`options`].
fn allow() -> PermissionOptionId {
    PermissionOptionId::new("allow")
}

/// The rejecting option of [`options`].
fn reject() -> PermissionOptionId {
    PermissionOptionId::new("reject")
}

#[test]
fn a_partitur_tool_is_allowed_at_once_with_its_allowing_option() {
    let call = call_of(ToolKind::Other, "propose_children", true);

    assert_eq!(own_tool(&call, &options()), Some(allow()));
}

#[test]
fn a_partitur_tool_without_an_allowing_option_is_not_allowed_at_once() {
    let call = call_of(ToolKind::Other, "propose_children", true);
    let rejecting = [option("reject", PermissionKind::RejectOnce)];

    assert_eq!(own_tool(&call, &rejecting), None);
}

#[test]
fn another_tool_is_not_allowed_at_once() {
    let call = call_of(ToolKind::Read, "Read a.rs", false);

    assert_eq!(own_tool(&call, &options()), None);
}

#[test]
fn an_orchestrators_read_in_its_childrens_worktrees_is_allowed() {
    let call = call_of(ToolKind::Read, "Read a.rs", false);

    let verdict = verdict(&call, &options(), true, decision(true, false), false);

    assert_eq!(verdict, Verdict::Allow(allow()));
}

#[test]
fn an_orchestrators_read_in_worktrees_without_an_allowing_option_falls_through_to_ask() {
    let call = call_of(ToolKind::Read, "Read a.rs", false);
    let rejecting = [option("reject", PermissionKind::RejectOnce)];

    let verdict = verdict(&call, &rejecting, true, decision(true, false), false);

    assert_eq!(verdict, Verdict::Ask);
}

#[test]
fn an_orchestrators_read_in_worktrees_is_allowed_although_its_kind_is_restrained() {
    let call = call_of(ToolKind::Edit, "Change it", false);

    let verdict = verdict(&call, &options(), true, decision(true, false), false);

    assert_eq!(verdict, Verdict::Allow(allow()));
}

#[test]
fn an_orchestrators_read_in_worktrees_without_an_allowing_option_is_denied_when_restrained() {
    let call = call_of(ToolKind::Edit, "Change it", false);
    let rejecting = [option("reject", PermissionKind::RejectOnce)];

    let verdict = verdict(&call, &rejecting, true, decision(true, false), false);

    assert_eq!(
        verdict,
        Verdict::Deny {
            option: Some(reject()),
            notice: denial_notice("edit", "Change it"),
        }
    );
}

#[test]
fn an_orchestrators_unrestrained_call_is_allowed_with_auto_allow() {
    let call = call_of(ToolKind::Read, "Read a.rs", false);

    let verdict = verdict(&call, &options(), true, decision(false, false), true);

    assert_eq!(verdict, Verdict::Allow(allow()));
}

#[test]
fn an_orchestrators_restrained_call_is_denied_with_the_notice() {
    let call = call_of(ToolKind::Edit, "Change it", false);

    let verdict = verdict(&call, &options(), true, decision(false, false), false);

    assert_eq!(
        verdict,
        Verdict::Deny {
            option: Some(reject()),
            notice: denial_notice("edit", "Change it"),
        }
    );
}

#[test]
fn an_orchestrators_restrained_call_is_denied_also_with_auto_allow() {
    let call = call_of(ToolKind::Move, "Move it", false);

    let verdict = verdict(&call, &options(), true, decision(false, false), true);

    assert_eq!(
        verdict,
        Verdict::Deny {
            option: Some(reject()),
            notice: denial_notice("move", "Move it"),
        }
    );
}

#[test]
fn an_orchestrators_execute_is_no_longer_denied() {
    let call = call_of(ToolKind::Execute, "Run cargo test", false);

    assert_eq!(
        verdict(&call, &options(), true, decision(false, false), true),
        Verdict::Allow(PermissionOptionId::new("allow"))
    );
    assert_eq!(
        verdict(&call, &options(), true, decision(false, false), false),
        Verdict::Ask
    );
}

#[test]
fn an_orchestrators_restrained_call_without_a_rejecting_option_is_denied_with_none() {
    let call = call_of(ToolKind::Delete, "Remove it", false);
    let allowing = [option("allow", PermissionKind::AllowOnce)];

    let verdict = verdict(&call, &allowing, true, decision(false, false), false);

    assert_eq!(
        verdict,
        Verdict::Deny {
            option: None,
            notice: denial_notice("delete", "Remove it"),
        }
    );
}

#[test]
fn an_orchestrators_restrained_partitur_tool_is_not_denied() {
    let call = call_of(ToolKind::Edit, "propose_children", true);

    let asked = verdict(&call, &options(), true, decision(false, false), false);
    let allowed = verdict(&call, &options(), true, decision(false, false), true);

    assert_eq!(asked, Verdict::Ask);
    assert_eq!(allowed, Verdict::Allow(allow()));
}

#[test]
fn an_orchestrators_edit_in_its_free_folders_is_not_denied() {
    let call = call_of(ToolKind::Edit, "Write the plan", false);

    let asked = verdict(&call, &options(), true, decision(false, true), false);
    let allowed = verdict(&call, &options(), true, decision(false, true), true);

    assert_eq!(asked, Verdict::Ask);
    assert_eq!(allowed, Verdict::Allow(allow()));
}

#[test]
fn an_orchestrators_unrestrained_call_outside_its_childrens_worktrees_is_asked() {
    let call = call_of(ToolKind::Read, "Read a.rs", false);

    let verdict = verdict(&call, &options(), true, decision(false, false), false);

    assert_eq!(verdict, Verdict::Ask);
}

#[test]
fn a_session_that_grants_without_asking_allows() {
    let call = call_of(ToolKind::Edit, "Change it", false);

    let verdict = verdict(&call, &options(), false, decision(false, false), true);

    assert_eq!(verdict, Verdict::Allow(allow()));
}

#[test]
fn a_session_that_grants_without_asking_asks_without_an_allowing_option() {
    let call = call_of(ToolKind::Edit, "Change it", false);
    let rejecting = [option("reject", PermissionKind::RejectOnce)];

    let verdict = verdict(&call, &rejecting, false, decision(false, false), true);

    assert_eq!(verdict, Verdict::Ask);
}

#[test]
fn a_session_that_asks_asks() {
    let call = call_of(ToolKind::Edit, "Change it", false);

    let verdict = verdict(&call, &options(), false, decision(false, false), false);

    assert_eq!(verdict, Verdict::Ask);
}

#[test]
fn a_session_that_is_no_orchestrator_ignores_the_decision() {
    let read = call_of(ToolKind::Read, "Read a.rs", false);
    let edit = call_of(ToolKind::Edit, "Change it", false);

    let read_verdict = verdict(&read, &options(), false, decision(true, false), false);
    let edit_verdict = verdict(&edit, &options(), false, decision(false, false), false);

    assert_eq!(read_verdict, Verdict::Ask);
    assert_eq!(edit_verdict, Verdict::Ask);
}

#[test]
fn allowing_prefers_once_and_rejecting_prefers_once() {
    let offered = [
        option("always", PermissionKind::AllowAlways),
        option("once", PermissionKind::AllowOnce),
        option("never", PermissionKind::RejectAlways),
        option("not now", PermissionKind::RejectOnce),
    ];

    assert_eq!(
        allowing_option(&offered),
        Some(PermissionOptionId::new("once"))
    );
    assert_eq!(
        rejecting_option(&offered),
        Some(PermissionOptionId::new("not now"))
    );
    assert_eq!(
        allowing_option(&[option("always", PermissionKind::AllowAlways)]),
        Some(PermissionOptionId::new("always"))
    );
    assert_eq!(
        rejecting_option(&[option("never", PermissionKind::RejectAlways)]),
        Some(PermissionOptionId::new("never"))
    );
}

/// A transcript in which the requests `ids` were asked, in this order, and `answered` were
/// answered.
fn asked_in(ids: &[u64], answered: &[u64]) -> Transcript {
    let mut records: Vec<TranscriptRecord> = ids
        .iter()
        .map(|id| TranscriptRecord::PermissionRequested {
            id: PermissionId(*id),
            tool_call_id: ToolCallId::new(format!("t-{id}")),
            title: "Edit a.rs".into(),
            kind: ToolKind::Edit,
            options: options(),
            name: None,
            locations: Vec::new(),
            partitur_tool: false,
            command: None,
        })
        .collect();
    records.extend(
        answered
            .iter()
            .map(|id| TranscriptRecord::PermissionAnswered {
                id: PermissionId(*id),
                option: None,
            }),
    );
    Transcript::from_updates(&records)
}

#[test]
fn every_unanswered_request_nobody_waits_on_is_stale_in_the_order_it_was_asked() {
    let permissions = Permissions::default();
    let session = SessionId::new();

    assert_eq!(
        permissions.stale_in(&session, &asked_in(&[3, 1, 2], &[])),
        vec![PermissionId(3), PermissionId(1), PermissionId(2)]
    );
}

#[test]
fn a_request_the_session_still_waits_on_is_not_stale() {
    let mut permissions = Permissions::default();
    let session = SessionId::new();
    permissions.held(&session, PermissionId(2), options());

    assert_eq!(
        permissions.stale_in(&session, &asked_in(&[1, 2, 3], &[])),
        vec![PermissionId(1), PermissionId(3)]
    );
}

#[test]
fn a_request_another_session_waits_on_under_the_same_id_is_stale() {
    let mut permissions = Permissions::default();
    let (session, other) = (SessionId::new(), SessionId::new());
    permissions.held(&other, PermissionId(1), options());

    assert_eq!(
        permissions.stale_in(&session, &asked_in(&[1], &[])),
        vec![PermissionId(1)]
    );
}

#[test]
fn an_answered_request_is_not_stale() {
    let permissions = Permissions::default();
    let session = SessionId::new();

    assert_eq!(
        permissions.stale_in(&session, &asked_in(&[1, 2], &[1])),
        vec![PermissionId(2)]
    );
}

/// A session working in `/work` with `role`.
fn session_with(role: Role) -> Session {
    let project = project_at("/work", "work");
    let mut session = stored_session(&project, "asks", 1);
    session.role = role;
    session
}

#[test]
fn an_orchestrators_read_naming_paths_is_checked_against_its_folder_and_childrens_worktrees() {
    let orchestrator = session_with(Role::Orchestrator);
    let worktree = at("/work/.worktrees/api");

    assert_eq!(
        path_check(&orchestrator, &call(), &[&at(worktree.as_path())]),
        Some(PathCheck::new(
            ToolKind::Read,
            &[PathBuf::from("/work/a.rs")],
            &at("/work"),
            &[&at(worktree.as_path())],
        ))
    );
}

#[test]
fn an_orchestrators_edit_naming_paths_is_checked_with_its_kind() {
    let orchestrator = session_with(Role::Orchestrator);
    let edit = call_of(ToolKind::Edit, "Edit a.rs", false);

    assert_eq!(
        path_check(&orchestrator, &edit, &[]),
        Some(PathCheck::new(
            ToolKind::Edit,
            &edit.locations,
            &at("/work"),
            &[],
        ))
    );
}

#[test]
fn a_request_of_a_session_that_is_no_orchestrator_is_not_checked() {
    for role in [
        Role::Plain,
        Role::Child {
            parent: SessionId::new(),
        },
    ] {
        assert_eq!(
            path_check(&session_with(role.clone()), &call(), &[]),
            None,
            "{role:?}"
        );
    }
}

#[test]
fn an_orchestrators_request_that_needs_no_facts_is_not_checked() {
    let orchestrator = session_with(Role::Orchestrator);
    let mut pathless = call();
    pathless.locations.clear();

    assert_eq!(path_check(&orchestrator, &pathless, &[]), None);
    assert_eq!(
        path_check(
            &orchestrator,
            &call_of(ToolKind::Execute, "Run", false),
            &[]
        ),
        None
    );
}

#[test]
fn the_last_answer_returns_the_session_to_its_remembered_status() {
    for remembered in [Status::Idle, Status::WaitingForYou, Status::Failed] {
        assert_eq!(
            after_last_answer(Some(remembered), false),
            AfterAnswer {
                status: remembered,
                apply_pending: true,
                deliver: true,
            },
            "{remembered:?}"
        );
    }
}

#[test]
fn the_last_answer_after_a_stopped_turn_sends_no_deferred_prompt() {
    assert_eq!(
        after_last_answer(Some(Status::Idle), true),
        AfterAnswer {
            status: Status::Idle,
            apply_pending: true,
            deliver: false,
        }
    );
}

#[test]
fn the_last_answer_of_a_running_turn_runs_again_and_applies_and_sends_nothing() {
    for stopped in [false, true] {
        assert_eq!(
            after_last_answer(None, stopped),
            AfterAnswer {
                status: Status::Running,
                apply_pending: false,
                deliver: false,
            },
            "{stopped:?}"
        );
    }
}

#[test]
fn a_connection_closed_in_an_open_turn_fails_the_turn_whatever_is_remembered() {
    for remembered in [None, Some(Status::Idle)] {
        for stopped in [false, true] {
            assert_eq!(
                after_close(true, remembered, stopped),
                AfterClose::TurnFails,
                "{remembered:?} {stopped:?}"
            );
        }
    }
}

#[test]
fn a_connection_closed_outside_a_turn_with_nothing_remembered_changes_nothing() {
    for stopped in [false, true] {
        assert_eq!(after_close(false, None, stopped), AfterClose::Unchanged);
    }
}

#[test]
fn a_connection_closed_outside_a_turn_returns_the_session_to_its_remembered_status() {
    for remembered in [Status::Idle, Status::WaitingForYou, Status::Failed] {
        assert_eq!(
            after_close(false, Some(remembered), false),
            AfterClose::Restored {
                status: remembered,
                deliver: true,
            },
            "{remembered:?}"
        );
    }
}

#[test]
fn a_connection_closed_after_a_stopped_turn_sends_no_deferred_prompt() {
    assert_eq!(
        after_close(false, Some(Status::Idle), true),
        AfterClose::Restored {
            status: Status::Idle,
            deliver: false,
        }
    );
}

#[test]
fn the_direct_childrens_requests_waiting_for_the_user_come_in_arrival_order_with_labels() {
    let mut project = project_at("/work", "work");
    project.repositories.push(crate::project::Repository {
        id: RepositoryId::try_from("api").unwrap(),
        path: at("/work/api"),
        name: "API repo".into(),
        instruction_files: Vec::new(),
        is_root: false,
    });
    let orchestrator = stored_session(&project, "Plan", 1);
    let other = stored_session(&project, "Other plan", 2);
    let child_of = |parent: &Session, repository: &str, title: &str| {
        let mut child = stored_session(&project, title, 3);
        child.role = Role::Child {
            parent: parent.id.clone(),
        };
        child.scope = Scope::Repository(RepositoryId::try_from(repository).unwrap());
        child
    };
    let api = child_of(&orchestrator, "api", "API");
    let gone = child_of(&orchestrator, "web", "Web");
    let grandchild = child_of(&api, "api", "Below");
    let elsewhere = child_of(&other, "api", "Elsewhere");
    let mut sessions = Sessions::default();
    sessions.add_project(project);
    for session in [&orchestrator, &other, &api, &gone, &grandchild, &elsewhere] {
        sessions.add(session.clone());
    }
    let mut permissions = Permissions::default();
    permissions.asked(&gone.id, PermissionId(5), options(), "Edit web".into());
    permissions.asked(&elsewhere.id, PermissionId(1), options(), "Edit".into());
    permissions.asked(
        &SessionId::new(),
        PermissionId(6),
        options(),
        "Unknown".into(),
    );
    permissions.asked(&api.id, PermissionId(2), options(), "Edit api".into());
    permissions.asked(&grandchild.id, PermissionId(3), options(), "Below".into());
    permissions.asked(&orchestrator.id, PermissionId(7), options(), "Own".into());
    permissions.held(&api.id, PermissionId(4), options());

    let listed = permissions.of_children(&sessions, &orchestrator.id);

    assert_eq!(
        listed,
        [
            ChildPermission {
                child: gone.id.clone(),
                repository: "web".into(),
                permission: PermissionId(5),
                title: "Edit web".into(),
                options: options(),
            },
            ChildPermission {
                child: api.id.clone(),
                repository: "API repo".into(),
                permission: PermissionId(2),
                title: "Edit api".into(),
                options: options(),
            },
        ]
    );
}

#[test]
fn a_child_whose_project_is_unknown_lists_no_request() {
    let project = project_at("/work", "work");
    let orchestrator = stored_session(&project, "Plan", 1);
    let mut child = stored_session(&project, "API", 2);
    child.role = Role::Child {
        parent: orchestrator.id.clone(),
    };
    let mut sessions = Sessions::default();
    sessions.add(orchestrator.clone());
    sessions.add(child.clone());
    let mut permissions = Permissions::default();
    permissions.asked(&child.id, PermissionId(1), options(), "Edit".into());

    assert!(
        permissions
            .of_children(&sessions, &orchestrator.id)
            .is_empty()
    );
}

#[test]
fn a_lapsed_request_is_recorded_as_answered_with_no_option() {
    assert_eq!(
        lapsed(PermissionId(4)),
        TranscriptRecord::PermissionAnswered {
            id: PermissionId(4),
            option: None,
        }
    );
}

/// An execute call that runs `command`.
fn command_call(command: Option<&str>) -> PermissionCall {
    PermissionCall {
        command: command.map(str::to_owned),
        ..call_of(ToolKind::Execute, "Run it", false)
    }
}

#[test]
fn command_step_follows_the_allowlist_then_the_model() {
    let allowed = AllowedCommands::default();
    let model = CheckModel::parse("claude/haiku").unwrap();

    assert_eq!(
        command_step(&command_call(Some("ls")), &allowed, Some(model.clone())),
        CommandStep::Passes
    );
    assert_eq!(
        command_step(
            &command_call(Some("cargo test")),
            &allowed,
            Some(model.clone())
        ),
        CommandStep::Check {
            command: "cargo test".into(),
            model: model.clone(),
        }
    );
    assert_eq!(
        command_step(&command_call(Some("cargo test")), &allowed, None),
        CommandStep::Ask
    );
    assert_eq!(
        command_step(&command_call(None), &allowed, Some(model)),
        CommandStep::Ask
    );
}

#[test]
fn a_request_only_the_user_may_grant_waits_but_is_not_grantable() {
    let mut permissions = Permissions::default();
    let (session, other) = (SessionId::new(), SessionId::new());
    permissions.asked(&session, PermissionId(1), options(), "Ls".into());
    permissions.asked_of_user(&session, PermissionId(2), options(), "Make".into());
    permissions.asked_of_user(&other, PermissionId(2), options(), "Make".into());

    assert_eq!(asked_ids(&permissions).len(), 3);
    assert_eq!(permissions.of(&session).len(), 2);
    assert_eq!(
        permissions.grantable_of(&session),
        [(PermissionId(1), options())]
    );

    // Answered, the request is no longer remembered as the user's alone.
    permissions.answered(&session, PermissionId(2));
    permissions.asked(&session, PermissionId(2), options(), "Again".into());
    assert_eq!(permissions.grantable_of(&session).len(), 2);

    // Forgetting a session forgets its marks and only its own.
    permissions.asked_of_user(&session, PermissionId(3), options(), "Make".into());
    permissions.forget(&session);
    permissions.asked(&session, PermissionId(3), options(), "Again".into());
    assert_eq!(permissions.grantable_of(&session).len(), 1);
    assert!(permissions.grantable_of(&other).is_empty());
}

/// The check of `command` in `/p`.
fn pending_check(command: &str) -> PendingCheck {
    PendingCheck {
        command: command.into(),
        backend: BackendId::try_from("claude").unwrap(),
        model: "haiku".into(),
        cwd: at("/p"),
    }
}

/// Keeps `session`'s request `permission` waiting for the verdict on `command`.
fn check_waiting(
    permissions: &mut Permissions,
    ids: &mut Ids,
    session: &SessionId,
    permission: PermissionId,
    command: &str,
) -> FilesAsk {
    permissions.check_command(
        session,
        permission,
        command_call(Some(command)),
        options(),
        pending_check(command),
        ids,
    )
}

#[test]
fn a_command_being_checked_waits_and_may_only_be_rejected_or_cancelled() {
    let mut permissions = Permissions::default();
    let mut ids = Ids::new();
    let session = SessionId::new();
    check_waiting(
        &mut permissions,
        &mut ids,
        &session,
        PermissionId(1),
        "cargo test",
    );

    let (allow, reject) = (
        PermissionOptionId::new("allow"),
        PermissionOptionId::new("reject"),
    );
    assert!(permissions.any_of(&session));
    assert!(permissions.holds(&session));
    assert!(asked_ids(&permissions).is_empty());
    assert!(!permissions.may_answer(&session, PermissionId(1), Some(&allow)));
    assert!(permissions.may_answer(&session, PermissionId(1), Some(&reject)));
    assert!(permissions.may_answer(&session, PermissionId(1), None));
}

#[test]
fn a_checked_command_is_given_once_with_its_call_and_options() {
    let mut permissions = Permissions::default();
    let mut ids = Ids::new();
    let (session, other) = (SessionId::new(), SessionId::new());
    for id in [&session, &other] {
        check_waiting(&mut permissions, &mut ids, id, PermissionId(2), "make");
    }
    check_waiting(&mut permissions, &mut ids, &session, PermissionId(1), "ls");
    assert_eq!(
        permissions.checking_of(&session),
        [PermissionId(1), PermissionId(2)]
    );

    let (call, offered) = permissions.checked(&session, PermissionId(2)).unwrap();

    assert_eq!(call.command.as_deref(), Some("make"));
    assert_eq!(offered, options());
    assert_eq!(permissions.checking_of(&session), [PermissionId(1)]);
    assert_eq!(permissions.of(&session).len(), 1);
    assert!(permissions.checked(&session, PermissionId(2)).is_none());
    assert_eq!(permissions.checking_of(&other), [PermissionId(2)]);
}

#[test]
fn an_answered_or_forgotten_command_is_not_checked_any_more() {
    let mut permissions = Permissions::default();
    let mut ids = Ids::new();
    let (session, other) = (SessionId::new(), SessionId::new());
    check_waiting(&mut permissions, &mut ids, &session, PermissionId(1), "a");
    check_waiting(&mut permissions, &mut ids, &session, PermissionId(2), "b");
    check_waiting(&mut permissions, &mut ids, &other, PermissionId(1), "c");

    permissions.answered(&session, PermissionId(1));
    assert!(permissions.checked(&session, PermissionId(1)).is_none());
    assert_eq!(permissions.checking_of(&session), [PermissionId(2)]);

    permissions.forget(&session);
    assert!(permissions.checked(&session, PermissionId(2)).is_none());
    assert!(!permissions.holds(&session));
    assert_eq!(permissions.checking_of(&other), [PermissionId(1)]);
}

#[test]
fn a_request_waiting_without_a_check_is_not_checked() {
    let mut permissions = Permissions::default();
    let session = SessionId::new();
    permissions.held(&session, PermissionId(1), options());

    assert!(permissions.checked(&session, PermissionId(1)).is_none());
    assert!(permissions.any_of(&session));
}

#[test]
fn a_check_waits_for_the_free_folders_and_is_handed_out_once() {
    let mut permissions = Permissions::default();
    let mut ids = Ids::new();
    let (session, other) = (SessionId::new(), SessionId::new());
    let first = check_waiting(&mut permissions, &mut ids, &session, PermissionId(1), "a");
    let second = check_waiting(&mut permissions, &mut ids, &other, PermissionId(1), "b");

    assert_eq!(
        first.queries,
        [FilesQuery::Read(at("/p/_bmad/config.toml"))]
    );
    assert_eq!(
        ids.files_owner(first.request),
        Some(FilesOwner::CheckFolders)
    );
    assert_eq!(
        permissions.folders_read(second.request),
        Some((other.clone(), PermissionId(1), pending_check("b")))
    );
    assert_eq!(permissions.folders_read(second.request), None);
    // Both go on waiting for their verdicts.
    assert_eq!(permissions.checking_of(&other), [PermissionId(1)]);
    assert_eq!(permissions.checking_of(&session), [PermissionId(1)]);

    permissions.answered(&session, PermissionId(1));
    assert_eq!(permissions.folders_read(first.request), None);
}
