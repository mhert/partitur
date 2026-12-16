//! The direct tests of the pure functions of `configure.rs`; the tests of the handlers are in
//! `route/configure/tests.rs`.

#![allow(clippy::unwrap_used, clippy::panic)]

use std::cell::Cell;
use std::path::PathBuf;

use super::*;
use crate::app::test_support::{backend_id, stored_session};
use crate::archive::Archived;
use crate::ids::ProjectId;
use crate::project::Repository;
use crate::review::{ReviewMode, ReviewState};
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
    let suggested = Suggested {
        backend: Some("c".into()),
        model: Some("tiny".into()),
        ..Suggested::default()
    };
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
fn a_session_with_an_attached_agent_has_one() {
    assert!(has_agent(true, false));
}

#[test]
fn a_session_with_a_starting_agent_has_one() {
    assert!(has_agent(false, true));
}

#[test]
fn a_session_with_both_has_an_agent() {
    assert!(has_agent(true, true));
}

#[test]
fn a_session_with_neither_has_no_agent() {
    assert!(!has_agent(false, false));
}

#[test]
fn settings_applied_to_a_child_with_an_agent_are_applied() {
    assert_eq!(outcome(true), ConfigOutcome::Applied);
}

#[test]
fn settings_applied_to_a_child_without_an_agent_are_recorded() {
    assert_eq!(outcome(false), ConfigOutcome::Recorded);
}

#[test]
fn a_session_with_pending_settings_holds_them() {
    let mut child = session(1);
    child.pending_settings = Some(on("b"));

    assert!(holds_pending(&child));
}

#[test]
fn a_session_without_pending_settings_holds_none() {
    assert!(!holds_pending(&session(1)));
}

#[test]
fn a_row_equal_to_the_effective_settings_is_unchanged() {
    assert_eq!(
        unchanged_outcome(&on("a"), &on("a")),
        Some(ConfigOutcome::Unchanged)
    );
}

