#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use crate::app::test_support::{
    Fixture, attached_child, attached_session, backend_id, fixture_on, project_dir, repository,
    send, work_and_private,
};
use crate::backend::{AgentUpdate, ConfigCategory, ConfigChoice, ConfigOption};
use crate::child_settings::ChildSettings;
use crate::ids::{ConfigId, ConfigValueId, SessionId};
use crate::proposal_settings::{Picked, Suggested};
use crate::review::ReviewMode;
use crate::session::Scope;
use crate::testing::MemoryStore;
use crate::testing::at;

/// An app on `claude-work` and `copilot-private` with an orchestrator and an attached child
/// of it in `api` on `claude-work`, whose agent reported the models `sonnet` and `opus`, and
/// `low` and `high` as the efforts of `opus`.
fn with_child() -> (tempfile::TempDir, Fixture, SessionId) {
    let dir = project_dir(&["api", "web"]);
    let mut fixture = fixture_on(
        MemoryStore::new(),
        work_and_private(),
        backend_id("claude-work"),
    );
    let project = fixture.open(&at(dir.path()));
    let parent = attached_session(&mut fixture, &project, Scope::Project);
    let child = attached_child(&mut fixture, &project, &parent, "api", "API endpoint");
    let choices = |ids: &[&str]| {
        ids.iter()
            .map(|id| ConfigChoice {
                id: ConfigValueId::new(*id),
                name: (*id).into(),
            })
            .collect::<Vec<_>>()
    };
    let options = vec![
        ConfigOption {
            id: ConfigId::new("model"),
            name: "Model".into(),
            category: ConfigCategory::Model,
            current: ConfigValueId::new("opus"),
            choices: choices(&["sonnet", "opus"]),
        },
        ConfigOption {
            id: ConfigId::new("effort"),
            name: "Effort".into(),
            category: ConfigCategory::Effort,
            current: ConfigValueId::new("low"),
            choices: choices(&["low", "high"]),
        },
    ];
    send(&mut fixture, &child, AgentUpdate::ConfigOptions(options));
    (dir, fixture, child)
}

#[allow(clippy::unnecessary_wraps)]
fn value(id: &str) -> Option<ConfigValueId> {
    Some(ConfigValueId::new(id))
}

/// The row of `child` running `sonnet` at `high` effort, starting on the suggested `opus` at
/// `high` effort.
fn row(child: &SessionId) -> SettingsChoice {
    let current = ChildSettings {
        backend: backend_id("claude-work"),
        model: value("sonnet"),
        effort: value("high"),
        review: ReviewMode::None,
    };
    SettingsChoice {
        child: child.clone(),
        repository: repository("api"),
        title: "API endpoint".into(),
        settings: ChildSettings {
            model: value("opus"),
            ..current.clone()
        },
        current,
        pending: false,
        in_turn: false,
        suggested: Suggested {
            model: Some("opus".into()),
            effort: Some("high".into()),
            ..Suggested::default()
        },
        picked: Picked::default(),
        review_picked: false,
    }
}

#[test]
fn changing_backend_restarts_model_and_effort() {
    let (_dir, fixture, child) = with_child();
    let mut draft = ConfigureDraft::from_choices(vec![row(&child)]);

    draft.set_backend(&fixture.app, 0, backend_id("copilot-private"));

    let settings = &draft.rows()[0].settings;
    assert_eq!(settings.backend, backend_id("copilot-private"));
    assert_eq!(settings.model, None);
    assert_eq!(settings.effort, None);
    assert!(draft.rows()[0].picked.backend);
    assert!(!draft.rows()[0].picked.model);

    draft.set_backend(&fixture.app, 0, backend_id("claude-work"));

    let settings = &draft.rows()[0].settings;
    assert_eq!(settings.model, value("opus"));
    assert_eq!(settings.effort, value("high"));
}

#[test]
fn picking_a_model_keeps_an_effort_it_offers_and_the_choices_carry_every_row() {
    let (_dir, fixture, child) = with_child();
    let mut draft = ConfigureDraft::from_choices(vec![row(&child)]);
    draft.set_effort(0, value("low"));

    draft.set_model(&fixture.app, 0, value("opus"));

    assert_eq!(draft.rows()[0].settings.effort, value("low"));
    draft.set_model(&fixture.app, 0, value("sonnet"));
    assert_eq!(
        draft.rows()[0].settings.effort,
        value("low"),
        "efforts not known yet keep it"
    );
    draft.set_model(&fixture.app, 0, None);
    assert_eq!(draft.rows()[0].settings.effort, None);
    draft.set_review(0, ReviewMode::AtEnd);
    assert_eq!(
        draft.rows()[0].picked,
        Picked {
            backend: false,
            model: true,
            effort: true
        }
    );
    assert_eq!(
        draft.choices(),
        [(
            child,
            ChildSettings {
                backend: backend_id("claude-work"),
                model: None,
                effort: None,
                review: ReviewMode::AtEnd,
            }
        )]
    );
}

