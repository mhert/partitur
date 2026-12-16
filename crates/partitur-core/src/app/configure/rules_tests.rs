//! The direct tests of the pure functions of `configure.rs`; the tests of the handlers are in
//! `tests.rs`.

#![allow(clippy::unwrap_used, clippy::panic)]

use std::cell::Cell;
use std::path::PathBuf;

use super::*;
use crate::app::test_support::{backend_id, stored_session};
use crate::archive::Archived;
use crate::ids::ProjectId;
use crate::project::Repository;
use crate::review::ReviewMode;
use crate::session::Fold;

/// The session id `n`.
fn id(n: u8) -> SessionId {
    format!("00000000-0000-0000-0000-0000000000{n:02}")
        .parse()
        .unwrap()
}

/// A project at `/work/shop` whose root folder is a repository named `shop` when `root_repo`.
fn project(root_repo: bool) -> Project {
    let id: ProjectId = "00000000-0000-0000-0000-000000000200".parse().unwrap();
    let repositories = if root_repo {
        vec![Repository {
            id: RepositoryId::try_from("shop").unwrap(),
            path: PathBuf::from("/work/shop"),
            name: "shop".into(),
            instruction_files: Vec::new(),
            is_root: true,
        }]
    } else {
        Vec::new()
    };
    Project {
        id,
        root: PathBuf::from("/work/shop"),
        name: "shop".into(),
        repositories,
        instruction_files: Vec::new(),
        closed: false,
        fold: Fold::Open,
    }
}

/// A session of the whole project, numbered `n`, on backend `a` with model `big`, effort
/// `high` and reviews at the end.
fn session(n: u8) -> Session {
    let mut session = stored_session(&project(false), "child", 1);
    session.id = id(n);
    session.backend = backend_id("a");
    session.model = Some(ConfigValueId::new("big"));
    session.effort = Some(ConfigValueId::new("high"));
    session.review = ReviewMode::AtEnd;
    session
}

/// Settings on `backend` with no model or effort and no reviews.
fn on(backend: &str) -> ChildSettings {
    ChildSettings {
        backend: backend_id(backend),
        model: None,
        effort: None,
        review: ReviewMode::None,
    }
}

/// What `session` runs as its record holds it.
fn own(session: &Session) -> ChildSettings {
    ChildSettings {
        backend: session.backend.clone(),
        model: session.model.clone(),
        effort: session.effort.clone(),
        review: session.review,
    }
}

#[test]
fn running_is_what_the_record_holds_whatever_is_pending() {
    let mut child = session(1);
    child.pending_settings = Some(on("b"));

    assert_eq!(running(&child), own(&child));
}

#[test]
fn effective_without_pending_settings_is_what_the_child_runs() {
    let child = session(1);

    assert_eq!(effective(&child), own(&child));
}

#[test]
fn effective_with_pending_settings_is_the_pending_settings() {
    let mut child = session(1);
    child.pending_settings = Some(on("b"));

    assert_eq!(effective(&child), on("b"));
}

#[test]
fn a_repository_session_works_in_its_repository_without_a_project_lookup() {
    let mut child = session(1);
    child.scope = Scope::Repository(RepositoryId::try_from("api").unwrap());
    let looked_up = Cell::new(false);

    let repository = repository_of(&child, || {
        looked_up.set(true);
        Err(AppError::UnknownProject(child.project.clone()))
    });

    assert_eq!(repository.unwrap(), RepositoryId::try_from("api").unwrap());
    assert!(!looked_up.get());
}

#[test]
fn a_project_session_works_in_the_root_repository() {
    let child = session(1);
    let shop = project(true);

    let repository = repository_of(&child, || Ok(&shop));

    assert_eq!(repository.unwrap(), RepositoryId::try_from("shop").unwrap());
}

#[test]
fn a_project_session_without_a_root_repository_works_in_none() {
    let child = session(1);
    let shop = project(false);

    let error = repository_of(&child, || Ok(&shop)).unwrap_err();

    assert!(matches!(error, AppError::InvalidChildren(_)));
    assert_eq!(
        error.to_string(),
        format!(
            "cannot start these children: {} works in no repository",
            id(1)
        )
    );
}

#[test]
fn a_failing_project_lookup_is_the_error() {
    let child = session(1);

    let error = repository_of(&child, || {
        Err(AppError::UnknownProject(child.project.clone()))
    })
    .unwrap_err();

    assert!(matches!(error, AppError::UnknownProject(project) if project == child.project));
}

#[test]
fn a_row_starts_on_the_child_and_the_given_settings() {
    let mut child = session(1);
    child.pending_settings = Some(on("b"));
    let current = on("b");
    let suggested = Suggested::default();
    let api = RepositoryId::try_from("api").unwrap();
    let model_effort = (Some(ConfigValueId::new("small")), None);

    let row = start_row(
        &child,
        api.clone(),
        current.clone(),
        backend_id("c"),
        model_effort,
        &suggested,
        true,
    );

    assert_eq!(
        row,
        SettingsChoice {
            child: id(1),
            repository: api,
            title: "child".into(),
            current: current.clone(),
            pending: true,
            settings: ChildSettings {
                backend: backend_id("c"),
                model: Some(ConfigValueId::new("small")),
                effort: None,
                review: current.review,
            },
            in_turn: true,
            suggested,
            picked: Picked::default(),
            review_picked: false,
        }
    );
}

#[test]
fn a_rows_review_is_the_suggested_one() {
    let child = session(1);
    let suggested = Suggested {
        review: Some(ReviewMode::EachUnit),
        ..Suggested::default()
    };

    let row = start_row(
        &child,
        RepositoryId::try_from("api").unwrap(),
        own(&child),
        backend_id("a"),
        (None, None),
        &suggested,
        false,
    );

    assert_eq!(row.settings.review, ReviewMode::EachUnit);
    assert!(!row.pending);
    assert!(!row.in_turn);
}