#[test]
fn a_row_that_differs_from_the_effective_settings_changes_something() {
    let review = ChildSettings {
        review: ReviewMode::EachUnit,
        ..on("a")
    };

    assert_eq!(unchanged_outcome(&on("a"), &on("b")), None);
    assert_eq!(unchanged_outcome(&on("a"), &review), None);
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

#[test]
fn settings_on_an_unknown_backend_are_not_applied_because_it_is_not_configured() {
    let error = AppError::UnknownBackend(backend_id("gone"));

    assert_eq!(
        not_applied(&error),
        "settings not applied: backend \"gone\" is not configured"
    );
}

#[test]
fn settings_not_applied_for_another_error_name_the_error() {
    let error = AppError::Archived(id(1));

    assert_eq!(
        not_applied(&error),
        format!("settings not applied: {error}")
    );
}

#[test]
fn the_applied_line_names_what_the_record_holds_whatever_is_pending() {
    let mut child = session(1);
    child.pending_settings = Some(on("b"));

    assert_eq!(
        applied_line(&child),
        "settings applied: a · big · high · review at_end"
    );
}

#[test]
fn the_applied_line_names_the_agent_default() {
    let mut child = session(1);
    child.model = None;
    child.effort = None;
    child.review = ReviewMode::None;

    assert_eq!(
        applied_line(&child),
        "settings applied: a · agent default · agent default · review none"
    );
}

#[test]
fn a_switch_of_a_transcript_with_entries_is_noticed() {
    assert_eq!(
        switch_notice_for(&backend_id("work"), true),
        Some("switched to work; the new agent has no memory of earlier turns".to_owned())
    );
}

#[test]
fn a_switch_of_a_transcript_without_entries_is_not_noticed() {
    assert_eq!(switch_notice_for(&backend_id("work"), false), None);
}

#[test]
fn the_switch_notice_names_the_new_backend() {
    assert_eq!(
        switch_notice(&backend_id("work")),
        "switched to work; the new agent has no memory of earlier turns"
    );
}

#[test]
fn a_child_waiting_for_you_keeps_its_status_while_it_still_waits() {
    assert!(keeps_status(Status::WaitingForYou, || Ok(true)).unwrap());
    assert!(!keeps_status(Status::WaitingForYou, || Ok(false)).unwrap());
}

#[test]
fn a_child_waiting_for_you_passes_on_the_error_of_the_read() {
    let error = keeps_status(Status::WaitingForYou, || {
        Err(AppError::UnknownSession(id(1)))
    });

    assert!(matches!(error, Err(AppError::UnknownSession(child)) if child == id(1)));
}

#[test]
fn a_done_or_failed_child_keeps_its_status_without_the_read() {
    for before in [Status::Done, Status::Failed] {
        assert!(keeps_status(before, || panic!("not read")).unwrap());
    }
}

#[test]
fn any_other_child_does_not_keep_its_status_without_the_read() {
    for before in [Status::Idle, Status::Running, Status::Interrupted] {
        assert!(!keeps_status(before, || panic!("not read")).unwrap());
    }
}

#[test]
fn the_same_review_mode_changes_nothing() {
    let child = session(1);

    assert_eq!(
        review_change(&child, ReviewMode::AtEnd, true),
        ReviewChange::Nothing
    );
}

#[test]
fn reviews_off_with_an_open_review_supersede_it() {
    let child = session(1);

    assert_eq!(
        review_change(&child, ReviewMode::None, true),
        ReviewChange::Change {
            supersedes: true,
            reads_start_commit: false,
        }
    );
}

#[test]
fn reviews_off_without_an_open_review_supersede_nothing() {
    let child = session(1);

    assert_eq!(
        review_change(&child, ReviewMode::None, false),
        ReviewChange::Change {
            supersedes: false,
            reads_start_commit: false,
        }
    );
}

#[test]
fn reviews_on_without_review_state_read_the_start_commit() {
    let mut child = session(1);
    child.review = ReviewMode::None;

    assert_eq!(
        review_change(&child, ReviewMode::EachUnit, false),
        ReviewChange::Change {
            supersedes: false,
            reads_start_commit: true,
        }
    );
}

#[test]
fn reviews_on_with_review_state_read_no_start_commit() {
    let mut child = session(1);
    child.review = ReviewMode::None;
    child.review_state = Some(ReviewState::started("abc".into()));

    assert_eq!(
        review_change(&child, ReviewMode::EachUnit, false),
        ReviewChange::Change {
            supersedes: false,
            reads_start_commit: false,
        }
    );
}

#[test]
fn a_change_between_two_reviewing_modes_supersedes_nothing() {
    let child = session(1);

    assert_eq!(
        review_change(&child, ReviewMode::EachUnit, true),
        ReviewChange::Change {
            supersedes: false,
            reads_start_commit: true,
        }
    );
}

/// The config value `id`.
fn value(id: &str) -> ConfigValueId {
    ConfigValueId::new(id)
}

#[test]
fn the_recorded_model_and_effort_are_nothing_new() {
    let child = session(1);

    let change = model_effort(&child, Some(&value("big")), Some(&value("high")), true);

    assert!(change.nothing_new());
    assert_eq!(
        change,
        ModelEffort {
            new_model: false,
            new_effort: false,
            send_model: None,
            send_effort: None,
        }
    );
}

#[test]
fn a_new_model_alone_is_sent_to_an_attached_agent() {
    let child = session(1);

    let change = model_effort(&child, Some(&value("small")), Some(&value("high")), true);

    assert!(!change.nothing_new());
    assert_eq!(
        change,
        ModelEffort {
            new_model: true,
            new_effort: false,
            send_model: Some(value("small")),
            send_effort: None,
        }
    );
}

#[test]
fn a_new_effort_alone_is_sent_to_an_attached_agent() {
    let child = session(1);

    let change = model_effort(&child, Some(&value("big")), Some(&value("low")), true);

    assert!(!change.nothing_new());
    assert_eq!(
        change,
        ModelEffort {
            new_model: false,
            new_effort: true,
            send_model: None,
            send_effort: Some(value("low")),
        }
    );
}

#[test]
fn a_new_model_and_effort_are_both_sent_to_an_attached_agent() {
    let child = session(1);

    let change = model_effort(&child, Some(&value("small")), Some(&value("low")), true);

    assert_eq!(
        change,
        ModelEffort {
            new_model: true,
            new_effort: true,
            send_model: Some(value("small")),
            send_effort: Some(value("low")),
        }
    );
}

#[test]
fn the_agent_default_model_is_new_but_not_sent() {
    let child = session(1);

    let change = model_effort(&child, None, Some(&value("high")), true);

    assert!(!change.nothing_new());
    assert_eq!(
        change,
        ModelEffort {
            new_model: true,
            new_effort: false,
            send_model: None,
            send_effort: None,
        }
    );
}

#[test]
fn the_agent_default_effort_is_new_but_not_sent() {
    let child = session(1);

    let change = model_effort(&child, Some(&value("big")), None, true);

    assert!(!change.nothing_new());
    assert_eq!(
        change,
        ModelEffort {
            new_model: false,
            new_effort: true,
            send_model: None,
            send_effort: None,
        }
    );
}

#[test]
fn the_agent_default_model_with_a_new_effort_sends_only_the_effort() {
    let child = session(1);

    let change = model_effort(&child, None, Some(&value("low")), true);

    assert_eq!(
        change,
        ModelEffort {
            new_model: true,
            new_effort: true,
            send_model: None,
            send_effort: Some(value("low")),
        }
    );
}

#[test]
fn nothing_is_sent_without_an_attached_agent() {
    let child = session(1);

    let change = model_effort(&child, Some(&value("small")), Some(&value("low")), false);

    assert!(!change.nothing_new());
    assert_eq!(
        change,
        ModelEffort {
            new_model: true,
            new_effort: true,
            send_model: None,
            send_effort: None,
        }
    );
}

#[test]
fn staying_on_the_recorded_backend_is_not_refused_without_asking() {
    let refusal = move_refusal(&backend_id("a"), &backend_id("a"), |_| panic!("not asked"));

    assert!(refusal.is_none());
}

#[test]
fn a_move_to_a_configured_backend_is_not_refused() {
    assert!(move_refusal(&backend_id("a"), &backend_id("b"), |_| true).is_none());
}

#[test]
fn a_move_to_a_backend_that_is_not_configured_is_refused_with_it() {
    let asked = Cell::new(None);

    let refusal = move_refusal(&backend_id("a"), &backend_id("b"), |backend| {
        asked.set(Some(backend.clone()));
        false
    });

    assert!(
        matches!(refusal, Some(AppError::UnknownBackend(backend)) if backend == backend_id("b"))
    );
    assert_eq!(asked.take(), Some(backend_id("b")));
}

#[test]
fn the_recorded_backend_stays_whether_or_not_an_agent_is_starting() {
    for starting in [true, false] {
        assert_eq!(
            backend_move(&backend_id("a"), &backend_id("a"), starting),
            BackendMove::Stay
        );
    }
}

#[test]
fn another_backend_switches_the_agent_that_is_attached_or_starting() {
    assert_eq!(
        backend_move(&backend_id("a"), &backend_id("b"), true),
        BackendMove::SwitchAgent
    );
}

#[test]
fn another_backend_without_an_agent_is_switched_on_the_record() {
    assert_eq!(
        backend_move(&backend_id("a"), &backend_id("b"), false),
        BackendMove::SwitchRecord
    );
}

/// Settings pending on `backend` with model `small` and effort `low`.
fn pending_on(backend: &str) -> ChildSettings {
    ChildSettings {
        model: Some(ConfigValueId::new("small")),
        effort: Some(ConfigValueId::new("low")),
        ..on(backend)
    }
}

#[test]
fn the_category_of_a_pick_by_hand_is_its_own() {
    assert_eq!(HandPick::Model.category(), ConfigCategory::Model);
    assert_eq!(HandPick::Effort.category(), ConfigCategory::Effort);
}

#[test]
fn a_model_picked_by_hand_replaces_the_pending_model_on_the_same_backend_only() {
    let mut child = session(1);
    child.pending_settings = Some(pending_on("a"));

    picked_by_hand(&mut child, HandPick::Model, ConfigValueId::new("huge"));

    assert_eq!(child.model, Some(ConfigValueId::new("huge")));
    assert_eq!(child.effort, Some(ConfigValueId::new("high")));
    assert_eq!(
        child.pending_settings,
        Some(ChildSettings {
            model: Some(ConfigValueId::new("huge")),
            ..pending_on("a")
        })
    );
}

#[test]
fn an_effort_picked_by_hand_replaces_the_pending_effort_on_the_same_backend_only() {
    let mut child = session(1);
    child.pending_settings = Some(pending_on("a"));

    picked_by_hand(&mut child, HandPick::Effort, ConfigValueId::new("max"));

    assert_eq!(child.effort, Some(ConfigValueId::new("max")));
    assert_eq!(child.model, Some(ConfigValueId::new("big")));
    assert_eq!(
        child.pending_settings,
        Some(ChildSettings {
            effort: Some(ConfigValueId::new("max")),
            ..pending_on("a")
        })
    );
}

#[test]
fn a_model_picked_by_hand_leaves_pending_settings_for_another_backend_alone() {
    let mut child = session(1);
    child.pending_settings = Some(pending_on("b"));

    picked_by_hand(&mut child, HandPick::Model, ConfigValueId::new("huge"));

    assert_eq!(child.model, Some(ConfigValueId::new("huge")));
    assert_eq!(child.pending_settings, Some(pending_on("b")));
}

#[test]
fn an_effort_picked_by_hand_leaves_pending_settings_for_another_backend_alone() {
    let mut child = session(1);
    child.pending_settings = Some(pending_on("b"));

    picked_by_hand(&mut child, HandPick::Effort, ConfigValueId::new("max"));

    assert_eq!(child.effort, Some(ConfigValueId::new("max")));
    assert_eq!(child.pending_settings, Some(pending_on("b")));
}

#[test]
fn a_pick_by_hand_without_pending_settings_records_the_value_alone() {
    let mut child = session(1);

    picked_by_hand(&mut child, HandPick::Model, ConfigValueId::new("huge"));

    assert_eq!(child.model, Some(ConfigValueId::new("huge")));
    assert_eq!(child.pending_settings, None);
}

#[test]
fn switching_to_the_backend_a_session_runs_changes_nothing() {
    let child = session(1);

    assert!(switch_changes_nothing(&child, &backend_id("a")));
    assert!(!switch_changes_nothing(&child, &backend_id("b")));
}

#[test]
fn a_switch_with_the_agent_resets_the_record_and_moves_the_pending_settings() {
    let mut child = session(1);
    child.instructions_injected = true;
    child.pending_settings = Some(pending_on("a"));

    switched_to(&mut child, backend_id("b"));

    assert_eq!(child.backend, backend_id("b"));
    assert_eq!(child.backend_session, None);
    assert!(!child.instructions_injected);
    assert_eq!(child.model, None);
    assert_eq!(child.effort, None);
    assert_eq!(
        child.pending_settings,
        Some(ChildSettings {
            model: None,
            effort: None,
            ..pending_on("b")
        })
    );
    assert_eq!(child.review, ReviewMode::AtEnd);
}

#[test]
fn a_switch_with_the_agent_makes_no_pending_settings() {
    let mut child = session(1);

    switched_to(&mut child, backend_id("b"));

    assert_eq!(child.pending_settings, None);
}

/// An approved child on the backend `b` with model `opus` and effort `high`, granting
/// permissions without asking and reviewed at the end.
fn approved_on_b() -> super::super::ChildChoice {
    let mut child = crate::app::test_support::choice("api", "Add it", "API", true);
    child.backend = backend_id("b");
    child.model = Some(ConfigValueId::new("opus"));
    child.effort = Some(ConfigValueId::new("high"));
    child.review = ReviewMode::AtEnd;
    child
}

#[test]
fn an_approved_child_on_a_configured_backend_starts_with_what_it_was_approved_with() {
    let choices = child_choices(
        &approved_on_b(),
        TitleSource::Chosen,
        true,
        &backend_id("a"),
    );

    assert_eq!(
        choices,
        SessionChoices {
            backend: backend_id("b"),
            model: Some(ConfigValueId::new("opus")),
            effort: Some(ConfigValueId::new("high")),
            auto_allow: true,
            review: ReviewMode::AtEnd,
            title_source: TitleSource::Chosen,
        }
    );
}

#[test]
fn an_approved_child_on_a_removed_backend_runs_on_the_default_without_its_model_and_effort() {
    let choices = child_choices(
        &approved_on_b(),
        TitleSource::Given,
        false,
        &backend_id("a"),
    );

    assert_eq!(
        choices,
        SessionChoices {
            backend: backend_id("a"),
            model: None,
            effort: None,
            auto_allow: true,
            review: ReviewMode::AtEnd,
            title_source: TitleSource::Given,
        }
    );
}

// moved_without_agent

#[test]
fn a_child_without_agent_moves_with_the_wanted_model_and_effort_and_keeps_its_pending_settings() {
    let mut child = session(1);
    child.instructions_injected = true;
    child.pending_settings = Some(pending_on("a"));
    let before = child.clone();

    moved_without_agent(
        &mut child,
        backend_id("b"),
        Some(value("fast")),
        Some(value("low")),
    );

    assert_eq!(
        child,
        Session {
            backend: backend_id("b"),
            backend_session: None,
            instructions_injected: false,
            model: Some(value("fast")),
            effort: Some(value("low")),
            ..before
        }
    );
}

// switches

/// Whether switching child 1 to `backend` changes anything, only backend `b` configured,
/// the child in a turn when `in_turn`.
fn switching(backend: &str, in_turn: bool) -> Result<bool, AppError> {
    let child = session(1);
    switches(
        &backend_id(backend),
        |wanted| *wanted == backend_id("b"),
        || Ok(in_turn),
        || Ok(&child),
    )
}

#[test]
fn a_switch_to_another_configured_backend_outside_a_turn_changes_something() {
    assert!(switching("b", false).unwrap());
}

#[test]
fn an_unknown_backend_is_refused_before_the_turn_and_the_session_are_asked() {
    let switch = switches(
        &backend_id("c"),
        |_| false,
        || panic!("asked for the turn"),
        || panic!("looked up"),
    );

    assert!(matches!(switch, Err(AppError::UnknownBackend(backend)) if backend == backend_id("c")));
}

#[test]
fn a_switch_in_a_turn_is_refused_before_the_session_is_looked_up() {
    let switch = switches(
        &backend_id("b"),
        |_| true,
        || Ok(true),
        || panic!("looked up"),
    );

    assert!(matches!(switch, Err(AppError::TurnInProgress)));
}

#[test]
fn a_switch_to_the_backend_the_session_runs_on_changes_nothing() {
    let child = session(1);

    let switch = switches(&backend_id("a"), |_| true, || Ok(false), || Ok(&child));

    assert!(!switch.unwrap());
}

#[test]
fn a_switch_whose_turn_or_session_cannot_be_told_fails_with_that_error() {
    let turn = switches(
        &backend_id("b"),
        |_| true,
        || Err(AppError::UnknownSession(id(1))),
        || panic!("looked up"),
    );
    let lookup = switches(
        &backend_id("b"),
        |_| true,
        || Ok(false),
        || Err(AppError::UnknownSession(id(1))),
    );

    assert!(matches!(turn, Err(AppError::UnknownSession(_))));
    assert!(matches!(lookup, Err(AppError::UnknownSession(_))));
}

// IN_TURN_OUTCOME

#[test]
fn settings_kept_for_a_child_in_a_turn_apply_after_the_turn() {
    assert_eq!(IN_TURN_OUTCOME, ConfigOutcome::AfterTurn);
}

// check_approval

/// The check of approving `rows` of the proposal of children 1 and 2, the orchestrator
/// archived when `archived`, the proposal found when `found`, only backend `a` configured.
fn approval(
    archived: bool,
    found: bool,
    rows: &[(SessionId, ChildSettings)],
) -> Result<(), AppError> {
    let wanted = proposed(&[1, 2]);
    let children = [session(1), session(2)];
    check_approval(
        &id(9),
        || Ok(archived),
        || {
            found
                .then_some(wanted.as_slice())
                .ok_or_else(|| AppError::UnknownProposal(crate::ids::ProposalId::new()))
        },
        rows,
        |child| {
            children
                .iter()
                .find(|session| session.id == *child)
                .ok_or_else(|| AppError::UnknownSession(child.clone()))
        },
        |backend| *backend == backend_id("a"),
    )
}

#[test]
fn rows_of_the_proposal_on_configured_backends_are_approved() {
    assert!(approval(false, true, &[(id(1), on("a")), (id(2), on("a"))]).is_ok());
}

#[test]
fn an_archived_orchestrator_is_refused_before_the_proposal_is_looked_up() {
    let check = check_approval(
        &id(9),
        || Ok(true),
        || panic!("looked up"),
        &[],
        |_| panic!("looked up"),
        |_| true,
    );

    assert!(matches!(check, Err(AppError::Archived(found)) if found == id(9)));
}

#[test]
fn an_unknown_proposal_is_refused_before_the_rows_are_looked_at() {
    assert!(matches!(
        approval(false, false, &[]),
        Err(AppError::UnknownProposal(_))
    ));
}

#[test]
fn no_row_left_is_refused() {
    assert!(matches!(
        approval(false, true, &[]),
        Err(AppError::InvalidChildren(reason)) if reason == NO_CHILD_LEFT
    ));
}

#[test]
fn the_first_refused_row_is_the_refusal_and_an_earlier_row_counts_for_the_next() {
    assert!(matches!(
        approval(false, true, &[(id(1), on("a")), (id(1), on("a"))]),
        Err(AppError::InvalidChildren(reason)) if reason == format!("{} is named twice", id(1))
    ));
    assert!(matches!(
        approval(false, true, &[(id(1), on("c")), (id(3), on("a"))]),
        Err(AppError::UnknownBackend(backend)) if backend == backend_id("c")
    ));
}

// new_review

#[test]
fn a_new_review_mode_comes_with_its_note() {
    let mut child = session(1);
    let before = child.clone();

    new_review(&mut child, ReviewMode::EachUnit);

    assert_eq!(
        child,
        Session {
            review: ReviewMode::EachUnit,
            review_note: true,
            ..before
        }
    );
}

// effort_after

#[test]
fn a_new_effort_waits_for_a_new_model_that_was_sent() {
    let change = model_effort(
        &session(1),
        Some(&value("small")),
        Some(&value("low")),
        true,
    );

    assert_eq!(change.effort_after(true), EffortAfter::Waits);
    assert_eq!(change.effort_after(false), EffortAfter::Send(value("low")));
}

#[test]
fn an_effort_that_is_not_new_is_never_sent_and_never_waits() {
    let change = model_effort(
        &session(1),
        Some(&value("small")),
        Some(&value("high")),
        true,
    );

    assert_eq!(change.effort_after(true), EffortAfter::Nothing);
    assert_eq!(change.effort_after(false), EffortAfter::Nothing);
}

#[test]
fn a_new_effort_for_an_agent_not_attached_is_not_sent() {
    let change = model_effort(&session(1), Some(&value("big")), Some(&value("low")), false);

    assert_eq!(change.effort_after(false), EffortAfter::Nothing);
    assert_eq!(change.effort_after(true), EffortAfter::Waits);
}