#[test]
fn a_blank_note_sends_none_and_any_other_is_trimmed() {
    let mut draft = ConfigureDraft::from_choices(Vec::new());
    assert_eq!(draft.rejection_note(), None);
    draft.note = "  ".into();
    assert_eq!(draft.rejection_note(), None);
    draft.note = " not now ".into();
    assert_eq!(draft.rejection_note(), Some("not now".into()));
}

#[test]
fn a_suggestion_the_rows_list_offers_is_taken_unless_the_user_picked() {
    let (_dir, fixture, child) = with_child();
    let mut unlisted = row(&child);
    unlisted.settings.model = value("sonnet");
    unlisted.settings.effort = value("high");
    unlisted.suggested.model = Some("opus".into());
    unlisted.suggested.effort = Some("low".into());
    let mut picked = unlisted.clone();
    picked.picked.model = true;
    picked.picked.effort = true;
    let mut draft = ConfigureDraft::from_choices(vec![unlisted, picked]);

    draft.settle(&fixture.app);

    assert_eq!(draft.rows()[0].settings.model, value("opus"));
    assert_eq!(draft.rows()[0].settings.effort, value("low"));
    assert_eq!(draft.rows()[1].settings.model, value("sonnet"));
    assert_eq!(draft.rows()[1].settings.effort, value("high"));
}

#[test]
fn a_suggestion_the_row_does_not_use_has_a_note() {
    let (_dir, fixture, child) = with_child();
    let mut asked = row(&child);
    asked.settings.model = value("sonnet");
    asked.suggested.model = Some("gpt-9".into());
    asked.suggested.effort = None;
    let draft = ConfigureDraft::from_choices(vec![asked]);

    assert_eq!(draft.notes(&fixture.app, 0), ["asked for model \"gpt-9\""]);
    assert!(draft.notes(&fixture.app, 1).is_empty());
}

#[test]
fn refreshing_takes_the_facts_and_keeps_the_picks() {
    let (_dir, _fixture, child) = with_child();
    let mut draft = ConfigureDraft::from_choices(vec![row(&child)]);
    draft.set_review(0, ReviewMode::AtEnd);
    draft.set_effort(0, value("low"));
    let mut fresh = row(&child);
    fresh.in_turn = true;
    fresh.pending = true;
    fresh.current.review = ReviewMode::EachUnit;
    fresh.settings.effort = value("high");

    assert!(!draft.refresh(&[fresh]));

    let refreshed = &draft.rows()[0];
    assert!(refreshed.in_turn);
    assert!(refreshed.pending);
    assert_eq!(refreshed.current.review, ReviewMode::EachUnit);
    assert_eq!(refreshed.settings.review, ReviewMode::AtEnd);
    assert_eq!(refreshed.settings.effort, value("low"));
    assert!(refreshed.picked.effort);
}

#[test]
fn refreshing_drops_a_row_whose_child_is_gone() {
    let (_dir, _fixture, child) = with_child();
    let mut draft = ConfigureDraft::from_choices(vec![row(&child)]);

    assert!(draft.refresh(&[]));

    assert!(draft.rows().is_empty());
}

#[test]
fn refreshing_takes_what_the_user_did_not_pick_from_the_fresh_row() {
    let (_dir, fixture, child) = with_child();
    let mut draft = ConfigureDraft::from_choices(vec![row(&child), row(&child)]);
    draft.set_review(1, ReviewMode::None);
    let mut fresh = row(&child);
    fresh.settings.model = value("haiku");
    fresh.settings.effort = value("low");
    fresh.settings.review = ReviewMode::AtEnd;

    draft.refresh(&[fresh.clone()]);

    let settings = &draft.rows()[0].settings;
    assert_eq!(settings.model, value("haiku"));
    assert_eq!(settings.effort, value("low"));
    assert_eq!(settings.review, ReviewMode::AtEnd);
    assert_eq!(draft.rows()[1].settings.review, ReviewMode::None);

    // A backend that changes under the row brings its model and effort along.
    draft.set_model(&fixture.app, 0, value("sonnet"));
    fresh.settings.backend = backend_id("copilot-private");
    fresh.settings.model = None;
    fresh.settings.effort = None;
    draft.refresh(&[fresh]);

    let refreshed = &draft.rows()[0];
    assert_eq!(refreshed.settings.backend, backend_id("copilot-private"));
    assert_eq!(refreshed.settings.model, None);
    assert!(!refreshed.picked.model);
}