/// The proposal's rows: the children numbered in `children`.
fn proposed(children: &[u8]) -> Vec<ProposedSettings> {
    children
        .iter()
        .map(|&n| ProposedSettings {
            child: id(n),
            suggested: Suggested::default(),
        })
        .collect()
}

/// The refusal of the row giving child `n` `settings`, after `earlier`, with the child
/// looked up as `found` and only backend `a` configured.
fn refusal(
    wanted: &[u8],
    earlier: &[(SessionId, ChildSettings)],
    n: u8,
    settings: &ChildSettings,
    found: Option<&Session>,
) -> Option<AppError> {
    let child = id(n);
    row_refusal(
        &proposed(wanted),
        earlier,
        (&child, settings),
        || found.ok_or_else(|| AppError::UnknownSession(id(n))),
        |backend| *backend == backend_id("a"),
    )
}

#[test]
fn a_row_on_a_child_in_the_proposal_named_once_is_not_refused() {
    let child = session(1);

    assert!(refusal(&[1], &[], 1, &on("a"), Some(&child)).is_none());
}

#[test]
fn a_child_not_in_the_proposal_is_refused() {
    let child = session(2);

    let error = refusal(&[1], &[], 2, &on("a"), Some(&child)).unwrap();

    assert!(matches!(error, AppError::InvalidChildren(_)));
    assert_eq!(
        error.to_string(),
        format!(
            "cannot start these children: {} is not in the proposal",
            id(2)
        )
    );
}

#[test]
fn a_child_named_twice_is_refused() {
    let child = session(1);

    let error = refusal(&[1], &[(id(1), on("a"))], 1, &on("a"), Some(&child)).unwrap();

    assert!(matches!(error, AppError::InvalidChildren(_)));
    assert_eq!(
        error.to_string(),
        format!("cannot start these children: {} is named twice", id(1))
    );
}

#[test]
fn a_child_that_does_not_exist_is_refused_with_the_lookups_error() {
    let error = refusal(&[1], &[], 1, &on("a"), None).unwrap();

    assert!(matches!(error, AppError::UnknownSession(child) if child == id(1)));
}

#[test]
fn an_archived_child_is_refused() {
    let mut child = session(1);
    child.archived = Some(Archived { at: 5 });

    let error = refusal(&[1], &[], 1, &on("a"), Some(&child)).unwrap();

    assert!(matches!(error, AppError::Archived(archived) if archived == id(1)));
}

#[test]
fn a_move_to_a_backend_that_is_not_configured_is_refused() {
    let child = session(1);

    let error = refusal(&[1], &[], 1, &on("gone"), Some(&child)).unwrap();

    assert!(matches!(error, AppError::UnknownBackend(backend) if backend == backend_id("gone")));
}

#[test]
fn a_row_on_the_recorded_backend_is_not_checked_for_configuration() {
    let mut child = session(1);
    child.backend = backend_id("gone");
    let asked = Cell::new(false);

    let refused = row_refusal(
        &proposed(&[1]),
        &[],
        (&id(1), &on("gone")),
        || Ok(&child),
        |_| {
            asked.set(true);
            false
        },
    );

    assert!(refused.is_none());
    assert!(!asked.get());
}

#[test]
fn not_in_the_proposal_comes_before_named_twice() {
    let child = session(2);

    let error = refusal(&[1], &[(id(2), on("a"))], 2, &on("a"), Some(&child)).unwrap();

    assert!(error.to_string().ends_with("is not in the proposal"));
}

#[test]
fn named_twice_comes_before_the_lookup() {
    let looked_up = Cell::new(false);

    let error = row_refusal(
        &proposed(&[1]),
        &[(id(1), on("a"))],
        (&id(1), &on("a")),
        || {
            looked_up.set(true);
            Err(AppError::UnknownSession(id(1)))
        },
        |_| true,
    )
    .unwrap();

    assert!(error.to_string().ends_with("is named twice"));
    assert!(!looked_up.get());
}

#[test]
fn archived_comes_before_the_backend() {
    let mut child = session(1);
    child.archived = Some(Archived { at: 5 });

    let error = refusal(&[1], &[], 1, &on("gone"), Some(&child)).unwrap();

    assert!(matches!(error, AppError::Archived(_)));
}

#[test]
fn a_child_that_is_not_archived_gets_a_row() {
    assert!(has_row(&session(1)));
}

#[test]
fn an_archived_child_gets_no_row() {
    let mut child = session(1);
    child.archived = Some(Archived { at: 5 });

    assert!(!has_row(&child));
}

#[test]
fn a_row_equal_to_the_effective_settings_changes_nothing() {
    assert!(changes_nothing(&on("a"), &on("a")));
}

#[test]
fn a_row_that_differs_from_the_effective_settings_changes_something() {
    let review = ChildSettings {
        review: ReviewMode::EachUnit,
        ..on("a")
    };

    assert!(!changes_nothing(&on("a"), &on("b")));
    assert!(!changes_nothing(&on("a"), &review));
}

#[test]
fn a_move_is_checked_against_the_recorded_backend_not_the_pending_one() {
    let mut child = session(1);
    child.pending_settings = Some(on("b"));

    let error = row_refusal(
        &proposed(&[1]),
        &[],
        (&id(1), &on("b")),
        || Ok(&child),
        |backend| *backend == backend_id("a"),
    )
    .unwrap();

    assert!(matches!(error, AppError::UnknownBackend(backend) if backend == backend_id("b")));
}
