#![allow(clippy::unwrap_used)]

use std::path::PathBuf;

use super::*;
use crate::backend::{PermissionKind, ToolKind};
use crate::files::FilesQuery;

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
    }
}

/// The check of [`call`], from an orchestrator working in `/work`.
fn check() -> PathCheck {
    PathCheck::new(
        ToolKind::Read,
        &[PathBuf::from("/work/a.rs")],
        std::path::Path::new("/work"),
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
    permissions.outside_turn(&session, Status::Done);

    assert!(permissions.outlasted(&session));
    assert_eq!(permissions.returned(&session), Some(Status::Idle));
}

#[test]
fn outlasting_a_turn_replaces_the_remembered_status() {
    let mut permissions = Permissions::default();
    let session = SessionId::new();

    permissions.outside_turn(&session, Status::Idle);
    permissions.outlast(&session, Status::Done);

    assert_eq!(permissions.returned(&session), Some(Status::Done));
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
    permissions.outlast(&session, Status::Done);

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
        permissions.outlast(id, Status::Done);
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
